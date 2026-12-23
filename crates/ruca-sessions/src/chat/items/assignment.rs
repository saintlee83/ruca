//! Responsibility for an item. The owner takes it within its board. Another bot
//! takes it onto its own board and into its home chat, with links, status and
//! history. Existing items belong to their bot until reassigned.
use super::*;
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Assignee {
    Owner {},
    Bot {
        #[serde(rename = "botId")]
        bot_id: Uuid,
    },
}

impl Assignee {
    pub(super) fn current(bot: Uuid, owner: bool) -> Self {
        if owner {
            Self::Owner {}
        } else {
            Self::Bot { bot_id: bot }
        }
    }
}

impl std::str::FromStr for Assignee {
    type Err = &'static str;
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if raw == "owner" {
            return Ok(Self::Owner {});
        }
        let error = "Use owner or bot:<bot UUID>";
        let bot_id = raw
            .strip_prefix("bot:")
            .ok_or(error)?
            .parse::<Uuid>()
            .map_err(|_| error)?;
        if bot_id.is_nil() {
            return Err(error);
        }
        Ok(Self::Bot { bot_id })
    }
}

pub(super) fn owner_column(db: &Connection, table: &'static str) -> io::Result<String> {
    if !bots::inbox::has(db, "bot_item_owner_assignments")? {
        return Ok("0".into());
    }
    Ok(format!(
        "EXISTS(SELECT 1 FROM bot_item_owner_assignments a
         WHERE a.bot={table}.bot AND a.item={table}.number)"
    ))
}

/// All suggestion queries bind bot_items as b. Filter before the page limit.
pub(in crate::chat) fn suggestion_filter(db: &Connection) -> io::Result<&'static str> {
    Ok(if bots::inbox::has(db, "bot_item_owner_assignments")? {
        " AND NOT EXISTS(SELECT 1 FROM bot_item_owner_assignments a
                         WHERE a.bot=b.bot AND a.item=b.number)"
    } else {
        ""
    })
}

pub(super) fn reserved(db: &Connection, request: Uuid) -> io::Result<bool> {
    if !bots::inbox::has(db, "bot_item_assignment_receipts")? {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_item_assignment_receipts WHERE request=?)",
        [request.to_string()],
        |r| r.get(0),
    )
    .map_err(db_err)
}

fn install(tx: &Transaction<'_>) -> io::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_item_owner_assignments(
            item INTEGER PRIMARY KEY,bot TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS bot_item_assignment_receipts(
            request TEXT PRIMARY KEY,fingerprint BLOB NOT NULL,receipt TEXT NOT NULL);",
    )
    .map_err(db_err)
}

fn conflict() -> io::Error {
    invalid("The request ID already belongs to a different item operation")
}

