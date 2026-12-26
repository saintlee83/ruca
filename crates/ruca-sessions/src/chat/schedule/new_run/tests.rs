//! No worker starts here. `tests/new_run.rs` runs the scheduler with a fake agent.
use super::*;
use crate::chat::schedule::local::{Save, Target, Timing};
use std::process::Command;

struct Fixture {
    _temp: tempfile::TempDir,
    profile: PathBuf,
    project: PathBuf,
    store: ruca_workspace::Store,
}

fn git(repo: &Path, args: &[&str]) -> String {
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
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn fixture() -> io::Result<Fixture> {
    let temp = tempfile::tempdir()?;
    let root = ruca_workspace::canonical_path(temp.path())?;
    let project = root.join("app");
    std::fs::create_dir(&project)?;
    git(&project, &["init", "-q", "-b", "main"]);
    git(
        &project,
        &["commit", "-q", "--allow-empty", "-m", "initial"],
    );
    let profile = root.join("profile");
    let store = ruca_workspace::Store::new(profile.clone());
    store.add(&project)?;
    Ok(Fixture {
        _temp: temp,
        profile,
        project,
        store,
    })
}

impl Fixture {
    fn chats(&self) -> Chats {
        crate::Store::at(&self.profile).unwrap().chats().unwrap()
    }

    fn target<'a>(&'a self, base: Option<&'a str>) -> Target<'a> {
        Target::NewRun {
            project: &self.project,
            provider: Provider::Codex,
            base,
        }
    }

    fn save(&self, chats: &Chats) -> io::Result<Schedule> {
        chats.save_local_schedule(
            Save::Create { enabled: true },
            self.target(None),
            "Weekday repo audit",
            "Audit",
            Timing::Interval(3600),
        )
    }

    fn worktrees(&self) -> Vec<ruca_workspace::Workspace> {
        let project = self.store.get(&self.project).unwrap();
        self.store.workspaces(&project, false).unwrap()
    }
}

#[test]
fn branches_say_which_automation_made_them_and_never_repeat() {
    let slot = 1_767_258_000_000; // 2026-01-01T09:00:00Z
    let name = branch_name("Weekday repo audit!", slot);
    assert!(
        name.starts_with("auto-weekday-repo-audit-20260101T0900-"),
        "{name}"
    );
    assert_ne!(name, branch_name("Weekday repo audit!", slot));
    assert!(branch_name("아침 점검", slot).starts_with("auto-아침-점검-2026"));
    assert!(branch_name("../..", slot).starts_with("auto-run-2026"));
    assert!(branch_name(&"긴".repeat(200), slot).len() < 200);
}

#[test]
fn a_restart_before_or_after_creation_never_claims_or_creates_again() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(&f.chats())?;
    // The process dies after the claim, before Git runs.
    let at = job.next_ms;
    let first = f.chats().claim_due(at)?.unwrap();
    let chat = first.dispatch.chat.unwrap();
    let planned = first.worktree.unwrap();
    assert_eq!(f.chats().info(chat)?.cwd, planned.path);
    assert!(!planned.path.exists());
    assert!(f.chats().claim_due(at)?.is_none());
    assert_eq!(f.worktrees().len(), 1);
    // A slow checkout still counts as starting, so the next slot does not overlap it.
    let run = |chat| {
        let runs = f.chats().schedule_history(job.id, 10).unwrap();
        runs.into_iter().find(|run| run.chat == chat).unwrap()
    };
    let age = |chat: Uuid, by: u64| {
        f.chats()
            .db
            .execute(
                "UPDATE bot_work SET created=?-? WHERE chat=?",
                params![now(), by, chat.to_string()],
            )
            .unwrap()
    };
    age(chat, 60_000);
    assert_eq!(run(chat).state, "queued");
    assert_eq!(f.chats().work(job.bot, 1)?[0].state, "queued");
    assert!(f.chats().prior_job_active(&job.id.to_string(), now())?);
    age(chat, start_wait(true) + 1000);
    assert_eq!(run(chat).state, "interrupted");

    // The process dies after Git made the worktree, before the agent starts.
    let at = f.chats().schedule_by_id(job.id)?.next_ms;
    let chats = f.chats();
    let second = chats.claim_due(at.max(now()))?.unwrap();
    let (chat, planned) = (second.dispatch.chat.unwrap(), second.worktree.unwrap());
    chats.create_run_worktree(chat, &planned)?;
    drop(chats);
    assert!(f.chats().claim_due(at.max(now()))?.is_none());
    assert_eq!(f.worktrees().len(), 2);
    assert_eq!(f.chats().history(chat, None, 5)?.len(), 0);
    let made = f
        .worktrees()
        .into_iter()
        .find(|w| w.path == simplified_path(&run(chat).workspace))
        .unwrap();
    assert_eq!(made.branch.as_deref(), Some(planned.branch.as_str()));
    let project = f.store.get(&f.project)?;
    let details = f
        .store
        .workspace_details(&project, std::slice::from_ref(&made))?;
    assert_eq!(
        details[&made.path].creation.unwrap().source,
        CreationSource::Automation
    );
    Ok(())
}

