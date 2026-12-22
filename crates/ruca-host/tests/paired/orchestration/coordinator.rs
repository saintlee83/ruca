use super::*;
use ruca_sessions::chat::{Chats, runs::Plan};
use std::{os::unix::fs::PermissionsExt, path::PathBuf};
use tempfile::TempDir;

const START: &str = "orchestration.run";
const STATUS: &str = "ruca.orchestration.coordinatorStatus";
const OBJECTIVE: &str = "Review the local branch";

struct Fixture {
    _tmp: TempDir,
    profile: PathBuf,
    bin: PathBuf,
    root: PathBuf,
    chats: Chats,
    run: Uuid,
    bot: Uuid,
}

impl Fixture {
    fn new() -> Result<Self> {
        let tmp = tempdir()?;
        let profile = tmp.path().join("home");
        let root = tmp.path().join("repo");
        let bin = tmp.path().join("bin");
        fs::create_dir(&root)?;
        fs::create_dir(&bin)?;
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
        let worker = bin.join("ruca-session");
        fs::copy(std::env::current_exe()?, &worker)?;
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o700))?;
        let provider = bin.join("claude");
        fs::write(
            &provider,
            r#"#!/bin/sh
set -eu
# Every approved prompt in this fixture has a single, fixed task label.
label=$(tail -n 1)
case "$label" in alpha|beta|gamma|finish|fail|independent) ;; *) exit 41 ;; esac
echo "$label" >>admissions
touch "began-$label"
n=0
while test -e "wait-$label"; do
  sleep 0.05
  n=$((n+1))
  test "$n" -lt 500 || exit 42
