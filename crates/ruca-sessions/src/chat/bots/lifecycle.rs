//! Blank bot conversations and removal of unused bot registrations.
//! Neither operation launches a provider or removes a workspace directory.
use super::{Bot, Chats, TransactionBehavior, Uuid, db_err, inbox, invalid, io, now, params};
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    pub session_id: Uuid,
    pub request_id: Uuid,
    pub created: bool,
    pub replayed: bool,
}

fn reusable(chats: &Chats, tx: &Transaction<'_>, bot: &Bot) -> io::Result<Option<Uuid>> {
    // User-named threads, including an empty home thread, are never candidates.
    // Keep v8 profiles compatible without requiring the lazy tables to exist.
    let mut sql = String::from(
        "SELECT t.chat FROM bot_threads t JOIN chats c ON t.chat=c.id
         WHERE t.bot=?1 AND c.provider=?2 AND c.cwd=?3 AND c.thread IS NULL
           AND EXISTS(SELECT 1 FROM bot_session_starts s WHERE s.bot=t.bot AND s.chat=t.chat)
           AND NOT EXISTS(SELECT 1 FROM turns WHERE chat=t.chat)
           AND NOT EXISTS(SELECT 1 FROM chat_prompts WHERE chat=t.chat)
           AND NOT EXISTS(SELECT 1 FROM chat_attachments WHERE chat=t.chat)
           AND NOT EXISTS(SELECT 1 FROM bot_items WHERE chat=t.chat)
           AND NOT EXISTS(SELECT 1 FROM chat_provider_accounts WHERE chat=t.chat)",
    );
    for table in ["native_chat_titles", "chat_queue_delivery"] {
        if inbox::has(tx, table)? {
            sql.push_str(&format!(
                " AND NOT EXISTS(SELECT 1 FROM {table} WHERE chat=t.chat)"
            ));
        }
    }
    sql.push_str(" ORDER BY t.created DESC,t.chat");
    let mut blank = tx.prepare(&sql).map_err(db_err)?;
    let mut rows = blank
        .query(params![
            bot.id.to_string(),
            bot.provider.name(),
            serde_json::to_vec(bot.cwd.as_os_str())?
        ])
        .map_err(db_err)?;
    // What the bot's settings give a new chat is no change by the user.
    let fresh = bot.settings.for_new_chat(bot.provider);
    while let Some(row) = rows.next().map_err(db_err)? {
        let id: String = row.get(0).map_err(db_err)?;
        let id = id.parse().map_err(io::Error::other)?;
        if chats.stored_options(id)? == fresh {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

impl Chats {
    /// One request always returns the session it first opened. Different
    /// simultaneous requests can share an unused dedicated blank thread.
    pub fn start_bot_session(&self, bot: Uuid, request: Uuid) -> io::Result<Started> {
        if request.is_nil() {
            return Err(invalid("Choose a new bot session request UUID"));
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let profile = self.bot(bot)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS bot_session_starts(
            request TEXT PRIMARY KEY,bot TEXT NOT NULL,chat TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS blank_bot_chats ON bot_session_starts(bot,chat);",
        )
        .map_err(db_err)?;
        let previous: Option<(String, String)> = tx
            .query_row(
                "SELECT bot,chat FROM bot_session_starts WHERE request=?",
                [request.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some((owner, id)) = previous {
            if owner != bot.to_string() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let session_id = id.parse().map_err(io::Error::other)?;
            let info = self.info(session_id)?;
            if info.cwd != profile.cwd
                || !tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM bot_threads WHERE bot=? AND chat=?)",
                        params![owner, id],
                        |r| r.get::<_, bool>(0),
                    )
                    .map_err(db_err)?
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            return Ok(Started {
                session_id,
                request_id: request,
                created: false,
                replayed: true,
            });
        }
        let (session_id, created) = match reusable(self, &tx, &profile)? {
            Some(id) => (id, false),
            None => {
                let id = self.insert_chat(&profile.cwd, profile.provider)?;
                let name = format!("Chat {}", &id.simple().to_string()[..12]);
                tx.execute(
                    "INSERT INTO bot_threads(bot,name,chat,created) VALUES(?,?,?,?)",
                    params![bot.to_string(), name, id.to_string(), now()],
                )
                .map_err(db_err)?;
                self.start_with_settings(id, &profile)?;
                (id, true)
            }
        };
        tx.execute(
            "INSERT INTO bot_session_starts(request,bot,chat) VALUES(?,?,?)",
            params![request.to_string(), bot.to_string(), session_id.to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(Started {
            session_id,
            request_id: request,
            created,
            replayed: false,
        })
    }
}

// Only these code-owned identifiers are interpolated into SQL. Creation
// receipts keep their slot occupied, preventing resurrection after deletion.
const REFERENCES: &[(&str, &str)] = &[
    ("bot_prompts", "bot"),
    ("bot_threads", "bot"),
    ("bot_work", "bot"),
    ("bot_items", "bot"),
    ("bot_item_events", "bot"),
    ("bot_gates", "bot"),
    ("bot_group_members", "bot"),
    ("bot_group_chats", "bot"),
    ("bot_group_deliveries", "bot"),
    ("bot_handoff_grants", "sender"),
    ("bot_handoff_grants", "target"),
    ("bot_handoffs", "sender"),
    ("bot_handoffs", "target"),
    ("bot_schedules", "bot"),
    ("bot_event_triggers", "bot"),
    ("run_tasks", "bot"),
    ("bot_composio_tools", "bot"),
    ("bot_memory_facts", "bot"),
    ("bot_memory_history", "bot"),
    ("bot_avatars", "bot"),
    ("bot_next", "bot"),
    ("bot_look_arounds", "bot"),
    ("bot_look_suggestions", "bot"),
    ("bot_chat_seen", "bot"),
    ("bot_board_seen", "bot"),
    ("bot_session_starts", "bot"),
];

fn empty(db: &Connection, id: Uuid) -> io::Result<bool> {
    for &(table, column) in REFERENCES {
        if inbox::has(db, table)?
            && db
                .query_row(
                    &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE {column}=?)"),
                    [id.to_string()],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_err)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn fence(tx: &Transaction<'_>) -> io::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS retired_bots(bot TEXT PRIMARY KEY,revision TEXT NOT NULL);",
    )
    .map_err(db_err)?;
    // A pre-existing client may already have looked up a bot before the
    // owner removed it. Reject late inserts under that retired UUID.
    for &(table, column) in REFERENCES.iter().chain([("bots", "id")].iter()) {
        if inbox::has(tx, table)? {
            tx.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS refuse_retired_{table}_{column}
                BEFORE INSERT ON {table} WHEN EXISTS(SELECT 1 FROM retired_bots WHERE bot=NEW.{column})
                BEGIN SELECT RAISE(ABORT,'Bot registration was removed'); END;")).map_err(db_err)?;
        }
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub bot_id: Uuid,
    pub revision: String,
    pub empty: bool,
}
impl Chats {
    pub fn review_bot_removal(&self, id: Uuid) -> io::Result<Review> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let bot = self.bot(id)?;
        let review = Review {
            bot_id: id,
            revision: bot.role.revision()?,
            empty: empty(&tx, id)? && self.bot_skill_names(id)?.is_empty(),
        };
        tx.commit().map_err(db_err)?;
        Ok(review)
    }

    /// Returns false for a replay. No task, history, configuration file or
    /// local directory is removed. A nonempty bot must remain registered.
    pub fn remove_empty_bot(&self, id: Uuid, revision: &str) -> io::Result<bool> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        fence(&tx)?;
        let key = id.to_string();
        if tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM retired_bots WHERE bot=? AND revision=?)",
                params![key, revision],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_err)?
        {
            return Ok(false);
        }
        let profile = self.bot(id)?;
        let managed = self.managed_skills(id)?;
        let unused = empty(&tx, id)?
            && managed
                .as_ref()
                .is_none_or(|version| version.names.is_empty());
        if profile.role.revision()? != revision || !unused {
            return Err(invalid(
                "Review the current role and remove only an unused bot",
            ));
        }
        tx.execute(
            "INSERT INTO retired_bots(bot,revision) VALUES(?,?)",
            params![key, revision],
        )
        .map_err(db_err)?;
        if tx
            .execute("DELETE FROM bots WHERE id=?", [key])
            .map_err(db_err)?
            != 1
        {
            return Err(invalid("The bot registration changed"));
        }
        // What is left of skills it had once.
        self.commit_without_skills(id, managed.as_ref(), || tx.commit().map_err(db_err))?;
        Ok(true)
    }
}
