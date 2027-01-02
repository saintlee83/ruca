//! A completed, nonblocking Codex question is part of a personal chat.
//! It has no server request, tool reply, approval or outgoing message.
mod delivery;
pub(in crate::chat) use delivery::{complete, steered};
mod record;
pub(in crate::chat) use record::Recorder;

use super::{Chats, MAX_SEQUENCE, Provider, Target, Uuid, db_err, denied, invalid, io, params};
use crate::{chat::rewind::COPIED, control};
use ring::digest::{SHA256, digest};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub title: String,
    pub options: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub session_id: Uuid,
    pub item_id: String,
    pub turn: u64,
    pub questions: Vec<Question>,
}

pub(in crate::chat) fn schema(db: &Connection) -> io::Result<()> {
    // Keep a tombstone for a superseded item, so a duplicate provider
    // frame cannot become a new card. Discard its question text.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_async_questions(
            chat TEXT NOT NULL,session TEXT NOT NULL,number INTEGER NOT NULL,
            origin BLOB NOT NULL,binding BLOB NOT NULL,nonce TEXT NOT NULL,questions TEXT NOT NULL,
            state TEXT NOT NULL CHECK(state IN ('open','skipped','retired')),
            PRIMARY KEY(session,origin));
         CREATE UNIQUE INDEX IF NOT EXISTS chat_async_current ON chat_async_questions(chat)
            WHERE state!='retired';
         CREATE TRIGGER IF NOT EXISTS chat_async_turn_removed AFTER DELETE ON turns
            BEGIN DELETE FROM chat_async_questions WHERE session=OLD.session; END;
         CREATE TRIGGER IF NOT EXISTS chat_async_chat_removed AFTER DELETE ON chats
            BEGIN DELETE FROM chat_async_questions WHERE chat=OLD.id; END;",
    )
    .map_err(db_err)
}

fn hash(value: impl Serialize) -> io::Result<[u8; 32]> {
    Ok(digest(&SHA256, &serde_json::to_vec(&value)?)
        .as_ref()
        .try_into()
        .expect("SHA-256 length"))
}