done
if test "$label" = fail; then exit 43; fi
touch "ended-$label"
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":"private output"}\n'
"#,
        )?;
        fs::set_permissions(&provider, fs::Permissions::from_mode(0o700))?;
        Store::new(profile.clone()).add_as(&root, ProjectKind::Folder)?;
        let chats = ruca_sessions::Store::at(&profile)?.chats()?;
        let bot = register(&chats, &root, "Reviewer")?;
        let run = Uuid::new_v4();
        chats.runs(&root)?.create(run, OBJECTIVE)?;
        Ok(Self {
            _tmp: tmp,
            profile,
            bin,
            root,
            chats,
            run,
            bot,
        })
    }
    fn task(&self, name: &str, requires: &[Uuid]) -> Result<Uuid> {
        let id = Uuid::new_v4();
        self.chats.save_prompt(self.bot, name, name)?;
        self.chats.runs(&self.root)?.add_task(
            self.run,
            Plan {
                id,
                bot: self.bot,
                saved: name.into(),
                parent: None,
                requires: requires.to_vec(),
            },
        )?;
        Ok(id)
    }
    fn serve(&self, label: &str, limit: u8) -> Result<(Host, PathBuf)> {
        let link = self.profile.join(label);
        let mobile = self.profile.join(format!("{label}-mobile"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        command
            .env(
                "PATH",
                std::env::join_paths([
                    self.bin.as_path(),
                    Path::new("/bin"),
                    Path::new("/usr/bin"),
                ])?,
            )
            .arg("--stop-runs")
            .arg(&self.root);
        if limit > 0 {
            let approved = self
                .chats
                .runs(&self.root)?
                .review_coordinator(self.run, limit)?;
            command
                .arg("--coordinate-run")
                .arg(self.run.to_string())
                .arg(approved.version)
                .arg(limit.to_string())
                .arg("--run-session-worker")
                .arg(self.bin.join("ruca-session"));
        }
        let host = start_command(
            command,
            &self.profile,
            "127.0.0.1:0",
            &link,
            Some(&mobile),
            &[],
        )?;
        Ok((host, link))
    }
    fn start(&self, limit: u8) -> Value {
        json!({"worktree":self.root,"run":self.run,"spec":OBJECTIVE,"maxConcurrent":limit,"pollIntervalMs":100})
    }
    fn query(&self) -> Value {
        json!({"worktree":self.root,"run":self.run})
    }
    fn hold(&self, name: &str) -> Result<()> {
        Ok(fs::write(self.root.join(format!("wait-{name}")), "")?)
    }
    fn release(&self, name: &str) -> Result<()> {
        Ok(fs::remove_file(self.root.join(format!("wait-{name}")))?)
    }
    fn admissions(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("admissions"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
    async fn began(&self, name: &str) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.root.join(format!("began-{name}")).exists() {
            anyhow::ensure!(
                Instant::now() < deadline,
                "No {name} provider. Admissions {:?}, status {:?}",
                self.admissions(),
                self.chats.runs(&self.root)?.coordinator_status(self.run)?
            );
            tokio::time::sleep(Duration::from_millis(35)).await;
        }
        Ok(())
    }
    async fn status(&self, peer: &mut Peer, state: &str) -> Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            let data = result(peer, STATUS, self.query()).await?;
            assert!(!data.to_string().contains("private"));
            if data["coordinator"]["status"] == state {
                return Ok(data);
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "Expected {state}, latest {data}, admissions {:?}",
                self.admissions()
            );
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }
}

#[tokio::test]
async fn reviewed_plan_respects_parallelism_dependencies_and_retries_on_two_hosts() -> Result<()> {
    let f = Fixture::new()?;
    let a = f.task("alpha", &[])?;
    let b = f.task("beta", &[])?;
    let c = f.task("gamma", &[])?;
    let end = f.task("finish", &[a, b, c])?;
    f.hold("alpha")?;
    f.hold("beta")?;
    let (_first, link) = f.serve("first", 2)?;
    let (_second, other) = f.serve("second", 2)?;
    let mut peer = Peer::open(&link).await?;
    let mut second = Peer::open(&other).await?;
    let (one, two) = tokio::join!(
        result(&mut peer, START, f.start(2)),
        result(&mut second, START, f.start(2))
    );
    let (one, two) = (one?, two?);
    assert_ne!(one["replayed"], two["replayed"]);
    assert_eq!(one["runId"], json!(f.run));
    f.began("alpha").await?;
    f.began("beta").await?;
    tokio::time::sleep(Duration::from_millis(280)).await;
    assert_eq!(f.admissions().len(), 2);
    let runs = f.chats.runs(&f.root)?;
    assert!(runs.start(f.run, c, &f.bin.join("ruca-session")).is_err());
    assert!(f.task("independent", &[]).is_err());
    f.release("alpha")?;
    f.began("gamma").await?;
    assert!(!f.root.join("began-finish").exists());
    f.release("beta")?;
    f.status(&mut peer, "completed").await?;
    let names = f.admissions();
    assert_eq!(names.len(), 4);
    assert_eq!(names[2..], ["gamma", "finish"]);
    let final_turn = runs.worker(f.run, end)?;
    assert_eq!(final_turn.task.state, "completed");
    let retry = result(&mut second, START, f.start(2)).await?;
    assert_eq!(retry["replayed"], true);
    assert_eq!(retry["status"], "completed");
    assert_eq!(f.admissions(), names);
    assert_eq!(runs.show(f.run)?.state, "completed");
    Ok(())
}

#[tokio::test]
async fn approval_excludes_wrong_limits_input_and_viewers_and_a_changed_prompt_pauses_dispatch()
-> Result<()> {
    let f = Fixture::new()?;
    f.task("alpha", &[])?;
    f.task("beta", &[])?;
    f.hold("alpha")?;
    let (_host, link) = f.serve("owner", 1)?;
    let (_viewer, read) = f.serve("reader", 0)?;
    let mut reader = Peer::open(&read).await?;
    let mut owner = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(
            fs::File::open(f.profile.join("owner-mobile"))?,
            "mobile",
        )?,
        false,
    )
    .await?;
    for user in [&mut phone, &mut reader] {
        assert_eq!(
            user.call(START, f.start(1)).await?["error"]["code"],
            "permission_denied"
        );
    }
    let mut changed = f.start(1);
    changed["spec"] = "alternate task".into();
    let mut extra = f.start(1);
    extra["command"] = "unapproved".into();
    for denied in [f.start(2), changed, extra] {
        assert!(owner.call(START, denied).await?["error"]["code"].is_string());
    }
    assert!(f.admissions().is_empty());
    let submit = RuntimeRequest::Run(Box::new(Request {
        worktree: f.root.to_string_lossy().into_owned(),
        command: Run::Coordinate {
            run: f.run,
            spec: OBJECTIVE.to_owned(),
            max_concurrent: 1,
            poll_interval_ms: 100,
        },
    }));
    let reply = inspect(Offer::read_file(&link)?, submit).await?;
    assert_eq!(reply["result"]["status"], "running", "{reply}");
    f.began("alpha").await?;
    f.chats.save_prompt(f.bot, "beta", "changed task")?;
    f.release("alpha")?;
    let status = f.status(&mut reader, "paused").await?;
    assert_eq!(status["coordinator"]["reason"], "inspection_required");
    assert_eq!(f.admissions(), ["alpha"]);
    assert!(owner.call(START, f.start(1)).await?["error"]["code"].is_string());
    f.chats.save_prompt(f.bot, "beta", "beta")?;
    assert_eq!(
        result(&mut owner, START, f.start(1)).await?["replayed"],
        true
    );
    f.status(&mut reader, "completed").await?;
    assert_eq!(f.admissions(), ["alpha", "beta"]);
    Ok(())
}

