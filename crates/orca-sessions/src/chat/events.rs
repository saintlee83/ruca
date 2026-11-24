//! Local admission of normalized Orca events. Only the owner's saved prompt is executed.
use super::*;
use crate::chat::schedule::Dispatch;

const GITHUB: &[&str] = &[
    "issue_opened",
    "pr_opened",
    "pr_pushed",
    "pr_merged",
    "comment",
    "review_comment",
    "review",
    "mentioned",
    "review_requested",
    "assigned",
    "ci_failed",
    "ci_passed",
    "ci_finished",
    "pr_conflicted",
    "pr_closed",
    "pr_ready",
    "labeled",
    "issue_closed",
    "deploy_finished",
    "security_alert",
    "workflow_finished",
];
pub const KINDS: &[(&str, &[&str])] = &[
    ("slack", &["mentioned", "message", "reaction"]),
    ("github", GITHUB),
    (
        "linear",
        &["assigned", "mentioned", "issue_created", "issue_moved"],
    ),
    ("webhook", &["call"]),
    ("gmail", &["new_email"]),
    ("calendar", &["starting_soon"]),
];

#[derive(Serialize)]
pub struct Trigger {
    pub id: String,
    pub bot: String,
    pub name: String,
    pub prompt: String,
    pub source: String,
    pub event: String,
    pub subject: Option<String>,
    pub enabled: bool,
    pub created_ms: u64,
}

impl Trigger {
    fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get(0)?,
            bot: r.get(1)?,
            name: r.get(2)?,
            prompt: r.get(3)?,
            source: r.get(4)?,
            event: r.get(5)?,
            subject: r.get(6)?,
            enabled: r.get(7)?,
            created_ms: r.get(8)?,
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub trigger_id: String,
    pub source: String,
    pub event: String,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    pub occurred_at: u64,
}

#[derive(Serialize)]
pub struct Receipt {
    pub chat: String,
    pub status: &'static str,
}

fn check_text(value: &str, max: usize) -> io::Result<()> {
    if value.trim().is_empty()
        || value.encode_utf16().count() > max
        || value.chars().any(char::is_control)
    {
        return Err(invalid(
            "event identifiers must be bounded nonempty single-line text",
        ));
    }
    Ok(())
}

impl Chats {
    pub fn register_event_trigger(
        &self,
        bot: Uuid,
        saved: &str,
        on: &str,
        subject: Option<&str>,
        enabled: bool,
    ) -> io::Result<Uuid> {
        let (source, event) = on
            .split_once('.')
            .ok_or_else(|| invalid("expected SOURCE.EVENT"))?;
        if !KINDS
            .iter()
            .any(|(s, kinds)| *s == source && kinds.contains(&event))
        {
            return Err(invalid("unknown event kind; use bot trigger-options"));
        }
        if let Some(subject) = subject {
            check_text(subject, 200)?;
        }
        let prompt = self.saved_prompt(bot, saved)?;
        let id = Uuid::new_v4();
        self.db.execute("INSERT INTO bot_event_triggers(id,bot,name,prompt,source,event,subject,enabled,created) VALUES(?,?,?,?,?,?,?,?,?)",
            params![id.to_string(),bot.to_string(),saved,prompt,source,event,subject,enabled,now()]).map_err(db_err)?;
        Ok(id)
    }

    pub fn event_trigger(&self, id: Uuid) -> io::Result<Option<Trigger>> {
        self.db.query_row(
            "SELECT id,bot,name,prompt,source,event,subject,enabled,created FROM bot_event_triggers WHERE id=?",
            [id.to_string()], Trigger::row
        ).optional().map_err(db_err)
    }

    pub fn event_triggers(&self, bot: Option<Uuid>) -> io::Result<Vec<Trigger>> {
        let mut q=self.db.prepare("SELECT id,bot,name,prompt,source,event,subject,enabled,created FROM bot_event_triggers WHERE ?1 IS NULL OR bot=?1 ORDER BY created DESC,id").map_err(db_err)?;
        q.query_map([bot.map(|s| s.to_string())], Trigger::row)
            .map_err(db_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_err)
    }