fn valid(questions: &[Question]) -> bool {
    let mut size = 0;
    let mut fits = |s: &str, limit, multiline| {
        size += s.len();
        s.len() <= limit && !s.trim().is_empty() && size <= 32 * 1024 &&
            !s.chars().any(|c| {
                c.is_control() && !(multiline && matches!(c, '\n' | '\t'))
                    || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
    };
    (1..=16).contains(&questions.len())
        && questions.iter().all(|q| {
            fits(&q.title, 4096, true)
                && q.options.len() <= 16
                && q.options.iter().all(|s| fits(s, 1024, false))
        })
}

struct Current {
    card: Card,
    skipped: bool,
    nonce: String,
}

impl Target {
    pub fn allows_async_questions(&self, chats: &Chats) -> io::Result<bool> {
        self.personal(chats)?;
        Ok(self.provider == Provider::Codex)
    }

    /// An opaque scope for this exact conversation and current context.
    /// No path, account, provider thread or worker ID leaves this layer.
    pub fn async_question_scope(&self, chats: &Chats, turn: u64) -> io::Result<[u8; 32]> {
        let session: String = chats
            .db
            .query_row(
                &format!("SELECT session FROM turns t WHERE chat=? AND number=? AND NOT {COPIED}"),
                params![self.id.to_string(), turn],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(denied)?;
        let owner = self.question_scope(chats, chats.thread(self.id)?.as_deref())?;
        hash((owner, turn, session))
    }

    fn question_scope(&self, chats: &Chats, thread: Option<&str>) -> io::Result<[u8; 32]> {
        if !self.allows_async_questions(chats)? {
            return Err(denied());
        }
        let account = self.account.as_ref().map(|a| a.binding()).transpose()?;
        let folder = control::file_id(&control::open_directory(&self.cwd)?)?;
        let database =
            crate::terminal_recovery::entry_id(&chats.store.root.join(crate::chat::DATABASE))?;
        hash((
            self.id,
            self.created,
            self.provider,
            self.cwd.as_os_str(),
            folder.as_slice(),
            database,
            account,
            self.boundary(chats)?,
            thread,
        ))
    }

    fn current_question(&self, chats: &Chats) -> io::Result<Option<Current>> {
        if !self.allows_async_questions(chats)? {
            return Err(denied());
        }
        let row=chats.db.query_row(
            &format!("SELECT q.number,q.session,q.origin,q.binding,q.nonce,q.questions,q.state
                FROM chat_async_questions q JOIN turns t ON t.session=q.session AND t.number=q.number AND t.chat=q.chat
                WHERE q.chat=? AND q.state!='retired' AND t.number>? AND NOT {COPIED} AND t.state!='queued'
                AND octet_length(q.questions)<=98304"),
            params![self.id.to_string(),self.boundary(chats)?],
            |r|Ok((r.get::<_,u64>(0)?,r.get::<_,String>(1)?,r.get::<_,Vec<u8>>(2)?,
                   r.get::<_,Vec<u8>>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?))
        ).optional().map_err(db_err)?;
        let Some((turn, session, origin, binding, nonce, raw, state)) = row else {
            return Ok(None);
        };
        if !(1..=MAX_SEQUENCE).contains(&turn)
            || origin.len() != 32
            || binding.as_slice() != self.async_question_scope(chats, turn)?
            || [&session, &nonce].iter().any(|key| {
                !Uuid::parse_str(key).is_ok_and(|id| !id.is_nil() && id.to_string() == key.as_str())
            })
        {
            return Err(denied());
        }
        let questions: Vec<Question> = serde_json::from_str(&raw)?;
        if !valid(&questions) {
            return Err(denied());
        }
        let item_id = hex::encode(hash((binding, turn, session, origin, &nonce, &questions))?);
        Ok(Some(Current {
            card: Card {
                session_id: self.id,
                item_id,
                turn,
                questions,
            },
            skipped: state == "skipped",
            nonce,
        }))
    }

    /// Only the most recent outstanding row. Hiding it never uncovers an earlier one.
    pub fn async_questions(&self, chats: &Chats) -> io::Result<Option<Card>> {
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        let current = self.current_question(chats)?;
        tx.commit().map_err(db_err)?;
        Ok(current.filter(|r| !r.skipped).map(|r| r.card))
    }

    /// True on the first dismissal, false when replaying that same dismissal.
    /// No request is sent to Codex.
    pub fn skip_async_questions(&self, chats: &Chats, item_id: &str) -> io::Result<bool> {
        if item_id.len() != 64
            || !item_id
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            return Err(invalid("Use the item ID shown for this question"));
        }
        let tx = Transaction::new_unchecked(&chats.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let current = self
            .current_question(chats)?
            .filter(|r| r.card.item_id == item_id)
            .ok_or_else(denied)?;
        if current.skipped {
            return Ok(false);
        }
        let changed=tx.execute(
            "UPDATE chat_async_questions SET state='skipped' WHERE chat=? AND nonce=? AND state='open'",
            params![self.id.to_string(),current.nonce],
        ).map_err(db_err)?;
        if changed != 1
            || !self
                .current_question(chats)?
                .is_some_and(|now| now.skipped && now.card == current.card)
        {
            return Err(denied());
        }
        tx.commit().map_err(db_err)?;
        Ok(true)
    }
}

impl Chats {
    /// An indexed hint for scheduling a verified read. This does not grant
    /// access to the question or establish that the current owner matches.
    pub fn has_async_questions(&self, chat: Uuid) -> io::Result<bool> {
        let id = chat.to_string();
        let number: Option<u64> = self
            .db
            .query_row(
                &format!(
                    "SELECT q.number FROM chat_async_questions q JOIN turns t
                ON t.number=q.number AND t.session=q.session AND q.chat=t.chat
                WHERE q.chat=? AND q.state!='retired' AND q.state='open'
                    AND t.state!='queued' AND NOT {COPIED}"
                ),
                [&id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let Some(number) = number else {
            return Ok(false);
        };
        // Older windows can clear a context without retiring this table's
        // row. Never keep that card on screen during the background check.
        if !self
            .db
            .table_exists(None, "chat_context_clears")
            .map_err(db_err)?
        {
            return Ok(true);
        }
        self.db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM chat_context_clears WHERE chat=? AND after_turn>=?)",
            params![id,number],|row|row.get(0)
        ).map_err(db_err)
    }

    pub fn async_questions(&self, chat: Uuid) -> io::Result<Option<Card>> {
        if !self.has_async_questions(chat)? {
            return Ok(None);
        }
        match Target::capture(self, chat).and_then(|t| t.async_questions(self)) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                ) =>
            {
                Ok(None)
            }
            other => other,
        }
    }
    pub fn skip_async_questions(&self, chat: Uuid, item_id: &str) -> io::Result<bool> {
        Target::capture(self, chat)?.skip_async_questions(self, item_id)
    }
}

#[cfg(test)]
mod tests;
