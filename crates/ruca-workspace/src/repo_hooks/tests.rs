use super::*;
use std::process::Command;

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(repo)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

fn yaml(repo: &Path, setup: &str) -> io::Result<()> {
    fs::write(
        repo.join(CONFIG),
        format!("scripts:\n  setup: |\n    {setup}\n"),
    )
}

fn commit(repo: &Path) {
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "change"]);
}

fn fixture() -> io::Result<(tempfile::TempDir, Store, Project)> {
    let temp = tempfile::tempdir()?;
    let repo = canonical_path(temp.path())?.join("app");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    yaml(&repo, "echo main")?;
    commit(&repo);
    let store = Store::new(temp.path().join("profile"));
    let project = store.add(&repo)?;
    Ok((temp, store, project))
}

fn text(found: io::Result<Option<CommandText>>) -> Option<(&'static str, String)> {
    found.unwrap().map(|found| (found.source, found.content))
}

#[test]
fn a_new_worktree_s_setup_is_that_of_the_commit_it_starts_from() -> io::Result<()> {
    let (_temp, store, project) = fixture()?;
    let shared = |script: &str| Some((CONFIG, script.to_owned()));
    git(&project.path, &["switch", "-q", "-c", "release"]);
    yaml(&project.path, "echo release")?;
    commit(&project.path);
    git(&project.path, &["switch", "-q", "main"]);
    // What is not committed is in no new worktree.
    yaml(&project.path, "echo draft")?;
    let at = |base| store.new_worktree_setup(&project, base);
    assert_eq!(text(at(None)), shared("echo main"));
    assert_eq!(text(at(Some("refs/heads/release"))), shared("echo release"));
    assert!(at(Some("no-such-branch")).is_err());
    store.set_base(&project.path, Some("refs/heads/release"))?;
    assert_eq!(text(at(None)), shared("echo release"));

    let made = store.create_worktree_with(&project, "fix", None, None, None)?;
    let setup = |path: &Path| store.worktree_setup(&project, path);
    assert_eq!(text(setup(&made.path)), shared("echo release"));
    yaml(&made.path, "echo other")?;
    assert_eq!(text(setup(&made.path)), shared("echo other"));
    fs::remove_file(made.path.join(CONFIG))?;
    assert_eq!(text(setup(&made.path)), None);
    assert!(setup(project.path.parent().unwrap()).is_err());
    Ok(())
}

#[test]
fn the_desktop_s_local_script_comes_first_and_never_leaves_none() -> io::Result<()> {
    let (_temp, store, project) = fixture()?;
    let key = project.path.to_string_lossy();
    let save = |settings: serde_json::Value| {
        let saved = serde_json::json!({"settings": settings, "zoom": 1.5});
        fs::write(store.profile_dir().join("desktop.json"), saved.to_string())
    };
    let both = || {
        let made = text(store.worktree_setup(&project, &project.path));
        assert_eq!(made, text(store.new_worktree_setup(&project, None)));
        made
    };
    save(serde_json::json!({"local_setup": {"/other": "echo other"}, "split_diff": true}))?;
    assert_eq!(both(), Some((CONFIG, "echo main".into())));
    save(serde_json::json!({"local_setup": {key.as_ref(): "npm ci\n"}}))?;
    assert_eq!(both(), Some(("local settings", "npm ci".into())));
    save(serde_json::json!({"skip_setup": [key.as_ref()]}))?;
    assert_eq!(both(), None);
    fs::write(store.profile_dir().join("desktop.json"), "{")?;
    assert!(store.new_worktree_setup(&project, None).is_err());
    Ok(())
}

#[test]
fn a_link_or_a_file_that_is_not_text_is_no_script() -> io::Result<()> {
    let (_temp, store, project) = fixture()?;
    let refused = |why: &str| {
        commit(&project.path);
        assert!(store.new_worktree_setup(&project, None).is_err(), "{why}");
        assert!(
            store.worktree_setup(&project, &project.path).is_err(),
            "{why}"
        );
    };
    let file = project.path.join(CONFIG);
    fs::write(&file, b"scripts:\n  setup: echo \xff\n")?;
    refused("not UTF-8");
    fs::write(&file, format!("# {}\n", "x".repeat(CONFIG_BYTES)))?;
    refused("too large");
    yaml(&project.path, &"x".repeat(FIELD_BYTES + 1))?;
    refused("a script that is too large");
    #[cfg(unix)]
    {
        fs::rename(&file, project.path.join("shared.yaml"))?;
        yaml(&project.path, "echo linked")?;
        fs::rename(&file, project.path.join("shared.yaml"))?;
        std::os::unix::fs::symlink("shared.yaml", &file)?;
        refused("a link");
    }
    Ok(())
}

#[test]
fn a_local_archive_script_comes_before_the_repository_s_as_a_setup_does() -> io::Result<()> {
    let (_temp, store, project) = fixture()?;
    let archive = |store: &Store| text(store.archive_script(&project));
    assert_eq!(archive(&store), None);
    fs::write(
        project.path.join(CONFIG),
        "scripts:\n  archive: echo shared\n",
    )?;
    assert_eq!(archive(&store), Some((CONFIG, "echo shared".to_owned())));
    let key = project.path.to_string_lossy();
    let save = |settings: serde_json::Value| {
        let saved = serde_json::json!({"settings": settings});
        fs::write(
            store.profile_dir().join("desktop.json"),
            serde_json::to_vec(&saved)?,
        )
    };
    save(serde_json::json!({"local_archive": {key.as_ref(): " echo local\n", "/other": "x"}}))?;
    let local = Some(("local settings", "echo local".to_owned()));
    assert_eq!(archive(&store), local);
    // It stands also where the repository's file cannot be read.
    fs::write(project.path.join(CONFIG), "scripts: [")?;
    assert_eq!(archive(&store), local);
    save(serde_json::json!({"local_archive": {"/other": "x"}}))?;
    assert!(store.archive_script(&project).is_err());
    Ok(())
}

#[test]
fn the_repository_s_issue_command_stays_known_beside_the_profile_s_own() -> io::Result<()> {
    let (_temp, store, project) = fixture()?;
    let commands = || -> io::Result<_> {
        let hooks = store.repo_hooks(&project, None)?;
        let (runs, shared) = (Ok(hooks.issue_command), Ok(hooks.shared_issue_command));
        Ok((text(runs), text(shared)))
    };
    let found = |source, content: &str| Some((source, content.to_owned()));
    fs::write(project.path.join(CONFIG), "issueCommand: shared\n")?;
    let shared = found(CONFIG, "shared");
    assert_eq!(commands()?, (shared.clone(), shared));
    let folder = project.path.join(".orca");
    fs::create_dir(&folder)?;
    fs::write(folder.join("issue-command"), "of the checkout")?;
    let shared = found(".orca/issue-command", "of the checkout");
    assert_eq!(commands()?, (shared.clone(), shared.clone()));
    store.set_issue_command(&project.path, Some("own".into()))?;
    assert_eq!(commands()?, (found("ruca profile", "own"), shared));
    // A file that is refused is no reason to lose the own command, only the other.
    fs::remove_file(folder.join("issue-command"))?;
    fs::create_dir(folder.join("issue-command"))?;
    assert_eq!(commands()?, (found("ruca profile", "own"), None));
    store.set_issue_command(&project.path, None)?;
    assert!(commands().is_err());
    // The CLI prints what it always has.
    fs::remove_dir(folder.join("issue-command"))?;
    let printed = serde_json::to_value(store.repo_hooks(&project, None)?)?;
    let mut keys: Vec<_> = printed
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["archive", "issueCommand", "setup"]);
    Ok(())
}