#[test]
fn a_run_goes_into_the_project_s_own_folder_or_says_that_it_is_away() -> io::Result<()> {
    let f = fixture()?;
    let trees = f.project.parent().unwrap().join("trees");
    f.store.set_worktree_folder(&f.project, Some(&trees))?;
    let chats = f.chats();
    let job = f.save(&chats)?;
    let claim = chats.claim_due(job.next_ms)?.unwrap();
    let (chat, planned) = (claim.dispatch.chat.unwrap(), claim.worktree.unwrap());
    let place = trees.join(f.project.file_name().unwrap());
    assert_eq!(planned.path, place.join(&planned.branch));
    fs::rename(&trees, trees.with_extension("away"))?;
    let refused = chats.create_run_worktree(chat, &planned).unwrap_err();
    assert!(refused.to_string().contains("is not there"), "{refused}");
    assert!(!trees.exists());
    fs::rename(trees.with_extension("away"), &trees)?;
    chats.create_run_worktree(chat, &planned)?;
    let made = place.canonicalize()?.join(&planned.branch);
    assert_eq!(chats.info(chat)?.cwd, made);
    assert!(made.join(".git").exists());
    Ok(())
}

#[test]
fn the_base_is_read_from_the_project_when_the_run_starts() -> io::Result<()> {
    let f = fixture()?;
    git(&f.project, &["branch", "release"]);
    let chats = f.chats();
    let job = chats.save_local_schedule(
        Save::Create { enabled: true },
        f.target(Some("refs/heads/release")),
        "Audit",
        "Audit",
        Timing::Interval(3600),
    )?;
    let claim = chats.claim_due(job.next_ms)?.unwrap();
    git(&f.project, &["switch", "-q", "release"]);
    git(
        &f.project,
        &["commit", "-q", "--allow-empty", "-m", "later"],
    );
    let later = git(&f.project, &["rev-parse", "HEAD"]);
    git(&f.project, &["switch", "-q", "main"]);
    let chat = claim.dispatch.chat.unwrap();
    chats.create_run_worktree(chat, &claim.worktree.unwrap())?;
    assert_eq!(git(&chats.info(chat)?.cwd, &["rev-parse", "HEAD"]), later);
    Ok(())
}

#[test]
fn an_earlier_ruca_sees_a_disabled_schedule_it_cannot_enable() -> io::Result<()> {
    let f = fixture()?;
    let chats = f.chats();
    let job = f.save(&chats)?;
    assert!(job.enabled);
    let id = job.id.to_string();
    let old = |sql: &str| chats.db.execute(sql, [&id]);
    let legacy = || {
        chats
            .db
            .query_row("SELECT enabled FROM bot_schedules WHERE id=?", [&id], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap()
    };
    assert!(!legacy());
    let refused = old("UPDATE bot_schedules SET next_ms=1,enabled=1 WHERE id=?").unwrap_err();
    assert!(refused.to_string().contains("Update Ruca"), "{refused}");
    // Pausing and resuming here leaves the earlier version's row alone.
    chats.set_schedule_enabled(job.id, false)?;
    assert!(!chats.schedule_by_id(job.id)?.enabled);
    assert!(chats.claim_due(u64::MAX / 4)?.is_none());
    chats.set_schedule_enabled(job.id, true)?;
    assert!(chats.schedule_by_id(job.id)?.enabled && !legacy());

    // Back to an existing workspace, it is an ordinary schedule again.
    let current = chats.schedule_by_id(job.id)?;
    let edit = |target| {
        chats.save_local_schedule(
            Save::Edit(&current),
            target,
            &job.name,
            &job.prompt,
            Timing::Interval(3600),
        )
    };
    let plain = edit(Target::Workspace {
        cwd: &f.project,
        provider: Provider::Codex,
    })?;
    assert!(plain.enabled && plain.new_run.is_none() && legacy());
    assert_eq!(plain.next_ms, current.next_ms);
    assert!(edit(f.target(None)).is_err(), "a stale editor must review");
    old("DELETE FROM bot_schedules WHERE id=?").unwrap();
    let left: u32 = chats
        .db
        .query_row("SELECT count(*) FROM schedule_worktrees", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    Ok(())
}

#[test]
fn a_schedule_stored_before_new_run_keeps_its_workspace() -> io::Result<()> {
    let f = fixture()?;
    let chats = f.chats();
    let job = chats.save_local_schedule(
        Save::Create { enabled: true },
        Target::Workspace {
            cwd: &f.project,
            provider: Provider::Codex,
        },
        "Audit",
        "Audit",
        Timing::Interval(3600),
    )?;
    chats
        .db
        .execute_batch(
            "DROP VIEW ended_unstarted_runs; DROP VIEW schedule_settings; DROP TRIGGER schedule_worktree_guard;
             DROP TRIGGER schedule_worktree_removed; DROP TABLE schedule_worktrees; DROP TABLE schedule_run_turns;",
        )
        .unwrap();
    drop(chats);
    let chats = f.chats();
    assert_eq!(chats.schedule_by_id(job.id)?, job);
    let claim = chats.claim_due(job.next_ms)?.unwrap();
    assert!(claim.worktree.is_none());
    let cwd = chats.info(claim.dispatch.chat.unwrap())?.cwd;
    assert_eq!(simplified_path(&cwd), f.project);
    Ok(())
}

#[test]
fn canceling_tracking_accepts_the_run_in_its_own_worktree() -> io::Result<()> {
    let f = fixture()?;
    let chats = f.chats();
    let job = f.save(&chats)?;
    let claim = chats.claim_due(job.next_ms)?.unwrap();
    let chat = claim.dispatch.chat.unwrap();
    chats.create_run_worktree(chat, &claim.worktree.unwrap())?;
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'running',?)",
            params![
                chat.to_string(),
                Uuid::new_v4().to_string(),
                job.prompt,
                now()
            ],
        )
        .unwrap();
    let review = chats.review_schedule_run(job.id, chat)?;
    assert_eq!(review.directory(), chats.info(chat)?.cwd);
    let reply = chats.cancel_schedule_run(job.id, chat)?;
    assert_eq!(reply["run"]["state"], "canceled");
    Ok(())
}
