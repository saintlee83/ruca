//! Exercise the owner CLI with pinned loopback hosts and an isolated test provider.
#![cfg(unix)]
#[path = "federation/live.rs"]
mod live;
#[path = "federation/relay.rs"]
mod relay;

use super::{
    super::{bots::result, peer::Peer as RuntimePeer, start_command},
    *,
};
use ruca_sessions::chat::{Chats, runs::Plan};
use ruca_workspace::ProjectKind;
use serde_json::json;
use std::{
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

const PROMPT: &str = "prompt-sentinel-418";
const ANSWER: &str = "검토 🙂 answer-sentinel-635";
const PROVIDER: &str = r#"#!/bin/sh
set -eu
label=$(tail -n 1)
case "$label" in prompt-sentinel-418|other-sentinel-419) ;; *) exit 43 ;; esac
printf '%s\n' "$label" >>admissions
if test -f "preview-$label"; then cat "preview-$label"; fi
touch "began-$label"
ticks=0
while test -e hold; do
    if test -f "append-$label"; then
        mv "append-$label" "reading-$label"
        cat "reading-$label"
    fi
    sleep 0.05
    ticks=$((ticks + 1))
    test "$ticks" -lt 1200 || exit 44
done
cat result.fixture
"#;

fn answer() -> String {
    // An emoji straddles the first wire page.
    format!("{ANSWER}{}", "🙂".repeat(440))
}

fn call(peer: &Peer, action: &str, task: Uuid, extra: &[&str]) -> Result<Value> {
    let id = task.to_string();
    let mut args = vec!["--environment", "away", action, &id];
    args.extend_from_slice(extra);
    peer.command("federation", &args)
}

#[track_caller]
fn refused(reply: Result<Value>, expected: &str) {
    let message = reply.unwrap_err().to_string();
    assert!(message.contains(expected), "{message}");
    assert!(
        !message.contains(PROMPT) && !message.contains(ANSWER),
        "{message}"
    );
}

#[track_caller]
fn rejected(reply: Result<Value>) {
    refused(reply, "did not approve");
}

#[derive(Clone, Copy)]
enum Permissions {
    Start,
    Full,
    AlsoLocal,
    Split,
    Questions,
    Replies,
    Live,
    LivePair,
}

