//! The actual worker launches an offline, fixture-only Claude executable.
//! Every process gets a private profile and a PATH which cannot find an
//! installed agent before the fixture.
#![cfg(unix)]

use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats, Provider,
        queued::{BatchItem, QueueReview},
    },
};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

struct Fixture {
    chats: Chats,
    chat: Uuid,
    home: PathBuf,
    work: PathBuf,
    path: OsString,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let work = root.path().join("work");
        let bin = root.path().join("bin");
        let home = root.path().join("profile");
        fs::create_dir(&work)?;
        fs::create_dir(&bin)?;
        let exe = bin.join("claude");
        fs::write(
            &exe,
            r#"#!/bin/sh
set -eu
cat > received
echo invoked >> calls
if grep -q HOLD_FIXTURE received; then
  touch waiting
  exec sleep 30
fi
if grep -q FAIL_FIXTURE received; then
  printf '{"type":"result","subtype":"error","is_error":true,"result":"offline fixture failure"}\n'
else
  printf '{"type":"result","subtype":"success","is_error":false,"session_id":"10719a8d-dc12-4df9-8af1-c1c2b5888045","result":"delivered"}\n'
fi
"#,
        )?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
        let path = std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
            .unwrap();
        let chats = Store::at(&home)?.chats()?;
        let chat = chats.create(&work, Provider::Claude)?;
        Ok(Self {
            chats,
            chat,
            home,
            work,
            path,
            root,
        })
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        command
            .env_clear()
            .env("HOME", self.root.path())
            .env("RUCA_HOME", &self.home)
            .env("PATH", &self.path)
            .current_dir(&self.work)
            .args(["chat", "queue"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null());
        command
    }

    fn send(&self, view: &QueueReview, request: Uuid) -> Command {
        let mut command = self.command();
        command
            .arg("send-all")
            .arg(self.chat.to_string())
            .arg("--version")
            .arg(&view.batch_version)
            .arg("--request-id")
            .arg(request.to_string());
        for card in &view.queue {
            command
                .arg("--item")
                .arg(format!("{}:{}", card.id, card.revision));
        }
        command
    }

