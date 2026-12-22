//! Only real local mailbox records and temporary profiles. No provider runs.
use super::*;
use crate::{
    Store,
    chat::{Provider, bots::Role, mailbox::Command, runs::Plan},
};

struct Fixture {
    original: Approval,
    other: Approval,
    address: Address,
    away: Store,
    home: Store,
    tmp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let tmp = tempfile::tempdir()?;
        let away = Store::at(&tmp.path().join("away"))?;
        let home = Store::at(&tmp.path().join("home"))?;
        let chats = away.chats()?;
        let bot = chats.register_bot(
            tmp.path(),
            Provider::Codex,
            Role {
                name: "Operator".into(),
                purpose: "Inspect".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        let prompt = "private worker instructions";
        chats.save_prompt(bot, "review", prompt)?;
        let run = Uuid::new_v4();
        let runs = chats.runs(tmp.path())?;
        runs.create(run, "Private objective")?;
        let tasks = [Uuid::new_v4(), Uuid::new_v4()];
        for id in tasks {
            runs.add_task(
                run,
                Plan {
                    id,
                    bot,
                    saved: "review".into(),
                    parent: None,
                    requires: vec![],
                },
            )?;
        }
        let version = runs.review_coordinator(run, 1)?.version;
        let attach = |id: Uuid| -> io::Result<(Approval, Uuid)> {
            let grant = runs.approve_peer_worker(run, id, "home", "registered", &version)?;
            let tx = runs.write()?;
            super::super::install(&tx)?;
            let (chat, session, turn) =
                chats.reserve_task(&tx, &chats.bot(bot)?, "review", prompt)?;
            tx.execute(
                "INSERT INTO run_workers(task,chat,turn,created) VALUES(?,?,?,?)",
                params![id.to_string(), chat.to_string(), turn, crate::now()],
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT INTO run_peer_workers(task,run,scope,request,session,chat,turn) VALUES(?,?,?,?,?,?,?)",
                params![id.to_string(),run.to_string(),grant.scope.as_slice(),Uuid::new_v4().to_string(),
                    session.to_string(),chat.to_string(),turn],
            ).map_err(db_err)?;
            tx.execute(
                "UPDATE turns SET state='completed',finished=? WHERE number=?",
                params![crate::now(), turn],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            runs.worker_retain(run, id)?;
            Ok((grant, session))
        };
        let (original, session) = attach(tasks[0])?;
        let (other, _) = attach(tasks[1])?;
        Ok(Self {
            original,
            other,
            address: Address {
                run,
                dispatch: tasks[0],
                session,
            },
            home,
            away,
            tmp,
        })
    }

    fn mailbox(&self, command: Command) -> io::Result<Value> {
        self.away
            .chats()?
            .run_mail(self.tmp.path(), self.address.run, &command)
    }

    fn ask(&self, task: Uuid, question: &str) -> io::Result<Uuid> {
        let message = self.mailbox(Command::Ask {
            from: format!("dispatch:{task}"),
            to: None,
            question: Some(question.to_owned()),
            request_id: Some(Uuid::new_v4()),
            resume: None,
            options: Some("yes,no".into()),
            wait: false,
            timeout_ms: None,
        })?;
        Ok(serde_json::from_value(message["messageId"].clone())?)
    }

    fn home_mail(&self) -> io::Result<Home> {
        Home::new("home", "away", self.address)
    }

    fn pull(&self, after: u64, replay: bool, limit: u16) -> io::Result<Page> {
        let chats = self.away.chats()?;
        self.original.pull(
            &chats.runs(self.tmp.path())?,
            self.address,
            after,
            replay,
            limit,
        )
    }
}

#[test]
fn a_malformed_page_rolls_back_and_other_attachments_cannot_confirm_or_read_it() -> io::Result<()> {
    let f = Fixture::new()?;
    let a = f.ask(f.address.dispatch, "A?")?;
    let b = f.ask(f.address.dispatch, "B?")?;
    let incoming = f.pull(0, false, 16)?;
    let chats = f.home.chats()?;
    let home = f.home_mail()?;
    let mut gap = incoming.clone();
    gap.items[1].sequence = 3;
    assert!(home.ingest(&chats, &gap).is_err());
    assert!(home.proof(&chats, 1).is_err());
    let mut reused = incoming.clone();
    reused.items[1].message_id = a;
    assert!(home.ingest(&chats, &reused).is_err());
    assert!(home.proof(&chats, 1).is_err());
    assert_eq!(home.ingest(&chats, &incoming)?, 2);
    let mut different = incoming.clone();
    different.items[0].body.push('!');
    assert!(home.ingest(&chats, &different).is_err());
    let reply = home.prepare(&chats, a, Uuid::new_v4(), Some("first"))?;
    assert!(
        home.prepare(&chats, b, Uuid::new_v4(), Some("second"))
            .is_err()
    );
    for stranger in [
        Home::new("different", "away", f.address)?,
        Home::new("home", "different", f.address)?,
        Home::new(
            "home",
            "away",
            Address {
                session: Uuid::new_v4(),
                ..f.address
            },
        )?,
    ] {
        assert!(stranger.proof(&chats, 1).is_err());
        assert!(stranger.confirm(&chats, &reply).is_err());
        assert!(stranger.prepare(&chats, a, reply.message_id, None).is_err());
    }
    let owner = f.away.chats()?;
    let runs = owner.runs(f.tmp.path())?;
    let receipt = f.original.import_reply(&runs, f.address, &reply)?;
    assert_eq!(receipt["imported"], 1);
    home.confirm(&chats, &reply)?;
    let next = home.prepare(&chats, b, Uuid::new_v4(), Some("second"))?;
    assert_eq!(next.sequence, 2);
    runs.worker_release(f.address.run, f.address.dispatch)?;
    assert!(f.original.import_reply(&runs, f.address, &next).is_err());
    assert_eq!(
        f.original.import_reply(&runs, f.address, &reply)?["imported"],
        0
    );
    Ok(())
}

#[test]
fn two_receivers_commit_the_same_reply_once() -> io::Result<()> {
    let f = Fixture::new()?;
    let id = f.ask(f.address.dispatch, "Ready?")?;
    let home = f.home_mail()?;
    home.ingest(&f.home.chats()?, &f.pull(0, false, 16)?)?;
    let reply = home.prepare(&f.home.chats()?, id, Uuid::new_v4(), Some("yes"))?;
    let gate = std::sync::Barrier::new(2);
    let send = || -> io::Result<u64> {
        gate.wait();
        let chats = f.away.chats()?;
        let runs = chats.runs(f.tmp.path())?;
        Ok(
            f.original.import_reply(&runs, f.address, &reply)?["imported"]
                .as_u64()
                .unwrap(),
        )
    };
    let (one, two) = std::thread::scope(|s| {
        let other = s.spawn(send);
        (send(), other.join().unwrap())
    });
    assert_eq!(one? + two?, 1);
    let incoming = f.mailbox(Command::Inbox {
        terminal: Some(format!("dispatch:{}", f.address.dispatch)),
        before: None,
        limit: 10,
    })?;
    assert_eq!(incoming["count"], 1);
    Ok(())
}

#[test]
fn pages_survive_reconnect_preserve_order_and_never_ack_the_operator_inbox() -> io::Result<()> {
    let f = Fixture::new()?;
    let first = f.ask(f.address.dispatch, "First question?")?;
    f.ask(f.other.task, "other dispatch")?;
    let second = f.ask(f.address.dispatch, "다음 질문")?;
    let home = f.home_mail()?;
    assert!(f.pull(0, false, 0).is_err());
    assert!(f.pull(0, false, 17).is_err());
    assert!(f.pull(1, false, 1).is_err());
    let page = f.pull(0, false, 1)?;
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].message_id, first);
    assert_eq!(page.items[0].sequence, 1);
    assert!(page.has_more);
    assert_eq!(home.ingest(&f.home.chats()?, &page)?, 1);
    assert_eq!(home.ingest(&f.home.chats()?, &f.pull(0, true, 1)?)?, 0);
    let worker = f.away.chats()?;
    let runs = worker.runs(f.tmp.path())?;
    assert!(f.original.acknowledge(&runs, f.address, 2, second).is_err());
    assert!(f.original.acknowledge(&runs, f.address, 1, second).is_err());
    assert!(home.proof(&f.home.chats()?, 2).is_err());
    for _ in 0..2 {
        let proof = home.proof(&f.home.chats()?, 1)?;
        let ack = f.original.acknowledge(&runs, f.address, 1, proof)?;
        assert_eq!(ack["acknowledgedThrough"], 1);
    }
    let next = f.pull(0, true, 16)?;
    assert!(!next.has_more);
    assert_eq!(next.items.len(), 1);
    assert_eq!(next.items[0].message_id, second);
    assert_eq!(next.items[0].sequence, 2);
    assert_eq!(next.items[0].options, ["yes", "no"]);
    assert_eq!(home.ingest(&f.home.chats()?, &next)?, 1);
    assert_eq!(home.proof(&f.home.chats()?, 2)?, second);
    let full = f.pull(0, false, 16)?;
    assert_eq!(full.items.len(), 2);
    let raw = serde_json::to_string(&full)?;
    assert!(!raw.contains("private worker") && !raw.contains("other dispatch"));
    let local = f.mailbox(Command::Inbox {
        terminal: None,
        before: None,
        limit: 10,
    })?;
    assert!(
        local["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["read_at"].is_null())
    );
    assert!(f.away.list()?.is_empty() && f.home.list()?.is_empty());
    Ok(())
}

#[test]
fn replies_are_exactly_once_and_resume_in_the_original_mailbox_without_running_text()
-> io::Result<()> {
    let f = Fixture::new()?;
    let question = f.ask(f.address.dispatch, "Proceed?")?;
    let other = f.ask(f.other.task, "Other?")?;
    let home = f.home_mail()?;
    let request = Uuid::new_v4();
    let body = "Only mailbox text.\n/command ; $HOME 🙂";
    assert!(
        home.prepare(&f.home.chats()?, question, request, Some(body))
            .is_err()
    );
    home.ingest(&f.home.chats()?, &f.pull(0, false, 16)?)?;
    assert!(
        home.prepare(&f.home.chats()?, other, request, Some(body))
            .is_err()
    );
    let item = home.prepare(&f.home.chats()?, question, request, Some(body))?;
    assert_eq!(item.sequence, 1);
    assert!(
        home.prepare(&f.home.chats()?, question, request, Some("another"))
            .is_err()
    );
    let chats = f.away.chats()?;
    let runs = chats.runs(f.tmp.path())?;
    let mut malformed = item.clone();
    malformed.sequence = 2;
    assert!(
        f.original
            .import_reply(&runs, f.address, &malformed)
            .is_err()
    );
    malformed = item.clone();
    malformed.question = other;
    assert!(
        f.original
            .import_reply(&runs, f.address, &malformed)
            .is_err()
    );
    for wrong in [
        Address {
            session: Uuid::new_v4(),
            ..f.address
        },
        Address {
            run: Uuid::new_v4(),
            ..f.address
        },
        Address {
            dispatch: f.other.task,
            ..f.address
        },
    ] {
        assert!(f.original.import_reply(&runs, wrong, &item).is_err());
        assert!(f.original.pull(&runs, wrong, 0, false, 1).is_err());
        assert!(f.original.acknowledge(&runs, wrong, 1, question).is_err());
    }
    assert_eq!(
        f.original.import_reply(&runs, f.address, &item)?["imported"],
        1
    );
    // Simulate a lost response. The home has its original unconfirmed row.
    let retry = f
        .home_mail()?
        .prepare(&f.home.chats()?, question, request, None)?;
    assert_eq!(retry, item);
    let restarted = f.away.chats()?;
    let receipt = f
        .original
        .import_reply(&restarted.runs(f.tmp.path())?, f.address, &retry)?;
    assert_eq!(receipt["imported"], 0);
    assert_eq!(receipt["acknowledgedThrough"], 1);
    home.confirm(&f.home.chats()?, &retry)?;
    home.confirm(&f.home.chats()?, &retry)?;
    malformed = item.clone();
    malformed.body.push('!');
    assert!(
        f.original
            .import_reply(&runs, f.address, &malformed)
            .is_err()
    );
    let response = f.mailbox(Command::Ask {
        from: format!("dispatch:{}", f.address.dispatch),
        to: None,
        question: None,
        request_id: None,
        resume: Some(question),
        options: None,
        wait: false,
        timeout_ms: None,
    })?;
    assert_eq!(response["answer"], body);
    assert_eq!(response["answerMessageId"], json!(request));
    let incoming = f.mailbox(Command::Inbox {
        terminal: Some(format!("dispatch:{}", f.address.dispatch)),
        before: None,
        limit: 10,
    })?;
    assert_eq!(incoming["count"], 1);
    assert!(f.home.list()?.is_empty() && f.away.list()?.is_empty());
    Ok(())
}
