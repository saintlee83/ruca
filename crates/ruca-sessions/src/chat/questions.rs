//! An owner may opt one personal Claude text turn into answering AskUserQuestion.
//! The live child owns the callback. Only a successful tool result can issue a receipt.
use super::{Admission, Chats, Provider, Uuid, bots::inbox, db_err, invalid, now};
use crate::State;
use ring::digest::{SHA256, digest};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

mod protocol;
#[cfg(test)]
mod tests;
mod worker;

const REVISION: u32 = 1;
const LIFETIME: Duration = Duration::from_secs(60);
const CONFIRM_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(25);

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub option_id: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub session_id: Uuid,
    pub turn_id: Uuid,
    pub turn: u64,
    pub item_id: Uuid,
    pub revision: u32,
    pub question: String,
    pub header: Option<String>,
    pub options: Vec<Choice>,
    pub expires_ms: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub session_id: Uuid,
    pub turn_id: Uuid,
    pub item_id: Uuid,
    pub revision: u32,
    pub option_id: String,
    pub request_id: Uuid,
    pub status: &'static str,
    pub replayed: bool,
}

pub struct Submission {
    receipt: Receipt,
    until: Instant,
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "This Claude question is unavailable",
    )
}

fn unconfirmed() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "Claude did not confirm this choice. Retry with the same request UUID to check its status.",
    )
}

fn current(expires: u64) -> bool {
    let at = now();
    at < expires && expires - at <= LIFETIME.as_millis() as u64
}

impl Chats {
    pub fn send_with_interactive_questions(
        &self,
        id: Uuid,
        prompt: &str,
        worker: &Path,
    ) -> io::Result<u64> {
        self.check_manual(id)?;
        self.question_target(id)?;
        self.admit_turn(id, prompt, worker, Admission::InteractiveQuestions, &[])
    }

