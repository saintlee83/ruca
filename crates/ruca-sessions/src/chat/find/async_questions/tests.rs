use super::*;
use crate::Store;
use serde_json::{Value, json};

const THREAD: &str = "c501d545-17ca-4d46-9462-e26bb7879819";

struct Fixture {
    _temp: tempfile::TempDir,
    chats: Chats,
    id: Uuid,
    worker: Uuid,
    number: u64,
}

impl Fixture {
    fn new(account: bool) -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let chats = Store::at(&temp.path().join("profile"))?.chats()?;
        let id = if account {
            chats.add_account(Provider::Codex, "chosen", None)?;
            chats.create_with_account(temp.path(), Provider::Codex, Some("chosen"))?
        } else {
            chats.create(temp.path(), Provider::Codex)?
        };
        chats
            .db
            .execute(
                "UPDATE chats SET thread=? WHERE id=?",
                [THREAD, &id.to_string()],
            )
            .map_err(db_err)?;
        let worker = Uuid::new_v4();
        chats.db.execute("INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'running','first',1)",
            params![id.to_string(),worker.to_string()]).map_err(db_err)?;
        let number = chats.db.last_insert_rowid() as u64;
        Ok(Self {
            _temp: temp,
            chats,
            id,
            worker,
            number,
        })
    }
    fn recorder(&self) -> io::Result<Recorder> {
        Recorder::open(&self.chats, self.id, self.worker, THREAD)
    }
    fn seed(&self) -> io::Result<Card> {
        self.recorder()?.completed(&self.chats, &event("item"))?;
        Ok(self.chats.async_questions(self.id)?.unwrap())
    }
}

fn event(id: &str) -> Value {
    json!({"threadId":THREAD,"turnId":"t","item":{"type":"agentMessage","id":id,
        "delivery":"async","questions":[{"title":"Which?\nChoose one.","options":["A","B"]}]}})
}

#[test]
fn only_the_newest_unchanged_item_can_be_skipped_even_across_reopens() -> io::Result<()> {
    let f = Fixture::new(false)?;
    let chat = f.id;
    let target = Target::capture(&f.chats, chat)?;
    let first = f.seed()?;
    let other = f.chats.store.chats()?;
    assert_eq!(other.async_questions(chat)?.unwrap(), first);
    let mut recorder = f.recorder()?;
    recorder.completed(&f.chats, &event("item"))?;
    assert_eq!(target.async_questions(&f.chats)?.unwrap(), first);
    recorder.completed(&f.chats, &event("next"))?;
    let second = other.async_questions(chat)?.unwrap();
    assert_ne!(first.item_id, second.item_id);
    assert!(
        target
            .skip_async_questions(&f.chats, &first.item_id)
            .is_err()
    );
    assert!(other.has_async_questions(chat)?);
    assert!(other.skip_async_questions(chat, &second.item_id)?);
    assert!(!target.skip_async_questions(&f.chats, &second.item_id)?);
    assert!(!f.chats.has_async_questions(chat)?);
    assert!(f.chats.async_questions(chat)?.is_none());
    // Late provider duplicates cannot undo the skip.
    f.recorder()?.completed(&f.chats, &event("item"))?;
    f.recorder()?.completed(&f.chats, &event("next"))?;
    assert!(other.async_questions(chat)?.is_none());
    recorder.completed(&f.chats, &event("last"))?;
    assert!(other.skip_async_questions(chat, &second.item_id).is_err());
    let latest = other.async_questions(chat)?.unwrap();
    assert_ne!(second.item_id, latest.item_id);
    assert!(f.chats.queue_list(chat)?.is_empty());
    Ok(())
}

#[test]
fn malformed_items_and_ordinary_messages_never_replace_a_question() -> io::Result<()> {
    let f = Fixture::new(false)?;
    let first = f.seed()?;
    let mut tracker = f.recorder()?;
    for (i, (key, value)) in [
        ("id", json!(" ")),
        ("id", json!("x".repeat(513))),
        ("type", json!("commandExecution")),
        ("type", json!("tool/requestUserInput")),
        ("delivery", json!("sync")),
        ("status", json!("inProgress")),
        ("questions", json!([])),
        ("questions", json!([{"title":""}])),
        ("questions", json!([{"title":"x".repeat(4097)}])),
        ("questions", json!([{"title":"ok","options":[""]}])),
        (
            "questions",
            json!([{"title":"ok","options":[{"label":"invalid"}]}]),
        ),
        ("questions", json!(vec![json!({"title":"ok"}); 17])),
        (
            "questions",
            json!(vec![json!({"title":"x".repeat(4096)}); 9]),
        ),
        ("questions", json!([{"title":"ok","options":vec!["x";17]}])),
        ("questions", json!([{"title":"bad\u{202e}text"}])),
    ]
    .into_iter()
    .enumerate()
    {
        let mut candidate = event(&i.to_string());
        candidate["item"][key] = value;
        tracker.completed(&f.chats, &candidate)?;
        assert_eq!(
            f.chats.async_questions(f.id)?.as_ref(),
            Some(&first),
            "{key}"
        );
    }
    let mut wrong = event("other");
    wrong["threadId"] = json!("another");
    tracker.completed(&f.chats, &wrong)?;
    assert_eq!(f.chats.async_questions(f.id)?.unwrap(), first);
    Ok(())
}

