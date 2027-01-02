//! Synthetic Codex cards in a private temporary profile. No provider or
//! session worker is started by these tests.
#[path = "../../../../ruca-sessions/tests/fixtures/codex_question.rs"]
mod codex_question;

use super::*;
use rusqlite::{Connection, params};

const READ: &str = "ruca.agentSession.asyncQuestions";
const SKIP: &str = "agentSession.skipAsyncQuestions";
const STATUS: &str = "agentSession.handoffStatus";
const ALLOW: &str = "--allow-skip-async-questions";
const SHARE: &str = "--share-agent-chat";

fn command(chat: Uuid, command: Chat) -> RuntimeRequest {
    RuntimeRequest::Chat(Box::new(Request { chat, command }))
}

fn turn(db: &Connection, chat: Uuid, worker: Uuid) -> Result<u64> {
    db.execute(
        "INSERT INTO turns(chat,session,prompt,answer,error,state,created)
         VALUES(?,?,'private prompt','private transcript','private error','running',1)",
        params![chat.to_string(), worker.to_string()],
    )?;
    Ok(db.last_insert_rowid() as u64)
}

#[cfg(unix)]
#[tokio::test]
async fn async_questions_reject_changed_context_and_account_without_launching_a_worker()
-> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    Store::new(profile.clone()).add_as(&work, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let local = chats.create(&work, Provider::Codex)?;
    let ordinary = chats.create(&work, Provider::Codex)?;
    chats.add_account(Provider::Codex, "fixture-account", None)?;
    let bound = chats.create_with_account(&work, Provider::Codex, Some("fixture-account"))?;
    let worker = tmp.path().join("ruca-session");
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700))?;
    fs::write(
        &worker,
        "#!/bin/sh\necho unexpected > \"$0.launched\"\nexit 1\n",
    )?;
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700))?;
    let link = profile.join("control");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--chat-session-worker")
        .arg(&worker)
        .arg("--control-agent-chat")
        .arg(local.to_string())
        .arg(ALLOW)
        .arg(local.to_string())
        .arg("--control-agent-chat")
        .arg(ordinary.to_string())
        .arg(SHARE)
        .arg(bound.to_string())
        .arg(ALLOW)
        .arg(bound.to_string());
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let base = |chat| json!({"sessionId":chat});
    assert_eq!(
        peer.call(READ, base(ordinary)).await?["error"]["code"],
        "permission_denied"
    );
    let number = turn(&db, local, Uuid::new_v4())?;
    let card = codex_question::seed(&chats, &db, local, number, "First question?", &[])?;
    let other = turn(&db, bound, Uuid::new_v4())?;
    db.execute(
        "UPDATE turns SET state='completed',finished=2 WHERE number=?",
        [other],
    )?;
    let account_card = codex_question::seed(&chats, &db, bound, other, "Other question?", &[])?;
    assert_eq!(
        result(&mut peer, READ, base(local)).await?["card"],
        json!(card)
    );
    let selected = result(&mut peer, READ, base(bound)).await?;
    assert_eq!(selected["card"], json!(account_card));
    assert!(!selected.to_string().contains("fixture-account"));
    db.execute_batch("CREATE TABLE IF NOT EXISTS chat_context_clears(
        request TEXT PRIMARY KEY,chat TEXT NOT NULL,version TEXT NOT NULL,after_turn INTEGER NOT NULL,UNIQUE(chat,after_turn))")?;
    db.execute(
        "INSERT INTO chat_context_clears(request,chat,version,after_turn) VALUES(?,?,'reset',?)",
        params![Uuid::new_v4().to_string(), local.to_string(), number],
    )?;
    assert_eq!(
        peer.call(SKIP, json!({"sessionId":local,"itemId":card.item_id}))
            .await?["ok"],
        false
    );
    chats.remove_account(Provider::Codex, "fixture-account")?;
    chats.add_account(Provider::Codex, "fixture-account", None)?;
    assert_eq!(
        peer.call(READ, base(bound)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            SKIP,
            json!({"sessionId":bound,"itemId":account_card.item_id})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert!(sessions.list()?.is_empty());
    assert!(!worker.with_extension("launched").exists());
    Ok(())
}

#[tokio::test]
async fn async_questions_only_skip_the_last_reviewed_card_without_answering_or_sending()
-> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    let store = Store::new(profile.clone());
    store.add_as(&work, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let chat = chats.create(&work, Provider::Codex)?;
    let other = chats.create(&work, Provider::Codex)?;
    let hidden = chats.create(&work, Provider::Codex)?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let worker = Uuid::new_v4();
    let number = turn(&db, chat, worker)?;
    let first = codex_question::seed(
        &chats,
        &db,
        chat,
        number,
        "Which layout?",
        &["List", "Grid"],
    )?;
    let target = json!({"sessionId":chat});
    let skip = |item: &str| json!({"sessionId":chat,"itemId":item});
    let link = profile.join("access");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            (SHARE, Path::new(&chat.to_string())),
            (SHARE, Path::new(&other.to_string())),
            (ALLOW, Path::new(&chat.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;

    let owner = result(&mut peer, STATUS, target.clone()).await?;
    assert_eq!(owner["canSkipAsyncQuestions"], true);
    assert!(!owner.to_string().contains("Which layout?"));
    assert_eq!(
        result(&mut peer, STATUS, json!({"sessionId":other})).await?["canSkipAsyncQuestions"],
        false
    );
    for (method, body) in [(READ, target.clone()), (SKIP, skip(&first.item_id))] {
        assert_eq!(
            phone.call(method, body.clone()).await?["error"]["code"],
            "permission_denied"
        );
        for id in [other, hidden] {
            let mut wrong = body.clone();
            wrong["sessionId"] = json!(id);
            assert_eq!(
                peer.call(method, wrong).await?["error"]["code"],
                "permission_denied"
            );
        }
    }
    for method in [
        "agentSession.currentRequests",
        "ruca.agentSession.questions",
        "ruca.agentSession.approvals",
    ] {
        assert_eq!(
            peer.call(method, target.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    for (method, body) in [
        (READ, json!({"sessionId":chat,"worktreeId":"wrong"})),
        (SKIP, target.clone()),
        (SKIP, skip("invalid")),
        (
            SKIP,
            json!({"sessionId":chat,"itemId":first.item_id,"answer":"Grid"}),
        ),
        (
            SKIP,
            json!({"sessionId":chat,"itemId":first.item_id,"all":true}),
        ),
    ] {
        assert_eq!(
            peer.call(method, body).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        peer.call(SKIP, skip(&first.item_id)).await?["error"]["code"],
        "question_changed"
    );
    let listed = inspect(
        Offer::read_file(&link)?,
        command(chat, Chat::AsyncQuestions {}),
    )
    .await?;
    let view = &listed["result"];
    assert_eq!(
        view,
        &json!({
            "sessionId":chat, "worktreeId":owner["worktreeId"], "provider":"codex",
            "createdMs":owner["createdMs"], "card":first,
        })
    );
    let wire = view.to_string();
    assert!(
        !wire.contains("private")
            && !wire.contains(&worker.to_string())
            && !wire.contains(work.to_str().unwrap())
    );

    let next = codex_question::seed(&chats, &db, chat, number, "Where next?", &["Here", "There"])?;
    assert_ne!(first.item_id, next.item_id);
    assert_eq!(peer.call(SKIP, skip(&first.item_id)).await?["ok"], false);
    assert_eq!(
        peer.call(SKIP, skip(&next.item_id)).await?["error"]["code"],
        "question_changed"
    );
    let current = result(&mut peer, READ, target.clone()).await?;
    assert_eq!(current["card"], json!(next));
    assert_eq!(
        peer.call(SKIP, skip(&first.item_id)).await?["error"]["code"],
        "question_changed"
    );
    // Two separate invocations must work, including a retry after a lost
    // response and an intervening refresh with no pending card.
    for _ in 0..2 {
        let reply = inspect(
            Offer::read_file(&link)?,
            command(
                chat,
                Chat::SkipAsyncQuestions {
                    item_id: next.item_id.clone(),
                },
            ),
        )
        .await?;
        assert_eq!(reply["result"], json!({"ok":true}), "{reply}");
        assert_eq!(
            result(&mut peer, READ, target.clone()).await?["card"],
            Value::Null
        );
    }
    let kept: bool = db.query_row(
        "SELECT count(*)=1 AND state='running' AND session=? AND prompt='private prompt'
        AND answer='private transcript' AND error='private error' FROM turns WHERE chat=?",
        params![worker.to_string(), chat.to_string()],
        |r| r.get(0),
    )?;
    assert!(kept);
    assert_eq!(
        db.query_row("SELECT count(*) FROM chat_prompts", [], |r| r
            .get::<_, u64>(0))?,
        0
    );
    assert!(sessions.list()?.is_empty());
    let sensitive = codex_question::seed(
        &chats,
        &db,
        chat,
        number,
        "Which account?",
        &["Authorization: Bearer hidden-sample-test-value"],
    )?;
    let refused = peer.call(READ, target).await?;
    assert_eq!(refused["error"]["code"], "question_private");
    assert!(!refused.to_string().contains("hidden-sample-test-value"));
    assert_eq!(
        peer.call(SKIP, skip(&sensitive.item_id)).await?["error"]["code"],
        "question_changed"
    );
    assert_eq!(chats.async_questions(chat)?, Some(sensitive));
    Ok(())
}

#[tokio::test]
async fn async_questions_recheck_host_grant_worker_and_registration_before_skipping() -> Result<()>
{
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    let store = Store::new(profile.clone());
    store.add_as(&work, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let chat = chats.create(&work, Provider::Codex)?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let worker = Uuid::new_v4();
    let number = turn(&db, chat, worker)?;
    let card = codex_question::seed(&chats, &db, chat, number, "Continue?", &[])?;
    let id = chat.to_string();
    let grants = [(SHARE, Path::new(&id)), (ALLOW, Path::new(&id))];
    let start_host = |name: &str, grants: &[(&str, &Path)]| {
        start(
            &profile,
            "127.0.0.1:0",
            &profile.join(name),
            None,
            false,
            grants,
        )
    };
    let base = json!({"sessionId":chat});
    let skip = json!({"sessionId":chat,"itemId":card.item_id});
    let host = start_host("first", &grants)?;
    let mut peer = Peer::open(&profile.join("first")).await?;
    assert_eq!(
        result(&mut peer, READ, base.clone()).await?["card"],
        json!(card)
    );
    drop((peer, host));
    let host = start_host("ordinary", &grants[..1])?;
    let mut peer = Peer::open(&profile.join("ordinary")).await?;
    assert_eq!(
        peer.call(READ, base.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(SKIP, skip.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert!(
        inspect(
            Offer::read_file(&profile.join("ordinary"))?,
            command(chat, Chat::AsyncQuestions {})
        )
        .await
        .is_err()
    );
    drop((peer, host));

    let _host = start_host("second", &grants)?;
    let mut peer = Peer::open(&profile.join("second")).await?;
    assert_eq!(
        peer.call(SKIP, skip.clone()).await?["error"]["code"],
        "question_changed"
    );
    assert_eq!(
        result(&mut peer, READ, base.clone()).await?["card"],
        json!(card)
    );
    db.execute(
        "UPDATE turns SET session=? WHERE number=?",
        params![Uuid::new_v4().to_string(), number],
    )?;
    assert_eq!(peer.call(SKIP, skip.clone()).await?["ok"], false);
    db.execute(
        "UPDATE turns SET session=? WHERE number=?",
        params![worker.to_string(), number],
    )?;
    assert_eq!(
        result(&mut peer, READ, base.clone()).await?["card"],
        json!(card)
    );
    store.remove(&work)?;
    store.add_as(&work, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(SKIP, skip).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(READ, base).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
