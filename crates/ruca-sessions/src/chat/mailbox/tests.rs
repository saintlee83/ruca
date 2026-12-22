use super::*;
use crate::{
    Store,
    chat::{Provider, bots::Role, runs::Plan},
};
use std::sync::{Arc, Barrier};

struct Fixture {
    tmp: tempfile::TempDir,
    store: Store,
    run: Uuid,
    bot: Uuid,
    task: Uuid,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let tmp = tempfile::tempdir()?;
        let store = Store::at(&tmp.path().join("profile"))?;
        let chats = store.chats()?;
        let bot = chats.register_bot(
            tmp.path(),
            Provider::Codex,
            Role {
                name: "Reviewer".into(),
                purpose: "Review changes".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        chats.save_prompt(bot, "review", "Private saved prompt")?;
        let run = Uuid::new_v4();
        chats.runs(tmp.path())?.create(run, "A review")?;
        let mut f = Self {
            tmp,
            store,
            run,
            bot,
            task: Uuid::nil(),
        };
        f.task = f.assign()?;
        Ok(f)
    }

    fn assign(&self) -> io::Result<Uuid> {
        let chats = self.store.chats()?;
        let runs = chats.runs(self.tmp.path())?;
        let id = Uuid::new_v4();
        runs.add_task(
            self.run,
            Plan {
                id,
                bot: self.bot,
                saved: "review".into(),
                parent: None,
                requires: vec![],
            },
        )?;
        let tx = Transaction::new_unchecked(&chats.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let bot = chats.bot(self.bot)?;
        let (chat, _, turn) = chats.reserve_task(&tx, &bot, "review", "Private saved prompt")?;
        tx.execute(
            "INSERT INTO run_workers(task,chat,turn,created) VALUES(?,?,?,?)",
            params![id.to_string(), chat.to_string(), turn, now()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(id)
    }

    fn send(&self, cmd: &Command) -> io::Result<Value> {
        let chats = self.store.chats()?;
        cmd.execute(|c| chats.run_mail(self.tmp.path(), self.run, c))
    }

    fn ask(&self, request: Uuid) -> Command {
        Command::Ask {
            from: format!("dispatch:{}", self.task),
            to: Some(format!("run:{}", self.run)),
            question: Some("Which environment?".into()),
            resume: None,
            request_id: Some(request),
            options: Some("local, staging".into()),
            wait: false,
            timeout_ms: None,
        }
    }

    fn resume(&self, id: Uuid) -> Command {
        Command::Ask {
            from: format!("dispatch:{}", self.task),
            to: None,
            question: None,
            resume: Some(id),
            request_id: None,
            options: None,
            wait: false,
            timeout_ms: None,
        }
    }
}

fn message_id(v: &Value) -> Uuid {
    v["messageId"].as_str().unwrap().parse().unwrap()
}
fn reply(id: Uuid, body: &str) -> Command {
    Command::Reply {
        id,
        body: body.into(),
        from: None,
    }
}
fn read(task: Option<Uuid>, peek: bool) -> Command {
    Command::Check {
        terminal: task.map(|id| format!("dispatch:{id}")),
        peek,
        all: false,
        unread: None,
        ack: None,
        types: None,
        limit: 10,
        wait: false,
        timeout_ms: None,
    }
}

#[test]
fn retry_resume_and_ack_are_bound_to_the_same_question_worker_and_run() -> io::Result<()> {
    let f = Fixture::new()?;
    let ask = f.ask(Uuid::new_v4());
    let first = f.send(&ask)?;
    assert_eq!(first["pending"], true);
    assert_eq!(first, f.send(&ask)?);
    let id = message_id(&first);
    let mut mismatch = ask.clone();
    if let Command::Ask { question, .. } = &mut mismatch {
        *question = Some("different".into())
    }
    assert!(f.send(&mismatch).is_err());
    let peek = read(None, true);
    let inbox = f.send(&peek)?;
    assert_eq!(inbox["count"], 1);
    assert_eq!(inbox["messages"][0]["options"], json!(["local", "staging"]));
    assert!(!inbox.to_string().contains("Private saved prompt"));
    assert_eq!(inbox, f.send(&peek)?);
    let another = f.assign()?;
    let mut wrong = f.resume(id);
    if let Command::Ask { from, .. } = &mut wrong {
        *from = format!("dispatch:{another}");
    }
    assert!(f.send(&wrong).is_err());
    let chats = f.store.chats()?;
    let outside = tempfile::tempdir()?;
    assert!(chats.run_mail(outside.path(), f.run, &peek).is_err());
    let other = Uuid::new_v4();
    chats.runs(f.tmp.path())?.create(other, "second")?;
    assert!(
        chats
            .run_mail(f.tmp.path(), other, &reply(id, "no"))
            .is_err()
    );
    assert!(
        chats
            .run_mail_at(f.tmp.path(), f.run, &ask, Some(Uuid::new_v4()))
            .is_err()
    );

    let answer = reply(id, "로컬");
    let accepted = f.send(&answer)?;
    assert_eq!(accepted["duplicate"], false);
    assert_eq!(f.send(&answer)?["duplicate"], true);
    assert_eq!(
        f.send(&reply(id, "different")).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(f.send(&peek)?["count"], 0);
    assert_eq!(f.send(&read(Some(another), true))?["count"], 0);
    let answer_mail = f.send(&read(Some(f.task), true))?;
    assert_eq!(answer_mail["messages"][0]["id"], accepted["message"]["id"]);
    let resumed = f.send(&f.resume(id))?;
    assert_eq!(resumed["answer"], "로컬");
    assert_eq!(resumed["answerMessageId"], accepted["message"]["id"]);
    assert_eq!(f.send(&f.resume(id))?, resumed);
    assert_eq!(f.send(&read(Some(f.task), false))?["count"], 0);
    assert_eq!(
        f.send(&Command::Inbox {
            terminal: None,
            limit: 10,
            before: None
        })?["count"],
        2
    );
    assert!(f.store.list()?.is_empty());
    Ok(())
}

#[test]
fn concurrent_answers_choose_one_body_and_a_waiter_does_not_hold_the_database() -> io::Result<()> {
    let f = Arc::new(Fixture::new()?);
    let id = message_id(&f.send(&f.ask(Uuid::new_v4()))?);
    let sync = Arc::new(Barrier::new(3));
    let mut responders = vec![];
    for answer in ["first", "second"] {
        let (f, sync) = (f.clone(), sync.clone());
        responders.push(thread::spawn(move || {
            sync.wait();
            f.send(&reply(id, answer))
        }));
    }
    let mut wait = f.resume(id);
    if let Command::Ask {
        wait, timeout_ms, ..
    } = &mut wait
    {
        *wait = true;
        *timeout_ms = Some(5_000);
    }
    sync.wait();
    let result = f.send(&wait)?;
    assert_eq!(result["timedOut"], false);
    let settled = responders
        .into_iter()
        .map(|h| h.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(settled.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(settled.iter().any(|r| {
        r.as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::AlreadyExists)
    }));
    assert_eq!(
        result["answer"],
        settled.into_iter().find_map(Result::ok).unwrap()["message"]["body"]
    );
    let mut ask = f.ask(Uuid::new_v4());
    if let Command::Ask {
        wait, timeout_ms, ..
    } = &mut ask
    {
        *wait = true;
        *timeout_ms = Some(0);
    }
    let pending = f.send(&ask)?;
    assert_eq!(pending["timedOut"], true);
    let id = message_id(&pending);
    f.send(&reply(id, "after the timeout"))?;
    assert_eq!(f.send(&f.resume(id))?["answer"], "after the timeout");
    Ok(())
}

#[test]
fn only_returned_rows_are_marked_read_and_single_ack_never_claims_another_inbox() -> io::Result<()>
{
    let f = Fixture::new()?;
    let mut ids = vec![];
    for _ in 0..4 {
        ids.push(message_id(&f.send(&f.ask(Uuid::new_v4()))?));
    }
    let page = f.send(&Command::Inbox {
        terminal: None,
        limit: 2,
        before: None,
    })?;
    assert_eq!(page["messages"][0]["id"], ids[3].to_string());
    let older = f.send(&Command::Inbox {
        terminal: None,
        limit: 2,
        before: page["nextBefore"].as_u64(),
    })?;
    assert_eq!(older["messages"][0]["id"], ids[1].to_string());
    let mut cmd = read(None, false);
    if let Command::Check { limit, .. } = &mut cmd {
        *limit = 1;
    }
    assert_eq!(f.send(&cmd)?["messages"][0]["id"], ids[0].to_string());
    let mut ack = read(Some(f.task), false);
    if let Command::Check { ack, .. } = &mut ack {
        *ack = Some(ids[2]);
    }
    assert!(f.send(&ack).is_err());
    if let Command::Check { terminal, .. } = &mut ack {
        *terminal = None;
    }
    assert_eq!(f.send(&ack)?["changed"], true);
    assert_eq!(f.send(&ack)?["changed"], false);
    let left = f.send(&read(None, false))?;
    assert_eq!(left["count"], 2);
    assert_eq!(left["messages"][0]["id"], ids[1].to_string());
    assert_eq!(left["messages"][1]["id"], ids[3].to_string());
    assert_eq!(f.send(&read(None, false))?["count"], 0);
    Ok(())
}

#[test]
fn inactive_dispatch_rejects_new_mail_and_preserves_history() -> io::Result<()> {
    let f = Fixture::new()?;
    let q = f.send(&f.ask(Uuid::new_v4()))?;
    let chats = f.store.chats()?;
    let session = chats.run_mail_worker(f.tmp.path(), f.run, f.task)?;
    chats
        .db
        .execute(
            "UPDATE turns SET state='completed',finished=? WHERE session=?",
            params![now(), session.to_string()],
        )
        .map_err(db_err)?;
    chats.runs(f.tmp.path())?.worker_release(f.run, f.task)?;
    assert!(f.send(&f.ask(Uuid::new_v4())).is_err());
    assert!(f.send(&reply(message_id(&q), "late")).is_err());
    assert_eq!(f.send(&read(None, true))?["count"], 1);
    Ok(())
}

#[test]
fn a_disappeared_worker_cannot_ask_or_receive_a_late_reply_before_the_next_dock_read()
-> io::Result<()> {
    let f = Fixture::new()?;
    let id = message_id(&f.send(&f.ask(Uuid::new_v4()))?);
    let chats = f.store.chats()?;
    let session = chats.run_mail_worker(f.tmp.path(), f.run, f.task)?;
    chats
        .db
        .execute(
            "UPDATE turns SET created=0 WHERE session=?",
            [session.to_string()],
        )
        .map_err(db_err)?;
    assert!(f.send(&reply(id, "stale")).is_err());
    assert!(f.send(&f.ask(Uuid::new_v4())).is_err());
    let state: String = chats
        .db
        .query_row(
            "SELECT state FROM turns WHERE session=?",
            [session.to_string()],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    assert_eq!(state, "interrupted");
    assert_eq!(f.send(&read(None, true))?["count"], 1);
    Ok(())
}

#[test]
fn large_inboxes_keep_a_bounded_response_and_never_acknowledge_the_overflow() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    for i in 0..18 {
        let mut ask = f.ask(Uuid::new_v4());
        if let Command::Ask { question, .. } = &mut ask {
            *question = Some(format!("{i:02}{}", "x".repeat(8190)));
        }
        chats.run_mail(f.tmp.path(), f.run, &ask)?;
    }
    let mut consume = read(None, false);
    if let Command::Check { limit, .. } = &mut consume {
        *limit = 100
    }
    let page = f.send(&consume)?;
    assert_eq!(page["hasMore"], true);
    let count = page["count"].as_u64().unwrap();
    assert!((1..18).contains(&count));
    let rest = f.send(&consume)?;
    assert_eq!(rest["count"], 18 - count);
    let mut delivered = page["messages"].as_array().unwrap().clone();
    delivered.extend_from_slice(rest["messages"].as_array().unwrap());
    let mut saved = vec![];
    let mut before = None;
    loop {
        let row = f.send(&Command::Inbox {
            terminal: None,
            before,
            limit: 100,
        })?;
        saved.extend_from_slice(row["messages"].as_array().unwrap());
        before = row["nextBefore"].as_u64();
        if before.is_none() {
            break;
        }
    }
    saved.reverse();
    assert_eq!(delivered, saved);
    Ok(())
}

#[test]
fn malformed_addresses_and_incompatible_modes_do_not_consume_mail() -> io::Result<()> {
    let f = Fixture::new()?;
    let q = f.send(&f.ask(Uuid::new_v4()))?;
    let mut invalid = f.ask(Uuid::new_v4());
    if let Command::Ask { to, .. } = &mut invalid {
        *to = Some(format!("run:{}", Uuid::new_v4()));
    }
    assert!(f.send(&invalid).is_err());
    let mut invalid = f.ask(Uuid::new_v4());
    if let Command::Ask { options, .. } = &mut invalid {
        *options = Some("x".repeat(257));
    }
    assert!(f.send(&invalid).is_err());
    for request in [
        json!({"peek":true,"all":true}),
        json!({"unread":true,"peek":true}),
        json!({"limit":0}),
        json!({"types":"unrecognized"}),
        json!({"terminal":"dispatch:"}),
        json!({"ack":q["messageId"],"peek":true}),
    ] {
        let cmd: Command = serde_json::from_value(json!({"orchestration.check":request}))?;
        assert!(f.send(&cmd).is_err(), "{request}");
    }
    assert_eq!(f.send(&read(None, true))?["count"], 1);
    Ok(())
}
