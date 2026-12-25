//! The real scheduler with a fake agent: one worktree for each run, or a failed run.
#![cfg(unix)]
use ruca_sessions::chat::{
    Provider,
    schedule::{
        Options,
        local::{Save, Target, Timing},
    },
};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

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

#[test]
fn each_run_works_in_its_own_worktree_and_a_failed_creation_starts_nothing() -> io::Result<()> {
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
    let catalog = ruca_workspace::Store::new(profile.clone());
    let registered = catalog.add(&project)?;
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    let agent = bin.join("claude");
    fs::write(
        &agent,
        r#"#!/bin/sh
cat >/dev/null
pwd >> "$RUN_LOG"
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":"done"}\n'
"#,
    )?;
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700))?;
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let log = root.join("log");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let new = |name: &str, base| {
        chats.save_local_schedule(
            Save::Create { enabled: true },
            Target::NewRun {
                project: &project,
                provider: Provider::Claude,
                base,
            },
            name,
            "Audit",
            Timing::Interval(3600),
        )
    };
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    let dispatch = |id: ruca_sessions::Uuid| {
        db.execute(
            "UPDATE bot_schedules SET next_ms=1000 WHERE id=?",
            [id.to_string()],
        )
        .unwrap();
        Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .env("RUCA_HOME", &profile)
            .env("PATH", &path)
            .env("RUN_LOG", &log)
            .args(["scheduler", "--once"])
            .output()
            .unwrap()
    };
    let finished = |id, count: usize| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let runs = chats.schedule_history(id, 10).unwrap();
            if runs.iter().filter(|r| r.state == "completed").count() == count {
                return runs;
            }
            assert!(Instant::now() < deadline, "the runs did not finish");
            std::thread::sleep(Duration::from_millis(40));
        }
    };

    let job = new("Repo audit", None)?;
    for count in 1..=2 {
        let out = dispatch(job.id);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        finished(job.id, count);
        // Interval slots are an hour apart. Move the first aside for the second.
        db.execute("UPDATE scheduled_work SET slot=slot-7200000", [])
            .unwrap();
    }
    let runs = finished(job.id, 2);
    let worktrees = catalog.workspaces(&registered, false)?;
    assert_eq!(worktrees.len(), 3);
    let started = fs::read_to_string(&log)?;
    assert_eq!(started.lines().count(), 2);
    for run in &runs {
        assert_ne!(run.workspace, project);
        assert!(started.lines().any(|line| Path::new(line) == run.workspace));
        let made = worktrees.iter().find(|w| w.path == run.workspace).unwrap();
        assert!(
            made.branch
                .as_deref()
                .unwrap()
                .starts_with("auto-repo-audit-")
        );
    }
    chats.set_schedule_enabled(job.id, false)?;

    let broken = new("Broken", Some("no-such-branch"))?;
    assert!(!dispatch(broken.id).status.success());
    let runs = chats.schedule_history(broken.id, 10)?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, "failed");
    let error = runs[0].error.as_deref().unwrap();
    assert!(
        error.starts_with("Could not create a worktree for this run."),
        "{error}"
    );
    assert!(chats.history(runs[0].chat, None, 5)?.is_empty());
    // A failed creation is not offered as a send into another folder.
    assert!(chats.work(broken.bot, 1)?[0].run_id.is_none());
    assert_eq!(catalog.workspaces(&registered, false)?.len(), 3);
    assert_eq!(fs::read_to_string(&log)?.lines().count(), 2);
    chats.set_schedule_enabled(broken.id, false)?;

    // The hooks were turned off after it was saved, so its agent cannot start.
    ruca_sessions::agent_report::set_script(&profile, true)?;
    let silent = chats.save_schedule(
        Save::Create { enabled: true },
        Target::NewRun {
            project: &project,
            provider: Provider::Claude,
            base: None,
        },
        "Silent",
        "Audit",
        Timing::Interval(3600),
        Some(Options {
            terminal: true,
            ..Default::default()
        }),
    )?;
    ruca_sessions::agent_report::set_script(&profile, false)?;
    assert!(!dispatch(silent.id).status.success());
    let run = chats.schedule_history(silent.id, 10)?.remove(0);
    assert_eq!(run.state, "failed");
    let error = run.error.unwrap();
    assert!(error.contains("Agent status hooks"), "{error}");
    assert_eq!(catalog.workspaces(&registered, false)?.len(), 3);
    assert_eq!(fs::read_dir(&project)?.count(), 1, "only .git");
    Ok(())
}
