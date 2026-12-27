//! The real scheduler and its workers with a fake agent: the project's setup script comes first.
#![cfg(unix)]
use ruca_sessions::chat::{
    Chats, Provider,
    schedule::{
        Options, Precheck, Run, Schedule, Setup,
        local::{Save, Target, Timing},
    },
};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const AGENT: &str = r#"#!/bin/sh
[ -t 0 ] || read -r prompt
ls > "$TEST_ROOT/agent"
echo started >> "$TEST_ROOT/starts"
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":"done"}\n'
"#;

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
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

#[track_caller]
fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn alive(pid: &str) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", pid.trim()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}

fn fixture() -> io::Result<Fixture> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (project, bin) = (root.join("app"), root.join("bin"));
    for folder in [&project, &bin] {
        fs::create_dir(folder)?;
    }
    git(&project, &["init", "-q", "-b", "main"]);
    let profile = root.join("profile");
    ruca_workspace::Store::new(profile.clone()).add(&project)?;
    for name in ["claude", "codex"] {
        fs::write(bin.join(name), AGENT)?;
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700))?;
    }
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    db.busy_timeout(Duration::from_secs(10)).unwrap();
    Ok(Fixture {
        _temp: temp,
        root,
        project,
        chats,
        db,
    })
}

impl Fixture {
    fn commit(&self, script: &str) {
        let yaml = format!("scripts:\n  setup: '{script}'\n");
        fs::write(self.project.join("orca.yaml"), yaml).unwrap();
        git(&self.project, &["add", "."]);
        git(&self.project, &["commit", "-q", "-m", "change"]);
    }

    fn save(&self, script: &str, provider: Provider, options: Options) -> io::Result<Schedule> {
        self.chats.save_schedule(
            Save::Create { enabled: true },
            Target::NewRun {
                project: &self.project,
                provider,
                base: None,
            },
            "Audit",
            "Audit",
            Timing::Interval(3600),
            Some(Options {
                setup: Some(Setup {
                    project: self.project.clone(),
                    script: script.into(),
                }),
                ..options
            }),
        )
    }

    /// The scheduler, with the automation due.
    fn scheduler(&self, job: &Schedule, args: &[&str]) -> Command {
        self.db
            .execute("UPDATE scheduled_work SET slot=slot-7200000", [])
            .unwrap();
        self.db
            .execute(
                "UPDATE bot_schedules SET next_ms=1000 WHERE id=?",
                [job.id.to_string()],
            )
            .unwrap();
        let bin = std::iter::once(self.root.join("bin"));
        let path = std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect::<Vec<_>>();
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        command
            .arg("scheduler")
            .args(args)
            .env("RUCA_HOME", self.root.join("profile"))
            .env("PATH", std::env::join_paths(bin.chain(path)).unwrap())
            .env("TEST_ROOT", &self.root)
            // As in a scheduler that an agent started.
            .env("RUCA_TURN", "secret")
            .env("RUCA_CHAT_ID", "secret")
            .env("RUCA_TERMINAL_HANDLE", "secret");
        command
    }

    fn latest(&self, job: &Schedule) -> Run {
        self.chats.schedule_history(job.id, 1).unwrap().remove(0)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.root.join(name)).unwrap_or_default()
    }

    fn worktrees(&self) -> usize {
        let store = ruca_workspace::Store::new(self.root.join("profile"));
        let project = store.get(&self.project).unwrap();
        store.workspaces(&project, false).unwrap().len()
    }
}

