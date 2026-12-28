//! Local admission of normalized Orca events. Only the owner's saved prompt is executed.
use super::*;
use crate::chat::{bots::by_hand::WAITS, external::ExternalScope, schedule::Dispatch};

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
    pub(super) fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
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

pub enum EventTarget<'a> {
    Trigger(Uuid),
    Default {
        scope: &'a ExternalScope,
        classified_trigger: &'a str,
        delivery_key: Option<&'a str>,
    },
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
        self.accept_routed_event(
            EventTarget::Trigger(trigger),
            source,
            kind,
            key,
            subject,
            occurred_at,
        )
    }

    pub fn accept_routed_event(
        &self,
        target: EventTarget<'_>,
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
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let (trigger, scope) = match target {
            EventTarget::Trigger(id) => (id.to_string(), None),
            EventTarget::Default {
                scope,
                classified_trigger,
                delivery_key,
            } => {
                let scope_key = scope.key()?;
                let active = super::external::default_id(&tx, &scope_key)?;
                if scope.provider() != source || classified_trigger != active {
                    return Err(super::external::unavailable());
                }
                (active, Some((scope_key, delivery_key.unwrap_or(key))))
            }
        };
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
        if let Some((scope_key, delivery_key)) = &scope {
            check_text(delivery_key, 256)?;
            let prior = tx
                .query_row(
                    "SELECT chat FROM bot_external_seen WHERE scope=? AND key=?",
                    params![scope_key, delivery_key],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db_err)?;
            if let Some(chat) = prior {
                return Ok(Receipt {
                    chat,
                    status: "duplicate",
                });
            }
        }

        let receipt = self.queue_event(
            &tx,
            &binding,
            key,
            subject,
            occurred_at,
            scope.as_ref().map(|(scope, _)| scope.as_str()),
        )?;
        if let Some((scope_key, delivery_key)) = scope {
            tx.execute(
                "INSERT INTO bot_external_seen(scope,key,chat) VALUES(?,?,?)",
                params![scope_key, delivery_key, receipt.chat],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        Ok(receipt)
    }

    pub(super) fn queue_event(
        &self,
        tx: &rusqlite::Transaction<'_>,
        binding: &Trigger,
        key: &str,
        subject: Option<&str>,
        occurred_at: Option<u64>,
        scope: Option<&str>,
    ) -> io::Result<Receipt> {
        let trigger = &binding.id;
        let prior = tx
            .query_row(
                "SELECT e.chat,e.subject,e.occurred,w.scope FROM bot_events e LEFT JOIN bot_external_work w ON w.chat=e.chat WHERE e.trigger_id=? AND e.key=?",
                params![trigger, key],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, u64>(2)?,
                        r.get::<_,Option<String>>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        if let Some((chat, original_subject, original_time, original_scope)) = prior {
            if original_scope.as_deref() != scope
                || original_subject.as_deref() != subject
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
        // Refused like one for a disabled trigger: the sender keeps it and hears why.
        let bot = self.bot(binding.bot.parse().map_err(io::Error::other)?)?;
        bot.check_active()?;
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
            let latest=tx.query_row("SELECT e.chat FROM bot_events e LEFT JOIN bot_external_work w ON w.chat=e.chat WHERE e.trigger_id=? AND e.subject=? AND w.scope IS ? ORDER BY e.occurred DESC,e.rowid DESC LIMIT 1",
                params![trigger,subject,scope],|r|r.get::<_,String>(0)).optional().map_err(db_err)?;
            if let Some(chat) = latest {
                self.reconcile(chat.parse().map_err(io::Error::other)?)?;
                let live:bool=tx.query_row(&format!("SELECT EXISTS(SELECT 1 FROM bot_event_queue WHERE chat=?1)
                     OR EXISTS(SELECT 1 FROM turns WHERE chat=?1 AND state IN ('queued','running') AND NOT {WAITS})"),
                    [&chat],|r|r.get(0)).map_err(db_err)?;
                if live {
                    active = Some(chat);
                }
            }
        }
        let (chat, status) = match active {
            Some(chat) => (chat, "folded"),
            None => {
                let chat = self.insert_task(&bot, &binding.name)?.to_string();
                tx.execute(
                    "INSERT INTO bot_event_queue(chat,trigger_id) VALUES(?,?)",
                    params![chat, trigger],
                )
                .map_err(db_err)?;
                if let Some(scope) = scope {
                    tx.execute(
                        "INSERT INTO bot_external_work(chat,scope) VALUES(?,?)",
                        params![chat, scope],
                    )
                    .map_err(db_err)?;
                }
                (chat, "queued")
            }
        };
        tx.execute(
            "INSERT INTO bot_events(trigger_id,key,subject,occurred,chat) VALUES(?,?,?,?,?)",
            params![trigger, key, subject, occurred, chat],
        )
        .map_err(db_err)?;
        Ok(Receipt { chat, status })
    }

    pub(super) fn last_event(&self, chat: &str) -> io::Result<Option<Event>> {
        self.db.query_row("SELECT t.id,t.source,t.event,e.key,e.subject,e.occurred FROM bot_events e JOIN bot_event_triggers t ON e.trigger_id=t.id
                WHERE e.chat=? ORDER BY e.occurred DESC,e.rowid DESC LIMIT 1",[chat],
            |r|Ok(Event{trigger_id:r.get(0)?,source:r.get(1)?,event:r.get(2)?,key:r.get(3)?,subject:r.get(4)?,occurred_at:r.get(5)?})).optional().map_err(db_err)
    }

    pub(super) fn dispatch_pending_events(&self, worker: &Path) -> io::Result<Vec<Dispatch>> {
        let signed_out = self.signed_out_agents()?;
        let names: Vec<_> = signed_out.iter().map(|agent| agent.name()).collect();
        let pending = {
            let mut q=self.db.prepare("SELECT q.chat,t.prompt FROM bot_event_queue q JOIN bot_event_triggers t ON t.id=q.trigger_id
                WHERE t.enabled AND t.bot NOT IN (SELECT bot FROM paused_bots)
                AND q.chat NOT IN (SELECT id FROM chats WHERE provider IN (SELECT value FROM json_each(?)))
                AND NOT EXISTS(SELECT 1 FROM scheduler_blocked) ORDER BY q.rowid LIMIT 8").map_err(db_err)?;
            q.query_map([serde_json::to_string(&names)?], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?
        };
        let mut dispatches = Vec::new();
        for (id, prompt) in pending {
            if self.store.is_closing() {
                break;
            }
            self.sample_scheduler_pressure()?;
            let chat = id.parse().map_err(io::Error::other)?;
            // The one before it may be what finds out whether its agent is signed in again.
            let signed_out = self.signed_out_agents()?;
            if !signed_out.is_empty() && signed_out.contains(&self.info(chat)?.provider) {
                continue;
            }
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
                        .execute("DELETE FROM bot_event_queue WHERE chat=? AND NOT EXISTS(SELECT 1 FROM scheduler_blocked)", [&id])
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
