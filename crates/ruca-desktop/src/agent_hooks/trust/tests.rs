use super::*;
use crate::{Desktop, settings::Pane};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
    time::Instant,
};

fn place(folder: &str, main: &str) -> Place {
    Place {
        folder: folder.into(),
        main: main.into(),
    }
}

#[test]
fn claude_s_config_gets_one_entry_and_keeps_every_other_byte() -> io::Result<()> {
    let here = place("/r/tree", "/r/main");
    let before = "{\n  \"zeta\": 1.50,\n  \"projects\": {\n    \"/else\": {\"a\":  \"\\u00e9\"}\n  },\n  \"oauthAccount\": { }\n}\n";
    let own = "\n    \"/r/tree\": {\n      \"hasTrustDialogAccepted\": true\n    }";
    let after = claude(before, &here)?.unwrap();
    assert_eq!(
        after,
        before.replace("}\n  },", &format!("}},{own}\n  }},"))
    );
    assert_eq!(claude(&after, &here)?, None, "nothing to write twice");
    for (before, after) in [
        ("{}", format!("{{\n  \"projects\": {{{own}\n  }}\n}}")),
        (
            "{\"a\":1}\n",
            format!("{{\"a\":1,\n  \"projects\": {{{own}\n  }}\n}}\n"),
        ),
        (
            "{\"projects\":{},\"a\":1}",
            format!("{{\"projects\":{{{own}\n  }},\"a\":1}}"),
        ),
    ] {
        assert_eq!(claude(before, &here)?, Some(after));
    }
    // Whatever Claude noted of the folder stays, and trust in the repository is enough.
    for noted in [
        r#"{"projects": {"/r/tree": {"hasTrustDialogAccepted": false}}}"#,
        r#"{"projects": {"/r/tree": {}}}"#,
        r#"{"projects": {"/r/main": {"hasTrustDialogAccepted": true}}}"#,
    ] {
        assert_eq!(claude(noted, &here)?, None);
    }
    let undecided = r#"{"projects": {"/r/main": {"hasTrustDialogAccepted": false}}}"#;
    assert!(claude(undecided, &here)?.is_some());
    for broken in [
        "",
        "{",
        "[]",
        r#"{"projects": []}"#,
        r#"{"projects": {}, "projects": {}}"#,
    ] {
        assert!(claude(broken, &here).is_err(), "{broken}");
    }
    // Claude composes the accents a file name can have in two parts.
    let accent = claude("{}", &place("/r/e\u{301}", "/r/e\u{301}"))?.unwrap();
    assert!(accent.contains("/r/\u{e9}"));
    Ok(())
}

#[test]
fn codex_s_config_gets_one_table_unless_the_user_decided() -> io::Result<()> {
    let here = place("/r/a \"tree\"", "/r/main");
    let own = "[projects.\"/r/a \\\"tree\\\"\"]\ntrust_level = \"trusted\"\n";
    let other = "# mine\nmodel   = 'x' # why\n[projects.\"/else\"]\ntrust_level = \"untrusted\"";
    for (before, after) in [
        (String::new(), own.to_owned()),
        (other.to_owned(), format!("{other}\n\n{own}")),
        (format!("{other}\n"), format!("{other}\n\n{own}")),
        (format!("{other}\n\n"), format!("{other}\n\n{own}")),
        (
            other.replace('\n', "\r\n"),
            format!("{other}\n\n{own}").replace('\n', "\r\n"),
        ),
    ] {
        assert_eq!(codex(&before, &here)?.as_deref(), Some(&*after));
        assert_eq!(codex(&after, &here)?, None, "nothing to write twice");
    }
    for decided in [
        "[projects.'/r/a \"tree\"']\ntrust_level = \"untrusted\"",
        "[projects.'/r/a \"tree\"']",
        "projects = { '/r/main' = { trust_level = \"untrusted\" } }",
        "[projects]\n\"/r/main/\".trust_level = \"trusted\"",
        "[projects.\"/r\"]\ntrust_level = \"untrusted\"",
    ] {
        assert_eq!(codex(decided, &here)?, None, "{decided}");
    }
    let around = "[projects.\"/r\"]\ntrust_level = \"trusted\"\n";
    assert!(codex(around, &here)?.is_some());
    // A table beside these would break the file or land somewhere else.
    for other in [
        "projects = { '/else' = { trust_level = \"trusted\" } }",
        "projects = 1",
        "[[projects]]",
        "model = ",
    ] {
        assert!(codex(other, &here).is_err(), "{other}");
    }
    Ok(())
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    store: Store,
    claude: PathBuf,
    codex: PathBuf,
}