struct Fixture {
    chats: Chats,
    home: Peer,
    away: Peer,
    root: PathBuf,
    bin: PathBuf,
    bot: Uuid,
    run: Uuid,
    task: Uuid,
    other: Uuid,
    version: String,
    _temp: TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let home = Peer::new()?;
        let away = Peer::new()?;
        home.save("away", &away)?;
        away.save("home", &home)?;
        let temp = tempdir()?;
        let root = temp.path().join("workspace-sentinel-812");
        let bin = temp.path().join("bin");
        fs::create_dir(&root)?;
        fs::create_dir(&bin)?;
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
        let worker = bin.join("ruca-session");
        fs::copy(std::env::current_exe()?, &worker)?;
        fs::set_permissions(worker, fs::Permissions::from_mode(0o700))?;
        let provider = bin.join("claude");
        fs::write(&provider, PROVIDER)?;
        crate::program::executable(provider)?;
        fs::write(root.join("hold"), "")?;
        let response = json!({"type":"result","subtype":"success","is_error":false,
            "session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":answer()});
        fs::write(root.join("result.fixture"), format!("{response}\n"))?;
        Store::new(away.home.path().into()).add_as(&root, ProjectKind::Folder)?;
        let chats = Sessions::at(away.home.path())?.chats()?;
        let bot = super::super::bots::register(&chats, &root, "Reviewer")?;
        let run = Uuid::new_v4();
        let task = Uuid::new_v4();
        let other = Uuid::new_v4();
        let runs = chats.runs(&root)?;
        runs.create(run, "objective-sentinel-719")?;
        for (id, saved, prompt) in [
            (task, "review", PROMPT),
            (other, "second", "other-sentinel-419"),
        ] {
            chats.save_prompt(bot, saved, prompt)?;
            runs.add_task(
                run,
                Plan {
                    id,
                    bot,
                    saved: saved.into(),
                    parent: None,
                    requires: Vec::new(),
                },
            )?;
        }
        let version = runs.review_coordinator(run, 1)?.version;
        Ok(Self {
            chats,
            home,
            away,
            root,
            bin,
            bot,
            run,
            task,
            other,
            version,
            _temp: temp,
        })
    }

    fn serve(&mut self, grants: Permissions) -> Result<()> {
        self.restart_worker_host(grants, false)
    }

    fn restart_worker_host(&mut self, grants: Permissions, new_identity: bool) -> Result<()> {
        let link = self.away.home.path().join("runtime.link");
        self.away._host.0.kill()?;
        self.away._host.0.wait()?;
        fs::remove_file(&link)?;
        if new_identity {
            let identity = self.away.home.path().join("host.db");
            fs::rename(&identity, identity.with_extension("original"))?;
        }
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.env("HOME", self.away.home.path())
            .env(
                "PATH",
                std::env::join_paths([
                    self.bin.as_path(),
                    Path::new("/bin"),
                    Path::new("/usr/bin"),
                ])?,
            )
            .arg("--share-runs")
            .arg(&self.root)
            .arg("--run-session-worker")
            .arg(self.bin.join("ruca-session"))
            .arg("--allow-peer-worker")
            .arg("home")
            .arg(self.run.to_string())
            .arg(self.task.to_string())
            .arg(&self.version);
        if matches!(grants, Permissions::Live | Permissions::LivePair) {
            cmd.arg("--share-peer-worker-live")
                .arg(self.task.to_string());
            if matches!(grants, Permissions::LivePair) {
                cmd.arg("--allow-peer-worker")
                    .arg("home")
                    .arg(self.run.to_string())
                    .arg(self.other.to_string())
                    .arg(&self.version)
                    .arg("--share-peer-worker-live")
                    .arg(self.other.to_string());
            }
        } else if matches!(grants, Permissions::Questions | Permissions::Replies) {
            cmd.arg("--share-peer-worker-mail")
                .arg(self.task.to_string());
            if matches!(grants, Permissions::Replies) {
                cmd.arg("--allow-peer-worker-replies")
                    .arg(self.task.to_string());
            }
        } else if !matches!(grants, Permissions::Start) {
            cmd.arg("--manage-peer-worker").arg(self.task.to_string());
            if matches!(grants, Permissions::Split) {
                cmd.arg("--allow-peer-worker")
                    .arg("home")
                    .arg(self.run.to_string())
                    .arg(self.other.to_string())
                    .arg(&self.version)
                    .arg("--share-peer-worker-output")
                    .arg(self.other.to_string());
            } else {
                cmd.arg("--share-peer-worker-output")
                    .arg(self.task.to_string());
            }
        }
        if matches!(grants, Permissions::AlsoLocal) {
            cmd.arg("--share-peer-worker-live")
                .arg(self.task.to_string())
                .arg("--start-run-task")
                .arg(format!("{}:{}", self.run, self.task));
        }
        let mobile = self.away.home.path().join("worker-mobile.link");
        self.away._host = start_command(
            cmd,
            self.away.home.path(),
            "127.0.0.1:0",
            &link,
            matches!(grants, Permissions::AlsoLocal).then_some(mobile.as_path()),
            &[],
        )?;
        Ok(())
    }

    fn start(&self, request: &str) -> Result<Value> {
        call(&self.home, "start", self.task, &["--request-id", request])
    }
    fn op(&self, action: &str) -> Result<Value> {
        call(&self.home, action, self.task, &[])
    }
    fn metadata(&self, value: &Value) {
        let wire = value.to_string();
        for hidden in ["sentinel-", self.root.to_str().unwrap(), &self.version] {
            assert!(!wire.contains(hidden), "{value}");
        }
    }
    fn check_worker(&self, value: &Value) -> Result<()> {
        self.metadata(value);
        let worker = self.chats.runs(&self.root)?.worker(self.run, self.task)?;
        assert_eq!(value["dispatchId"], json!(self.task));
        assert_eq!(value["runId"], json!(self.run));
        assert_eq!(value["sessionId"], worker.session);
        assert_eq!(value["state"], json!(worker.task.worker_state));
        assert_eq!(value["keptOpen"], json!(worker.task.kept_open));
        Ok(())
    }
    fn began(&self) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(60);
        while !self.root.join(format!("began-{PROMPT}")).exists() {
            ensure!(Instant::now() < until, "The fixture provider never started");
            thread::sleep(Duration::from_millis(30));
        }
        Ok(())
    }
    fn once(&self) -> Result<()> {
        assert_eq!(
            fs::read_to_string(self.root.join("admissions"))?,
            format!("{PROMPT}\n")
        );
        assert_eq!(self.chats.work(self.bot, 10)?.len(), 1);
        Ok(())
    }
    fn complete(&self) -> Result<Value> {
        fs::remove_file(self.root.join("hold"))?;
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let value = self.op("show")?;
            if value["state"] == "completed" && value["observation"]["status"] == "exited" {
                self.check_worker(&value)?;
                assert_eq!(value["stage"], "settled");
                return Ok(value);
            }
            ensure!(
                Instant::now() < until && value["state"] != "failed",
                "Expected a completed worker, received {value}"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Unblock a detached fixture even if an assertion failed mid-turn.
        let _ = fs::remove_file(self.root.join("hold"));
    }
}

