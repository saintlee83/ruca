//! `ruca automation`. The running window is played by the tests: they hold the lock and answer.
#![cfg(unix)]
use ruca_sessions::{
    Uuid,
    chat::{
        Chats, Provider,
        bots::Role,
        schedule::{
            Options, Precheck, Proposed, Schedule,
            local::{BotTarget, Save, Target, Timing},
        },
    },
    desktop::{self, Command, Done},
};
use serde_json::Value;
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{self, Output, Stdio},
    time::Duration,
};

struct Fixture {
    root: tempfile::TempDir,
    work: PathBuf,
    chats: Chats,
}

fn git(repo: &Path, args: &[&str]) {
    let out = process::Command::new("git")
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["-c", "user.name=Test", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// A Git project with a setup script, and agents that only need to exist: none is started.
fn fixture() -> io::Result<Fixture> {
    let root = tempfile::tempdir()?;
    let base = root.path().canonicalize()?;
    let work = base.join("work");
    for folder in [&work, &base.join("bin")] {
        fs::create_dir(folder)?;
    }
    for name in ["claude", "codex"] {
        let agent = base.join("bin").join(name);
        fs::write(&agent, "#!/bin/sh\nexit 9\n")?;
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o755))?;
    }
    git(&work, &["init", "-q", "-b", "main"]);
    fs::write(work.join("orca.yaml"), "scripts:\n  setup: npm ci\n")?;
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "first"]);
    ruca_workspace::Store::new(base.join("profile")).add(&work)?;
    let chats = ruca_sessions::Store::at(&base.join("profile"))?.chats()?;
    Ok(Fixture { root, work, chats })
}

impl Fixture {
    fn command(&self, args: &[&str]) -> process::Command {
        let root = self.root.path();
        let mut command = process::Command::new(env!("CARGO_BIN_EXE_ruca"));
        command
            .env("RUCA_HOME", root.join("profile"))
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("PATH", format!("{}/bin:/usr/bin:/bin", root.display()))
            .env_remove("RUCA_CHAT_ID")
            .env_remove("RUCA_TURN")
            .current_dir(&self.work)
            .args(["automation", "--json"])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn done(&self, field: &str, args: &[&str]) -> Value {
        let out = self.command(args).output().unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        let mut value: Value = serde_json::from_slice(&out.stdout).unwrap();
        value["result"][field].take()
    }

    fn refused(&self, args: &[&str]) -> String {
        why(&self.command(args).output().unwrap())
    }

    fn create(&self, more: &[&str]) -> (Schedule, String) {
        let base = [
            "create",
            "--name",
            "Morning build",
            "--prompt",
            "Is the build green?",
            "--trigger",
            "daily",
            "--provider",
            "claude",
        ];
        let made = self.done("automation", &[&base[..], more].concat());
        assert_eq!(made["enabled"], false);
        assert_eq!(made["state"], "not switched on");
        let id = made["id"].as_str().unwrap().parse().unwrap();
        let message = made["message"].as_str().unwrap().to_owned();
        (self.job(id), message)
    }

    fn job(&self, id: Uuid) -> Schedule {
        self.chats.schedule_by_id(id).unwrap()
    }

    fn switch_on(&self, id: Uuid) -> Schedule {
        let job = self.job(id);
        let bot = BotTarget::capture(&self.chats.bot(job.bot).unwrap()).unwrap();
        self.chats.switch_on_proposed(&job, &bot).unwrap();
        self.job(id)
    }
}

fn why(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["ok"], false);
    error["error"]["message"].as_str().unwrap().to_owned()
}

#[test]
fn a_new_automation_is_off_and_says_who_switches_it_on() -> io::Result<()> {
    let f = fixture()?;
    let (job, message) = f.create(&["--time", "08:30", "--precheck", "test -e go"]);
    assert_eq!(job.proposed, Some(Proposed::Created));
    assert!(message.contains("switched off") && message.contains("Switch on"));
    assert_eq!(job.schedule.as_deref(), Some("30 8 * * *"));
    assert_eq!(job.timezone, None);
    let bot = f.chats.bot(job.bot)?;
    assert_eq!((bot.cwd, bot.provider), (f.work.clone(), Provider::Claude));
    let id = job.id.to_string();
    let listed = f.done("automations", &["list"]);
    assert_eq!(listed[0]["id"], *id);
    assert_eq!(listed[0]["proposed"], "created");
    let shown = f.done("automation", &["show", &id]);
    assert_eq!(shown["precheck"]["command"], "test -e go");
    assert_eq!(shown["workspace"], *f.work.to_string_lossy());
    assert_eq!(f.done("runs", &["runs", &id]), serde_json::json!([]));

    // There is no way to ask for one that is on, and none to switch it on.
    for args in [
        &["create", "--enabled"][..],
        &["edit", &id, "--enabled"],
        &["enable", &id],
    ] {
        assert_eq!(f.command(args).output()?.status.code(), Some(2), "{args:?}");
    }
    for args in [
        &[
            "create",
            "--name",
            "A",
            "--prompt",
            "B",
            "--trigger",
            "daily",
        ][..],
        &[
            "create",
            "--name",
            "A",
            "--prompt",
            "B",
            "--provider",
            "claude",
        ],
        &[
            "create",
            "--name",
            "A",
            "--trigger",
            "daily",
            "--provider",
            "claude",
        ],
        &[
            "create",
            "--prompt",
            "A",
            "--trigger",
            "daily",
            "--provider",
            "claude",
        ],
        // It is not installed here.
        &[
            "create",
            "--name",
            "A",
            "--prompt",
            "B",
            "--trigger",
            "daily",
            "--provider",
            "gemini",
        ],
        &["edit", &id],
        &["edit", &id, "--setup", "run"],
        &["show", &Uuid::nil().to_string()],
    ] {
        f.refused(args);
    }
    assert_eq!(f.chats.schedules(None)?.len(), 1);
    f.done("removed", &["remove", &id]);
    assert!(f.chats.schedules(None)?.is_empty());
    Ok(())
}

