use super::{peer::Peer, *};
use ruca_remote::RuntimeRequest;
use serde_json::json;

const READ: &str = "workspaceCleanup.orcaChatHistoryDiskUsage";
const OLD_CHATS: &str = "ruca.cleanup.oldChats";

#[tokio::test]
async fn old_chat_inventory_is_runtime_only_aggregate_only_and_independently_granted() -> Result<()>
{
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let cwd = tmp.path().join("private folder");
    fs::create_dir(&cwd)?;
    let chats = ruca_sessions::Store::at(&home)?.chats()?;
    let id = chats.create(&cwd, ruca_sessions::chat::Provider::Codex)?;
    let ordinary = home.join("ordinary");
    let host = grant(&home, &ordinary, &home.join("phone"))?;
    let mut reader = Peer::open(&ordinary).await?;
    assert_eq!(
        reader.call(OLD_CHATS, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert!(
        inspect(
            Offer::read_file(&ordinary)?,
            RuntimeRequest::CleanupOldChats
        )
        .await
        .is_err()
    );
    drop(reader);
    drop(host);

    let link = home.join("runtime");
    let mobile = home.join("mobile");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-old-chat-inventory");
    let _host = start_command(command, &home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut reader = Peer::open(&link).await?;
    let phone = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?;
    let mut phone = Peer::authenticate(phone, false).await?;
    assert_eq!(
        phone.call(OLD_CHATS, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        reader.call(READ, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    for invalid in [
        json!({"path":cwd}),
        json!({"chat":id}),
        json!({"delete":true}),
        json!([]),
    ] {
        assert_eq!(
            reader.call(OLD_CHATS, invalid).await?["error"]["code"],
            "invalid_params"
        );
    }
    let report = inspect(Offer::read_file(&link)?, RuntimeRequest::CleanupOldChats).await?;
    assert_eq!(
        report["result"],
        json!({"unregistered":0,"protected":1,"unknown":0}),
        "{report}"
    );
    assert_eq!(chats.info(id)?.id, id);
    Ok(())
}

fn grant(home: &Path, link: &Path, mobile: &Path) -> Result<Host> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-chat-history-usage");
    start_command(command, home, "127.0.0.1:0", link, Some(mobile), &[])
}

#[tokio::test]
async fn chat_history_usage_survives_unobserved_sqlite_checkpoints_and_reopens() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let sessions = ruca_sessions::Store::at(&home)?;
    let root = home.join("sessions");
    let main = root.join("chats.sqlite3");
    let wal = root.join("chats.sqlite3-wal");
    let shm = root.join("chats.sqlite3-shm");
    let mut chats = sessions.chats()?;
    let first = chats.create(tmp.path(), ruca_sessions::chat::Provider::Claude)?;
    let link = home.join("runtime");
    let _host = grant(&home, &link, &home.join("mobile"))?;
    let mut peer = Peer::open(&link).await?;
    for _ in 0..3 {
        let expected = main.metadata()?.len() + wal.metadata()?.len();
        assert!(wal.metadata()?.len() > 0 && shm.is_file());
        let report = peer.call(READ, json!({})).await?;
        assert_eq!(report["result"], json!({"bytes":expected}), "{report}");
        // Hold only the test WAL so its file number cannot be reused. Never
        // poll the host during the interval with no journal or shared index.
        #[cfg(unix)]
        let old = fs::File::open(&wal)?;
        drop(chats);
        assert!(!wal.exists() && !shm.exists());
        chats = sessions.chats()?;
        assert_eq!(chats.info(first)?.id, first);
        chats.create(tmp.path(), ruca_sessions::chat::Provider::Codex)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_ne!(old.metadata()?.ino(), wal.metadata()?.ino());
        }
    }
    let report = inspect(
        Offer::read_file(&link)?,
        RuntimeRequest::CleanupChatHistoryUsage,
    )
    .await?;
    assert_eq!(
        report["result"],
        json!({"bytes":main.metadata()?.len()+wal.metadata()?.len()})
    );
    Ok(())
}

#[tokio::test]
async fn chat_history_usage_requires_its_own_runtime_grant_and_reports_only_the_main_and_wal_bytes()
-> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let cwd = tmp.path().join("worktree");
    fs::create_dir(&cwd)?;
    let catalog = Store::new(home.clone());
    catalog.add_as(&cwd, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&home)?.chats()?;
    let chat = chats.create(&cwd, ruca_sessions::chat::Provider::Codex)?;
    let parent = home.join("sessions");
    let main = parent.join("chats.sqlite3");
    let wal = parent.join("chats.sqlite3-wal");
    let shm = parent.join("chats.sqlite3-shm");
    assert!(wal.is_file() && shm.is_file());
    let bytes = || -> Result<u64> { Ok(main.metadata()?.len() + wal.metadata()?.len()) };
    let read = home.join("ordinary");
    let readonly = start(
        &home,
        "127.0.0.1:0",
        &read,
        None,
        false,
        &[("--share-cleanup-worktree", &cwd)],
    )?;
    let mut peer = Peer::open(&read).await?;
    assert_eq!(
        peer.call(READ, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert!(
        inspect(
            Offer::read_file(&read)?,
            RuntimeRequest::CleanupChatHistoryUsage
        )
        .await
        .is_err()
    );
    drop(peer);
    drop(readonly);

    let link = home.join("link");
    let mobile = home.join("mobile");
    let host = grant(&home, &link, &mobile)?;
    let mut peer = Peer::open(&link).await?;
    let ticket = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?;
    let mut phone = Peer::authenticate(ticket, false).await?;
    assert_eq!(
        phone.call(READ, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    for p in [
        json!({"path":main}),
        json!({"worktree":cwd}),
        json!({"chat":chat}),
        json!({"host":"other"}),
        json!([]),
    ] {
        assert_eq!(peer.call(READ, p).await?["error"]["code"], "invalid_params");
    }
    let expected = bytes()?;
    let response = inspect(
        Offer::read_file(&link)?,
        RuntimeRequest::CleanupChatHistoryUsage,
    )
    .await?;
    assert_eq!(response["result"], json!({"bytes":expected}));
    assert_eq!(bytes()?, expected);
    assert_eq!(
        peer.call("workspaceCleanup.scan", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    chats.create(&cwd, ruca_sessions::chat::Provider::Claude)?;
    assert_eq!(
        peer.call(READ, json!({})).await?["result"],
        json!({"bytes":bytes()?})
    );
    drop(phone);
    drop(peer);
    drop(host);
    let after = home.join("revoked");
    let _restart = start(&home, "127.0.0.1:0", &after, None, false, &[])?;
    let mut peer = Peer::open(&after).await?;
    assert_eq!(
        peer.call(READ, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn chat_history_usage_does_not_initialize_a_missing_journal() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    fs::create_dir(&home)?;
    let link = home.join("runtime");
    let _host = grant(&home, &link, &home.join("mobile"))?;
    let root = home.join("sessions");
    let had_session_dir = root.exists();
    assert!(!root.join("chats.sqlite3").exists());
    for _ in 0..2 {
        let r = inspect(
            Offer::read_file(&link)?,
            RuntimeRequest::CleanupChatHistoryUsage,
        )
        .await?;
        assert_eq!(r["result"], json!({"bytes":0}), "{r}");
    }
    assert_eq!(root.exists(), had_session_dir);
    assert!(!root.join("chats.sqlite3").exists());
    assert!(!root.join("chats.sqlite3-wal").exists());
    Ok(())
}