#[test]
fn an_exact_request_survives_both_restarts_and_only_the_completed_answer_is_paged() -> Result<()> {
    let mut f = Fixture::new()?;
    f.serve(Permissions::Full)?;
    let request = uuid();
    let first = f.start(&request)?;
    assert_eq!(first["replayed"], false);
    f.metadata(&first);
    f.began()?;
    let live = f.op("show")?;
    f.check_worker(&live)?;
    assert_eq!(live["sessionId"], first["sessionId"]);
    assert_eq!(live["stage"], "attached");
    assert_eq!(live["state"], "running");
    assert_eq!(live["observation"]["status"], "live");
    assert_eq!(live["observation"]["exactWorker"], true);
    assert!(live.get("replayed").is_none());
    refused(f.op("read-output"), "no completed answer");
    rejected(f.start(&uuid()));
    let fleet = f.op("fleet")?;
    f.metadata(&fleet);
    assert_eq!(fleet["items"].as_array().unwrap().len(), 1);
    assert_eq!(fleet["items"][0]["dispatchId"], json!(f.task));
    assert_eq!(fleet["items"][0]["observation"]["status"], "live");
    assert!(fleet["runtimeEpoch"].is_string());

    f.home.restart()?;
    f.serve(Permissions::Full)?;
    let replay = f.start(&request)?;
    f.check_worker(&replay)?;
    assert_eq!(replay["sessionId"], first["sessionId"]);
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["observation"]["status"], "live");
    rejected(f.start(&uuid()));
    refused(f.op("release"), "Review the selected peer run");
    let retained = f.op("retain")?;
    assert_eq!(retained["state"], "retained");
    assert_eq!(retained["reason"], "user_requested");
    assert_eq!(retained["processAction"], "none");
    f.once()?;
    let done = f.complete()?;
    assert_eq!(done["sessionId"], live["sessionId"]);
    assert_eq!(done["observation"]["exactWorker"], true);
    let expected = answer();
    let first_page = f.op("read-output")?;
    let end = first_page["next"].as_u64().unwrap() as usize;
    assert!(end > 0 && end < expected.len() && expected.is_char_boundary(end));
    assert_eq!(first_page["offset"], 0);
    assert_eq!(first_page["more"], true);
    assert_eq!(first_page["text"], &expected[..end]);
    assert_eq!(first_page["dispatchId"], json!(f.task));
    assert_eq!(first_page["sessionId"], done["sessionId"]);
    assert_eq!(first_page["state"], "completed");
    assert!(!first_page.to_string().contains(PROMPT));
    for bad_offset in [1, end + 1, expected.len() + 1] {
        refused(
            call(
                &f.home,
                "read-output",
                f.task,
                &["--offset", &bad_offset.to_string()],
            ),
            "Review the selected peer run",
        );
    }
    let tail = call(
        &f.home,
        "read-output",
        f.task,
        &["--offset", &end.to_string()],
    )?;
    assert_eq!(tail["offset"], end);
    assert_eq!(tail["next"], expected.len());
    assert_eq!(tail["text"], &expected[end..]);
    assert_eq!(tail["more"], false);
    assert_eq!(f.op("release")?["state"], "released");
    assert_eq!(f.op("release")?["state"], "already_released");
    let released = f.op("show")?;
    f.check_worker(&released)?;
    assert_eq!(released["stage"], "released");
    assert_eq!(released["sessionId"], first["sessionId"]);
    assert_eq!(f.op("read-output")?, first_page);
    let final_retry = f.start(&request)?;
    assert_eq!(final_retry["stage"], "released");
    assert_eq!(final_retry["replayed"], true);
    f.once()
}

