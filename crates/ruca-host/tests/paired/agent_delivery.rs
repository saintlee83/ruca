//! All agent activity uses a private profile and a scripted local provider.
use super::{bots::result, peer::Peer, *};
use ruca_sessions::chat::Provider;
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn a_read_grant_cannot_create_or_wait_on_an_agent_message() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let work = temp.path().join("project");
    fs::create_dir(&work)?;
    Store::new(profile.clone()).add_as(&work, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let chat = chats.create(&work, Provider::Claude)?;
    let runtime = profile.join("read");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        None,
        false,
        &[("--share-agent-chat", Path::new(&chat.to_string()))],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let caps = result(&mut peer, "status.get", json!({})).await?;
    assert!(
        !caps["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!(ruca_remote::agents::DELIVERY))
    );
    let key = Uuid::new_v4();
    for (method, p) in [
        (
            "agent.send",
            json!({"id":chat,"requestId":key,"text":"never"}),
        ),
        ("agent.wait", json!({"requestId":key,"timeoutMs":1})),
    ] {
        assert_eq!(
            peer.call(method, p).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert!(chats.history(chat, None, 1)?.is_empty());
    assert!(chats.queue_list(chat)?.is_empty());
    Ok(())
}

#[cfg(unix)]
mod controlled {
    use super::*;
    use ruca_remote::{RuntimeRequest, agents::Command as Agent};
    use std::{os::unix::fs::PermissionsExt, path::PathBuf};

    struct Fixture {
        chats: ruca_sessions::chat::Chats,
        chat: Uuid,
        viewer: Uuid,
        profile: PathBuf,
        work: PathBuf,
        bin: PathBuf,
        temp: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Result<Self> {
            let temp = tempdir()?;
            let profile = temp.path().join("profile");
            let work = temp.path().join("work");
            let bin = temp.path().join("bin");
            fs::create_dir(&work)?;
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
cat > current
echo invoked >> calls
if grep -q WAIT_FIXTURE current; then touch waiting; exec sleep 30; fi
if grep -q FAIL_FIXTURE current; then
  printf '{"type":"result","subtype":"error","is_error":true,"result":"PRIVATE_ERROR"}\n'
else
  printf '{"type":"result","subtype":"success","is_error":false,"session_id":"54ab538b-cc7f-4498-877c-752bd25973dc","result":"PRIVATE_REPLY"}\n'
fi
"#,
            )?;
            fs::set_permissions(&provider, fs::Permissions::from_mode(0o700))?;
            Store::new(profile.clone()).add_as(&work, ProjectKind::Folder)?;
            let chats = ruca_sessions::Store::at(&profile)?.chats()?;
            let chat = chats.create(&work, Provider::Claude)?;
            let viewer = chats.create(&work, Provider::Claude)?;
            Ok(Self {
                chats,
                chat,
                viewer,
                profile,
                work,
                bin,
                temp,
            })
        }

        fn host(&self, link: &Path, mobile: Option<&Path>) -> Result<Host> {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
            cmd.env(
                "PATH",
                std::env::join_paths([
                    self.bin.as_path(),
                    Path::new("/bin"),
                    Path::new("/usr/bin"),
                ])?,
            )
            .env("HOME", self.temp.path())
            .arg("--control-agent-chat")
            .arg(self.chat.to_string())
            .arg("--share-agent-chat")
            .arg(self.viewer.to_string())
            .arg("--chat-session-worker")
            .arg(self.bin.join("ruca-session"));
            start_command(cmd, &self.profile, "127.0.0.1:0", link, mobile, &[])
        }

        fn send(&self, request_id: Uuid, text: &str) -> RuntimeRequest {
            RuntimeRequest::Agent(Box::new(Agent::Send {
                id: self.chat,
                request_id,
                text: text.into(),
                now: false,
            }))
        }

        async fn dispatch(&self, link: &Path, key: Uuid, text: &str) -> Result<Value> {
            let response = inspect(Offer::read_file(link)?, self.send(key, text)).await?;
            anyhow::ensure!(response["ok"] == true, "agent admission failed: {response}");
            let accepted = response["result"].clone();
            assert_eq!(accepted["status"], "accepted");
            assert_eq!(accepted["receipt"]["requestId"], json!(key));
            assert_eq!(accepted["receipt"]["orcaSessionId"], json!(self.chat));
            assert!(!accepted.to_string().contains("PRIVATE"));
            Ok(accepted)
        }
    }
    async fn wait(link: &Path, key: Uuid, timeout_ms: u64) -> Result<Value> {
        let req = RuntimeRequest::Agent(Box::new(Agent::Wait {
            request_id: key,
            timeout_ms,
        }));
        let response = inspect(Offer::read_file(link)?, req).await?;
        anyhow::ensure!(
            response["ok"] == true,
            "agent observation failed: {response}"
        );
        let row = response["result"].clone();
        assert_eq!(row["requestId"], json!(key));
        assert!(!row.to_string().contains("PRIVATE"));
        assert!(serde_json::to_vec(&row)?.len() < 512);
        Ok(row)
    }

    #[tokio::test]
    async fn send_and_wait_track_only_the_accepted_turn_through_failure_and_restart() -> Result<()>
    {
        let f = Fixture::new()?;
        let link = f.profile.join("runtime");
        let mobile = f.profile.join("mobile");
        let key = Uuid::new_v4();
        let failed = Uuid::new_v4();
        let original;
        {
            let _host = f.host(&link, Some(&mobile))?;
            let mut peer = Peer::open(&link).await?;
            let mut phone = Peer::authenticate(
                ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
                false,
            )
            .await?;
            let send = json!({"id":f.chat,"text":"PRIVATE_MESSAGE","requestId":key});
            let observe = json!({"requestId":key,"timeoutMs":200});
            for (method, args) in [
                ("agent.send", send.clone()),
                ("agent.wait", observe.clone()),
            ] {
                assert_eq!(
                    phone.call(method, args).await?["error"]["code"],
                    "permission_denied"
                );
            }
            assert_eq!(
                peer.call("agent.wait", observe.clone()).await?["error"]["code"],
                "permission_denied"
            );
            assert_eq!(
                peer.call(
                    "agent.send",
                    json!({"id":f.viewer,"text":"no","requestId":key})
                )
                .await?["error"]["code"],
                "permission_denied"
            );
            assert_eq!(
                peer.call("agent.send", json!({"id":f.chat,"text":"no"}))
                    .await?["error"]["code"],
                "invalid_params"
            );
            let mut steer = send.clone();
            steer["now"] = json!(true);
            assert_eq!(
                peer.call("agent.send", steer).await?["error"]["code"],
                "agent_unavailable"
            );
            for n in [0, 600_001] {
                assert_eq!(
                    peer.call("agent.wait", json!({"requestId":key,"timeoutMs":n}))
                        .await?["error"]["code"],
                    "invalid_params"
                );
            }
            assert!(f.chats.history(f.chat, None, 10)?.is_empty());
            original = f.dispatch(&link, key, "PRIVATE_MESSAGE").await?;
            assert_eq!(original["receipt"]["delivery"], "admitted_submitted");
            assert_eq!(f.dispatch(&link, key, "PRIVATE_MESSAGE").await?, original);
            assert_eq!(
                peer.call(
                    "agent.send",
                    json!({"id":f.chat,"text":"other","requestId":key})
                )
                .await?["error"]["code"],
                "request_conflict"
            );
            let first = wait(&link, key, 10_000).await?;
            assert_eq!(first["status"], "done");
            assert_eq!(first["turn"], "own");
            assert_eq!(first["outcome"], "success");
            f.dispatch(&link, failed, "FAIL_FIXTURE").await?;
            assert_eq!(wait(&link, failed, 10_000).await?["outcome"], "failure");
            assert_eq!(wait(&link, key, 1000).await?, first);
            assert_eq!(f.chats.history(f.chat, None, 10)?.len(), 2);
        }
        let later = f.profile.join("restarted");
        {
            let _host = f.host(&later, None)?;
            assert_eq!(f.dispatch(&later, key, "PRIVATE_MESSAGE").await?, original);
            assert_eq!(wait(&later, key, 1000).await?["outcome"], "success");
            assert_eq!(wait(&later, failed, 1000).await?["outcome"], "failure");
            assert_eq!(
                fs::read_to_string(f.work.join("calls"))?,
                "invoked\ninvoked\n"
            );
        }
        let retired = f.profile.join("retired");
        let _host = start(
            &f.profile,
            "127.0.0.1:0",
            &retired,
            None,
            false,
            &[("--share-agent-chat", Path::new(&f.chat.to_string()))],
        )?;
        let mut peer = Peer::open(&retired).await?;
        assert_eq!(
            peer.call("agent.wait", json!({"requestId":key,"timeoutMs":200}))
                .await?["error"]["code"],
            "permission_denied"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_timed_out_or_disconnected_wait_never_stops_a_turn_or_sends_a_queued_card()
    -> Result<()> {
        let f = Fixture::new()?;
        let link = f.profile.join("runtime");
        let _host = f.host(&link, None)?;
        let key = Uuid::new_v4();
        f.dispatch(&link, key, "WAIT_FIXTURE").await?;
        let until = Instant::now() + Duration::from_secs(15);
        while !f.work.join("waiting").is_file() {
            anyhow::ensure!(Instant::now() < until, "worker did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let busy = wait(&link, key, 120).await?;
        assert_eq!(busy["status"], "timed_out");
        assert_eq!(busy["stage"], "turn_running");
        let mut peer = Peer::open(&link).await?;
        peer.send(
            "abandoned",
            "agent.wait",
            json!({"requestId":key,"timeoutMs":30_000}),
        )
        .await?;
        drop(peer);
        let behind = Uuid::new_v4();
        assert_eq!(
            f.dispatch(&link, behind, "another").await?["receipt"]["delivery"],
            "admitted_queued"
        );
        assert_eq!(wait(&link, behind, 100).await?["stage"], "queued");
        assert_eq!(f.chats.history(f.chat, None, 1)?[0].state, "running");
        f.chats.cancel(f.chat)?;
        let stopped = wait(&link, key, 10_000).await?;
        assert_eq!(stopped["outcome"], "cancellation", "{stopped}");
        let turn = f.chats.history(f.chat, None, 1)?.pop().unwrap();
        assert_eq!(turn.state, "interrupted");
        // Older workers could record the pipe closing as an error just
        // before the detached supervisor confirmed the owner's stop.
        // The saved receipt still identifies that exact stopped session.
        let db = rusqlite::Connection::open(f.profile.join("sessions/chats.sqlite3"))?;
        assert_eq!(
            db.execute(
                "UPDATE turns SET state='failed',error='provider pipe closed'
            WHERE session=? AND state='interrupted'",
                [turn.session.to_string()]
            )?,
            1
        );
        assert_eq!(wait(&link, key, 2000).await?["outcome"], "cancellation");
        assert_eq!(f.chats.queue_list(f.chat)?.len(), 1);
        assert_eq!(fs::read_to_string(f.work.join("calls"))?, "invoked\n");
        Ok(())
    }

    #[tokio::test]
    async fn waits_for_a_combined_submission_are_shared_and_registration_revocation_stops_pending_reads()
    -> Result<()> {
        let f = Fixture::new()?;
        let link = f.profile.join("runtime");
        let _host = f.host(&link, None)?;
        let mut peer = Peer::open(&link).await?;
        let revision = f.chats.queue_review(f.chat)?.delivery.version;
        f.chats.set_queue_paused(f.chat, true, &revision)?;
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        for (key, text) in [(a, "Alpha"), (b, "Literal 🦀\n\n---\n\nQueued #2")] {
            let receipt = f.dispatch(&link, key, text).await?;
            assert_eq!(receipt["receipt"]["delivery"], "admitted_queued");
            assert!(receipt.get("notice").is_some());
        }
        assert!(!f.work.join("calls").exists());
        let paused = f.chats.queue_review(f.chat)?.delivery.version;
        f.chats.set_queue_paused(f.chat, false, &paused)?;
        let view = f.chats.queue_review(f.chat)?;
        let rows = view
            .queue
            .iter()
            .map(|row| json!({"id":row.id,"revision":row.revision}))
            .collect::<Vec<_>>();
        result(&mut peer,"agentSession.queuedMessagesSendAll",json!({
            "sessionId":f.chat,"items":rows,"version":view.batch_version,"requestId":Uuid::new_v4()
        })).await?;
        for key in [a, b] {
            let outcome = wait(&link, key, 10_000).await?;
            assert_eq!(outcome["outcome"], "success");
            assert_eq!(outcome["turn"], "shared");
        }
        assert_eq!(fs::read_to_string(f.work.join("calls"))?, "invoked\n");

        let revision = f.chats.queue_review(f.chat)?.delivery.version;
        f.chats.set_queue_paused(f.chat, true, &revision)?;
        let pending = Uuid::new_v4();
        f.dispatch(&link, pending, "never deliver").await?;
        let p = json!({"requestId":pending,"timeoutMs":20_000});
        for i in 0..4 {
            peer.send(&format!("wait-{i}"), "agent.wait", p.clone())
                .await?;
        }
        assert_eq!(
            peer.call("agent.wait", p).await?["error"]["code"],
            "agent_wait_busy"
        );
        let catalog = Store::new(f.profile.clone());
        catalog.remove(&f.work)?;
        catalog.add_as(&f.work, ProjectKind::Folder)?;
        let mut ids = std::collections::BTreeSet::new();
        for _ in 0..4 {
            let response = peer.recv().await?;
            assert_eq!(response["error"]["code"], "permission_denied", "{response}");
            assert!(ids.insert(response["id"].as_str().unwrap().to_owned()));
        }
        assert_eq!(
            peer.call("agent.wait", json!({"requestId":pending,"timeoutMs":100}))
                .await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(f.chats.queue_list(f.chat)?.len(), 1);
        Ok(())
    }
}
