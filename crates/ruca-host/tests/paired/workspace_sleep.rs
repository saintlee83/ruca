use super::{bots::result, peer::Peer, *};
use ruca_remote::{RuntimeRequest, SleepAction};
use ruca_sessions::{
    Session, State, Uuid,
    chat::{Chats, Provider},
};
use rusqlite::{Connection, params};
use serde_json::json;

const PREVIEW: &str = "ruca.worktree.sleepPreview";
const APPLY: &str = "worktree.sleep";
const SAVED_PROMPT: &str = "review-token-32a415e6-4d44";
const SAVED_REPLY: &str = "result-token-f25d7c82-8373";

struct Pty(Session);
impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.0.stop();
        let _ = self.0.wait_stopped(Instant::now() + Duration::from_secs(3));
    }
}

fn launch(store: &ruca_sessions::Store, cwd: &Path) -> Result<Pty> {
    Ok(Pty(store.start(
        cwd,
        &[
            "/bin/sh".into(),
            "-c".into(),
            "echo ready; exec sleep 90".into(),
        ],
        &std::env::current_exe()?,
    )?))
}

async fn request(
    link: &Path,
    root: &Path,
    action: SleepAction,
    mark_chats_asleep: bool,
) -> Result<Value> {
    inspect(
        Offer::read_file(link)?,
        RuntimeRequest::WorktreeSleep {
            worktree: root.to_str().unwrap().into(),
            action,
            mark_chats_asleep,
        },
    )
    .await
}

fn idle(chats: &Chats, db: &Connection, root: &Path) -> Result<Uuid> {
    let chat = chats.create(root, Provider::Codex)?;
    db.execute(
        "UPDATE chats SET thread=? WHERE id=?",
        params![Uuid::new_v4().to_string(), chat.to_string()],
    )?;
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,answer,created,finished)
        VALUES(?,?,?,'completed',?,10,20)",
        params![
            chat.to_string(),
            Uuid::new_v4().to_string(),
            SAVED_PROMPT,
            SAVED_REPLY
        ],
    )?;
    Ok(chat)
}

