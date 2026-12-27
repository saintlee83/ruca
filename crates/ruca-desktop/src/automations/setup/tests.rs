//! A real temporary repository. No script, scheduler or agent is started.
use crate::{Desktop, Page, automations::settled, configure_style};
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{
    Uuid,
    chat::{
        Provider,
        schedule::{
            Options, Schedule, Setup,
            local::{Save, Target, Timing},
        },
    },
};
use rusqlite::{Connection, params};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

const LABEL: &str = "Run setup for each new workspace";

fn commit(repo: &Path, script: Option<&str>) {
    let yaml = script.map_or_else(String::new, |script| {
        format!(
            "scripts:\n  setup: |\n    {}\n",
            script.replace('\n', "\n    ")
        )
    });
    fs::write(repo.join("orca.yaml"), yaml).unwrap();
    for args in [&["add", "."][..], &["commit", "-q", "-m", "change"]] {
        let git = Command::new("git")
            .current_dir(repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .status();
        assert!(git.unwrap().success());
    }
}

/// A window on the automations with one that runs in new worktrees, and no setup.
fn window(root: &Path, script: &str) -> io::Result<(Window, PathBuf, Schedule)> {
    let root = root.canonicalize()?;
    let (repo, bin) = (root.join("app"), root.join("bin"));
    fs::create_dir(&repo)?;
    fs::create_dir(&bin)?;
    let init = Command::new("git")
        .current_dir(&repo)
        .args(["init", "-q", "-b", "main"])
        .status()?;
    assert!(init.success());
    commit(&repo, Some(script));
    let agent = bin.join("codex");
    fs::write(&agent, "#!/bin/sh\nexit 7\n")?;
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o755))?;
    let store = ruca_workspace::Store::new(root.join("profile"));
    store.add(&repo)?;
    let mut app = Desktop::new(store)?;
    app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    app.page = Page::Automations;
    let job = app.sessions.chats()?.save_local_schedule(
        Save::Create { enabled: false },
        Target::NewRun {
            project: &repo,
            provider: Provider::Codex,
            base: None,
        },
        "Nightly",
        "Audit",
        Timing::Interval(3600),
    )?;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280., 1000.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    settled(&mut h);
    Ok((h, repo, job))
}

#[track_caller]
fn wait(h: &mut Window, text: &str) {
    let until = Instant::now() + Duration::from_secs(60);
    while h.query_by_label_contains(text).is_none() {
        assert!(Instant::now() < until, "the window never showed {text:?}");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(2);
    }
    h.run_steps(2);
}

/// A Modal's row takes one pointer event in each pass, not a whole click.
fn press(h: &mut Window, label: &str) {
    h.get_by_label(label).scroll_to_me();
    h.run_steps(4);
    let pos = h.get_by_label(label).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(3);
}

/// Opens the editor and waits until it shows `text`.
fn edit(h: &mut Window, job: Uuid, text: &str) {
    let page = &mut h.state_mut().automations;
    page.selected = Some(job);
    page.read_at = None;
    settled(h);
    h.get_by_label("Edit").click();
    h.run_steps(4);
    wait(h, text);
}

fn allowed(h: &Window) -> Option<String> {
    let editor = h.state().automations.editor.as_ref().unwrap();
    editor.setup.allowed.clone()
}

