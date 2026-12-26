//! The worker's part runs in the test. `tests/automation_setup.rs` runs the scheduler, its
//! workers and a fake agent.
use super::*;
use crate::chat::schedule::local::{Save, Target, Timing};
use std::{os::unix::process::parent_id, process::Command, time::Instant};

struct Fixture {
    _temp: tempfile::TempDir,
    profile: PathBuf,
    project: PathBuf,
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

fn write(folder: &Path, script: &str) {
    let yaml = format!("scripts:\n  setup: |\n    {script}\n");
    std::fs::write(folder.join("orca.yaml"), yaml).unwrap();
}

fn project(root: &Path, name: &str, script: &str) -> io::Result<PathBuf> {
    let project = root.join(name);
    std::fs::create_dir(&project)?;
    git(&project, &["init", "-q", "-b", "main"]);
    write(&project, script);
    commit(&project);
    ruca_workspace::Store::new(root.join("profile")).add(&project)?;
    Ok(project)
}

fn commit(project: &Path) {
    git(project, &["add", "."]);
    git(project, &["commit", "-q", "-m", "change"]);
}

fn fixture(script: &str) -> io::Result<Fixture> {
    let temp = tempfile::tempdir()?;
    let root = ruca_workspace::canonical_path(temp.path())?;
    Ok(Fixture {
        project: project(&root, "app", script)?,
        profile: root.join("profile"),
        _temp: temp,
    })
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(90);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

impl Fixture {
    fn chats(&self) -> Chats {
        crate::Store::at(&self.profile).unwrap().chats().unwrap()
    }

    fn options(&self, script: &str) -> Options {
        Options {
            setup: Some(Setup {
                project: self.project.clone(),
                script: script.into(),
            }),
            ..Default::default()
        }
    }

    fn target(&self) -> Target<'_> {
        Target::NewRun {
            project: &self.project,
            provider: Provider::Codex,
            base: None,
        }
    }

    fn save(&self, chats: &Chats, options: Options) -> io::Result<Schedule> {
        chats.save_schedule(
            Save::Create { enabled: true },
            self.target(),
            "Audit",
            "Audit",
            Timing::Interval(3600),
            Some(options),
        )
    }

    /// Claims the next slot of an automation, whose earlier runs are over.
    fn claim(&self, chats: &Chats, job: &Schedule) -> (Uuid, new_run::Planned) {
        let next = chats.schedule_by_id(job.id).unwrap().next_ms;
        let claim = chats.claim_due(next).unwrap().unwrap();
        (claim.dispatch.chat.unwrap(), claim.worktree.unwrap())
    }

    /// A run whose worktree is made and whose worker, one that does nothing, was started.
    fn waiting(&self, chats: &Chats, job: &Schedule) -> io::Result<Uuid> {
        let (run, planned) = self.claim(chats, job);
        chats.check_setup(run, &planned)?;
        chats.create_run_worktree(run, &planned)?;
        assert!(chats.start_setup(run, Path::new("/bin/sh"))?);
        Ok(run)
    }

    fn worktrees(&self) -> usize {
        let store = ruca_workspace::Store::new(self.profile.clone());
        let project = store.get(&self.project).unwrap();
        store.workspaces(&project, false).unwrap().len()
    }

    /// The desktop's settings, with this for the project.
    fn settings(&self, name: &str, value: serde_json::Value) {
        let saved = serde_json::json!({"settings": {name: value}});
        std::fs::write(self.profile.join("desktop.json"), saved.to_string()).unwrap();
    }
}

/// The state and the reason of a run.
fn outcome(chats: &Chats, job: &Schedule, run: Uuid) -> (String, Option<String>) {
    let runs = chats.schedule_history(job.id, 50).unwrap();
    let run = runs.into_iter().find(|r| r.id == run).unwrap();
    (run.state, run.error)
}

fn is(state: &str, why: &str) -> (String, Option<String>) {
    (state.into(), Some(why.into()))
}

#[test]
fn only_the_text_that_was_allowed_runs_and_a_change_leaves_no_worktree() -> io::Result<()> {
    let f = fixture("echo one")?;
    let chats = f.chats();
    let job = f.save(&chats, f.options("echo one"))?;
    let skipped = is("skipped_missed", CHANGED);
    let refused = |what: &str| {
        let (run, planned) = f.claim(&chats, &job);
        assert!(chats.check_setup(run, &planned).is_err(), "{what}");
        assert_eq!(outcome(&chats, &job, run), skipped, "{what}");
        assert!(!chats.precheck_pending().unwrap(), "{what}");
    };
    write(&f.project, "echo two");
    // A change nobody committed is not in the run's worktree.
    let run = f.waiting(&chats, &job)?;
    chats.run_setup(run, parent_id())?;
    assert_eq!(
        chats.run_setup_of(run)?.unwrap().output.as_deref(),
        Some("one")
    );
    chats.stop_setup(run)?;
    commit(&f.project);
    refused("another text in the commit");
    std::fs::remove_file(f.project.join("orca.yaml"))?;
    commit(&f.project);
    refused("no script any more");
    write(&f.project, "echo one");
    commit(&f.project);
    let key = f.project.to_str().unwrap();
    f.settings("skip_setup", serde_json::json!([key]));
    refused("Never in the project's settings");
    f.settings("local_setup", serde_json::json!({key: "echo local"}));
    refused("a local script");
    assert_eq!(f.worktrees(), 2);
    assert_eq!(chats.list()?.len(), 0);

    // The local script is allowed like the other one.
    f.settings("local_setup", serde_json::json!({key: "echo one"}));
    let run = f.waiting(&chats, &job)?;
    chats.stop_setup(run)?;
    f.settings("local_setup", serde_json::json!({}));

    // What is in the worktree counts, also when Git's own hooks changed it there.
    let run = f.waiting(&chats, &job)?;
    write(&chats.info(run)?.cwd, "echo two");
    chats.run_setup(run, parent_id())?;
    assert_eq!(outcome(&chats, &job, run), skipped);
    assert_eq!(chats.run_setup_of(run)?.unwrap().output, None);

    std::fs::write(f.project.join("orca.yaml"), "scripts: [")?;
    commit(&f.project);
    let (run, planned) = f.claim(&chats, &job);
    assert!(chats.check_setup(run, &planned).is_err());
    let (state, why) = outcome(&chats, &job, run);
    assert_eq!(state, "failed");
    assert!(why.unwrap().contains("Invalid orca.yaml"));
    Ok(())
}

#[test]
fn the_agent_is_next_once_and_only_after_the_script_ended_well() -> io::Result<()> {
    let f = fixture("echo ready")?;
    let chats = f.chats();
    let job = f.save(&chats, f.options("echo ready"))?;
    let run = f.waiting(&chats, &job)?;
    let next = chats.schedule_by_id(job.id)?.next_ms;
    let held = || {
        assert_eq!(outcome(&chats, &job, run), ("queued".into(), None));
        assert!(chats.precheck_pending().unwrap());
        assert!(chats.run_setup_of(run).unwrap().unwrap().active);
        // The next slot does not start beside it, however late it is.
        let id = job.id.to_string();
        assert!(chats.prior_job_active(&id, next + 24 * 3_600_000).unwrap());
    };
    held();
    assert!(chats.claim_checked()?.is_none());
    chats.run_setup(run, parent_id())?;
    assert!(chats.run_setup(run, parent_id()).is_err(), "it ran once");
    held();
    // Another scheduler takes it, and only one does.
    let other = f.chats();
    let claim = other.claim_checked()?.unwrap();
    assert_eq!(claim.dispatch.chat, Some(run));
    assert!(claim.worktree.is_none() && !claim.precheck);
    assert!(chats.claim_checked()?.is_none());
    assert!(!chats.precheck_pending()?);
    assert!(!chats.start_setup(run, Path::new("/bin/sh"))?);
    assert_eq!(f.worktrees(), 2);
    chats
        .db
        .execute("UPDATE bot_work SET error='over'", [])
        .unwrap();

    write(&f.project, "echo no >&2; exit 3");
    commit(&f.project);
    chats.set_schedule_options(job.id, &f.options("echo no >&2; exit 3"))?;
    let run = f.waiting(&chats, &job)?;
    chats.run_setup(run, parent_id())?;
    let failed = is("failed", "Setup exited with code 3.");
    assert_eq!(outcome(&chats, &job, run), failed);
    let setup = chats.run_setup_of(run)?.unwrap();
    assert!(!setup.active);
    assert_eq!(setup.output.as_deref(), Some("no"));
    assert!(chats.claim_checked()?.is_none() && !chats.precheck_pending()?);
    // A later change of the automation does not write over the reason.
    chats.set_schedule_enabled(job.id, false)?;
    assert_eq!(outcome(&chats, &job, run), failed);
    Ok(())
}

#[test]
fn a_run_set_up_before_ruca_closed_starts_within_its_grace() -> io::Result<()> {
    let f = fixture("echo ready")?;
    let chats = f.chats();
    for (grace_minutes, starts) in [(Some(0), false), (None, true)] {
        let options = Options {
            grace_minutes,
            ..f.options("echo ready")
        };
        let job = f.save(&chats, options)?;
        let run = f.waiting(&chats, &job)?;
        chats.run_setup(run, parent_id())?;
        let change = |sql| chats.db.execute(sql, [run.to_string()]).unwrap();
        change("UPDATE scheduled_work SET slot=1000 WHERE chat=?");
        change("UPDATE schedule_run_setups SET since=1000 WHERE chat=?");
        assert_eq!(chats.claim_checked()?.is_some(), starts);
        assert!(!chats.precheck_pending()?);
        if !starts {
            let missed = is("skipped_missed", options::MISSED);
            assert_eq!(outcome(&chats, &job, run), missed);
        }
        chats.set_schedule_enabled(job.id, false)?;
    }
    // The time the script itself took does not count.
    let options = Options {
        grace_minutes: Some(0),
        ..f.options("echo ready")
    };
    let job = f.save(&chats, options)?;
    let run = f.waiting(&chats, &job)?;
    chats
        .db
        .execute("UPDATE scheduled_work SET slot=1000", [])
        .unwrap();
    chats.run_setup(run, parent_id())?;
    assert_eq!(chats.claim_checked()?.unwrap().dispatch.chat, Some(run));
    Ok(())
}

#[test]
fn a_worker_counts_as_alive_for_as_long_as_it_holds_its_lock() -> io::Result<()> {
    let f = fixture("echo ready")?;
    let chats = f.chats();
    let job = f.save(&chats, f.options("echo ready"))?;
    let run = f.waiting(&chats, &job)?;
    let folder = chats.info(run)?.cwd;
    let path = chats.setup_lock(&run.to_string());
    crate::private::directory(path.parent().unwrap())?;
    let lock = crate::private::try_lock(&path, true)?.unwrap();
    // The computer slept for a long time.
    chats
        .db
        .execute_batch(
            "UPDATE schedule_run_setups SET state='running',since=1; UPDATE bot_work SET created=1;",
        )
        .unwrap();
    let id = job.id.to_string();
    assert_eq!(outcome(&chats, &job, run).0, "queued");
    assert!(chats.precheck_pending()? && chats.prior_job_active(&id, now())?);
    assert!(chats.sets_up_in(&folder)? && !chats.sets_up_in(&f.project)?);
    // No session stands for it, so whatever asks only for sessions must hear of it too.
    let busy = |path: &Path| crate::activity::checkout_busy(&f.profile, path);
    assert!(busy(&folder)? && !busy(&f.project)?);
    drop(lock);
    // Nobody recorded its end. A program that another test starts can hold the lock for a moment
    // more, between its fork and its exec.
    let interrupted = || outcome(&chats, &job, run).0 == "interrupted";
    wait("it still counts as alive", interrupted);
    wait("it was not settled", || !chats.precheck_pending().unwrap());
    assert_eq!(outcome(&chats, &job, run), is("failed", CUT_SHORT));
    assert!(!chats.prior_job_active(&id, now())?);
    assert!(!chats.sets_up_in(&folder)? && !busy(&folder)?);

    // One that starts after it was given up does nothing.
    let run = f.waiting(&chats, &job)?;
    let change = "UPDATE schedule_run_setups SET since=1 WHERE state='waiting'";
    chats.db.execute(change, []).unwrap();
    wait("it was not given up", || !chats.precheck_pending().unwrap());
    assert!(chats.run_setup(run, parent_id()).is_err());
    assert_eq!(chats.run_setup_of(run)?.unwrap().output, None);

    // A stopped one still writes into its folder until its worker is gone.
    let run = f.waiting(&chats, &job)?;
    let folder = chats.info(run)?.cwd;
    let lock = crate::private::try_lock(&chats.setup_lock(&run.to_string()), true)?.unwrap();
    chats.stop_setup(run)?;
    assert!(chats.sets_up_in(&folder)?);
    drop(lock);
    wait("its folder stays in use", || {
        !chats.sets_up_in(&folder).unwrap()
    });
    assert_eq!(outcome(&chats, &job, run), is("canceled", STOPPED));

    // An earlier Ruca does not know the table when it deletes a bot with its runs.
    let run = f.waiting(&chats, &job)?;
    chats.run_setup(run, parent_id())?;
    assert!(chats.precheck_pending()?);
    chats
        .db
        .execute("DELETE FROM bot_work WHERE chat=?", [run.to_string()])
        .unwrap();
    assert!(chats.claim_checked()?.is_none() && !chats.precheck_pending()?);
    Ok(())
}

#[test]
fn a_running_script_stops_with_its_run_its_automation_its_scheduler_and_its_folder()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let left = temp.path().join("pid");
    let script = format!("echo begun; sleep 300 & echo $! > {}; wait", left.display());
    let f = fixture(&script)?;
    let chats = f.chats();
    type End<'a> = &'a dyn Fn(&Chats, &Schedule, Uuid) -> io::Result<()>;
    let stop: End = &|chats, _, run| chats.stop_setup(run);
    let pause: End = &|chats, job, _| chats.set_schedule_enabled(job.id, false);
    let nothing: End = &|_, _, _| Ok(());
    let remove: End = &|chats, _, run| std::fs::remove_dir_all(chats.info(run)?.cwd);
    for (starter, end, expected) in [
        (parent_id(), stop, is("canceled", STOPPED)),
        (parent_id(), pause, is("canceled", options::CHANGED)),
        (parent_id(), remove, is("failed", DELETED)),
        (0, nothing, is("failed", CLOSED)),
    ] {
        let _ = std::fs::remove_file(&left);
        let job = f.save(&chats, f.options(&script))?;
        let run = f.waiting(&chats, &job)?;
        let worker = f.chats();
        let worker = std::thread::spawn(move || worker.run_setup(run, starter));
        // Without a scheduler it may end before it began.
        if starter != 0 {
            let begun = || std::fs::read_to_string(&left).is_ok_and(|pid| pid.ends_with('\n'));
            wait("the script did not begin", begun);
            assert_eq!(outcome(&chats, &job, run), ("queued".into(), None));
        }
        end(&chats, &job, run)?;
        worker.join().unwrap()?;
        assert_eq!(outcome(&chats, &job, run), expected);
        let pid = std::fs::read_to_string(&left).unwrap_or_default();
        if let Ok(pid) = pid.trim().parse::<i32>() {
            // SAFETY: signal 0 only asks whether the process is there.
            let gone = || unsafe { libc::kill(pid, 0) } != 0;
            wait("it left a process behind", gone);
        }
        assert!(chats.claim_checked()?.is_none() && !chats.precheck_pending()?);
        assert!(chats.stop_setup(run).is_err());
        assert_eq!(outcome(&chats, &job, run), expected);
        chats.set_schedule_enabled(job.id, false)?;
    }