const CLAUDE: &str = "{\n  \"userID\": \"x\"\n}\n";

impl Fixture {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        for folder in ["home/.codex", "repo", "plain/inside", "moved"] {
            fs::create_dir_all(root.join(folder))?;
        }
        let git = |arguments: &[&str]| -> io::Result<()> {
            let done = Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(arguments)
                .current_dir(root.join("repo"))
                .output()?;
            assert!(done.status.success(), "{done:?}");
            Ok(())
        };
        git(&["init", "-q"])?;
        git(&["commit", "-q", "--allow-empty", "-m", "first"])?;
        git(&["worktree", "add", "-q", "../tree"])?;
        let store = Store::new(root.join("state"));
        store.add(&root.join("repo"))?;
        store.add(&root.join("plain"))?;
        let claude = root.join("home/.claude.json");
        fs::write(&claude, CLAUDE)?;
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o600))?;
        let codex = root.join("home/.codex/config.toml");
        Ok(Self {
            _temp: temp,
            root,
            store,
            claude,
            codex,
        })
    }

    fn argv(&self, words: &[&str]) -> Vec<OsString> {
        let home = format!("HOME={}", self.root.join("home").display());
        let env = ["/usr/bin/env".to_owned(), home];
        let words = words.iter().map(|word| word.to_string());
        env.into_iter().chain(words).map(Into::into).collect()
    }

    fn start_in(&self, folder: &str, cwd: &str, argv: &[OsString]) {
        let (folder, cwd) = (self.root.join(folder), self.root.join(cwd));
        before_start(
            &egui::Context::default(),
            self.store.clone(),
            &folder,
            &cwd,
            argv,
        );
    }

    fn start(&self, folder: &str, words: &[&str]) {
        self.start_in(folder, folder, &self.argv(words));
    }

    /// The folders Claude's config names.
    fn trusted(&self) -> io::Result<Vec<PathBuf>> {
        let read: Value = serde_json::from_str(&fs::read_to_string(&self.claude)?)?;
        let mut paths: Vec<_> = entries(&read)?.into_iter().map(|(path, _)| path).collect();
        // The JSON parser can preserve insertion order. Only membership matters.
        paths.sort();
        Ok(paths)
    }
}

#[test]
fn only_the_exact_workspace_of_a_project_is_trusted() -> io::Result<()> {
    let f = Fixture::new()?;
    fs::create_dir(f.root.join("stranger"))?;
    // It says it is a checkout of the project, which does not know it.
    let admin = f.root.join("repo/.git/worktrees/tree");
    let claim = format!("gitdir: {}\n", admin.display());
    fs::write(f.root.join("stranger/.git"), claim)?;
    symlink(f.root.join("repo"), f.root.join("link"))?;
    for folder in ["stranger", "link", "plain/inside"] {
        f.start(folder, &["claude"]);
        f.start(folder, &["codex"]);
    }
    f.start_in("plain", "plain/inside", &f.argv(&["claude"]));
    f.start("repo", &["gemini"]);
    f.start("repo", &["sh", "-c", "claude"]);
    assert_eq!(fs::read_to_string(&f.claude)?, CLAUDE);
    assert!(!f.codex.exists());
    f.start("tree", &["claude", "--", "fix it"]);
    assert_eq!(f.trusted()?, [f.root.join("tree")]);
    assert_eq!(f.claude.metadata()?.permissions().mode() & 0o777, 0o600);
    f.start("tree", &["codex"]);
    let tree = f.root.join("tree");
    let table = |folder: &Path| {
        let folder = folder.display();
        format!("[projects.\"{folder}\"]\ntrust_level = \"trusted\"\n")
    };
    assert_eq!(fs::read_to_string(&f.codex)?, table(&tree));
    // Behind the project's setup script, and in a plain folder.
    let waits = crate::after_setup("make", f.argv(&["claude"]));
    f.start_in("plain", "plain", &waits);
    assert_eq!(f.trusted()?, [f.root.join("plain"), tree]);
    Ok(())
}