#[test]
fn the_agent_starts_in_the_worktree_its_script_set_up() -> io::Result<()> {
    let f = fixture()?;
    let script = r#"pwd >> "$TEST_ROOT/setups"; env > "$TEST_ROOT/env"; sleep 300 & echo $! > "$TEST_ROOT/left"; sleep 2; echo set up; cp "$ORCA_ROOT_PATH/.env" prepared"#;
    f.commit(script);
    // Not in Git, so the script copies it from the project, as Orca's own scripts do.
    fs::write(f.project.join(".env"), "KEY=1\n")?;
    let precheck = Some(Precheck {
        command: "test -e orca.yaml".into(),
        timeout_seconds: 60,
    });
    let options = Options {
        precheck,
        ..Default::default()
    };
    let job = f.save(script, Provider::Claude, options)?;
    let out = f.scheduler(&job, &["--once"]).output()?;
    assert!(out.status.success(), "{out:?}");
    wait("the run did not finish", || {
        !matches!(&*f.latest(&job).state, "queued" | "running")
    });
    let run = f.latest(&job);
    assert_eq!((&*run.state, run.error.as_deref()), ("completed", None));
    // Once, in the run's own worktree, and before the agent.
    assert_eq!(Path::new(f.read("setups").trim_end()), run.workspace);
    assert!(run.workspace != f.project && f.worktrees() == 2);
    assert_eq!(f.read("agent"), "orca.yaml\nprepared\n");
    assert_eq!(f.read("starts"), "started\n");
    let setup = f.chats.run_setup_of(run.id)?.unwrap();
    assert_eq!(setup.output.as_deref(), Some("set up"));
    assert!(!setup.active);
    let env = f.read("env");
    assert!(env.contains("\nPATH=") || env.starts_with("PATH="), "{env}");
    assert!(!env.contains("secret"), "{env}");
    let own = format!("\nORCA_WORKTREE_PATH={}\n", run.workspace.display());
    assert!(env.contains(&own), "{env}");
    wait("the script left a process behind", || {
        !alive(&f.read("left"))
    });

    // Another script came with a commit. Neither it nor the agent runs.
    f.commit("touch \"$TEST_ROOT/other\"");
    assert!(
        !f.scheduler(&job, &["--once"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let run = f.latest(&job);
    assert_eq!(run.state, "skipped_missed");
    assert!(run.error.unwrap().contains("not the one you allowed"));
    assert_eq!(f.worktrees(), 2);
    assert!(!f.root.join("other").exists());

    f.commit("exit 4");
    f.chats.set_schedule_enabled(job.id, false)?;
    let failing = f.save("exit 4", Provider::Claude, Options::default())?;
    let out = f.scheduler(&failing, &["--once"]).output()?;
    assert!(out.status.success(), "{out:?}");
    let run = f.latest(&failing);
    assert_eq!(run.state, "failed");
    assert_eq!(run.error.as_deref(), Some("Setup exited with code 4."));
    assert_eq!(f.read("starts"), "started\n");
    Ok(())
}

#[test]
fn a_run_of_a_bare_repository_is_set_up_from_the_commit_it_starts_from() -> io::Result<()> {
    let mut f = fixture()?;
    let script = r#"printf "%s %s" "$ORCA_ROOT_PATH" "$ORCA_WORKTREE_PATH" > "$TEST_ROOT/given""#;
    f.commit(script);
    git(&f.root, &["clone", "-q", "--bare", "app", "store.git"]);
    f.project = f.root.join("store.git");
    ruca_workspace::Store::new(f.root.join("profile")).add(&f.project)?;
    let job = f.save(script, Provider::Claude, Options::default())?;
    let out = f.scheduler(&job, &["--once"]).output()?;
    assert!(out.status.success(), "{out:?}");
    wait("the run did not finish", || {
        f.latest(&job).state == "completed"
    });
    let made = f.latest(&job).workspace;
    let given = format!("{} {}", f.project.display(), made.display());
    assert_eq!(f.read("given"), given);
    assert_eq!(
        (f.read("agent").as_str(), f.worktrees()),
        ("orca.yaml\n", 1)
    );
    Ok(())
}

#[test]
fn a_run_in_a_terminal_waits_for_the_script_too() -> io::Result<()> {
    let f = fixture()?;
    f.commit("touch prepared");
    let options = Options {
        terminal: true,
        ..Default::default()
    };
    let job = f.save("touch prepared", Provider::Codex, options)?;
    let out = f.scheduler(&job, &["--once"]).output()?;
    assert!(out.status.success(), "{out:?}");
    assert!(f.latest(&job).session.is_some());
    wait("no agent started", || {
        f.read("agent") == "orca.yaml\nprepared\n"
    });
    Ok(())
}

#[test]
fn the_script_ends_with_the_scheduler_that_started_it() -> io::Result<()> {
    let f = fixture()?;
    let script = r#"sleep 300 & echo $! > "$TEST_ROOT/left"; wait"#;
    f.commit(script);
    let job = f.save(script, Provider::Claude, Options::default())?;
    let mut scheduler = f.scheduler(&job, &[]).spawn()?;
    wait("the script did not start", || {
        f.read("left").ends_with('\n')
    });
    assert!(alive(&f.read("left")));
    assert_eq!(f.latest(&job).state, "queued");
    scheduler.kill()?;
    scheduler.wait()?;
    wait("the script goes on without Ruca", || {
        !alive(&f.read("left"))
    });
    wait("the run has no end", || f.latest(&job).state == "failed");
    let why = f.latest(&job).error.unwrap();
    assert!(why.starts_with("Ruca was closed"), "{why}");
    // The next scheduler starts neither the script nor the agent of that run again.
    f.chats.set_schedule_enabled(job.id, false)?;
    fs::remove_file(f.root.join("left"))?;
    let out = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
        .env("RUCA_HOME", f.root.join("profile"))
        .args(["scheduler", "--once"])
        .output()?;
    assert_eq!(out.stdout, b"[]\n");
    assert!(!f.root.join("left").exists() && !f.root.join("starts").exists());
    Ok(())
}