    // Deleted before its worker began.
    let job = f.save(&chats, f.options(&script))?;
    let run = f.waiting(&chats, &job)?;
    chats.delete_schedule(job.id)?;
    assert!(chats.run_setup(run, parent_id()).is_err());
    let state = chats.run_outcome(&run.to_string())?;
    assert_eq!(state.as_deref(), Some("canceled"));
    // An edit while Git makes the worktree.
    let job = f.save(&chats, f.options(&script))?;
    let (run, planned) = f.claim(&chats, &job);
    chats.create_run_worktree(run, &planned)?;
    chats.set_schedule_enabled(job.id, false)?;
    assert!(chats.start_setup(run, Path::new("/bin/sh")).is_err());
    let changed = is("canceled", options::CHANGED);
    assert_eq!(outcome(&chats, &job, run), changed);
    Ok(())
}

#[test]
fn a_script_is_allowed_for_one_project_and_only_in_new_runs() -> io::Result<()> {
    let f = fixture("echo one")?;
    let other = project(f.project.parent().unwrap(), "other", "echo one")?;
    let chats = f.chats();
    assert_eq!(Options::default().setup, None);
    for script in [" ", "a\0b", &"x".repeat(MAX_SCRIPT_BYTES + 1)] {
        assert!(f.save(&chats, f.options(script)).is_err());
    }
    let job = f.save(&chats, f.options("echo one"))?;
    // An edit that knows nothing of the setup keeps it, but not for another project or folder.
    let edit = |target| {
        chats.save_local_schedule(
            Save::Edit(&job),
            target,
            "Renamed",
            "Audit",
            Timing::Interval(3600),
        )
    };
    let elsewhere = Target::NewRun {
        project: &other,
        provider: Provider::Codex,
        base: None,
    };
    let why = edit(elsewhere).unwrap_err().to_string();
    assert!(why.contains("another project"), "{why}");
    let workspace = Target::Workspace {
        cwd: &f.project,
        provider: Provider::Codex,
    };
    assert!(edit(workspace).is_err());
    assert_eq!(chats.schedule_by_id(job.id)?, job);
    let saved = edit(f.target())?;
    assert_eq!(saved.options, job.options);

    // An earlier Ruca can move it all the same, and then the script does not run.
    let bot = chats
        .save_local_schedule(
            Save::Create { enabled: false },
            Target::Workspace {
                cwd: &other,
                provider: Provider::Codex,
            },
            "Other",
            "Audit",
            Timing::Interval(3600),
        )?
        .bot;
    chats
        .db
        .execute(
            "UPDATE bot_schedules SET bot=? WHERE id=?",
            [bot.to_string(), job.id.to_string()],
        )
        .unwrap();
    let (run, planned) = f.claim(&chats, &job);
    assert_eq!(planned.project, other);
    assert!(chats.check_setup(run, &planned).is_err());
    let skipped = is("skipped_missed", CHANGED);
    assert_eq!(outcome(&chats, &job, run), skipped);
    Ok(())
}