#[tokio::test]
async fn workspace_sleep_is_limited_to_approved_ptys_and_replays_the_receipt() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("work");
    let foreign = tmp.path().join("unrelated");
    let catalog = Store::new(home.clone());
    for path in [&root, &foreign] {
        fs::create_dir(path)?;
        catalog.add_as(path, ProjectKind::Folder)?;
    }
    let sessions = ruca_sessions::Store::at(&home)?;
    let first = launch(&sessions, &root)?;
    let second = launch(&sessions, &root)?;
    let other = launch(&sessions, &foreign)?;
    let mut selected = [first.0.id(), second.0.id()];
    selected.sort_unstable();
    let wrong = home.join("stop-scope");
    let stop_host = start(
        &home,
        "127.0.0.1:0",
        &wrong,
        None,
        false,
        &[("--stop-terminal-set", &root)],
    )?;
    assert!(
        request(&wrong, &root, SleepAction::Preview, false)
            .await
            .is_err()
    );
    drop(stop_host);

    let link = home.join("runtime");
    let mobile = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--sleep-worktree", &root)],
    )?;
    let preview = request(&link, &root, SleepAction::Preview, false).await?["result"].clone();
    assert_eq!(preview["phase"], "ready", "{preview}");
    assert_eq!(preview["livePtyIds"], json!(selected));
    assert_eq!(preview["chatIds"], json!([]));
    assert_eq!(preview["keepHistory"], true);
    let key: Uuid = serde_json::from_value(preview["approval"].clone())?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(PREVIEW, json!({"worktree":root})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        result(&mut peer, PREVIEW, json!({"worktree":root})).await?,
        preview
    );
    for (method, args, code) in [
        (APPLY, json!({"worktree":root}), "invalid_params"),
        (
            APPLY,
            json!({"worktree":root,"approval":key,"chatIds":[Uuid::new_v4()]}),
            "invalid_params",
        ),
        (
            APPLY,
            json!({"worktree":root,"approval":key,"markChatsAsleep":"false"}),
            "invalid_params",
        ),
        (
            APPLY,
            json!({"worktree":root,"approval":key,"markChatsAsleep":true}),
            "permission_denied",
        ),
        (
            APPLY,
            json!({"worktree":foreign,"approval":key}),
            "permission_denied",
        ),
        (
            APPLY,
            json!({"worktree":root,"approval":Uuid::new_v4()}),
            "permission_denied",
        ),
        (
            "terminal.stop",
            json!({"worktree":root,"approval":key}),
            "permission_denied",
        ),
    ] {
        assert_eq!(peer.call(method, args).await?["error"]["code"], code);
    }
    let late = launch(&sessions, &root)?;
    assert_eq!(
        request(&link, &root, SleepAction::Apply(key), false).await?["error"]["code"],
        "terminal_stop_pty_set_mismatch"
    );
    for session in [&first, &second, &other, &late] {
        assert_eq!(session.0.info()?.state, State::Running);
    }
    drop(late);
    let mut receipt =
        request(&link, &root, SleepAction::Apply(key), false).await?["result"].clone();
    assert_eq!(receipt["phase"], "sleeping", "{receipt}");
    assert_eq!(receipt["stoppedPtyIds"], json!(selected));
    assert_eq!(receipt["postStopVerified"], true);
    assert_eq!(receipt["receipts"], json!([]));
    assert_eq!(receipt["replayed"], false);
    for session in [&first, &second] {
        assert_eq!(session.0.info()?.state, State::Stopped);
        assert!(String::from_utf8_lossy(&session.0.transcript()?).contains("ready"));
    }
    let replacement = launch(&sessions, &root)?;
    receipt["replayed"] = true.into();
    assert_eq!(
        request(&link, &root, SleepAction::Apply(key), false).await?["result"],
        receipt
    );
    assert_eq!(
        request(&link, &root, SleepAction::Preview, false).await?["result"],
        receipt
    );
    assert_eq!(
        request(&link, &root, SleepAction::Cancel(key), false).await?["error"]["code"],
        "worktree_sleep_committed"
    );
    assert_eq!(replacement.0.info()?.state, State::Running);
    assert_eq!(other.0.info()?.state, State::Running);
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        request(&link, &root, SleepAction::Apply(key), false).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn workspace_sleep_cancel_and_path_replacement_leave_the_pty_running() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&root)?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&home)?;
    let terminal = launch(&sessions, &root)?;
    let link = home.join("runtime");
    let host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--sleep-worktree", &root)],
    )?;
    let preview = request(&link, &root, SleepAction::Preview, false).await?;
    let key = serde_json::from_value(preview["result"]["approval"].clone())?;
    let canceled = request(&link, &root, SleepAction::Cancel(key), false).await?;
    assert_eq!(canceled["result"]["phase"], "canceled");
    assert_eq!(canceled["result"]["applied"], false);
    assert_eq!(
        request(&link, &root, SleepAction::Cancel(key), false).await?["result"]["replayed"],
        true
    );
    assert_eq!(
        request(&link, &root, SleepAction::Apply(key), false).await?["error"]["code"],
        "worktree_sleep_canceled"
    );
    assert_eq!(terminal.0.info()?.state, State::Running);
    drop(host);
    let next = home.join("runtime-next");
    let _next = start(
        &home,
        "127.0.0.1:0",
        &next,
        None,
        false,
        &[("--sleep-worktree", &root)],
    )?;
    assert_eq!(
        request(&next, &root, SleepAction::Apply(key), false).await?["error"]["code"],
        "permission_denied"
    );
    let fresh = request(&next, &root, SleepAction::Preview, false).await?;
    let new_key = serde_json::from_value(fresh["result"]["approval"].clone())?;
    fs::rename(&root, tmp.path().join("old-work"))?;
    fs::create_dir(&root)?;
    assert_eq!(
        request(&next, &root, SleepAction::Apply(new_key), false).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(terminal.0.info()?.state, State::Running);
    Ok(())
}

