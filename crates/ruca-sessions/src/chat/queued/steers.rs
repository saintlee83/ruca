//! Messages the user puts into the running turn instead of waiting for its end. Claude reads one
//! after the tool that runs, or right after its reply; Codex does so too, but breaks off a reply
//! it is still writing. Both say so by the message's id. One they did not read goes back to the
//! queue; one nobody can tell about is shown, never sent again.
use super::{Chats, OptionalExtension, Queued, Uuid, db_err, holds, invalid, now, params, row};
use crate::chat::{
    Provider, codex_server, images,
    steps::{STEERED, Steer, Step},
};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde_json::{Value, json};
use std::{io, path::Path};

const REQUEUE: &str = "INSERT INTO chat_prompts(id,chat,prompt,revision,created,image_ids)
     SELECT id,chat,prompt,revision+1,created,image_ids FROM chat_steers";

/// `chat_steer_turns`: the turns that take messages, and whether they plan. `chat_steers`: the
/// messages of a running turn, `sent` once its worker began to write them to the agent.
pub(in crate::chat) fn schema(db: &Connection) -> io::Result<()> {
    // Naming `prompt` in the update has the history search read the turn again.
    db.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS chat_steer_turns(session TEXT PRIMARY KEY,plan INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS chat_steers(
            id TEXT PRIMARY KEY,chat TEXT NOT NULL,session TEXT NOT NULL,prompt TEXT NOT NULL,
            revision INTEGER NOT NULL,created INTEGER NOT NULL,image_ids TEXT NOT NULL,
            sent INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS chat_steers_session ON chat_steers(session);
         CREATE TRIGGER IF NOT EXISTS end_chat_steers AFTER UPDATE OF state ON turns
            WHEN NEW.state NOT IN ('queued','running')
         BEGIN
            {REQUEUE} WHERE session=NEW.session AND NOT sent;
            UPDATE turns SET prompt=prompt,steps=(SELECT json_group_array(json(step)) FROM (
                SELECT 0 part,key place,value step FROM json_each(NEW.steps)
                UNION ALL SELECT 1,rowid,json_object('action','{STEERED}','target',prompt,'id',id,
                    'failed',json('true'),'steer',json_object('images',json(image_ids),
                    'after',length(CAST(NEW.answer AS BLOB))))
                FROM chat_steers WHERE session=NEW.session AND sent
                ORDER BY part,place))
            WHERE number=NEW.number
                AND EXISTS(SELECT 1 FROM chat_steers WHERE session=NEW.session AND sent);
            DELETE FROM chat_steers WHERE session=NEW.session;
            DELETE FROM chat_steer_turns WHERE session=NEW.session;
         END;"
    ))
    .map_err(db_err)
}

/// A running turn that takes messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Steerable {
    pub session: Uuid,
    pub provider: Provider,
    pub plan: bool,
}

impl Steerable {
    /// Why a message, written in Plan mode or not, has to wait for the end of this turn.
    pub fn waits(&self, prompt: &str, plan: bool) -> Option<&'static str> {
        if self.provider == Provider::Claude && prompt.starts_with('/') {
            // Claude does not read one while it works, since it could be a command.
            Some("A message that starts with / waits for the end of the turn")
        } else if plan && !self.plan {
            Some("A message written in Plan mode waits for the end of a turn that does not plan")
        } else {
            None
        }
    }
}

/// Whether Claude, as it starts, says it will tell which messages it read.
pub(in crate::chat) fn told(frame: &Value) -> bool {
    let known = frame["capabilities"].as_array();
    known.is_some_and(|known| known.iter().any(|name| name == "msg_lifecycle_v1"))
}

fn immediate(db: &Connection) -> io::Result<Transaction<'_>> {
    Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(db_err)
}