#[test]
fn restarting_after_plan_edits_restores_only_the_original_dispatched_worker() -> Result<()> {
    let mut f = Fixture::new()?;
    f.serve(Permissions::Full)?;
    let request = uuid();
    let first = f.start(&request)?;
    f.began()?;
    let added = Uuid::new_v4();
    f.chats.save_prompt(f.bot, "later", "new unreviewed task")?;
    let runs = f.chats.runs(&f.root)?;
    runs.add_task(
        f.run,
        Plan {
            id: added,
            bot: f.bot,
            saved: "later".into(),
            parent: None,
            requires: Vec::new(),
        },
    )?;
    assert_ne!(runs.review_coordinator(f.run, 1)?.version, f.version);
    f.chats
        .save_prompt(f.bot, "review", "unreviewed replacement")?;
    assert!(runs.review_coordinator(f.run, 1).is_err());

    // Keep the original approval version. Restarting may only recover its existing claim.
    f.serve(Permissions::Full)?;
    let replay = f.start(&request)?;
    assert_eq!(replay["replayed"], true);
    for worker in [replay, f.op("show")?] {
        f.check_worker(&worker)?;
        assert_eq!(worker["sessionId"], first["sessionId"]);
        assert_eq!(worker["state"], "running");
        assert_eq!(worker["observation"]["status"], "live");
    }
    rejected(f.start(&uuid()));
    rejected(call(&f.home, "start", added, &["--request-id", &uuid()]));
    rejected(call(&f.home, "show", added, &[]));
    f.complete()?;
    let page = f.op("read-output")?;
    assert_eq!(page["sessionId"], first["sessionId"]);
    assert!(page["text"].as_str().unwrap().starts_with(ANSWER));
    let runs = f.chats.runs(&f.root)?;
    let original = runs.worker(f.run, f.task)?;
    assert_eq!(original.prompt, PROMPT);
    assert_eq!(original.answer, answer());
    assert!(runs.worker(f.run, added).is_err());
    f.once()
}

#[test]
fn start_grants_do_not_reveal_an_answer_or_unrelated_members_of_a_mixed_fleet() -> Result<()> {
    let mut f = Fixture::new()?;
    let stranger = Peer::new()?;
    stranger.save("away", &f.away)?;
    f.away.save("other", &stranger)?;
    f.serve(Permissions::Start)?;
    let request = uuid();
    rejected(call(
        &stranger,
        "start",
        f.task,
        &["--request-id", &request],
    ));
    rejected(call(&f.home, "start", f.other, &["--request-id", &request]));
    refused(f.start(&Uuid::nil().to_string()), "Select nonzero");
    assert!(f.chats.work(f.bot, 5)?.is_empty());
    let first = f.start(&request)?;
    f.began()?;
    for action in ["stop", "retain", "release", "read-output"] {
        rejected(f.op(action));
    }
    for action in ["show", "fleet", "stop", "retain", "release", "read-output"] {
        rejected(call(&stranger, action, f.task, &[]));
    }
    rejected(call(
        &stranger,
        "start",
        f.task,
        &["--request-id", &request],
    ));
    let mut others = vec![f.other.to_string()];
    others.extend((0..14).map(|_| uuid()));
    let mut ids = others.iter().map(String::as_str).collect::<Vec<_>>();
    let mixed = call(&f.home, "fleet", f.task, &ids)?;
    f.metadata(&mixed);
    let items = mixed["items"].as_array().unwrap();
    assert_eq!(items.len(), 16);
    assert_eq!(items[0]["dispatchId"], json!(f.task));
    assert_eq!(items[0]["observation"]["status"], "live");
    for (item, id) in items[1..].iter().zip(&others) {
        assert_eq!(
            *item,
            json!({"dispatchId":id,"observation":{"status":"unverifiable","exactWorker":false}})
        );
    }
    let overflow = uuid();
    ids.push(&overflow);
    assert!(call(&f.home, "fleet", f.task, &ids).is_err());
    refused(
        call(&f.home, "fleet", f.task, &[&f.task.to_string()]),
        "distinct workers",
    );
    let live = f.op("show")?;
    f.check_worker(&live)?;
    assert_eq!(live["sessionId"], first["sessionId"]);
    assert_eq!(live["observation"]["status"], "live");
    f.complete()?;
    rejected(f.op("read-output"));
    rejected(f.op("release"));
    rejected(call(&stranger, "read-output", f.task, &[]));
    let worker = f.chats.runs(&f.root)?.worker(f.run, f.task)?;
    assert_eq!(worker.answer, answer());
    assert_eq!(worker.task.resource_state.as_deref(), Some("active"));
    Store::new(f.away.home.path().into()).remove_environment("home")?;
    rejected(f.op("show"));
    rejected(f.op("fleet"));
    rejected(f.start(&request));
    f.once()
}