#[test]
fn only_a_script_that_was_read_and_allowed_in_the_editor_is_kept() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, repo, job) = window(root.path(), "npm ci")?;
    let chats = h.state().sessions.chats()?;
    let kept = || chats.schedule_by_id(job.id).unwrap().options.setup;
    let script = |script: &str| {
        Some(Setup {
            project: repo.clone(),
            script: script.into(),
        })
    };
    // Trusted for the worktrees that are made by hand.
    let key = repo.to_str().unwrap().to_owned();
    let trusted = &mut h.state_mut().settings.setup_scripts;
    trusted.insert(key, "npm ci".into());
    edit(&mut h, job.id, "orca.yaml · 1 line");
    h.get_by_label("npm ci");
    let more = "Scroll to read the rest.";
    assert!(h.query_by_label(more).is_none());
    assert_eq!(allowed(&h), None);
    press(&mut h, "Save Changes");
    assert!(h.state().automations.editor.is_none());
    assert_eq!(kept(), None);

    edit(&mut h, job.id, "orca.yaml · 1 line");
    press(&mut h, LABEL);
    press(&mut h, "Save Changes");
    assert_eq!(kept(), script("npm ci"));
    wait(&mut h, "Runs before the agent");

    // An edit of something else neither allows a new text nor forgets the old one.
    commit(&repo, Some("npm ci\nmake all"));
    let changed = "This is not the script you allowed, so runs are skipped.";
    edit(&mut h, job.id, "orca.yaml · 2 lines");
    h.get_by_label_contains(changed);
    press(&mut h, "Save Changes");
    assert_eq!(kept(), script("npm ci"));
    edit(&mut h, job.id, "orca.yaml · 2 lines");
    press(&mut h, "Allow this script");
    assert!(h.query_by_label_contains(changed).is_none());
    press(&mut h, "Save Changes");
    assert_eq!(kept(), script("npm ci\nmake all"));

    // It can be turned off also where no script is left to read.
    commit(&repo, None);
    edit(&mut h, job.id, "A worktree from here gets no setup script");
    h.get_by_label_contains("so runs are skipped");
    press(&mut h, LABEL);
    assert_eq!(allowed(&h), None);
    press(&mut h, "Save Changes");
    assert_eq!(kept(), None);

    // A long line is broken and a hidden character has its code, so that all of it can be read.
    let long = format!("npm ci {}--last\u{202E}", "--option ".repeat(60));
    commit(&repo, Some(&long));
    edit(&mut h, job.id, "orca.yaml · 1 line");
    let readable = long.replace('\u{202E}', "⟨U+202E⟩");
    let shown = h.get_by_label(&readable).rect();
    assert!(shown.height() > 60. && shown.width() < 500., "{shown}");
    h.get_by_label(more);
    press(&mut h, LABEL);
    assert_eq!(allowed(&h), Some(long));
    // Without worktrees there is nothing to set up.
    press(&mut h, "Worktree");
    assert_eq!(allowed(&h), None);
    assert!(h.query_by_label(LABEL).is_none());
    Ok(())
}

#[test]
fn a_run_shows_what_its_setup_printed_and_can_be_stopped() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, repo, job) = window(root.path(), "npm ci")?;
    let chats = h.state().sessions.chats()?;
    chats.set_schedule_options(
        job.id,
        &Options {
            setup: Some(Setup {
                project: repo.clone(),
                script: "npm ci".into(),
            }),
            ..Default::default()
        },
    )?;
    let db = Connection::open(root.path().join("profile/sessions/chats.sqlite3")).unwrap();
    let now = crate::sidebar::now_ms();
    let run = |slot: u64, state: &str, error: Option<&str>| -> io::Result<Uuid> {
        let chat = chats.create(&repo, Provider::Codex)?;
        let (id, schedule) = (chat.to_string(), job.id.to_string());
        let project = serde_json::to_vec(repo.as_os_str())?;
        let at = now - 60_000 + slot;
        for (sql, values) in [
            (
                "INSERT INTO bot_work(chat,bot,title,created,error) VALUES(?,?,'Nightly',?,?)",
                params![id, job.bot.to_string(), at, error],
            ),
            (
                "INSERT INTO scheduled_work(schedule,slot,chat) VALUES(?,?,?)",
                params![schedule, at, id],
            ),
            (
                "INSERT INTO schedule_run_options(chat,schedule) VALUES(?,?)",
                params![id, schedule],
            ),
            (
                "INSERT INTO schedule_run_setups(chat,schedule,project,script,state,since,stderr)
                 VALUES(?,?,?,'npm ci',?,?,'no such package')",
                params![id, schedule, project, state, now],
            ),
        ] {
            db.execute(sql, values).unwrap();
        }
        Ok(chat)
    };
    let failed = run(1, "failed", Some("Setup exited with code 1."))?;
    let running = run(2, "running", None)?;
    h.state_mut().automations.read_at = None;
    settled(&mut h);
    h.get_by_label("Runs").click();
    h.run_steps(4);
    let open = |h: &mut Window, run: Uuid| {
        h.get_by_label(&format!("View run · Nightly · {run}"))
            .click();
        h.run_steps(4);
    };
    open(&mut h, failed);
    wait(&mut h, "Setup output");
    h.get_by_label("no such package");
    h.get_by_label("Setup exited with code 1.");
    assert!(h.query_by_label("Stop this run").is_none());
    h.get_by_label("Back to runs").click();
    h.run_steps(4);

    open(&mut h, running);
    wait(&mut h, "The setup script runs in this worktree.");
    h.get_by_label("Stop this run").click();
    h.run_steps(4);
    wait(&mut h, "You stopped this run before its agent started.");
    assert!(h.query_by_label("Stop this run").is_none());
    assert!(!chats.sets_up_in(&repo)?);
    Ok(())
}