impl Chats {
    /// The turn a message can go into now, while the chat's messages are not held back: one of
    /// Claude that was sent from the desktop, or one of Codex that runs over its app-server.
    pub fn steerable(&self, chat: Uuid) -> io::Result<Option<Steerable>> {
        if self.queue_delivery_paused(chat)? {
            return Ok(None);
        }
        self.db
            .query_row(
                "SELECT s.session,s.plan,c.provider FROM turns t JOIN chat_steer_turns s ON s.session=t.session
                    JOIN chats c ON c.id=t.chat
                 WHERE t.chat=? AND t.state='running'",
                [chat.to_string()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?
            .map(|(session, plan, provider)| {
                Ok(Steerable {
                    session: session.parse().map_err(io::Error::other)?,
                    provider: Provider::stored(&provider),
                    plan,
                })
            })
            .transpose()
    }

    /// Moves a queued message into the turn `session`. False when it stays as it is: the turn
    /// takes no more messages, or the message changed or left the queue.
    pub fn steer(&self, chat: Uuid, id: Uuid, revision: u32, session: Uuid) -> io::Result<bool> {
        let tx = immediate(&self.db)?;
        let Some(turn) = self.steerable(chat)?.filter(|turn| turn.session == session) else {
            return Ok(false);
        };
        let message: Option<(String, bool)> = tx
            .query_row(
                "SELECT prompt,EXISTS(SELECT 1 FROM chat_plans p WHERE p.id=q.id)
                 FROM chat_prompts q WHERE chat=? AND id=? AND revision=?",
                params![chat.to_string(), id.to_string(), revision],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((prompt, plan)) = message else {
            return Ok(false);
        };
        if let Some(why) = turn.waits(&prompt, plan) {
            return Err(invalid(why));
        }
        into(&tx, id, session)?;
        tx.commit().map_err(db_err)?;
        Ok(true)
    }

    /// Makes `words`, which the user said with a no to the request `item`, their next message: into
    /// the turn that asked if it takes messages, else before all that is queued, behind what they
    /// said to its other requests. A paused queue holds them back only there.
    /// Caller holds the transaction that answers the request.
    pub(in crate::chat) fn say_next(
        &self,
        tx: &Transaction<'_>,
        (chat, session): (Uuid, Uuid),
        item: Uuid,
        words: &str,
    ) -> io::Result<()> {
        super::validate(words)?;
        self.insert_queued_as(item, chat, words.to_owned(), &[])?;
        crate::chat::bots::by_hand::mark(tx, chat, item)?;
        super::upcoming::keep_times(tx, chat)?;
        let first: Option<u64> = tx
            .query_row(
                "SELECT min(created) FROM (
                    SELECT id,created FROM chat_prompts WHERE chat=?1
                    UNION ALL SELECT id,created FROM chat_steers WHERE chat=?1)
                 WHERE id NOT IN (SELECT item FROM chat_asks WHERE session=?2)",
                params![chat.to_string(), session.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if let Some(first) = first {
            // What was said before makes room, unless the user put it behind another message. The
            // others keep their revisions, so one that is being edited is not in the way.
            for waits in ["chat_prompts", "chat_steers"] {
                tx.execute(
                    &format!("UPDATE {waits} SET created=created-1 WHERE chat=?1 AND created<?2"),
                    params![chat.to_string(), first],
                )
                .map_err(db_err)?;
            }
            tx.execute(
                "UPDATE chat_prompts SET created=? WHERE id=?",
                params![first - 1, item.to_string()],
            )
            .map_err(db_err)?;
        }
        let takes: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_steer_turns WHERE session=?)",
                [session.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if takes {
            into(tx, item, session)?;
        }
        Ok(())
    }

    /// The messages the running turn has yet to read, oldest first.
    pub fn steers(&self, chat: Uuid) -> io::Result<Vec<Queued>> {
        let mut query = self
            .db
            .prepare_cached(
                "SELECT id,revision,prompt,image_ids,EXISTS(SELECT 1 FROM chat_plans p WHERE p.id=s.id)
                 FROM chat_steers s WHERE chat=? ORDER BY rowid",
            )
            .map_err(db_err)?;
        query
            .query_map([chat.to_string()], row)
            .map_err(db_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_err)
    }

    /// From now on the turn takes messages.
    pub(in crate::chat) fn open_steers(&self, session: Uuid, plan: bool) -> io::Result<()> {
        self.db
            .execute(
                "INSERT INTO chat_steer_turns(session,plan)
                 SELECT session,?2 FROM turns WHERE session=?1 AND state='running'
                 ON CONFLICT(session) DO UPDATE SET plan=?2",
                params![session.to_string(), plan],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// The turn takes no more messages: what was not written yet is queued again.
    pub(in crate::chat) fn close_steers(&self, session: Uuid) -> io::Result<()> {
        let tx = immediate(&self.db)?;
        let key = [session.to_string()];
        tx.execute("DELETE FROM chat_steer_turns WHERE session=?", [&key[0]])
            .map_err(db_err)?;
        back(&tx, "session=? AND NOT sent", &key)?;
        tx.commit().map_err(db_err)
    }

    /// The next message to write to the agent, given out once.
    pub(in crate::chat) fn take_steer(&self, session: Uuid) -> io::Result<Option<Queued>> {
        // The worker asks often, and an update locks the profile even when it changes nothing.
        let waits: bool = self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM chat_steers WHERE session=? AND NOT sent)")
            .and_then(|mut query| query.query_row([session.to_string()], |r| r.get(0)))
            .map_err(db_err)?;
        if !waits {
            return Ok(None);
        }
        let mut query = self
            .db
            .prepare_cached(
                "UPDATE chat_steers SET sent=1 WHERE id=(
                    SELECT id FROM chat_steers WHERE session=? AND NOT sent ORDER BY rowid LIMIT 1)
                 RETURNING id,revision,prompt,image_ids,
                    EXISTS(SELECT 1 FROM chat_plans p WHERE p.id=chat_steers.id)",
            )
            .map_err(db_err)?;
        query
            .query_row([session.to_string()], row)
            .optional()
            .map_err(db_err)
    }

    /// The message as a line of Claude's input, with the id Claude reports it by.
    pub(in crate::chat) fn steer_line(&self, chat: Uuid, message: &Queued) -> io::Result<String> {
        let (ids, prompt) = (&message.image_attachments, message.prompt.clone());
        let input = images::input(
            &self.db,
            chat,
            Provider::Claude,
            ids,
            (prompt, 0),
            Path::new(""),
        )?;
        let mut line: Value = match input.0 {
            images::Message::Stdin(line) if !ids.is_empty() => serde_json::from_str(&line)?,
            _ => serde_json::from_str(&images::user_message(
                json!([{"type":"text","text":message.prompt}]),
            ))?,
        };
        line["uuid"] = message.id.to_string().into();
        Ok(format!("{line}\n"))
    }

    /// The message as `turn/steer` takes it. Its pictures are files, which have to stay until
    /// Codex has read it.
    pub(in crate::chat) fn steer_input(
        &self,
        (chat, session): (Uuid, Uuid),
        message: &Queued,
    ) -> io::Result<(Value, Option<images::ImageFiles>)> {
        // A new folder each time: one refused before can come again, and the turn's own pictures
        // lie beside it.
        let mut dir = self.store.root.join(session.to_string());
        let ids = &message.image_attachments;
        if !ids.is_empty() {
            for name in [images::DIRECTORY, &Uuid::new_v4().to_string()] {
                dir.push(name);
                crate::private::directory(&dir)?;
            }
        }
        let prompt = message.prompt.clone();
        let (_, files) = images::input(&self.db, chat, Provider::Codex, ids, (prompt, 0), &dir)?;
        let paths = files.as_ref().map_or(&[][..], images::ImageFiles::paths);
        Ok((codex_server::input(&message.prompt, paths), files))
    }

    /// Queues a message again that the agent did not read.
    pub(in crate::chat) fn return_steer(&self, session: Uuid, id: &str) -> io::Result<()> {
        let tx = immediate(&self.db)?;
        let which = [session.to_string(), id.to_owned()];
        back(&tx, "session=? AND id=?", &which)?;
        tx.commit().map_err(db_err)
    }

    /// The same for all that were written, once the agent has said its last word.
    pub(in crate::chat) fn return_unread_steers(&self, session: Uuid) -> io::Result<()> {
        let tx = immediate(&self.db)?;
        back(&tx, "session=? AND sent", &[session.to_string()])?;
        tx.commit().map_err(db_err)
    }

    pub(in crate::chat) fn has_unread_steers(&self, session: Uuid) -> io::Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_steers WHERE session=? AND sent)",
                [session.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    /// Keeps what the agent reports of a message: read here, `after` that much of the answer, or
    /// taken back unread. The step takes its place among the turn's `steps`. True when the
    /// agent began to read it, and so owes it a reply.
    pub(in crate::chat) fn steer_reported(
        &self,
        session: Uuid,
        event: &Value,
        steps: &mut Vec<Step>,
        after: usize,
    ) -> io::Result<bool> {
        let Some(id) = event["command_uuid"].as_str() else {
            return Ok(false);
        };
        if event["state"] == "cancelled" {
            self.return_steer(session, id)?;
        }
        if event["state"] != "started" {
            return Ok(false);
        }
        let tx = immediate(&self.db)?;
        let read = tx
            .query_row(
                "DELETE FROM chat_steers WHERE session=? AND id=? AND sent
                 RETURNING id,revision,prompt,image_ids,0",
                params![session.to_string(), id],
                row,
            )
            .optional()
            .map_err(db_err)?;
        let Some(read) = read else {
            return Ok(false);
        };
        let _ = crate::chat::async_questions::steered(&tx, session, id, &read.prompt);
        steps.push(Step {
            action: STEERED.to_owned(),
            target: read.prompt,
            started_ms: Some(now()),
            ended_ms: Some(now()),
            id: Some(read.id.to_string()),
            steer: Some(Steer {
                images: read.image_attachments,
                after,
            }),
            ..Step::default()
        });
        for said in ["chat_plans", "chat_by_hand"] {
            tx.execute(&format!("DELETE FROM {said} WHERE id=?"), [id])
                .map_err(db_err)?;
        }
        // Naming `prompt` has the history search read the turn again.
        tx.execute(
            "UPDATE turns SET prompt=prompt,steps=? WHERE session=?",
            params![serde_json::to_string(steps)?, session.to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(true)
    }
}

/// Takes a message out of the queue and into the turn `session`.
fn into(tx: &Transaction<'_>, id: Uuid, session: Uuid) -> io::Result<()> {
    tx.execute(
        "INSERT INTO chat_steers(id,chat,session,prompt,revision,created,image_ids)
         SELECT id,chat,?,prompt,revision,created,image_ids FROM chat_prompts WHERE id=?",
        params![session.to_string(), id.to_string()],
    )
    .map_err(db_err)?;
    tx.execute("DELETE FROM chat_prompts WHERE id=?", [id.to_string()])
        .map_err(holds::edit_error)?;
    Ok(())
}

fn back(tx: &Transaction<'_>, which: &str, key: &[String]) -> io::Result<()> {
    for sql in [
        format!("{REQUEUE} WHERE {which}"),
        format!("DELETE FROM chat_steers WHERE {which}"),
    ] {
        tx.execute(&sql, rusqlite::params_from_iter(key))
            .map_err(db_err)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