impl Chats {
    fn move_item(
        &self,
        tx: &Transaction<'_>,
        from: Uuid,
        number: u64,
        to: &bots::Bot,
    ) -> io::Result<()> {
        let folder = self.bot(from)?.cwd;
        if folder != to.cwd {
            // A file link is relative to its bot's folder, so it would name another file there.
            let files = tx
                .prepare("SELECT reference FROM bot_item_links WHERE item=? AND kind='file'")
                .map_err(db_err)?
                .query_map([number], |r| r.get::<_, String>(0))
                .map_err(db_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(db_err)?;
            for file in files {
                let path = folder.join(&file);
                let path = path.to_str().ok_or_else(|| {
                    invalid("A linked file's folder name cannot be saved for another bot")
                })?;
                tx.execute(
                    "UPDATE OR REPLACE bot_item_links SET reference=? WHERE item=? AND kind='file' AND reference=?",
                    params![path, number, file],
                )
                .map_err(db_err)?;
            }
        }
        let chat = self.find_or_open_thread(to.id, "home")?;
        tx.execute(
            "UPDATE bot_items SET bot=?,chat=? WHERE number=?",
            params![to.id.to_string(), chat.to_string(), number],
        )
        .map_err(db_err)?;
        Ok(())
    }

    /// Only an explicit owner action changes responsibility. A retry returns
    /// the first receipt, even after a subsequent handback or closure.
    pub fn reassign_owner_item(
        &self,
        bot: Uuid,
        number: u64,
        expected: u64,
        request: Uuid,
        to: Assignee,
        note: Option<String>,
    ) -> io::Result<Value> {
        if number == 0
            || number > i64::MAX as u64
            || expected == 0
            || expected > i64::MAX as u64
            || request.is_nil()
        {
            return Err(invalid(
                "Select an item, its current revision and a new request UUID",
            ));
        }
        let note = note.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if let Some(text) = note {
            field(text, 8000, false, true)?;
        }
        let fingerprint = digest(
            &SHA256,
            &serde_json::to_vec(&(bot, number, expected, to, note))?,
        );
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.bot(bot)?;
        install(&tx)?;
        let previous: Option<(Vec<u8>, String)> = tx
            .query_row(
                "SELECT fingerprint,receipt FROM bot_item_assignment_receipts WHERE request=?",
                [request.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some((saved, result)) = previous {
            if saved != fingerprint.as_ref() {
                return Err(conflict());
            }
            return Ok(serde_json::from_str(&result)?);
        }
        if tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_item_events WHERE request=?)",
                [request.to_string()],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_err)?
        {
            return Err(conflict());
        }
        let item = self.item(bot, number)?;
        if item.revision != expected {
            return Err(invalid("Read the current item before reassigning it"));
        }
        if !matches!(
            item.status.as_str(),
            "planned" | "working" | "waiting" | "needs_you"
        ) {
            return Err(invalid("Reopen a closed item before reassigning it"));
        }
        self.require_bot_chat(bot, item.chat.parse().map_err(io::Error::other)?)?;
        let target = match to {
            Assignee::Bot { bot_id } if bot_id != bot => {
                Some(self.bot(bot_id).map_err(|error| match error.kind() {
                    io::ErrorKind::NotFound => {
                        io::Error::new(error.kind(), "That bot is no longer registered")
                    }
                    _ => error,
                })?)
            }
            _ => None,
        };
        let holder = target.as_ref().map_or(bot, |target| target.id).to_string();
        let unchanged = item.assignee == to;
        let mut event = None;
        if !unchanged {
            let at = now();
            match to {
                Assignee::Owner {} => {
                    tx.execute(
                        "INSERT INTO bot_item_owner_assignments(item,bot) VALUES(?,?)",
                        params![number, bot.to_string()],
                    )
                    .map_err(db_err)?;
                }
                Assignee::Bot { .. } => {
                    tx.execute(
                        "DELETE FROM bot_item_owner_assignments WHERE item=? AND bot=?",
                        params![number, bot.to_string()],
                    )
                    .map_err(db_err)?;
                    tx.execute("DELETE FROM bot_item_snoozes WHERE item=?", [number])
                        .map_err(db_err)?;
                    if let Some(target) = &target {
                        self.move_item(&tx, bot, number, target)?;
                    }
                }
            }
            if bots::inbox::has(&tx, "bot_next")? {
                // Do not alter a previously started or dismissed suggestion.
                tx.execute(
                    "UPDATE bot_next SET outcome='reassigned',seen=1
                   WHERE bot=? AND item=? AND outcome IS NULL",
                    params![bot.to_string(), number],
                )
                .map_err(db_err)?;
            }
            let changed=tx.execute(
                "UPDATE bot_items SET revision=revision+1,updated=? WHERE number=? AND bot=? AND revision=?",
                params![at,number,holder,expected],
            ).map_err(db_err)?;
            if changed != 1 {
                return Err(invalid("The item changed during reassignment"));
            }
            let operation = json!({"change":{"kind":"owner_reassign","number":number,
                "from":item.assignee,"assignee":to,"note":note},"expected_revision":expected});
            tx.execute(
                "INSERT INTO bot_item_events(item,revision,bot,request,operation,at) VALUES(?,?,?,?,?,?)",
                params![number,expected+1,holder,request.to_string(),operation.to_string(),at],
            ).map_err(db_err)?;
            // Older activity indexes may predate the new owner event kind.
            if bots::inbox::has(&tx, "bot_item_activity_events")? {
                tx.execute(
                    "UPDATE bot_item_activity_events SET other=0
                    WHERE bot=? AND item=? AND revision=? AND other!=0",
                    params![holder, number, expected + 1],
                )
                .map_err(db_err)?;
            }
            let event_num: u64 = tx
                .query_row(
                    "SELECT count(*) FROM bot_item_events WHERE bot=?",
                    [&holder],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            event = Some(format!("e{event_num}"));
        }
        let saved = self.item(target.map_or(bot, |target| target.id), number)?;
        let result = json!({"requestId":request,"unchanged":unchanged,"eventId":event,
            "item":{"number":saved.number,"bot":saved.bot,"chat":saved.chat,"revision":saved.revision,
                    "status":saved.status,"assignee":saved.assignee}});
        tx.execute(
            "INSERT INTO bot_item_assignment_receipts(request,fingerprint,receipt) VALUES(?,?,?)",
            params![
                request.to_string(),
                fingerprint.as_ref(),
                result.to_string()
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
}