    /// Whether a bot, a group, a run or an automation has the chat.
    pub(super) fn managed(&self, id: Uuid) -> io::Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(
                SELECT 1 FROM bot_work WHERE chat=?1
                UNION ALL SELECT 1 FROM bot_threads WHERE chat=?1
                UNION ALL SELECT 1 FROM bot_group_chats WHERE chat=?1
                UNION ALL SELECT 1 FROM run_workers WHERE chat=?1
                UNION ALL SELECT 1 FROM scheduled_work WHERE chat=?1)",
                [id.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    /// Stable host and callback binding. No prompt, account or directory passes over the wire.
    pub fn question_target(&self, id: Uuid) -> io::Result<Vec<u8>> {
        let chat = self.info(id)?;
        let mode = self.stored_options(id)?.permission;
        if id.is_nil()
            || chat.provider != Provider::Claude
            || chat.imported.is_some()
            || chat.account.is_some()
            || self.managed(id)?
            || !matches!(mode.as_deref(), None | Some("ask"))
            || chat.cwd.canonicalize()? != chat.cwd
        {
            return Err(invalid(
                "Choose an independent Claude chat without an account override, in default or ask mode",
            ));
        }
        let dir = crate::control::file_id(&crate::control::open_directory(&chat.cwd)?)?;
        let bytes = serde_json::to_vec(&(
            id,
            chat.created_ms,
            chat.cwd.as_os_str(),
            dir.as_slice(),
            mode,
        ))?;
        Ok(digest(&SHA256, &bytes).as_ref().to_vec())
    }

    pub(super) fn enable_turn_questions(&self, id: Uuid, sid: Uuid) -> io::Result<()> {
        if self.db.is_autocommit() || sid.is_nil() {
            return Err(denied());
        }
        let target = self.question_target(id)?;
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_question_turns(
                session TEXT PRIMARY KEY, chat TEXT NOT NULL, previous TEXT, binding BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS chat_questions(
                item TEXT PRIMARY KEY, chat TEXT NOT NULL, session TEXT NOT NULL, expires INTEGER NOT NULL,
                offer TEXT, state TEXT NOT NULL, choice TEXT, request TEXT UNIQUE);
             CREATE INDEX IF NOT EXISTS chat_question_pending ON chat_questions(chat,state);
             CREATE INDEX IF NOT EXISTS chat_question_session ON chat_questions(session);
             CREATE TRIGGER IF NOT EXISTS close_chat_questions AFTER UPDATE OF state ON turns
               WHEN NEW.state NOT IN ('queued','running')
             BEGIN
                DELETE FROM chat_questions WHERE session=NEW.session AND state='pending';
                UPDATE chat_questions SET state='unconfirmed',offer=NULL
                    WHERE session=NEW.session AND state IN ('selected','sending');
                DELETE FROM chat_question_turns WHERE session=NEW.session;
             END;"
        ).map_err(db_err)?;
        let n = self
            .db
            .execute(
                "INSERT INTO chat_question_turns(session,chat,previous,binding)
                SELECT t.session,c.id,c.thread,?3 FROM turns t JOIN chats c ON c.id=t.chat
                WHERE t.chat=?1 AND t.session=?2 AND t.state='queued' AND t.image_ids='[]'
                    AND t.number=(SELECT max(number) FROM turns WHERE chat=?1)",
                params![id.to_string(), sid.to_string(), target],
            )
            .map_err(db_err)?;
        if n != 1 {
            return Err(denied());
        }
        Ok(())
    }

    pub(super) fn turn_questions_enabled(&self, sid: Uuid) -> io::Result<bool> {
        if !inbox::has(&self.db, "chat_question_turns")? {
            return Ok(false);
        }
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_question_turns WHERE session=?)",
                [sid.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    fn check_question_owner(&self, id: Uuid, sid: Uuid) -> io::Result<u64> {
        let turn: Option<u64> = self
            .db
            .query_row(
                "SELECT t.number FROM chat_question_turns q JOIN turns t USING(session,chat)
             JOIN chats c ON c.id=t.chat WHERE t.chat=?1 AND t.session=?2 AND q.binding=?3
               AND t.state='running' AND t.image_ids='[]' AND c.thread IS q.previous
               AND t.number=(SELECT max(number) FROM turns WHERE chat=?1)",
                params![id.to_string(), sid.to_string(), self.question_target(id)?],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let turn = turn.ok_or_else(denied)?;
        let session = self.store.open(sid)?;
        let info = session.info()?;
        let cwd = self.info(id)?.cwd;
        if info.cwd != cwd
            || info.title != "claude"
            || !matches!(info.state, State::Starting | State::Running)
            || !matches!(
                session.activity_binding(&crate::control::open_directory(&cwd)?)?,
                Some((false, _))
            )
            || !session
                .db
                .query_row(
                    "SELECT stop=0 AND state IN ('starting','running') FROM session",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_err)?
        {
            return Err(denied());
        }
        Ok(turn)
    }

    fn offer_question(&self, id: Uuid, sid: Uuid, card: protocol::Card) -> io::Result<Offer> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let offer = Offer {
            session_id: id,
            turn_id: sid,
            turn: self.check_question_owner(id, sid)?,
            item_id: Uuid::new_v4(),
            revision: REVISION,
            question: card.question,
            header: card.header,
            options: card.options,
            expires_ms: now() + LIFETIME.as_millis() as u64,
        };
        tx.execute("INSERT INTO chat_questions(item,chat,session,expires,offer,state) VALUES(?,?,?,?,?,'pending')",
            params![offer.item_id.to_string(),id.to_string(),sid.to_string(),offer.expires_ms,serde_json::to_string(&offer)?]).map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(offer)
    }

    pub fn pending_questions(&self, id: Uuid) -> io::Result<Vec<Offer>> {
        self.question_target(id)?;
        if !inbox::has(&self.db, "chat_questions")? {
            return Ok(vec![]);
        }
        self.reconcile(id)?;
        let mut sql = self.db.prepare(
            "SELECT item,session,expires,offer FROM chat_questions WHERE chat=? AND state='pending'
                ORDER BY rowid DESC LIMIT 1").map_err(db_err)?;
        let mut rows = sql.query([id.to_string()]).map_err(db_err)?;
        let Some(row) = rows.next().map_err(db_err)? else {
            return Ok(vec![]);
        };
        let offer: Offer = serde_json::from_str(&row.get::<_, String>(3).map_err(db_err)?)?;
        if offer.session_id != id
            || offer.revision != REVISION
            || !current(offer.expires_ms)
            || row.get::<_, String>(0).map_err(db_err)? != offer.item_id.to_string()
            || row.get::<_, String>(1).map_err(db_err)? != offer.turn_id.to_string()
            || row.get::<_, u64>(2).map_err(db_err)? != offer.expires_ms
            || self.check_question_owner(id, offer.turn_id).ok() != Some(offer.turn)
        {
            return Ok(vec![]);
        }
        Ok(vec![offer])
    }

    pub fn respond_to_question(
        &self,
        chat: Uuid,
        turn: Uuid,
        item: Uuid,
        revision: u32,
        choice: &str,
        request: Uuid,
    ) -> io::Result<Receipt> {
        let submission = self.select_question(chat, turn, item, revision, choice, request)?;
        loop {
            if submission.confirmed(self)? {
                return Ok(submission.receipt);
            }
            thread::sleep(POLL);
        }
    }

    /// Record an intent exactly once. A paired caller can drop its locks between confirmation checks.
    pub fn select_question(
        &self,
        chat: Uuid,
        turn: Uuid,
        item: Uuid,
        revision: u32,
        choice: &str,
        request: Uuid,
    ) -> io::Result<Submission> {
        if request.is_nil()
            || item.is_nil()
            || turn.is_nil()
            || revision != REVISION
            || !matches!(
                choice,
                "q1:choice-1" | "q1:choice-2" | "q1:choice-3" | "q1:choice-4"
            )
        {
            return Err(invalid(
                "Choose one displayed option at the current revision",
            ));
        }
        self.question_target(chat)?;
        if !inbox::has(&self.db, "chat_questions")? {
            return Err(denied());
        }
        self.reconcile(chat)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let (state, saved, original, expires, body) = tx
            .query_row(
                "SELECT q.state, q.choice, q.request, q.expires, q.offer FROM chat_questions q
             JOIN turns t USING(chat,session) WHERE q.item=?1 AND q.chat=?2 AND q.session=?3
             AND NOT EXISTS(SELECT 1 FROM chat_questions WHERE request=?4 AND item!=?1)",
                params![
                    item.to_string(),
                    chat.to_string(),
                    turn.to_string(),
                    request.to_string()
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, u64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(denied)?;
        let replayed = original.is_some();
        if let Some(original) = original {
            if original != request.to_string() || saved.as_deref() != Some(choice) {
                return Err(invalid("This question already has a different response"));
            }
        } else {
            let offer: Offer = serde_json::from_str(&body.ok_or_else(denied)?)?;
            if state != "pending"
                || !current(expires)
                || expires != offer.expires_ms
                || offer.session_id != chat
                || offer.turn_id != turn
                || offer.item_id != item
                || offer.revision != revision
                || !offer.options.iter().any(|c| c.option_id == choice)
                || self.check_question_owner(chat, turn)? != offer.turn
            {
                return Err(denied());
            }
            if tx.execute("UPDATE chat_questions SET state='selected',choice=?,request=? WHERE item=? AND state='pending'",
                params![choice,request.to_string(),item.to_string()]).map_err(db_err)? != 1 {
                return Err(denied());
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(Submission {
            receipt: Receipt {
                session_id: chat,
                turn_id: turn,
                item_id: item,
                revision: revision + 1,
                option_id: choice.to_owned(),
                request_id: request,
                status: "confirmed",
                replayed,
            },
            until: Instant::now() + CONFIRM_WAIT,
        })
    }

    fn claim_question(&self, offer: &Offer) -> io::Result<Option<String>> {
        let state = self
            .db
            .query_row(
                "SELECT state,choice FROM chat_questions WHERE item=? AND session=? AND chat=?",
                params![
                    offer.item_id.to_string(),
                    offer.turn_id.to_string(),
                    offer.session_id.to_string()
                ],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(denied)?;
        if state.0 == "pending" {
            return Ok(None);
        }
        let choice = state.1.ok_or_else(denied)?;
        if state.0 != "selected" || !offer.options.iter().any(|c| c.option_id == choice) {
            return Err(denied());
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        if self.check_question_owner(offer.session_id,offer.turn_id)? != offer.turn || !current(offer.expires_ms)
            || tx.execute("UPDATE chat_questions SET state='sending' WHERE item=? AND state='selected' AND choice=?
                AND offer=? AND expires=?",params![offer.item_id.to_string(),choice,serde_json::to_string(offer)?,offer.expires_ms])
                .map_err(db_err)? != 1 {
            return Err(denied());
        }
        tx.commit().map_err(db_err)?;
        Ok(Some(choice))
    }

    fn finish_question(&self, offer: &Offer, confirmed: bool) -> io::Result<()> {
        if confirmed
            && current(offer.expires_ms)
            && self
                .check_question_owner(offer.session_id, offer.turn_id)
                .ok()
                == Some(offer.turn)
        {
            self.db.execute("UPDATE chat_questions SET state='confirmed',offer=NULL WHERE item=? AND state='sending'",
                [offer.item_id.to_string()]).map_err(db_err)?;
        } else {
            self.db.execute("UPDATE chat_questions SET state='unconfirmed',offer=NULL WHERE item=? AND state!='confirmed'",
                [offer.item_id.to_string()]).map_err(db_err)?;
            self.db
                .execute(
                    "DELETE FROM chat_questions WHERE item=? AND request IS NULL",
                    [offer.item_id.to_string()],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }
}

impl Submission {
    pub fn confirmed(&self, chats: &Chats) -> io::Result<bool> {
        let r = &self.receipt;
        let state: String = chats.db.query_row(
            "SELECT state FROM chat_questions WHERE item=? AND session=? AND chat=? AND choice=? AND request=?",
            params![r.item_id.to_string(),r.turn_id.to_string(),r.session_id.to_string(),r.option_id,r.request_id.to_string()],
            |row| row.get(0)).optional().map_err(db_err)?.ok_or_else(denied)?;
        match state.as_str() {
            "confirmed" => Ok(true),
            "selected" | "sending" if Instant::now() < self.until => Ok(false),
            _ => Err(unconfirmed()),
        }
    }
    pub fn receipt(self, chats: &Chats) -> io::Result<Receipt> {
        if !self.confirmed(chats)? {
            return Err(unconfirmed());
        }
        Ok(self.receipt)
    }
}
