//! A local send can opt one Gemini image turn into supervised, one-time
//! permissions. Only the worker holding the actual ACP request can answer it.
use super::{Chats, Provider, Uuid, bots::inbox, db_err, invalid, now};
use crate::State;
use ring::digest::{SHA256, digest};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io, time::Duration};

mod options;
#[cfg(test)]
mod tests;

pub(super) const LIFETIME: Duration = Duration::from_secs(60);
const REVISION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub session_id: Uuid,
    pub turn_id: Uuid,
    pub turn: u64,
    pub item_id: Uuid,
    pub revision: u32,
    pub title: String,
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
    /// recorded = stored decision, written = flushed to the pipe only,
    /// unconfirmed = the worker ended or delivery could not be verified.
    pub status: String,
    pub replayed: bool,
}

pub(super) enum Action {
    Wait,
    Cancel,
    Select(String),
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "This tool request is no longer available",
    )
}

fn current(expires: u64) -> bool {
    let at = now();
    at < expires && expires - at <= LIFETIME.as_millis() as u64
}

impl Chats {
    // Only the explicit owner send path calls this, inside the same transaction
    // as turns INSERT. No persistent preference or chat-wide grant is created.
    pub(super) fn enable_turn_approvals(&self, chat: Uuid, sid: Uuid) -> io::Result<()> {
        if self.db.is_autocommit() || sid.is_nil() || chat.is_nil() {
            return Err(unavailable());
        }
        let binding = self.approval_scope(chat, sid, "queued")?;
        let previous = self.thread(chat)?;
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_approval_turns(
                session TEXT PRIMARY KEY, chat TEXT NOT NULL, previous TEXT, binding BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS chat_tool_approvals(
                item TEXT PRIMARY KEY, chat TEXT NOT NULL, session TEXT NOT NULL, native TEXT,
                offer TEXT, expires INTEGER NOT NULL, status TEXT NOT NULL,
                choice TEXT, request TEXT UNIQUE);
             CREATE INDEX IF NOT EXISTS chat_tool_approval_session ON chat_tool_approvals(session);
             CREATE INDEX IF NOT EXISTS chat_tool_approval_pending ON chat_tool_approvals(chat,status);
             CREATE TRIGGER IF NOT EXISTS close_chat_approvals AFTER UPDATE OF state ON turns
                WHEN NEW.state NOT IN ('queued','running')
             BEGIN
                DELETE FROM chat_tool_approvals WHERE session=NEW.session AND status='pending';
                UPDATE chat_tool_approvals SET status='unconfirmed',offer=NULL,native=NULL
                    WHERE session=NEW.session AND status IN ('recorded','writing');
                DELETE FROM chat_approval_turns WHERE session=NEW.session;
             END;"
        ).map_err(db_err)?;
        self.db
            .execute(
                "INSERT INTO chat_approval_turns(session,chat,previous,binding) VALUES(?,?,?,?)",
                params![sid.to_string(), chat.to_string(), previous, binding],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub(super) fn turn_approvals_enabled(&self, sid: Uuid) -> io::Result<bool> {
        if !inbox::has(&self.db, "chat_approval_turns")? {
            return Ok(false);
        }
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_approval_turns WHERE session=?)",
                [sid.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    fn approval_scope(&self, chat: Uuid, sid: Uuid, state: &str) -> io::Result<Vec<u8>> {
        let info = self.info(chat)?;
        let permission = self.stored_options(chat)?.permission;
        let independent: bool = self
            .db
            .query_row(
                "SELECT EXISTS(
                SELECT 1 FROM turns WHERE chat=?1 AND session=?2 AND state=?3
                  AND number=(SELECT max(number) FROM turns WHERE chat=?1)
                  AND json_array_length(image_ids) BETWEEN 1 AND ?4)
             AND NOT EXISTS(
                SELECT 1 FROM bot_work WHERE chat=?1
                UNION ALL SELECT 1 FROM bot_threads WHERE chat=?1
                UNION ALL SELECT 1 FROM bot_group_chats WHERE chat=?1
                UNION ALL SELECT 1 FROM run_workers WHERE chat=?1
                UNION ALL SELECT 1 FROM scheduled_work WHERE chat=?1
                UNION ALL SELECT 1 FROM chat_provider_accounts WHERE chat=?1)",
                params![
                    chat.to_string(),
                    sid.to_string(),
                    state,
                    super::attachments::MAX_IMAGES as i64
                ],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !independent
            || info.provider != Provider::Gemini
            || info.imported.is_some()
            || info.account.is_some()
            || !matches!(permission.as_deref(), None | Some("ask"))
            || info.cwd.canonicalize()? != info.cwd
            || !info.cwd.is_dir()
        {
            return Err(invalid(
                "Interactive approvals require a personal Gemini image turn in default or ask mode",
            ));
        }
        let cwd = crate::control::file_id(&crate::control::open_directory(&info.cwd)?)?;
        Ok(digest(
            &SHA256,
            &serde_json::to_vec(&(chat, sid, info.cwd.as_os_str(), cwd.as_slice(), permission))?,
        )
        .as_ref()
        .to_vec())
    }

    // A saved request is not a live callback. Recheck the original worker,
    // including its stop bit, and the exact provider session on every decision.
    fn approval_owner(&self, chat: Uuid, sid: Uuid, native: &str) -> io::Result<bool> {
        let binding: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT a.binding FROM chat_approval_turns a JOIN chats c ON c.id=a.chat
             WHERE a.chat=?1 AND a.session=?2 AND c.thread=?3
               AND (a.previous IS NULL OR a.previous=?3)",
                params![chat.to_string(), sid.to_string(), native],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let Some(binding) = binding else {
            return Ok(false);
        };
        if !native.parse::<Uuid>().is_ok_and(|id| !id.is_nil())
            || self.approval_scope(chat, sid, "running")? != binding
        {
            return Ok(false);
        }
        let session = self.store.open(sid)?;
        let info = session.info()?;
        if !matches!(info.state, State::Starting | State::Running)
            || info.cwd != self.info(chat)?.cwd
        {
            return Ok(false);
        }
        session
            .db
            .query_row(
                "SELECT stop=0 AND state IN ('starting','running') FROM session",
                [],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    pub(super) fn offer_approval(
        &self,
        chat: Uuid,
        sid: Uuid,
        native: &str,
        body: &Value,
    ) -> io::Result<Option<Offer>> {
        let Some((title, options)) = options::parse(native, body) else {
            return Ok(None);
        };
        if !self.turn_approvals_enabled(sid)? {
            return Ok(None);
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        if !self.approval_owner(chat, sid, native).unwrap_or(false) {
            return Ok(None);
        }
        let turn = tx
            .query_row(
                "SELECT number FROM turns WHERE session=?",
                [sid.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let offer = Offer {
            session_id: chat,
            turn_id: sid,
            turn,
            item_id: Uuid::new_v4(),
            revision: REVISION,
            title,
            options,
            expires_ms: now().saturating_add(LIFETIME.as_millis() as u64),
        };
        tx.execute(
            "INSERT INTO chat_tool_approvals(item,chat,session,native,offer,expires,status)
             VALUES(?,?,?,?,?,?,'pending')",
            params![
                offer.item_id.to_string(),
                chat.to_string(),
                sid.to_string(),
                native,
                serde_json::to_string(&offer)?,
                offer.expires_ms
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(Some(offer))
    }

    pub fn pending_approvals(&self, chat: Uuid) -> io::Result<Vec<Offer>> {
        if !inbox::has(&self.db, "chat_tool_approvals")? {
            return Ok(vec![]);
        }
        self.reconcile(chat)?;
        let mut stmt = self
            .db
            .prepare(
                "SELECT item,session,native,offer,expires FROM chat_tool_approvals
             WHERE chat=? AND status='pending' ORDER BY rowid LIMIT 8",
            )
            .map_err(db_err)?;
        let mut rows = stmt.query([chat.to_string()]).map_err(db_err)?;
        let mut offers = vec![];
        while let Some(row) = rows.next().map_err(db_err)? {
            let offer: Offer = serde_json::from_str(&row.get::<_, String>(3).map_err(db_err)?)?;
            let native: String = row.get(2).map_err(db_err)?;
            if offer.session_id == chat
                && current(offer.expires_ms)
                && row.get::<_, String>(0).map_err(db_err)? == offer.item_id.to_string()
                && row.get::<_, String>(1).map_err(db_err)? == offer.turn_id.to_string()
                && row.get::<_, u64>(4).map_err(db_err)? == offer.expires_ms
                && self
                    .approval_owner(chat, offer.turn_id, &native)
                    .unwrap_or(false)
            {
                offers.push(offer);
            }
        }
        Ok(offers)
    }

    pub fn respond_to_approval(
        &self,
        chat: Uuid,
        turn_id: Uuid,
        item_id: Uuid,
        expected_revision: u32,
        option_id: &str,
        request_id: Uuid,
    ) -> io::Result<Receipt> {
        if request_id.is_nil() || expected_revision != REVISION || !options::valid_id(option_id) {
            return Err(invalid(
                "Review the current request and choose a one-time option",
            ));
        }
        if !inbox::has(&self.db, "chat_tool_approvals")? {
            return Err(unavailable());
        }
        self.reconcile(chat)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let row = tx
            .query_row(
                "SELECT status,choice,native,offer,expires FROM chat_tool_approvals
             WHERE item=?1 AND chat=?2 AND session=?3
               AND NOT EXISTS(SELECT 1 FROM chat_tool_approvals WHERE request=?4 AND item!=?1)",
                params![
                    item_id.to_string(),
                    chat.to_string(),
                    turn_id.to_string(),
                    request_id.to_string()
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, u64>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(unavailable)?;
        let (mut status, choice, native, body, expires) = row;
        let replayed = choice.is_some();
        if let Some(saved) = choice {
            if saved != option_id {
                return Err(invalid("This request already has a different decision"));
            }
            if status == "writing" {
                status = "recorded".to_owned();
            }
            if status == "recorded"
                && (!current(expires)
                    || !self
                        .approval_owner(chat, turn_id, native.as_deref().unwrap_or_default())
                        .unwrap_or(false))
            {
                status = "unconfirmed".to_owned();
                self.finish_approval(item_id, false)?;
            }
        } else {
            let offer: Offer = serde_json::from_str(&body.ok_or_else(unavailable)?)?;
            if status != "pending"
                || offer.session_id != chat
                || offer.turn_id != turn_id
                || offer.item_id != item_id
                || offer.revision != expected_revision
                || offer.expires_ms != expires
                || !offer.options.iter().any(|v| v.option_id == option_id)
                || !self
                    .approval_owner(chat, turn_id, &native.ok_or_else(unavailable)?)
                    .unwrap_or(false)
                || !current(expires)
            {
                return Err(unavailable());
            }
            let changed = tx
                .execute(
                    "UPDATE chat_tool_approvals SET status='recorded',choice=?,request=?
                 WHERE item=? AND status='pending' AND choice IS NULL",
                    params![option_id, request_id.to_string(), item_id.to_string()],
                )
                .map_err(db_err)?;
            if changed != 1 {
                return Err(unavailable());
            }
            status = "recorded".to_owned();
        }
        tx.commit().map_err(db_err)?;
        Ok(Receipt {
            session_id: chat,
            turn_id,
            item_id,
            revision: REVISION + 1,
            option_id: option_id.to_owned(),
            status,
            replayed,
        })
    }

    // Only called for the request retained in the worker's live ACP connection.
    // No callback is ever reconstructed from a stored decision after restart.
    pub(super) fn poll_approval(&self, offer: &Offer, native: &str) -> io::Result<Action> {
        let saved = self
            .db
            .query_row(
                "SELECT a.status,a.choice,a.expires FROM chat_tool_approvals a
             JOIN turns t ON t.session=a.session AND t.chat=a.chat AND t.state='running'
             JOIN chats c ON c.id=a.chat AND c.thread=a.native AND c.provider='gemini'
             LEFT JOIN chat_options o ON o.chat=a.chat
             WHERE a.item=? AND a.session=? AND a.native=?
               AND (o.permission IS NULL OR o.permission='ask')",
                params![offer.item_id.to_string(), offer.turn_id.to_string(), native],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, u64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        let Some((status, choice, expires)) = saved else {
            return Ok(Action::Cancel);
        };
        if expires != offer.expires_ms || !current(expires) {
            return Ok(Action::Cancel);
        }
        match (status.as_str(), choice) {
            ("pending", None) => Ok(Action::Wait),
            ("recorded", Some(choice)) if offer.options.iter().any(|v| v.option_id == choice) => {
                let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
                    .map_err(db_err)?;
                if !self
                    .approval_owner(offer.session_id, offer.turn_id, native)
                    .unwrap_or(false)
                    || !current(expires)
                {
                    return Ok(Action::Cancel);
                }
                let claimed = tx
                    .execute(
                        "UPDATE chat_tool_approvals SET status='writing'
                     WHERE item=? AND status='recorded' AND choice=? AND expires=?",
                        params![offer.item_id.to_string(), choice, expires],
                    )
                    .map_err(db_err)?;
                tx.commit().map_err(db_err)?;
                Ok(if claimed == 1 {
                    Action::Select(choice)
                } else {
                    Action::Cancel
                })
            }
            _ => Ok(Action::Cancel),
        }
    }

    pub(super) fn may_write_approval(&self, offer: &Offer, native: &str, option: &str) -> bool {
        self.approval_owner(offer.session_id, offer.turn_id, native)
            .unwrap_or(false)
            && self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM chat_tool_approvals
                 WHERE item=? AND chat=? AND session=? AND native=? AND status='writing'
                   AND choice=? AND expires=?)",
                    params![
                        offer.item_id.to_string(),
                        offer.session_id.to_string(),
                        offer.turn_id.to_string(),
                        native,
                        option,
                        offer.expires_ms
                    ],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap_or(false)
            && current(offer.expires_ms)
    }

    pub(super) fn finish_approval(&self, item: Uuid, written: bool) -> io::Result<()> {
        // Keep only the selected option and receipt. Titles never outlive a request.
        self.db
            .execute(
                "UPDATE chat_tool_approvals SET
              status=CASE WHEN status='pending' THEN 'cancelled' ELSE ? END,offer=NULL,native=NULL
             WHERE item=? AND status IN ('pending','recorded','writing')",
                params![
                    if written { "written" } else { "unconfirmed" },
                    item.to_string()
                ],
            )
            .map_err(db_err)?;
        if !written {
            self.db
                .execute(
                    "DELETE FROM chat_tool_approvals WHERE item=? AND status='cancelled'",
                    [item.to_string()],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }
}
