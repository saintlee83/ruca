//! Exercise the real reserve/recovery triggers, without starting a worker.
//! The public queue still refuses to batch a restored message a second
//! time. Direct reservations model an existing multi-generation journal.
use super::*;
use crate::chat::async_questions::{Card, Recorder, complete};
use serde_json::json;

struct Fixture {
    _home: tempfile::TempDir,
    chats: Chats,
    chat: Uuid,
    card: Card,
}

impl Fixture {
    fn new(both_agents: bool) -> io::Result<Self> {
        let home = tempfile::tempdir()?;
        let chats = Store::at(&home.path().join("profile"))?.chats()?;
        let chat = chats.create(home.path(), Provider::Codex)?;
        let thread = Uuid::new_v4().to_string();
        let worker = Uuid::new_v4();
        chats
            .db
            .execute(
                "UPDATE chats SET thread=? WHERE id=?",
                params![thread, chat.to_string()],
            )
            .map_err(db_err)?;
        chats.db.execute(
            "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'running','start',1)",
            params![chat.to_string(),worker.to_string()]).map_err(db_err)?;
        Recorder::open(&chats, chat, worker, &thread)?.completed(
            &chats,
            &json!({
                "threadId":thread,"turnId":"first","item":{"type":"agentMessage","delivery":"async",
                    "id":"question","questions":[{"title":"Which one?"}]}
            }),
        )?;
        complete(&chats.db, worker, 2).map_err(db_err)?;
        let card = chats.async_questions(chat)?.unwrap();
        chats
            .db
            .execute_batch(
                "CREATE TABLE chat_agent_sends(operation TEXT PRIMARY KEY,chat TEXT NOT NULL);",
            )
            .map_err(db_err)?;
        for from_agent in [true, both_agents] {
            // Identical text cannot decide who sent either message.
            let row = chats.queue_add(chat, "same message".into())?;
            if from_agent {
                chats
                    .db
                    .execute(
                        "INSERT INTO chat_agent_sends(operation,chat) VALUES(?,?)",
                        params![row.id.to_string(), chat.to_string()],
                    )
                    .map_err(db_err)?;
            }
        }
        Ok(Self {
            _home: home,
            chats,
            chat,
            card,
        })
    }

    fn recover(&self) -> io::Result<Vec<Queued>> {
        let (worker, batch) = reserve(&self.chats, self.chat, Uuid::new_v4())?;
        self.chats
            .db
            .execute(
                "UPDATE turns SET state='failed' WHERE session=?",
                [worker.to_string()],
            )
            .map_err(db_err)?;
        let review = self.chats.queue_review(self.chat)?;
        assert!(review.delivery.paused);
        assert_eq!(review.queue.len(), 2);
        for row in &review.queue {
            assert!(!batch.message_ids.contains(&row.id));
        }
        self.chats
            .set_queue_paused(self.chat, false, &review.delivery.version)?;
        self.open()?;
        Ok(review.queue)
    }

    fn open(&self) -> io::Result<()> {
        assert_eq!(
            self.chats.async_questions(self.chat)?.as_ref(),
            Some(&self.card)
        );
        Ok(())
    }

    fn send(&self, row: &Queued) -> io::Result<()> {
        let db = &self.chats.db;
        assert_eq!(
            db.execute(
                "INSERT INTO turns(chat,session,prompt,state,created)
             SELECT chat,id,prompt,'running',created FROM chat_prompts WHERE id=? AND chat=?",
                params![row.id.to_string(), self.chat.to_string()]
            )
            .map_err(db_err)?,
            1
        );
        db.execute("DELETE FROM chat_prompts WHERE id=?", [row.id.to_string()])
            .map_err(db_err)?;
        complete(db, row.id, now()).map_err(db_err)
    }
}

#[test]
fn restored_agent_input_does_not_answer_a_question_on_its_own_or_as_a_steer() -> io::Result<()> {
    let f = Fixture::new(false)?;
    let rows = f.recover()?;
    f.send(&rows[0])?;
    f.open()?;
    f.send(&rows[1])?;
    assert!(f.chats.async_questions(f.chat)?.is_none());

    let f = Fixture::new(false)?;
    let rows = f.recover()?;
    let worker = Uuid::new_v4();
    f.chats.db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'working','running',?)",
        params![f.chat.to_string(),worker.to_string(),now()]).map_err(db_err)?;
    f.chats.open_steers(worker, false)?;
    let mut steps = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        assert!(f.chats.steer(f.chat, row.id, row.revision, worker)?);
        assert_eq!(f.chats.take_steer(worker)?.unwrap().id, row.id);
        let event = json!({"command_uuid":row.id,"state":"started"});
        assert!(f.chats.steer_reported(worker, &event, &mut steps, 0)?);
        if index == 0 {
            f.open()?;
        }
    }
    assert!(f.chats.async_questions(f.chat)?.is_none());
    Ok(())
}

#[test]
fn repeated_restorations_preserve_each_sender_in_a_later_batch() -> io::Result<()> {
    for only_agents in [true, false] {
        let f = Fixture::new(only_agents)?;
        f.recover()?;
        f.recover()?;
        let (worker, _) = reserve(&f.chats, f.chat, Uuid::new_v4())?;
        f.chats
            .db
            .execute(
                "UPDATE turns SET state='running' WHERE session=?",
                [worker.to_string()],
            )
            .map_err(db_err)?;
        complete(&f.chats.db, worker, now()).map_err(db_err)?;
        assert_eq!(f.chats.async_questions(f.chat)?.is_some(), only_agents);
    }
    Ok(())
}

#[test]
fn incomplete_foreign_duplicate_or_cyclic_receipts_cannot_hide_a_question() -> io::Result<()> {
    for sql in [
        "DELETE FROM chat_queue_batches",
        "DELETE FROM chat_queue_batch_items WHERE position=0",
        "DELETE FROM turns WHERE state='failed'",
        "UPDATE chat_queue_batches SET chat='different'",
        "UPDATE chat_queue_batches SET recovery='pending'",
        "UPDATE chat_queue_batch_items SET item=replacement WHERE position=0",
        "CREATE TEMP TABLE chat_queue_batch_items AS SELECT * FROM main.chat_queue_batch_items;
         UPDATE temp.chat_queue_batch_items SET replacement=(SELECT replacement FROM main.chat_queue_batch_items WHERE position=0)",
    ] {
        let f=Fixture::new(true)?;
        let items=f.recover()?;
        f.chats.db.execute_batch(sql).map_err(db_err)?;
        f.send(&items[0])?;
        f.open()?;
    }
    Ok(())
}