#[tokio::test]
async fn restart_requires_explicit_resume_and_a_failed_parent_keeps_its_child_blocked() -> Result<()>
{
    let f = Fixture::new()?;
    f.task("alpha", &[])?;
    let failure = f.task("fail", &[])?;
    let blocked = f.task("finish", &[failure])?;
    f.task("independent", &[])?;
    f.hold("alpha")?;
    let (first, link) = f.serve("first", 1)?;
    let mut peer = Peer::open(&link).await?;
    result(&mut peer, START, f.start(1)).await?;
    f.began("alpha").await?;
    drop(peer);
    drop(first);
    f.release("alpha")?;
    let (_restarted, link) = f.serve("restart", 1)?;
    let mut peer = Peer::open(&link).await?;
    assert_eq!(
        result(&mut peer, STATUS, f.query()).await?["drivingOnThisHost"],
        false
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(f.admissions(), ["alpha"]);
    assert_eq!(
        result(&mut peer, START, f.start(1)).await?["replayed"],
        true
    );
    f.status(&mut peer, "failed").await?;
    assert_eq!(f.admissions(), ["alpha", "fail", "independent"]);
    let rows = f.chats.runs(&f.root)?.tasks(f.run, None, 20, false)?;
    let child = rows.iter().find(|t| t.id == blocked.to_string()).unwrap();
    assert_eq!(child.state, "blocked");
    assert!(child.turn.is_none());
    Ok(())
}

#[tokio::test]
async fn stopping_a_coordinator_revokes_all_later_admissions() -> Result<()> {
    let f = Fixture::new()?;
    f.task("alpha", &[])?;
    f.task("beta", &[])?;
    f.hold("alpha")?;
    let (_host, link) = f.serve("owner", 1)?;
    let mut peer = Peer::open(&link).await?;
    result(&mut peer, START, f.start(1)).await?;
    f.began("alpha").await?;
    result(&mut peer, "orchestration.runStop", f.query()).await?;
    f.status(&mut peer, "stopped").await?;
    let retry = result(&mut peer, START, f.start(1)).await?;
    assert_eq!(retry["status"], "stopped");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(f.admissions(), ["alpha"]);
    Ok(())
}

#[tokio::test]
async fn abandoned_worker_keeps_its_slot_until_exit_then_only_independent_tasks_start() -> Result<()>
{
    let f = Fixture::new()?;
    let first = f.task("alpha", &[])?;
    f.task("beta", &[])?;
    f.task("finish", &[first])?;
    f.hold("alpha")?;
    let (_host, link) = f.serve("limited", 1)?;
    let mut peer = Peer::open(&link).await?;
    result(&mut peer, START, f.start(1)).await?;
    f.began("alpha").await?;
    let runs = f.chats.runs(&f.root)?;
    assert_eq!(runs.worker_abandon(f.run, first)?["state"], "abandoned");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(f.admissions(), ["alpha"]);
    f.release("alpha")?;
    f.status(&mut peer, "failed").await?;
    assert_eq!(f.admissions(), ["alpha", "beta"]);
    assert_eq!(runs.worker(f.run, first)?.task.state, "abandoned");
    Ok(())
}

#[test]
fn a_stale_driver_cannot_pause_or_advance_a_newly_resumed_plan() -> Result<()> {
    use ruca_sessions::chat::runs::coordinator::{Progress, Ticket};
    let f = Fixture::new()?;
    f.task("alpha", &[])?;
    let runs = f.chats.runs(&f.root)?;
    let version = runs.review_coordinator(f.run, 1)?.version;
    let old = Ticket::new(f.run, &version, 1, 250)?;
    let current = Ticket::new(f.run, &version, 1, 250)?;
    runs.begin_coordinator(&old, OBJECTIVE)?;
    runs.begin_coordinator(&current, OBJECTIVE)?;
    f.chats.pause_coordinator_ticket(&old)?;
    assert!(runs.coordinator_status(f.run)?.unwrap().driven_by(&current));
    assert_eq!(
        runs.advance_coordinator(&old, Path::new("must-not-launch"))?,
        Progress::Finished
    );
    assert!(f.admissions().is_empty());
    let moved = f.profile.join("relocated");
    fs::rename(&f.root, &moved)?;
    f.chats.pause_coordinator_ticket(&current)?;
    fs::rename(&moved, &f.root)?;
    assert_eq!(runs.coordinator_status(f.run)?.unwrap().status, "paused");
    Ok(())
}

#[test]
fn failed_stop_finalization_remains_retryable_and_blocks_a_new_coordinator() -> Result<()> {
    use ruca_sessions::chat::runs::coordinator::Ticket;
    let f = Fixture::new()?;
    f.task("alpha", &[])?;
    let runs = f.chats.runs(&f.root)?;
    let begin = |id| -> Result<Ticket> {
        let review = runs.review_coordinator(id, 1)?;
        Ok(Ticket::new(id, &review.version, 1, 100)?)
    };
    let ticket = begin(f.run)?;
    runs.begin_coordinator(&ticket, OBJECTIVE)?;
    let other = Uuid::new_v4();
    runs.create(other, "another")?;
    runs.add_task(
        other,
        Plan {
            id: Uuid::new_v4(),
            bot: f.bot,
            saved: "alpha".into(),
            parent: None,
            requires: vec![],
        },
    )?;
    let second = begin(other)?;
    let db = rusqlite::Connection::open(f.profile.join("sessions/chats.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER fail_finish BEFORE UPDATE OF status ON run_coordinators
        WHEN NEW.status='stopped' BEGIN SELECT RAISE(ABORT,'finish interrupted'); END;",
    )?;
    assert!(runs.stop(f.run).is_err());
    assert_eq!(runs.show(f.run)?.state, "stopping");
    assert_eq!(runs.coordinator_status(f.run)?.unwrap().status, "stopping");
    assert_eq!(
        runs.begin_coordinator(&ticket, OBJECTIVE)?["status"],
        "stopping"
    );
    assert_eq!(
        runs.begin_coordinator(&second, "another")
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::WouldBlock
    );
    db.execute_batch("DROP TRIGGER fail_finish;")?;
    runs.stop(f.run)?;
    assert_eq!(runs.coordinator_status(f.run)?.unwrap().status, "stopped");
    assert_eq!(
        runs.begin_coordinator(&second, "another")?["status"],
        "running"
    );
    Ok(())
}

#[tokio::test]
async fn moving_the_workspace_pauses_before_another_worker_can_start() -> Result<()> {
    let f = Fixture::new()?;
    f.task("alpha", &[])?;
    f.task("beta", &[])?;
    f.hold("alpha")?;
    let (_host, link) = f.serve("relocation", 1)?;
    let mut peer = Peer::open(&link).await?;
    result(&mut peer, START, f.start(1)).await?;
    f.began("alpha").await?;
    let runs = f.chats.runs(&f.root)?;
    let relocated = f.profile.join("relocated");
    fs::rename(&f.root, &relocated)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while runs.coordinator_status(f.run)?.unwrap().status != "paused" {
        anyhow::ensure!(
            Instant::now() < deadline,
            "Missing workspace did not pause the coordinator"
        );
        tokio::time::sleep(Duration::from_millis(45)).await;
    }
    fs::rename(&relocated, &f.root)?;
    f.release("alpha")?;
    let status = f.status(&mut peer, "paused").await?;
    assert_eq!(status["drivingOnThisHost"], false);
    assert_eq!(f.admissions(), ["alpha"]);
    result(&mut peer, START, f.start(1)).await?;
    f.status(&mut peer, "completed").await?;
    assert_eq!(f.admissions(), ["alpha", "beta"]);
    Ok(())
}