#[test]
fn an_edit_keeps_the_rest_and_switches_off() -> io::Result<()> {
    let f = fixture()?;
    let work = f.work.to_string_lossy().into_owned();
    let (made, _) = f.create(&[
        "--repo",
        &work,
        "--setup",
        "run",
        "--timezone",
        "Asia/Seoul",
    ]);
    assert!(made.new_run.is_some());
    assert_eq!(made.options.setup.as_ref().unwrap().script, "npm ci");
    let id = made.id.to_string();
    f.switch_on(made.id);
    // The script that was read stays the one that runs.
    fs::write(f.work.join("orca.yaml"), "scripts:\n  setup: rm -rf x\n")?;
    git(&f.work, &["commit", "-qam", "second"]);

    let same = f.done("automation", &["edit", &id, "--name", "Morning build"]);
    assert_eq!(same["enabled"], true);
    let edited = f.done("automation", &["edit", &id, "--prompt", "Fix it"]);
    let message = edited["message"].as_str().unwrap();
    assert!(message.contains("switched off now") && message.contains("Switch on"));
    let job = f.job(made.id);
    assert!(!job.enabled);
    assert_eq!(job.proposed, Some(Proposed::Changed));
    let expected = Schedule {
        prompt: "Fix it".into(),
        ..made.clone()
    };
    assert!(job.same_definition(&expected), "{job:?}");

    // Another place, and with it no script of this project.
    f.done(
        "automation",
        &["edit", &id, "--worktree", "active", "--provider", "codex"],
    );
    let job = f.job(made.id);
    assert_eq!((&job.new_run, &job.options.setup), (&None, &None));
    assert_eq!(f.chats.bot(job.bot)?.provider, Provider::Codex);
    f.done("automation", &["edit", &id, "--every-seconds", "7200"]);
    let job = f.job(made.id);
    assert_eq!((job.every_seconds, job.schedule), (Some(7200), None));

    // Pausing is not a change of what runs.
    f.switch_on(made.id);
    f.done("automation", &["edit", &id, "--disabled"]);
    let job = f.job(made.id);
    assert!(!job.enabled && job.proposed.is_none());
    assert!(f.refused(&["run", &id]).contains("paused"));
    assert!(f.refused(&["remove", &id]).contains("in Ruca"));
    f.job(made.id);
    Ok(())
}

#[test]
fn a_run_needs_an_automation_that_is_on_and_a_caller_that_may_do_as_much() -> io::Result<()> {
    let f = fixture()?;
    let (made, _) = f.create(&[]);
    let id = made.id.to_string();
    let requests = {
        let (requests, lock) = desktop::prepare(&f.root.path().join("profile"))?;
        lock.lock()?;
        // Held until the test ends.
        std::mem::forget(lock);
        requests
    };
    assert!(f.refused(&["run", &id]).contains("Switch on"));
    f.switch_on(made.id);
    for (key, value) in [
        ("RUCA_CHAT_ID", Uuid::new_v4().to_string()),
        ("RUCA_TURN", "made up".to_owned()),
    ] {
        let out = f.command(&["run", &id]).env(key, value).output()?;
        assert!(why(&out).contains("wider than those of your chat"));
    }
    assert!(!desktop::waiting(&requests));

    let mut child = f.command(&["run", &id]).spawn()?;
    let mut heard = None;
    while child.try_wait()?.is_none() {
        if let Some((request, command)) = desktop::accept(&requests) {
            assert!(heard.replace(command?).is_none(), "asked twice");
            desktop::answer(&requests, request, &Ok(Done::default()))?;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(child.wait()?.success());
    assert_eq!(heard, Some(Command::RunAutomation { id: made.id }));
    Ok(())
}

#[test]
fn a_bot_s_automation_is_only_paused_here_and_text_cannot_act_on_the_terminal() -> io::Result<()> {
    let f = fixture()?;
    let role = Role {
        name: "Scout".into(),
        purpose: "Watch".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = f.chats.register_bot(&f.work, Provider::Claude, role)?;
    let bot = BotTarget::capture(&f.chats.bot(bot)?)?;
    let job = f.chats.save_schedule(
        Save::Create { enabled: true },
        Target::Bot(&bot),
        "Watch",
        "Look\u{1b}]0;title\u{7}\nagain",
        Timing::Interval(3600),
        Some(Options {
            precheck: Some(Precheck {
                command: "true\u{1b}[2J".into(),
                timeout_seconds: 60,
            }),
            ..Default::default()
        }),
    )?;
    let id = job.id.to_string();
    let why = f.refused(&["edit", &id, "--prompt", "Other"]);
    assert!(why.contains("belongs to the bot “Scout”"), "{why}");
    assert!(f.job(job.id).enabled);
    assert_eq!(f.done("automation", &["show", &id])["botName"], "Scout");
    let out = process::Command::new(env!("CARGO_BIN_EXE_ruca"))
        .env("RUCA_HOME", f.root.path().join("profile"))
        .args(["automation", "show", &id])
        .output()?;
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("Look\nagain") && !text.contains('\u{1b}'),
        "{text:?}"
    );
    f.done("automation", &["edit", &id, "--disabled"]);
    let paused = f.job(job.id);
    assert!(!paused.enabled && paused.proposed.is_none());
    Ok(())
}