#[tokio::test]
async fn workspace_sleep_marks_only_idle_selected_chats_and_excludes_an_active_provider()
-> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("work");
    let bin = tmp.path().join("bin");
    fs::create_dir(&root)?;
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    Store::new(profile.clone()).add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let shell = launch(&sessions, &root)?;
    let chats = sessions.chats()?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let selected = idle(&chats, &db, &root)?;
    let other = idle(&chats, &db, &root)?;
    let active = chats.create(&root, Provider::Claude)?;
    let worker = bin.join("ruca-session");
    let provider = bin.join("claude");
    // Reuse the integration test's two detached worker entry points. This
    // local provider never connects to an external service.
    fs::write(&worker, "#!/bin/sh\nexec \"$RUCA_TEST_SESSION\" \"$@\"\n")?;
    fs::write(
        &provider,
        "#!/bin/sh\ncat >/dev/null\ntouch waiting\nexec sleep 45\n",
    )?;
    for file in [&worker, &provider] {
        fs::set_permissions(file, fs::Permissions::from_mode(0o700))?;
    }
    let link = profile.join("runtime");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.env(
        "PATH",
        std::env::join_paths([bin.as_path(), Path::new("/bin"), Path::new("/usr/bin")])?,
    )
    .env("RUCA_TEST_SESSION", std::env::current_exe()?)
    .arg("--sleep-worktree")
    .arg(&root)
    .arg("--sleep-worktree-chat")
    .arg(selected.to_string())
    .arg("--control-agent-chat")
    .arg(active.to_string())
    .arg("--chat-session-worker")
    .arg(&worker);
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let preview = request(&link, &root, SleepAction::Preview, true).await?["result"].clone();
    assert_eq!(preview["chatIds"], json!([selected]), "{preview}");
    assert_eq!(preview["livePtyIds"], json!([shell.0.id()]));
    let original_thread = chats.thread(selected)?.unwrap();
    let check_metadata = |value: &Value| {
        // worktreeId contains the canonical path, including /private on macOS.
        let encoded = value.to_string();
        for hidden in [
            SAVED_PROMPT,
            SAVED_REPLY,
            &original_thread,
            &other.to_string(),
            &active.to_string(),
        ] {
            assert!(
                !encoded.contains(hidden),
                "Unexpected chat content in {value}"
            );
        }
    };
    check_metadata(&preview);
    let key: Uuid = serde_json::from_value(preview["approval"].clone())?;
    assert_eq!(
        request(&link, &root, SleepAction::Apply(key), false).await?["error"]["code"],
        "worktree_sleep_chat_selection_mismatch"
    );
    assert_eq!(
        peer.call(APPLY, json!({"worktree":root,"approval":key}))
            .await?["error"]["code"],
        "worktree_sleep_chat_selection_mismatch"
    );
    let active_turn = result(
        &mut peer,
        "agentSession.send",
        json!({"sessionId":active,"requestId":Uuid::new_v4(),"prompt":"wait"}),
    )
    .await?;
    let until = Instant::now() + Duration::from_secs(8);
    while !root.join("waiting").exists() {
        anyhow::ensure!(
            Instant::now() < until,
            "Provider did not start: {active_turn}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let turn = chats.history(active, None, 1)?.pop().unwrap();
    let provider = Pty(sessions.open(turn.session)?);
    assert_eq!(turn.state, "running");

    // Stage the chat change first. A failed PTY writer must discard that
    // mark and leave the same approval available for a safe retry.
    let mut blocked = Connection::open(
        profile
            .join("sessions")
            .join(shell.0.id().to_string())
            .join("session.sqlite3"),
    )?;
    let writer = blocked.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    assert_eq!(
        request(&link, &root, SleepAction::Apply(key), true).await?["error"]["code"],
        "terminal_liveness_unavailable"
    );
    drop(writer);
    assert!(chats.sleeping_chats()?.is_empty());
    assert_eq!(shell.0.info()?.state, State::Running);
    assert_eq!(
        request(&link, &root, SleepAction::Preview, true).await?["result"],
        preview
    );
    let receipt = request(&link, &root, SleepAction::Apply(key), true).await?["result"].clone();
    assert_eq!(receipt["phase"], "sleeping", "{receipt}");
    assert_eq!(receipt["stoppedPtyIds"], json!([shell.0.id()]));
    assert_eq!(
        receipt["receipts"],
        json!([{"executionHostId":"local","stoppedSessionIds":[selected]}])
    );
    assert_eq!(receipt["chatFailed"], false);
    check_metadata(&receipt);
    assert_eq!(shell.0.info()?.state, State::Stopped);
    assert_eq!(provider.0.info()?.state, State::Running);
    assert_eq!(chats.history(active, None, 1)?[0].state, "running");
    let saved = chats.history(selected, None, 1)?;
    assert_eq!(saved[0].prompt, SAVED_PROMPT);
    assert_eq!(saved[0].answer, SAVED_REPLY);
    assert_eq!(chats.sleeping_chats()?[0].conversation.id, selected);
    let visible = chats.list()?;
    assert_eq!(visible.len(), 2);
    for id in [other, active] {
        assert!(visible.iter().any(|chat| chat.id == id));
    }
    assert!(chats.wake_chat(selected)?);
    assert_eq!(
        request(&link, &root, SleepAction::Apply(key), true).await?["result"]["replayed"],
        true
    );
    assert!(chats.sleeping_chats()?.is_empty());
    assert_eq!(provider.0.info()?.state, State::Running);
    Ok(())
}

#[tokio::test]
async fn workspace_sleep_rechecks_chat_versions_and_accepts_chat_only_workspaces() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("project");
    fs::create_dir(&root)?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&home)?;
    let chats = sessions.chats()?;
    let db = Connection::open(home.join("sessions/chats.sqlite3"))?;
    let changed = idle(&chats, &db, &root)?;
    let quiet = idle(&chats, &db, &root)?;
    let shell = launch(&sessions, &root)?;
    let grant = |link: &Path, id: Uuid| {
        start(
            &home,
            "127.0.0.1:0",
            link,
            None,
            false,
            &[
                ("--sleep-worktree", &root),
                ("--sleep-worktree-chat", Path::new(&id.to_string())),
            ],
        )
    };
    let link = home.join("runtime");
    let host = grant(&link, changed)?;
    let preview = request(&link, &root, SleepAction::Preview, true).await?;
    let key = serde_json::from_value(preview["result"]["approval"].clone())?;
    chats.queue_add(changed, "new work".into())?;
    assert_eq!(
        request(&link, &root, SleepAction::Apply(key), true).await?["error"]["code"],
        "worktree_sleep_chat_changed"
    );
    assert_eq!(shell.0.info()?.state, State::Running);
    assert_eq!(chats.queue_list(changed)?.len(), 1);
    assert!(chats.sleeping_chats()?.is_empty());
    drop(host);
    drop(shell);
    let next = home.join("next");
    let _chat_only = grant(&next, quiet)?;
    let plan = request(&next, &root, SleepAction::Preview, true).await?;
    let fresh = serde_json::from_value(plan["result"]["approval"].clone())?;
    let applied = request(&next, &root, SleepAction::Apply(fresh), true).await?;
    assert_eq!(applied["result"]["stoppedPtyIds"], json!([]));
    assert_eq!(
        applied["result"]["receipts"][0]["stoppedSessionIds"],
        json!([quiet])
    );
    assert_eq!(chats.list()?[0].id, changed);
    chats.queue_add(quiet, "wake".into())?;
    assert_eq!(chats.list()?.len(), 2);
    assert!(chats.sleeping_chats()?.is_empty());
    Ok(())
}