#[test]
fn an_earlier_ruca_sees_a_disabled_schedule_it_cannot_enable() -> io::Result<()> {
    let f = fixture("echo one")?;
    let chats = f.chats();
    let checked = Options {
        precheck: Some(Precheck {
            command: "true".into(),
            timeout_seconds: 5,
        }),
        ..f.options("echo one")
    };
    for options in [f.options("echo one"), checked] {
        let job = f.save(&chats, options.clone())?;
        let id = job.id.to_string();
        // Its own view of the schedules.
        let earlier = || {
            let sql = "SELECT enabled FROM schedule_settings WHERE id=?";
            let row = chats.db.query_row(sql, [&id], |r| r.get::<_, bool>(0));
            row.unwrap()
        };
        for enabled in [true, false, true] {
            chats.set_schedule_enabled(job.id, enabled)?;
            let now = chats.schedule_by_id(job.id)?;
            assert_eq!((now.enabled, now.options), (enabled, options.clone()));
            assert!(!earlier());
        }
        for table in ["bot_schedules", "schedule_worktrees", "schedule_options"] {
            let column = if table == "bot_schedules" {
                "id"
            } else {
                "schedule"
            };
            let sql = format!("UPDATE {table} SET enabled=1 WHERE {column}=?");
            let refused = chats.db.execute(&sql, [&id]).unwrap_err().to_string();
            assert!(refused.contains("Update Ruca"), "{refused}");
        }
        // It changes the name, and its automation stays as it was.
        let sql = "UPDATE bot_schedules SET name='Other',enabled=0 WHERE id=?";
        chats.db.execute(sql, [&id]).unwrap();
        assert!(chats.schedule_by_id(job.id)?.enabled);
        let plain = chats.set_schedule_options(job.id, &Options::default())?;
        assert!(plain.enabled && plain.options.setup.is_none() && earlier());
        chats.set_schedule_options(job.id, &options)?;
        chats.delete_schedule(job.id)?;
    }
    let left: u32 = chats
        .db
        .query_row("SELECT count(*) FROM schedule_setups", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    Ok(())
}