#[test]
fn the_home_folder_and_those_around_it_are_never_trusted() -> io::Result<()> {
    let f = Fixture::new()?;
    f.store.add(&f.root.join("home"))?;
    f.store.add(&f.root)?;
    for agent in ["claude", "codex"] {
        f.start("home", &[agent]);
        f.start("", &[agent]);
    }
    // A file system root is above every home.
    f.store.add(Path::new("/"))?;
    f.start_in("/", "/", &f.argv(&["claude"]));
    f.start_in("/", "/", &f.argv(&["codex"]));
    assert_eq!(fs::read_to_string(&f.claude)?, CLAUDE);
    assert!(!f.codex.exists());
    Ok(())
}

#[test]
fn a_project_that_lets_agents_ask_is_not_trusted_nor_are_its_worktrees() -> io::Result<()> {
    let f = Fixture::new()?;
    for project in ["repo", "plain"] {
        f.store.set_agents_ask_trust(&f.root.join(project), true)?;
    }
    // Another process, or the next start, reads the same answer.
    let f = Fixture {
        store: Store::new(f.root.join("state")),
        ..f
    };
    for folder in ["repo", "tree", "plain"] {
        f.start(folder, &["claude"]);
        f.start(folder, &["codex"]);
        let waits = crate::after_setup("make", f.argv(&["claude"]));
        f.start_in(folder, folder, &waits);
    }
    assert_eq!(fs::read_to_string(&f.claude)?, CLAUDE);
    assert!(!f.codex.exists());
    // Each project has its own answer, and its worktrees follow it.
    f.store.set_agents_ask_trust(&f.root.join("repo"), false)?;
    for folder in ["tree", "plain"] {
        f.start(folder, &["claude"]);
    }
    assert_eq!(f.trusted()?, [f.root.join("tree")]);
    // What the agent trusts already stays.
    f.store.set_agents_ask_trust(&f.root.join("repo"), true)?;
    f.start("tree", &["claude"]);
    assert_eq!(f.trusted()?, [f.root.join("tree")]);
    Ok(())
}

#[test]
fn the_config_is_the_one_the_agent_was_told_to_use() -> io::Result<()> {
    let f = Fixture::new()?;
    let moved = f.root.join("moved");
    let claude = format!("CLAUDE_CONFIG_DIR={}", moved.display());
    let codex = format!("CODEX_HOME={}", moved.display());
    // Claude makes its own config, with its first start.
    f.start("repo", &[&claude, "claude"]);
    assert_eq!(fs::read_dir(&moved)?.count(), 0);
    fs::write(moved.join(".claude.json"), "{}")?;
    f.start("repo", &[&claude, "claude"]);
    assert!(fs::read_to_string(moved.join(".claude.json"))?.contains("hasTrustDialogAccepted"));
    f.start("repo", &[&codex, "codex"]);
    assert!(moved.join("config.toml").exists());
    f.start("repo", &["CODEX_HOME=moved", "codex"]);
    f.start("repo", &["CODEX_HOME=/nonexistent/codex", "codex"]);
    assert_eq!(fs::read_to_string(&f.claude)?, CLAUDE);
    assert!(!f.codex.exists() && !f.root.join("repo/moved").exists());
    Ok(())
}

#[test]
fn a_config_in_use_or_not_a_plain_file_is_left_alone() -> io::Result<()> {
    let f = Fixture::new()?;
    let lock = f.root.join("home/.claude.json.lock");
    fs::create_dir(&lock)?;
    let began = Instant::now();
    f.start("repo", &["claude"]);
    assert!(began.elapsed() < Duration::from_secs(20), "it blocks");
    assert!(lock.exists(), "Claude's own lock stays");
    assert_eq!(fs::read_to_string(&f.claude)?, CLAUDE);
    fs::remove_dir(&lock)?;
    fs::create_dir(&f.codex)?;
    f.start("repo", &["codex"]);
    assert!(f.codex.is_dir());
    // A link leads to the file that is changed, and stays.
    let real = f.root.join("moved/claude.json");
    fs::rename(&f.claude, &real)?;
    symlink(&real, &f.claude)?;
    f.start("repo", &["claude"]);
    assert_eq!(f.trusted()?, [f.root.join("repo")]);
    assert!(f.claude.is_symlink() && !lock.exists());
    Ok(())
}

