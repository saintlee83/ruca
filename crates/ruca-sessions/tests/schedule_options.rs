//! The real scheduler and precheck worker with a fake agent.
#![cfg(unix)]
use ruca_sessions::{
    Uuid,
    chat::{
        Chats, Provider,
        schedule::{
            Options, Precheck, Run, Schedule,
            local::{Save, Target, Timing},
        },
    },
};
use std::{
    ffi::OsString,
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    path: OsString,
    chats: Chats,
    db: rusqlite::Connection,
}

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

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn alive(pid: &str) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}

fn fixture() -> io::Result<Fixture> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let project = root.join("app");
    fs::create_dir(&project)?;
    git(&project, &["init", "-q", "-b", "main"]);
    git(
        &project,
        &["commit", "-q", "--allow-empty", "-m", "initial"],
    );
    let profile = root.join("profile");
    ruca_workspace::Store::new(profile.clone()).add(&project)?;
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    let agent = bin.join("claude");
    fs::write(
        &agent,
        r#"#!/bin/sh
cat >/dev/null
for arg in "$@"; do printf '%s\n' "$arg"; done > "$TEST_ROOT/agent"
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":"done"}\n'
"#,
    )?;
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700))?;
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    Ok(Fixture {
        _temp: temp,
        root,
        project,
        path,
        chats,
        db,
    })
}

impl Fixture {
    fn new_run(&self, command: &str, timeout_seconds: u32) -> io::Result<Schedule> {
        self.chats.save_schedule(
            Save::Create { enabled: true },
            Target::NewRun {
                project: &self.project,
                provider: Provider::Claude,
                base: None,
            },
            "Audit",
            "Audit",
            Timing::Interval(3600),
            Some(Options {
                precheck: Some(Precheck {
                    command: command.into(),
                    timeout_seconds,
                }),
                extra_args: Some("--model opus --add-dir 'my docs'".into()),
                ..Default::default()
            }),
        )
    }

    fn ruca(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        command
            .env("RUCA_HOME", self.root.join("profile"))
            .env("PATH", &self.path)
            .env("TEST_ROOT", &self.root);
        command
    }

    fn due(&self, job: &Schedule) -> Command {
        // Interval slots are an hour apart. Move an earlier run aside for this one.
        self.db
            .execute("UPDATE scheduled_work SET slot=slot-7200000", [])
            .unwrap();
        self.db
            .execute(
                "UPDATE bot_schedules SET next_ms=1000 WHERE id=?",
                [job.id.to_string()],
            )
            .unwrap();
        let mut command = self.ruca();
        command.args(["scheduler", "--once"]);
        command
    }

    fn dispatch(&self, job: &Schedule) -> Output {
        self.due(job).output().unwrap()
    }

    fn latest(&self, id: Uuid) -> Run {
        self.chats.schedule_history(id, 1).unwrap().remove(0)
    }

    fn worktrees(&self) -> usize {
        let store = ruca_workspace::Store::new(self.root.join("profile"));
        let project = store.get(&self.project).unwrap();
        store.workspaces(&project, false).unwrap().len()
    }
}

#[test]
fn a_precheck_decides_whether_the_agent_starts_and_runs_once_for_a_slot() -> io::Result<()> {
    let f = fixture()?;
    let job = f.new_run(
        r#"pwd >> "$TEST_ROOT/checks"; echo seen; echo problem >&2; test -e "$TEST_ROOT/go""#,
        60,
    )?;
    let checks = || fs::read_to_string(f.root.join("checks")).unwrap();
    assert!(f.dispatch(&job).status.success());
    let run = f.latest(job.id);
    assert_eq!(run.state, "skipped_precheck");
    assert_eq!(run.error.as_deref(), Some("Precheck exited with code 1."));
    assert_eq!(
        f.chats.precheck_output(run.chat)?.as_deref(),
        Some("problem\n\nseen")
    );
    // Checked in the project: a skipped run leaves neither a worktree nor a conversation.
    assert_eq!(Path::new(checks().trim()), f.project);
    assert_eq!(f.worktrees(), 1);
    assert!(f.chats.list()?.is_empty());
    assert!(!f.root.join("agent").exists());

    // A worker started again for the same run does nothing.
    let again = f
        .ruca()
        .args(["--ruca-precheck-worker", &run.chat.to_string()])
        .output()?;
    assert!(!again.status.success());
    assert_eq!(checks().lines().count(), 1);

    fs::write(f.root.join("go"), "")?;
    let out = f.dispatch(&job);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    wait("the run did not finish", || {
        f.latest(job.id).state == "completed"
    });
    assert_eq!(checks().lines().count(), 2);
    assert_eq!(f.worktrees(), 2);
    let argv = fs::read_to_string(f.root.join("agent"))?;
    let argv: Vec<_> = argv.lines().collect();
    for pair in [["--model", "opus"], ["--add-dir", "my docs"]] {
        assert!(argv.windows(2).any(|w| w == pair), "{argv:?}");
    }
    assert!(argv.contains(&"--output-format"), "{argv:?}");
    Ok(())
}

