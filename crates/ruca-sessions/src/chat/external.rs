//! Owner-selected event targets for immutable provider installation and workspace scopes.
use super::{events::Trigger, *};
use std::num::NonZeroU64;

pub const GITHUB_WEBHOOK_EVENTS: &[&str] = &[
    "issue_opened",
    "issue_closed",
    "assigned",
    "labeled",
    "pr_opened",
    "pr_pushed",
    "pr_merged",
    "pr_closed",
    "pr_ready",
    "review_requested",
    "review",
    "review_comment",
    "comment",
];

pub const LINEAR_WEBHOOK_EVENTS: &[&str] =
    &["issue_created", "issue_moved", "assigned", "mentioned"];

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "provider",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum ExternalScope {
    Github {
        organization_id: NonZeroU64,
        installation_id: NonZeroU64,
        repository_id: NonZeroU64,
    },
    Linear {
        organization_id: Uuid,
        team_id: Uuid,
    },
}

impl ExternalScope {
    pub fn provider(&self) -> &'static str {
        match self {
            Self::Github { .. } => "github",
            Self::Linear { .. } => "linear",
        }
    }

    pub(super) fn key(&self) -> io::Result<String> {
        if let Self::Linear {
            organization_id,
            team_id,
        } = self
            && (organization_id.is_nil() || team_id.is_nil())
        {
            return Err(invalid("use non-nil organization and team IDs"));
        }
        Ok(serde_json::to_string(self)?)
    }
}

pub enum ExternalAction {
    State,
    Link,
    Set { bot: Uuid, trigger: Uuid },
    Clear,
    Unlink,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalState {
    pub scope: ExternalScope,
    pub linked: bool,
    pub bot: Option<String>,
    pub trigger: Option<String>,
    pub event: Option<String>,
    pub enabled: Option<bool>,
}

pub(super) fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "no enabled default for this external bot scope",
    )
}

pub(super) fn default_id(db: &rusqlite::Connection, key: &str) -> io::Result<String> {
    db.query_row(
        "SELECT t.id FROM bot_external_scopes s JOIN bot_event_triggers t ON t.id=s.trigger_id
         WHERE s.scope=? AND t.enabled",
        [key],
        |r| r.get(0),
    )
    .optional()
    .map_err(db_err)?
    .ok_or_else(unavailable)
}

impl Chats {
    pub fn external_binding(&self, scope: &ExternalScope) -> io::Result<Trigger> {
        let id = default_id(&self.db, &scope.key()?)?;
        self.event_trigger(id.parse().map_err(io::Error::other)?)?
            .ok_or_else(unavailable)
    }

    fn external_state(&self, scope: ExternalScope) -> io::Result<ExternalState> {
        let row = self
            .db
            .query_row(
                "SELECT t.bot,t.id,t.event,t.enabled FROM bot_external_scopes s
             LEFT JOIN bot_event_triggers t ON s.trigger_id=t.id WHERE s.scope=?",
                [scope.key()?],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(db_err)?;
        let linked = row.is_some();
        let (bot, trigger, event, enabled) = row.unwrap_or_default();
        Ok(ExternalState {
            scope,
            linked,
            bot,
            trigger,
            event,
            enabled,
        })
    }

    pub fn external_scopes(&self) -> io::Result<Vec<ExternalState>> {
        let mut query = self
            .db
            .prepare("SELECT scope FROM bot_external_scopes ORDER BY scope")
            .map_err(db_err)?;
        let rows = query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_err)?;
        rows.map(|r| self.external_state(serde_json::from_str(&r.map_err(db_err)?)?))
            .collect()
    }

    pub fn manage_external(
        &self,
        scope: ExternalScope,
        action: ExternalAction,
    ) -> io::Result<ExternalState> {
        let key = scope.key()?;
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let mutates_default = matches!(
            action,
            ExternalAction::Set { .. } | ExternalAction::Clear | ExternalAction::Unlink
        );
        match action {
            ExternalAction::State => {}
            ExternalAction::Link => {
                tx.execute(
                    "INSERT OR IGNORE INTO bot_external_scopes(scope) VALUES(?)",
                    [&key],
                )
                .map_err(db_err)?;
            }
            ExternalAction::Set { bot, trigger } => {
                let supported = match scope {
                    ExternalScope::Github { .. } => GITHUB_WEBHOOK_EVENTS,
                    ExternalScope::Linear { .. } => LINEAR_WEBHOOK_EVENTS,
                };
                let event: Option<String> = tx
                    .query_row(
                        "SELECT t.event FROM bot_event_triggers t JOIN bots b ON b.id=t.bot
                     WHERE t.id=? AND t.bot=? AND t.source=? AND t.enabled",
                        params![trigger.to_string(), bot.to_string(), scope.provider()],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(db_err)?;
                if !event
                    .as_deref()
                    .is_some_and(|event| supported.contains(&event))
                {
                    return Err(invalid(
                        "choose a supported, enabled event trigger owned by this bot for this provider",
                    ));
                }
                if tx
                    .execute(
                        "UPDATE bot_external_scopes SET trigger_id=? WHERE scope=?",
                        params![trigger.to_string(), key],
                    )
                    .map_err(db_err)?
                    == 0
                {
                    return Err(unavailable());
                }
            }
            ExternalAction::Clear => {
                tx.execute(
                    "UPDATE bot_external_scopes SET trigger_id=NULL WHERE scope=?",
                    [&key],
                )
                .map_err(db_err)?;
            }
            ExternalAction::Unlink => {
                tx.execute("DELETE FROM bot_external_scopes WHERE scope=?", [&key])
                    .map_err(db_err)?;
            }
        }
        let result = self.external_state(scope)?;
        if mutates_default {
            // send_turn rechecks queue membership before admitting a worker. Completed or running
            // tasks stay in the local bot's normal history.
            let mut drop_pending = tx
                .prepare(
                    "DELETE FROM bot_event_queue WHERE trigger_id IS NOT ?2 AND chat IN
                 (SELECT chat FROM bot_external_work WHERE scope=?1) RETURNING chat",
                )
                .map_err(db_err)?;
            let removed = drop_pending
                .query_map(params![key, result.trigger], |row| row.get::<_, String>(0))
                .map_err(db_err)?;
            for chat in removed {
                tx.execute(
                    "UPDATE bot_work SET error='external default revoked before dispatch' WHERE chat=?",
                    [chat.map_err(db_err)?],
                ).map_err(db_err)?;
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
}