#[test]
fn a_replaced_session_account_or_conversation_loses_its_old_key() -> io::Result<()> {
    let f = Fixture::new(true)?;
    let first = f.seed()?;
    let check = || -> io::Result<()> {
        assert!(f.chats.async_questions(f.id)?.is_none());
        assert!(f.chats.skip_async_questions(f.id, &first.item_id).is_err());
        Ok(())
    };
    f.chats
        .db
        .execute(
            "UPDATE turns SET session=? WHERE number=?",
            params![Uuid::new_v4().to_string(), f.number],
        )
        .map_err(db_err)?;
    check()?;
    f.chats
        .db
        .execute(
            "UPDATE turns SET session=? WHERE number=?",
            params![f.worker.to_string(), f.number],
        )
        .map_err(db_err)?;
    f.chats
        .db
        .execute("UPDATE chats SET created=created+1", [])
        .map_err(db_err)?;
    check()?;
    f.chats
        .db
        .execute("UPDATE chats SET created=created-1", [])
        .map_err(db_err)?;
    f.chats.remove_account(Provider::Codex, "chosen")?;
    f.chats.add_account(Provider::Codex, "chosen", None)?;
    check()?;
    f.chats
        .db
        .execute("DELETE FROM chats WHERE id=?", [f.id.to_string()])
        .map_err(db_err)?;
    let count: u64 = f
        .chats
        .db
        .query_row("SELECT count(*) FROM chat_async_questions", [], |r| {
            r.get(0)
        })
        .map_err(db_err)?;
    assert_eq!(count, 0);
    Ok(())
}

#[test]
fn receipts_failures_automatic_messages_and_other_agents_do_not_hide_a_card() -> io::Result<()> {
    let f = Fixture::new(false)?;
    let open = f.seed()?;
    let db = &f.chats.db;
    let chat = f.id.to_string();
    complete(db, f.worker, 3).map_err(db_err)?;
    db.execute_batch(
        "CREATE TABLE chat_agent_sends(operation TEXT PRIMARY KEY,chat TEXT NOT NULL);",
    )
    .map_err(db_err)?;
    let add = |message: &str, state: &str| -> io::Result<Uuid> {
        let id = Uuid::new_v4();
        db.execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,?,4)",
            params![chat, id.to_string(), message, state],
        )
        .map_err(db_err)?;
        Ok(id)
    };
    let check = || -> io::Result<()> {
        assert_eq!(f.chats.async_questions(f.id)?.unwrap(), open);
        Ok(())
    };
    check()?;
    for state in ["failed", "interrupted", "canceled"] {
        add("undelivered", state)?;
        check()?;
    }
    let other = add("from another agent", "running")?;
    db.execute(
        "INSERT INTO chat_agent_sends(operation,chat) VALUES(?,?)",
        params![other.to_string(), chat],
    )
    .map_err(db_err)?;
    complete(db, other, 5).map_err(db_err)?;
    check()?;
    for internal in [
        crate::chat::continuation::MESSAGE,
        crate::chat::limits::MESSAGE,
        "/compact",
    ] {
        complete(db, add(internal, "running")?, 6).map_err(db_err)?;
        check()?;
    }
    let user = add("a real message", "queued")?;
    check()?;
    db.execute(
        "UPDATE turns SET state='running' WHERE session=?",
        [user.to_string()],
    )
    .map_err(db_err)?;
    check()?;
    complete(db, user, 8).map_err(db_err)?;
    assert!(!f.chats.has_async_questions(f.id)?);
    db.execute("DELETE FROM turns WHERE session=?", [user.to_string()])
        .map_err(db_err)?;
    assert!(f.chats.async_questions(f.id)?.is_none());
    assert!(f.chats.skip_async_questions(f.id, &open.item_id).is_err());
    Ok(())
}

#[test]
fn a_context_reset_or_fork_does_not_inherit_a_question() -> io::Result<()> {
    let f = Fixture::new(false)?;
    let open = f.seed()?;
    complete(&f.chats.db, f.worker, 10).map_err(db_err)?;
    let version = f.chats.chat_context(f.id)?.version.unwrap();
    f.chats.clear_chat_context(f.id, &version, Uuid::new_v4())?;
    assert!(!f.chats.has_async_questions(f.id)?);
    assert!(f.chats.skip_async_questions(f.id, &open.item_id).is_err());
    let copied = Fixture::new(false)?;
    let old = copied.seed()?;
    copied
        .chats
        .db
        .execute(
            "INSERT INTO chat_forks(chat,source,through) VALUES(?,?,?)",
            params![
                copied.id.to_string(),
                Uuid::new_v4().to_string(),
                copied.number
            ],
        )
        .map_err(db_err)?;
    assert!(!copied.chats.has_async_questions(copied.id)?);
    assert!(copied.chats.async_questions(copied.id)?.is_none());
    assert!(
        copied
            .chats
            .skip_async_questions(copied.id, &old.item_id)
            .is_err()
    );
    Ok(())
}

#[test]
fn the_quick_hint_honors_a_clear_from_an_older_window() -> io::Result<()> {
    let f = Fixture::new(false)?;
    let active = f.seed()?;
    let key = f.id.to_string();
    f.chats
        .db
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_context_clears(
        request TEXT PRIMARY KEY,chat TEXT NOT NULL,version TEXT NOT NULL,
        after_turn INTEGER NOT NULL,UNIQUE(chat,after_turn))",
        )
        .map_err(db_err)?;
    f.chats
        .db
        .execute(
            "INSERT INTO chat_context_clears VALUES('reset',?,'version',?)",
            params![key, f.number],
        )
        .map_err(db_err)?;
    assert!(!f.chats.has_async_questions(f.id)?);
    assert!(f.chats.async_questions(f.id)?.is_none());
    assert!(f.chats.skip_async_questions(f.id, &active.item_id).is_err());
    Ok(())
}
