//! Paired, non-mutating views of the exact independent native chat.
//! Do not reconcile a worker, follow a provider thread or load a transcript
//! to produce a list. Only the explicit message request may read its text.
mod messages;
mod servers;
pub use messages::MessageCache;

use super::{
    Chats, MAX_SEQUENCE, Provider, Target, Uuid, Value, db_err, denied, invalid, io, json,
    mentions, params,
};
use crate::chat::{OWNER_STOPPED, rewind::COPIED};
use rusqlite::OptionalExtension;

#[derive(Clone, Copy)]
pub enum Read<'a> {
    Summary,
    Status,
    Servers,
    Message(Message<'a>),
}

#[derive(Clone, Copy)]
pub struct Message<'a> {
    pub turn: u64,
    pub answer: bool,
    pub version: &'a str,
    pub content_version: Option<&'a str>,
    pub offset: usize,
}

#[derive(PartialEq)]
struct Head {
    floor: u64,
    epoch: String,
    sequence: u64,
    latest: Option<(u64, String, String)>,
    title: Option<String>,
}

/// Keep worker identifiers private while rechecking the original target
/// after reading, including if the database was replaced during a request.
pub struct Snapshot {
    head: Head,
    recent: Option<Vec<messages::Turn>>,
    opened: Option<messages::Opened>,
    pub value: Value,
}

// Match the verdict of the completion watch, including on the summary
// and saved-server screens. An unexplained interruption stays interrupted.
const STATE: &str = "CASE WHEN t.state='interrupted' AND t.error=?1
                      THEN 'canceled' ELSE t.state END";

fn valid_state(state: &str) -> bool {
    matches!(
        state,
        "queued"
            | "running"
            | "completed"
            | "failed"
            | "interrupted"
            | "canceled"
            | "cancelled"
            | "stopped"
    )
}

fn worker(session: &str) -> io::Result<Uuid> {
    Uuid::parse_str(session)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == session)
        .ok_or_else(denied)
}

fn title(label: Option<String>) -> Option<String> {
    // Never substitute a prompt for an untitled conversation.
    label.filter(|s| {
        !s.trim().is_empty()
            && s.encode_utf16().count() <= 96
            && !s.contains(['/', '\\'])
            && !s.chars().any(char::is_control)
            && ruca_workspace::redact::shown(s) == *s
    })
}

impl Target {
    pub fn allows_saved_servers(&self, chats: &Chats) -> io::Result<bool> {
        self.personal(chats)?;
        Ok(matches!(self.provider, Provider::Claude | Provider::Codex))
    }

    fn head(&self, chats: &Chats) -> io::Result<Head> {
        let info = self.personal(chats)?;
        let (floor, epoch, sequence) = self.position(chats)?;
        if self.created > MAX_SEQUENCE || sequence > MAX_SEQUENCE || floor > MAX_SEQUENCE {
            return Err(denied());
        }
        let latest = if sequence > floor {
            chats.db.query_row(
                &format!("SELECT number,session,{STATE} FROM turns t WHERE chat=?2 AND number=?3 AND NOT {COPIED}"),
                params![OWNER_STOPPED,self.id.to_string(),sequence],
                |row| Ok((row.get::<_,u64>(0)?, row.get::<_,String>(1)?, row.get::<_,String>(2)?))
            ).optional().map_err(db_err)?
        } else {
            None
        };
        if let Some((n, session, state)) = &latest {
            worker(session)?;
            if *n != sequence || !valid_state(state) {
                return Err(denied());
            }
        }
        Ok(Head {
            floor,
            epoch,
            sequence,
            latest,
            title: title(info.title),
        })
    }

    pub fn shared_snapshot(&self, chats: &Chats, read: Read<'_>) -> io::Result<Snapshot> {
        self.snapshot(chats, read, None)
    }

    fn snapshot(
        &self,
        chats: &Chats,
        read: Read<'_>,
        cache: Option<&MessageCache>,
    ) -> io::Result<Snapshot> {
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        let head = self.head(chats)?;
        let latest = head
            .latest
            .as_ref()
            .map(|(turn, _, state)| json!({"turn":turn,"state":state}));
        let mut value = json!({"sessionId":self.id,"provider":self.provider,"createdMs":self.created,"latest":latest});
        if matches!(read, Read::Summary | Read::Status) {
            value["title"] = json!(head.title);
        }
        if !matches!(read, Read::Summary) {
            value["afterTurn"] = json!(head.floor);
            value["cursor"] = json!({"epoch":head.epoch,"sequence":head.sequence});
        }
        let mut opened = None;
        let recent = match read {
            Read::Summary => None,
            Read::Servers => {
                self.saved_servers(chats, &head, &mut value)?;
                None
            }
            Read::Status | Read::Message(_) => {
                let recent = self.recent(chats, &head)?;
                match read {
                    Read::Message(message) => {
                        opened =
                            Some(self.selected_text(chats, &recent, message, cache, &mut value)?);
                    }
                    _ => messages::outline(&recent, &mut value),
                }
                Some(recent)
            }
        };
        tx.commit().map_err(db_err)?;
        Ok(Snapshot {
            head,
            recent,
            opened,
            value,
        })
    }

    pub fn confirm_snapshot(&self, chats: &Chats, snapshot: &Snapshot) -> io::Result<()> {
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        if self.head(chats)? != snapshot.head || snapshot.value["sessionId"] != self.id.to_string()
        {
            return Err(denied());
        }
        if let Some(recent) = &snapshot.recent {
            if *recent != self.recent(chats, &snapshot.head)? {
                return Err(denied());
            }
            if let Some(opened) = &snapshot.opened {
                opened.confirm(chats, self.id, recent)?;
            }
        }
        tx.commit().map_err(db_err)
    }
}

#[cfg(test)]
mod tests;