#[test]
fn owner_protection_and_task_specific_permissions_remain_in_force_during_stop() -> Result<()> {
    let mut f = Fixture::new()?;
    f.serve(Permissions::Split)?;
    let request = uuid();
    let first = f.start(&request)?;
    f.began()?;
    // A request UUID already used by the first dispatch cannot authorize a second.
    rejected(call(&f.home, "start", f.other, &["--request-id", &request]));
    f.once()?;
    let session = serde_json::from_value(first["sessionId"].clone())?;
    let runs = f.chats.runs(&f.root)?;
    runs.worker_keep_open(session, true)?;
    assert_eq!(f.op("show")?["keptOpen"], true);
    refused(f.op("stop"), "protected by its owner");
    assert_eq!(f.op("show")?["observation"]["status"], "live");
    runs.worker_keep_open(session, false)?;
    let other = call(&f.home, "start", f.other, &["--request-id", &uuid()])?;
    assert_ne!(first["sessionId"], other["sessionId"]);
    let until = Instant::now() + Duration::from_secs(20);
    while !f.root.join("began-other-sentinel-419").exists() {
        ensure!(Instant::now() < until, "The second worker never started");
        thread::sleep(Duration::from_millis(30));
    }
    for action in ["stop", "retain", "release"] {
        rejected(call(&f.home, action, f.other, &[]));
    }
    let stopped = f.op("stop")?;
    f.check_worker(&stopped)?;
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(stopped["stage"], "settled");
    assert_eq!(stopped["observation"]["status"], "exited");
    assert_eq!(f.op("stop")?["sessionId"], first["sessionId"]);
    rejected(f.op("read-output"));
    let fleet = call(&f.home, "fleet", f.other, &[&f.task.to_string()])?;
    assert_eq!(fleet["items"][0]["dispatchId"], json!(f.other));
    assert_eq!(fleet["items"][0]["observation"]["status"], "live");
    assert_eq!(fleet["items"][1]["dispatchId"], json!(f.task));
    assert_eq!(fleet["items"][1]["observation"]["status"], "exited");
    fs::remove_file(f.root.join("hold"))?;
    let until = Instant::now() + Duration::from_secs(20);
    while call(&f.home, "show", f.other, &[])?["observation"]["status"] != "exited" {
        ensure!(Instant::now() < until, "The second worker never exited");
        thread::sleep(Duration::from_millis(50));
    }
    let output = call(&f.home, "read-output", f.other, &[])?;
    assert_eq!(output["sessionId"], other["sessionId"]);
    assert_eq!(output["state"], "completed");
    assert_eq!(f.start(&request)?["state"], "stopped");
    assert_eq!(f.chats.work(f.bot, 5)?.len(), 2);
    Ok(())
}