    fn settled(&self) -> io::Result<ruca_sessions::chat::Turn> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let mut turns = self.chats.history(self.chat, None, 10)?;
            assert_eq!(turns.len(), 1);
            let turn = turns.pop().unwrap();
            if !matches!(turn.state.as_str(), "queued" | "running") {
                return Ok(turn);
            }
            assert!(Instant::now() < deadline, "Batch did not end: {turn:?}");
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

fn body(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn items(view: &QueueReview) -> Vec<BatchItem> {
    view.queue
        .iter()
        .map(|row| BatchItem {
            id: row.id,
            revision: row.revision,
        })
        .collect()
}

#[test]
fn two_cli_processes_dispatch_one_combined_turn_and_retries_use_the_same_receipt() -> io::Result<()>
{
    let f = Fixture::new()?;
    let request = Uuid::new_v4();
    f.chats
        .options(f.chat, None, Some(Some("stay focused".into())))?;
    let first_key = Uuid::new_v4();
    let first = f
        .chats
        .queue_once(f.chat, first_key, "last after move".into(), &[])?;
    let second = f.chats.queue_add(f.chat, "changed".into())?;
    f.chats.queue_edit(
        f.chat,
        second.id,
        1,
        Some("  🦀 first line\n next line  ".into()),
    )?;
    f.chats
        .queue_add(f.chat, "literal\n\n---\n\nQueued #2".into())?;
    f.chats.queue_move(f.chat, first, 1, None)?;
    let view = f.chats.queue_review(f.chat)?;
    let shown = body(f.command().arg("review").arg(f.chat.to_string()).output()?);
    assert_eq!(shown["batchVersion"], view.batch_version);
    assert_eq!(shown["delivery"]["version"], view.delivery.version);
    let a = f.send(&view, request).spawn()?;
    let b = f.send(&view, request).spawn()?;
    let a = body(a.wait_with_output()?);
    let b = body(b.wait_with_output()?);
    assert_eq!(a["turn"], b["turn"]);
    assert_ne!(a["replayed"], b["replayed"]);
    assert_eq!(a["clientMessageId"], json!(request));
    assert_eq!(
        a["messageIds"],
        json!(view.queue.iter().map(|r| r.id).collect::<Vec<_>>())
    );
    let turn = f.settled()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    let expected = "Queued #1\n\n  🦀 first line\n next line  \n\n---\n\nQueued #2\n\nliteral\n\n---\n\nQueued #2\n\n---\n\nQueued #3\n\nlast after move";
    assert_eq!(turn.prompt, expected);
    assert_eq!(turn.answer, "delivered");
    assert_eq!(
        fs::read_to_string(f.work.join("received"))?,
        format!("Conversation goal:\nstay focused\n\nMessage:\n{expected}")
    );
    assert!(f.chats.queue_list(f.chat)?.is_empty());
    let reopened = Store::at(&f.home)?.chats()?;
    let missing = f.root.path().join("no-worker");
    let saved = reopened.queue_send_all(
        f.chat,
        &view.batch_version,
        &items(&view),
        request,
        &missing,
    )?;
    assert!(saved.replayed && !saved.recovered && !saved.recovery_pending);
    assert_eq!(saved.turn, turn.number);
    assert_eq!(saved.state, "completed");
    assert_eq!(
        reopened.queue_once(f.chat, first_key, "last after move".into(), &[])?,
        first
    );
    for card in &view.queue {
        assert_eq!(
            reopened.queue_send(f.chat, card.id, card.revision, &missing)?,
            turn.number
        );
    }
    assert!(!f.send(&view, Uuid::new_v4()).output()?.status.success());
    assert_eq!(fs::read_to_string(f.work.join("calls"))?, "invoked\n");
    Ok(())
}

#[test]
fn provider_failure_and_cancellation_recover_unsent_cards_without_automatic_redispatch()
-> io::Result<()> {
    for mode in ["FAIL_FIXTURE", "HOLD_FIXTURE"] {
        let f = Fixture::new()?;
        f.chats
            .queue_add(f.chat, format!("🦀 {mode}\n\n---\n\nQueued #2"))?;
        f.chats.queue_add(f.chat, "   exact feedback\n".into())?;
        let view = f.chats.queue_review(f.chat)?;
        let request = Uuid::new_v4();
        let accepted = body(f.send(&view, request).output()?);
        if mode == "HOLD_FIXTURE" {
            let deadline = Instant::now() + Duration::from_secs(15);
            while !f.work.join("waiting").is_file() {
                assert!(Instant::now() < deadline, "Fixture did not start");
                std::thread::sleep(Duration::from_millis(20));
            }
            f.chats.cancel(f.chat)?;
        }
        let finished = f.settled()?;
        assert!(
            matches!(
                finished.state.as_str(),
                "failed" | "interrupted" | "canceled"
            ),
            "{finished:?}"
        );
        let replay = body(f.send(&view, request).output()?);
        assert_eq!(replay["turn"], accepted["turn"]);
        assert_eq!(replay["replayed"], true);
        assert_eq!(replay["recovered"], true);
        let queue = Store::at(&f.home)?.chats()?.queue_review(f.chat)?;
        assert!(queue.delivery.paused);
        assert_eq!(queue.queue.len(), 2);
        for (old, restored) in view.queue.iter().zip(&queue.queue) {
            assert_eq!(old.prompt, restored.prompt);
            assert_ne!(old.id, restored.id);
        }
        assert!(!f.send(&queue, Uuid::new_v4()).output()?.status.success());
        f.chats
            .set_queue_paused(f.chat, false, &queue.delivery.version)?;
        let resumed = f.chats.queue_review(f.chat)?;
        assert!(!f.send(&resumed, Uuid::new_v4()).output()?.status.success());
        assert_eq!(f.chats.queue_list(f.chat)?.len(), 2);
        assert_eq!(fs::read_to_string(f.work.join("calls"))?, "invoked\n");
    }
    Ok(())
}

#[test]
fn a_command_or_an_incomplete_selection_cannot_consume_any_of_the_queue() -> io::Result<()> {
    let f = Fixture::new()?;
    f.chats.queue_add(f.chat, "normal".into())?;
    let command = f.chats.queue_add(f.chat, "/clear".into())?;
    let review = f.chats.queue_review(f.chat)?;
    assert!(!f.send(&review, Uuid::new_v4()).output()?.status.success());
    assert_eq!(
        f.chats.queue_review(f.chat)?.batch_version,
        review.batch_version
    );
    f.chats
        .queue_edit(f.chat, command.id, 1, Some("normal too".into()))?;
    let mut incomplete = f.chats.queue_review(f.chat)?;
    incomplete.queue.pop();
    assert!(
        !f.send(&incomplete, Uuid::new_v4())
            .output()?
            .status
            .success()
    );
    assert!(!f.work.join("calls").exists());
    assert_eq!(f.chats.queue_list(f.chat)?.len(), 2);
    assert!(f.chats.history(f.chat, None, 1)?.is_empty());
    Ok(())
}