#[test]
fn a_timeout_and_a_pause_stop_the_precheck_with_everything_it_started() -> io::Result<()> {
    let f = fixture()?;
    let started = f.root.join("pid");
    let pid = || {
        fs::read_to_string(&started)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let command = r#"sleep 300 & echo $! > "$TEST_ROOT/pid"; wait"#;
    let job = f.new_run(command, 1)?;
    assert!(f.dispatch(&job).status.success());
    let run = f.latest(job.id);
    assert_eq!(run.state, "skipped_precheck");
    assert_eq!(run.error.as_deref(), Some("Precheck timed out after 1s."));
    wait("the timed out precheck still runs", || !alive(&pid()));
    f.chats.set_schedule_enabled(job.id, false)?;

    fs::remove_file(&started)?;
    let job = f.new_run(command, 600)?;
    let mut scheduler = f.due(&job).spawn()?;
    wait("the precheck did not start", || !pid().is_empty());
    assert!(alive(&pid()));
    assert_eq!(f.latest(job.id).state, "queued");
    f.chats.set_schedule_enabled(job.id, false)?;
    wait("the canceled precheck still runs", || !alive(&pid()));
    assert!(scheduler.wait()?.success());
    let run = f.latest(job.id);
    assert_eq!(run.state, "canceled");
    assert_eq!(
        run.error.as_deref(),
        Some("The automation changed before this run could launch.")
    );
    assert_eq!(f.worktrees(), 1);
    assert!(!f.root.join("agent").exists());
    Ok(())
}

#[test]
fn the_command_line_changes_one_option_and_keeps_the_others() -> io::Result<()> {
    let f = fixture()?;
    let job = f.new_run("true", 30)?;
    let id = job.id.to_string();
    let set = |args: &[&str]| {
        let out = f
            .ruca()
            .args(["bot", "schedule-options", &id])
            .args(args)
            .output()
            .unwrap();
        out.status.success()
    };
    let options = || f.chats.schedule_by_id(job.id).unwrap().options;
    assert!(set(&["--missed-run-grace-minutes", "30"]));
    let mut expected = job.options.clone();
    expected.grace_minutes = Some(30);
    assert_eq!(options(), expected);
    assert!(!set(&["--extra-agent-args", "--permission-mode plan"]));
    assert!(!set(&["--precheck-timeout", "601"]));
    assert_eq!(options(), expected);
    assert!(set(&["--precheck", "", "--extra-agent-args="]));
    assert!(!set(&["--precheck-timeout", "10"]));
    expected.precheck = None;
    expected.extra_args = None;
    assert_eq!(options(), expected);
    assert!(f.chats.schedule_by_id(job.id)?.enabled);
    Ok(())
}

#[test]
fn a_reused_session_gets_the_next_run_and_the_new_run_waits_for_the_user() -> io::Result<()> {
    let f = fixture()?;
    let job = f.chats.save_schedule(
        Save::Create { enabled: true },
        Target::Workspace {
            cwd: &f.project,
            provider: Provider::Claude,
        },
        "Audit",
        "Audit",
        Timing::Interval(3600),
        Some(Options {
            reuse_session: true,
            ..Default::default()
        }),
    )?;
    let run = || {
        let out = f.dispatch(&job);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        wait("the run did not finish", || {
            f.latest(job.id).state == "completed"
        });
        let argv = fs::read_to_string(f.root.join("agent")).unwrap();
        (f.latest(job.id), argv.contains("--resume"))
    };
    let (first, resumed) = run();
    assert!(!resumed);
    let (second, resumed) = run();
    assert!(resumed);
    assert_eq!(second.chat, first.chat);
    assert_ne!(second.id, first.id);
    let turns = f.chats.history(first.chat, None, 10)?;
    assert_eq!(turns.len(), 2);
    assert_eq!(second.turn, Some(turns[1].number));
    assert_eq!(f.chats.list()?.len(), 1);

    f.db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created)
         VALUES(?,?,'Mine','queued',unixepoch()*1000)",
        [first.chat.to_string(), Uuid::new_v4().to_string()],
    )
    .unwrap();
    assert_eq!(f.dispatch(&job).stdout, b"[]\n");
    let paused = f.chats.schedule_by_id(job.id)?;
    assert_eq!(paused.next_ms, 1000);
    f.db.execute("UPDATE turns SET state='completed'", [])
        .unwrap();
    let (third, resumed) = run();
    assert!(resumed);
    assert_eq!(third.chat, first.chat);
    assert_eq!(f.chats.history(first.chat, None, 10)?.len(), 4);
    Ok(())
}