    // Caller holds the same immediate transaction as time schedule enable/disable.
    pub(super) fn set_event_enabled(&self, id: &str, enabled: bool) -> io::Result<()> {
        if self
            .db
            .execute(
                "UPDATE bot_event_triggers SET enabled=? WHERE id=?",
                params![enabled, id],
            )
            .map_err(db_err)?
            == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "unknown schedule or event trigger",
            ));
        }
        if !enabled {
            self.db.execute("UPDATE bot_work SET error='event trigger disabled before dispatch' WHERE chat IN (SELECT chat FROM bot_event_queue WHERE trigger_id=?)",[id]).map_err(db_err)?;
            self.db
                .execute("DELETE FROM bot_event_queue WHERE trigger_id=?", [id])
                .map_err(db_err)?;
        }
        Ok(())
    }

    pub fn accept_event(
        &self,
        trigger: Uuid,
        source: &str,
        kind: &str,
        key: &str,
        subject: Option<&str>,
        occurred_at: Option<u64>,
    ) -> io::Result<Receipt> {
        check_text(key, 256)?;
        if let Some(value) = subject {
            check_text(value, 200)?;
        }
        let trigger = trigger.to_string();
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let binding=tx.query_row("SELECT id,bot,name,prompt,source,event,subject,enabled,created FROM bot_event_triggers WHERE id=?",
            [&trigger], Trigger::row).optional().map_err(db_err)?.ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"unknown event trigger"))?;
        if source != binding.source
            || kind != binding.event
            || binding
                .subject
                .as_deref()
                .is_some_and(|s| Some(s) != subject)
        {
            return Err(invalid(
                "event source, kind or subject does not match this trigger",
            ));
        }
        let prior = tx
            .query_row(
                "SELECT chat,subject,occurred FROM bot_events WHERE trigger_id=? AND key=?",
                params![trigger, key],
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
        if let Some((chat, original_subject, original_time)) = prior {
            if original_subject.as_deref() != subject
                || occurred_at.is_some_and(|s| s != original_time)
            {
                return Err(invalid(
                    "the source event key was already accepted with different metadata",
                ));
            }
            return Ok(Receipt {
                chat,
                status: "duplicate",
            });
        }
        let received = now();
        let occurred = occurred_at.unwrap_or(received);
        if !binding.enabled || occurred < binding.created_ms || occurred > received {
            return Err(invalid(
                "trigger is disabled, or the event time falls outside its lifetime",
            ));
        }
        // Successive updates on the same subject fold into its pending or in-flight work.
        let mut active = None;
        if let Some(subject) = subject {
            let latest=tx.query_row("SELECT chat FROM bot_events WHERE trigger_id=? AND subject=? ORDER BY occurred DESC,rowid DESC LIMIT 1",
                params![trigger,subject],|r|r.get::<_,String>(0)).optional().map_err(db_err)?;
            if let Some(chat) = latest {
                self.reconcile(chat.parse().map_err(io::Error::other)?)?;
                let live:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM bot_event_queue WHERE chat=?1)
                     OR EXISTS(SELECT 1 FROM turns WHERE chat=?1 AND state IN ('queued','running'))",
                    [&chat],|r|r.get(0)).map_err(db_err)?;
                if live {
                    active = Some(chat);
                }
            }
        }
        let (chat, status) = match active {
            Some(chat) => (chat, "folded"),
            None => {
                let bot = self.bot(binding.bot.parse().map_err(io::Error::other)?)?;
                let chat = self.insert_task(&bot, &binding.name)?.to_string();
                tx.execute(
                    "INSERT INTO bot_event_queue(chat,trigger_id) VALUES(?,?)",
                    params![chat, trigger],
                )
                .map_err(db_err)?;
                (chat, "queued")
            }
        };
        tx.execute(
            "INSERT INTO bot_events(trigger_id,key,subject,occurred,chat) VALUES(?,?,?,?,?)",
            params![trigger, key, subject, occurred, chat],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(Receipt { chat, status })
    }

    pub(super) fn last_event(&self, chat: &str) -> io::Result<Option<Event>> {
        self.db.query_row("SELECT t.id,t.source,t.event,e.key,e.subject,e.occurred FROM bot_events e JOIN bot_event_triggers t ON e.trigger_id=t.id
                WHERE e.chat=? ORDER BY e.occurred DESC,e.rowid DESC LIMIT 1",[chat],
            |r|Ok(Event{trigger_id:r.get(0)?,source:r.get(1)?,event:r.get(2)?,key:r.get(3)?,subject:r.get(4)?,occurred_at:r.get(5)?})).optional().map_err(db_err)
    }

    pub(super) fn dispatch_pending_events(&self, worker: &Path) -> io::Result<Vec<Dispatch>> {
        let pending = {
            let mut q=self.db.prepare("SELECT q.chat,t.prompt FROM bot_event_queue q JOIN bot_event_triggers t ON t.id=q.trigger_id
                WHERE t.enabled AND NOT EXISTS(SELECT 1 FROM scheduler_pause) ORDER BY q.rowid LIMIT 8").map_err(db_err)?;
            q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(db_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(db_err)?
        };
        let mut dispatches = Vec::new();
        for (id, prompt) in pending {
            let chat = id.parse().map_err(io::Error::other)?;
            let error = match self.send_turn(chat, &prompt, worker, Admission::Event) {
                Ok(_) => None,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => {
                    let tx = rusqlite::Transaction::new_unchecked(
                        &self.db,
                        TransactionBehavior::Immediate,
                    )
                    .map_err(db_err)?;
                    if tx
                        .execute("DELETE FROM bot_event_queue WHERE chat=? AND NOT EXISTS(SELECT 1 FROM scheduler_pause)", [&id])
                        .map_err(db_err)?
                        == 0
                    {
                        continue;
                    }
                    tx.execute(
                        "UPDATE bot_work SET error=? WHERE chat=?",
                        params![e.to_string(), id],
                    )
                    .map_err(db_err)?;
                    tx.commit().map_err(db_err)?;
                    Some(e.to_string())
                }
            };
            let event = self
                .last_event(&id)?
                .ok_or_else(|| io::Error::other("missing event receipt"))?;
            dispatches.push(Dispatch {
                schedule: event.trigger_id.parse().map_err(io::Error::other)?,
                slot_ms: event.occurred_at,
                chat: Some(chat),
                event: Some(event),
                error,
            });
        }
        Ok(dispatches)
    }
}