#[test]
fn changed_prompt_and_bot_context_prevent_launch_and_retries_share_one_reservation() -> Result<()> {
    let mut f = Fixture::new()?;
    f.serve(Permissions::Full)?;
    let request = uuid();
    f.chats.save_prompt(f.bot, "review", "replacement input")?;
    refused(f.start(&request), "Review the selected peer run");
    f.chats.save_prompt(f.bot, "review", PROMPT)?;
    let memory = f
        .chats
        .edit_memory(f.bot, None, Some("Review a different plan"), None)?;
    rejected(f.start(&request));
    assert!(f.chats.work(f.bot, 5)?.is_empty());
    assert!(!f.root.join("admissions").exists());
    f.chats.undo_memory(f.bot, memory.sequence)?;
    let task = f.task;
    let home = &f.home;
    let race = || call(home, "start", task, &["--request-id", &request]);
    let (one, two) = thread::scope(|s| {
        let other = s.spawn(race);
        (race(), other.join().unwrap())
    });
    let (one, two) = (one?, two?);
    assert_ne!(one["replayed"], two["replayed"]);
    assert_eq!(one["sessionId"], two["sessionId"]);
    f.began()?;
    f.complete()?;
    f.once()?;
    let catalog = Store::new(f.away.home.path().into());
    catalog.remove(&f.root)?;
    catalog.add_as(&f.root, ProjectKind::Folder)?;
    for action in ["show", "stop", "retain", "release", "read-output"] {
        rejected(f.op(action));
    }
    rejected(f.start(&request));
    assert_eq!(
        f.op("fleet")?["items"][0]["observation"]["status"],
        "unverifiable"
    );
    f.once()
}

#[tokio::test]
async fn locally_started_workers_cannot_be_adopted_by_an_approved_peer() -> Result<()> {
    let mut f = Fixture::new()?;
    f.serve(Permissions::AlsoLocal)?;
    let mut owner = RuntimePeer::open(&f.away.home.path().join("runtime.link")).await?;
    let mut mobile = RuntimePeer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(
            fs::File::open(f.away.home.path().join("worker-mobile.link"))?,
            "mobile",
        )?,
        false,
    )
    .await?;
    let capability = json!(ruca_remote::federation::CAPABILITY);
    for (client, advertised) in [(&mut owner, true), (&mut mobile, false)] {
        let status = result(client, "status.get", json!({})).await?;
        assert_eq!(
            status["capabilities"]
                .as_array()
                .unwrap()
                .contains(&capability),
            advertised
        );
        assert_eq!(
            status["capabilities"]
                .as_array()
                .unwrap()
                .contains(&json!(ruca_remote::federation::LIVE)),
            advertised
        );
    }
    let show = ruca_remote::federation::Action::Show.method();
    let plain = json!({"dispatch":f.task});
    assert_eq!(
        owner.call(show, plain.clone()).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        mobile.call(show, plain).await?["error"]["code"],
        "permission_denied"
    );
    let key = json!({"worktree":f.root, "run":f.run, "task":f.task});
    let local = result(&mut owner, "orchestration.workerStart", key.clone()).await?;
    assert!(local["worker"]["sessionId"].is_string());
    f.began()?;
    let request = uuid();
    rejected(f.start(&request));
    let read = ruca_remote::federation::Action::Read.method();
    let session = local["worker"]["sessionId"].as_str().unwrap();
    let direct = json!({"dispatch": f.task,"run": f.run,"session":session});
    assert_eq!(
        owner.call(read, direct.clone()).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        mobile.call(read, direct).await?["error"]["code"],
        "permission_denied"
    );
    rejected(live::read(&f, f.task, session, &[]));
    for action in ["show", "stop", "retain", "release", "read-output"] {
        rejected(f.op(action));
    }
    assert_eq!(
        f.op("fleet")?["items"][0]["observation"],
        json!({"status":"unverifiable","exactWorker":false})
    );
    let runs = f.chats.runs(&f.root)?;
    let live = runs.worker(f.run, f.task)?;
    assert_eq!(live.session, local["worker"]["sessionId"]);
    assert_eq!(live.task.worker_state.as_deref(), Some("running"));
    fs::remove_file(f.root.join("hold"))?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let done = runs.worker(f.run, f.task)?;
        if done.task.worker_state.as_deref() == Some("completed") {
            assert_eq!(done.answer, answer());
            break;
        }
        ensure!(Instant::now() < deadline, "Local worker never completed");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    rejected(f.start(&request));
    rejected(f.op("read-output"));
    assert_eq!(
        owner.call("orchestration.workerRead", key).await?["error"]["code"],
        "permission_denied"
    );
    f.once()
}