/// A window whose terminals end before they run anything, as the test program cannot be one.
fn window(f: &Fixture) -> io::Result<Harness<'static, Desktop>> {
    let mut h = crate::tests::window(&f.root)?;
    let sessions = f.root.join("sessions");
    h.state_mut().sessions = ruca_sessions::Store::at(&sessions)?;
    fs::remove_dir_all(&sessions)?;
    fs::write(&sessions, "")?;
    h.state_mut().page = crate::Page::Settings;
    Ok(h)
}

fn start_claude(h: &mut Harness<'_, Desktop>, f: &Fixture) {
    let (ctx, argv) = (h.ctx.clone(), f.argv(&["claude"]));
    h.state_mut()
        .start_terminal(&ctx, f.root.join("project"), argv, None);
    let until = Instant::now() + Duration::from_secs(90);
    while !h.state().session_starts.is_empty() {
        assert!(Instant::now() < until, "it never ended");
        std::thread::sleep(Duration::from_millis(10));
        h.run_steps(1);
    }
    assert!(h.state().error.is_some(), "a terminal started");
}

#[test]
fn starting_an_agent_in_a_terminal_trusts_its_folder_unless_turned_off() -> io::Result<()> {
    let f = Fixture::new()?;
    let mut h = window(&f)?;
    h.state_mut().settings_pane = Pane::Agents;
    h.run_steps(2);
    let mut start = |on: bool| {
        h.get_by_label("Automatically trust folders for agents");
        assert_eq!(h.state().settings.agent_workspace_trust, on);
        start_claude(&mut h, &f);
        h.get_by_label("Automatically trust folders for agents")
            .click();
        h.run_steps(2);
    };
    // On by default, as in Orca.
    start(true);
    assert_eq!(f.trusted()?, [f.root.join("project")]);
    fs::write(&f.claude, CLAUDE)?;
    // Off wins over a project that is trusted.
    start(false);
    assert_eq!(fs::read_to_string(&f.claude)?, CLAUDE);
    Ok(())
}

#[test]
fn a_project_s_settings_choose_whether_its_agents_ask() -> io::Result<()> {
    const OFF: &str = "Folder trust is turned off in Agents settings, so agents always ask.";
    let f = Fixture::new()?;
    let mut h = window(&f)?;
    h.set_size(egui::vec2(1200.0, 3000.0));
    let project = h.state().store.get(&f.root.join("project"))?;
    // Opened again each time: the page shows what was saved.
    let choose = |h: &mut Harness<'_, Desktop>, label: &str| {
        let page = h.state().project_page(project.clone());
        h.state_mut().settings_project = Some(page);
        // The page's configs are read meanwhile, and move what is to be pressed.
        h.run_steps(1);
        let until = Instant::now() + Duration::from_secs(90);
        while h.query_by_label_contains(" detected · ").is_none() {
            assert!(Instant::now() < until, "the configs were never read");
            h.run_steps(1);
        }
        h.get_by_label("Agent folder trust");
        h.get_by_label(label).click();
        h.run_steps(3);
        assert_eq!(h.state().error, None);
    };
    choose(&mut h, "Let agents ask");
    assert!(h.query_by_label(OFF).is_none());
    assert!(Store::new(f.root.join("state")).agents_ask_trust(&project.path)?);
    start_claude(&mut h, &f);
    assert_eq!(fs::read_to_string(&f.claude)?, CLAUDE);
    h.state_mut().error = None;
    choose(&mut h, "Trust project");
    start_claude(&mut h, &f);
    assert_eq!(f.trusted()?, [f.root.join("project")]);
    h.state_mut().settings.agent_workspace_trust = false;
    h.run_steps(2);
    h.get_by_label(OFF);
    Ok(())
}

#[test]
fn a_worktree_of_a_bare_repository_is_trusted_as_its_project_says() -> io::Result<()> {
    let f = Fixture::new()?;
    let bare = crate::provision::adding::tests::bare(&f.root)?;
    let project = f.store.add(&bare)?;
    let made = f
        .store
        .create_worktree(&project, "feature", Some(&f.root.join("made")))?;
    f.start("store.git", &["claude"]);
    assert_eq!(fs::read_to_string(&f.claude)?, CLAUDE, "it is no workspace");
    f.store.set_agents_ask_trust(&bare, true)?;
    f.start("made", &["claude"]);
    assert_eq!(fs::read_to_string(&f.claude)?, CLAUDE);
    f.store.set_agents_ask_trust(&bare, false)?;
    f.start("made", &["claude"]);
    assert_eq!(f.trusted()?, [made.path]);
    Ok(())
}
