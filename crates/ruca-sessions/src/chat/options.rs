use super::{Chats, Connection, OptionalExtension, Provider, Uuid, db_err, invalid, params};
use rusqlite::TransactionBehavior;
use serde::Serialize;
use std::io;

#[derive(Default, PartialEq, Eq, Serialize)]
pub struct Options {
    pub model: Option<String>,
    /// Interactive-only metadata. Preserve the public options JSON shape.
    #[serde(skip)]
    pub reasoning_effort: Option<String>,
    /// Claude's fast mode.
    #[serde(skip)]
    pub fast: bool,
    pub goal: Option<String>,
    /// What the agent may do without asking, as Orca's modes: `ask`, `accept-edits` or
    /// `full-access`. None leaves it to the agent's own settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission: Option<String>,
}

/// Orca's permission modes a conversation can be given.
pub const PERMISSIONS: [&str; 3] = ["ask", "accept-edits", "full-access"];

/// The ones `provider` can hold to. Copilot has no mode that accepts edits and asks for the rest.
/// Its `auto` lets a model judge each request, and the `kind` of a request is only for display,
/// so neither can stand in for one.
pub fn permissions(provider: Provider) -> &'static [&'static str] {
    match provider {
        Provider::Copilot => &["ask", "full-access"],
        _ => &PERMISSIONS,
    }
}

pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_options(chat TEXT PRIMARY KEY,model TEXT,goal TEXT)",
    )
    .map_err(db_err)?;
    let present: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('chat_options') WHERE name='permission')",
            [],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    if !present {
        db.execute_batch("ALTER TABLE chat_options ADD COLUMN permission TEXT")
            .map_err(db_err)?;
    }
    fast_mode(db, "chat_options", "chat")
}

/// Gives the options in `table` a fast mode that ends with the model it was chosen for, also when
/// an earlier Ruca changes the model.
pub(super) fn fast_mode(db: &Connection, table: &str, key: &str) -> io::Result<()> {
    let present: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name='fast')",
            [table],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    if !present {
        db.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN fast INTEGER NOT NULL DEFAULT 0;
             CREATE TRIGGER {table}_fast AFTER UPDATE OF model ON {table}
             WHEN OLD.model IS NOT NEW.model
             BEGIN UPDATE {table} SET fast=0 WHERE {key}=NEW.{key}; END;"
        ))
        .map_err(db_err)?;
    }
    Ok(())
}
fn read(db: &Connection, chat: Uuid) -> io::Result<Options> {
    let mut options = db
        .query_row(
            "SELECT model,goal,permission,fast FROM chat_options WHERE chat=?",
            [chat.to_string()],
            |r| {
                Ok(Options {
                    model: r.get(0)?,
                    reasoning_effort: None,
                    goal: r.get(1)?,
                    permission: r.get(2)?,
                    fast: r.get(3)?,
                })
            },
        )
        .optional()
        .map_err(db_err)?
        .unwrap_or_default();
    options.reasoning_effort = super::codex::read_effort(db, chat, options.model.as_deref())?;
    Ok(options)
}

/// Whether a conversation of `provider` can be given a model.
pub fn takes_model(provider: Provider) -> bool {
    matches!(
        provider,
        Provider::Codex
            | Provider::Claude
            | Provider::Gemini
            | Provider::OpenCode
            | Provider::Copilot
    )
}

/// Whether `provider` can be given the model name `m`, listed or not.
pub fn validate_model(provider: Provider, m: &str) -> io::Result<()> {
    // Claude's own names for its models with the long context window end so.
    let m = match provider {
        Provider::Claude => m.strip_suffix("[1m]").unwrap_or(m),
        _ => m,
    };
    if !takes_model(provider)
        || m.is_empty()
        || m.starts_with('-')
        || m.len() > 160
        || !m
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".:_/@-".contains(&b))
    {
        return Err(invalid(
            "Choose a Codex, Claude, Gemini, OpenCode or Copilot model identifier of 1 to 160 characters",
        ));
    }
    Ok(())
}

impl Chats {
    pub(super) fn stored_options(&self, id: Uuid) -> io::Result<Options> {
        read(&self.db, id)
    }
    pub fn options(
        &self,
        id: Uuid,
        model: Option<Option<String>>,
        goal: Option<Option<String>>,
    ) -> io::Result<Options> {
        self.change_options(id, model, goal, None)
    }

    pub(super) fn change_options(
        &self,
        id: Uuid,
        model: Option<Option<String>>,
        goal: Option<Option<String>>,
        pick: Option<&super::codex::Selection>,
    ) -> io::Result<Options> {
        let info = self.info(id)?;
        if model.is_none() && goal.is_none() && pick.is_none() {
            return read(&self.db, id);
        }
        self.check_manual(id)?;
        if info.imported.is_some() {
            return Err(invalid("Imported conversations are read-only"));
        }
        if let Some(selected) = pick {
            if !matches!(
                info.provider,
                Provider::Codex | Provider::Claude | Provider::Copilot
            ) || info.account.as_ref().is_some_and(|a| !a.active)
            {
                return Err(invalid(
                    "Choose an active Codex, Claude or Copilot conversation.",
                ));
            }
            selected.validate(info.provider)?;
        }
        if let Some(Some(m)) = &model {
            validate_model(info.provider, m)?;
        }
        if let Some(Some(g)) = &goal
            && (g.trim().is_empty() || g.len() > 8192 || g.contains('\0'))
        {
            return Err(invalid("Choose a goal of 1 to 8192 bytes"));
        }
        self.reconcile(id)?;
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let busy: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=? AND state IN ('queued','running'))",
                [id.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if busy {
            return Err(invalid(
                "Wait for the current turn before changing its settings",
            ));
        }
        let mut result = read(&tx, id)?;
        if model.is_none() && pick.is_some_and(|p| p.model != result.model) {
            return Err(invalid(
                "The model changed. Choose a reasoning effort for the current model.",
            ));
        }
        let resets = match &model {
            Some(m) => m.is_none() && result.model.is_some(),
            None => pick.is_some_and(|p| p.effort.is_none()) && result.reasoning_effort.is_some(),
        };
        // A fork that waits for the next message keeps them too.
        if resets
            && info.provider == Provider::Copilot
            && (self.thread(id)?.is_some() || self.pending_fork(id)?.is_some())
        {
            return Err(invalid(
                "Copilot’s session keeps its model and reasoning effort. Choose another by name. To go back to Copilot’s defaults, send /clear first",
            ));
        }
        if let Some(m) = model {
            if result.model != m {
                result.reasoning_effort = None;
                result.fast = false;
            }
            result.model = m;
        }
        if let Some(g) = goal {
            result.goal = g;
        }
        tx.execute("INSERT INTO chat_options(chat,model,goal) VALUES(?1,?2,?3) ON CONFLICT(chat) DO UPDATE SET model=excluded.model,goal=excluded.goal",
            params![id.to_string(),result.model,result.goal]).map_err(db_err)?;
        if let Some(pick) = pick {
            super::codex::store_effort(&tx, id, pick)?;
            if info.provider == Provider::Codex {
                super::codex::remember_for_chat(&tx, id, pick)?;
            }
            result.reasoning_effort = pick.effort.clone();
            result.fast = pick.fast;
        }
        tx.commit().map_err(db_err)?;
        Ok(result)
    }

    /// Sets what the agent may do without asking in this conversation, one of
    /// [`PERMISSIONS`], or none for the agent's own settings. Takes effect on the next turn.
    pub fn set_permission(&self, id: Uuid, permission: Option<&str>) -> io::Result<()> {
        let info = self.info(id)?;
        self.check_manual(id)?;
        if info.imported.is_some() {
            return Err(invalid("Imported conversations are read-only"));
        }
        let known = permissions(info.provider);
        if permission.is_some_and(|p| !known.contains(&p)) {
            return Err(invalid(&format!("Choose {}", known.join(" or "))));
        }
        self.db
            .execute(
                "INSERT INTO chat_options(chat,permission) VALUES(?1,?2) ON CONFLICT(chat) DO UPDATE SET permission=excluded.permission",
                params![id.to_string(), permission],
            )
            .map_err(db_err)?;
        Ok(())
    }
}

/// The command-line arguments that give `provider` the permission mode, Orca's way.
pub(super) fn permission_args(
    provider: Provider,
    permission: Option<&str>,
) -> &'static [&'static str] {
    match (provider, permission) {
        (Provider::Claude, Some("ask")) => &["--permission-mode", "default"],
        (Provider::Claude, Some("accept-edits")) => &["--permission-mode", "acceptEdits"],
        (Provider::Claude, Some("full-access")) => &["--permission-mode", "bypassPermissions"],
        (Provider::Codex, Some("ask")) => &["--sandbox", "read-only"],
        (Provider::Codex, Some("accept-edits")) => &["--sandbox", "workspace-write"],
        (Provider::Codex, Some("full-access")) => &["--dangerously-bypass-approvals-and-sandbox"],
        (Provider::Gemini, Some("accept-edits")) => &["--approval-mode", "auto_edit"],
        (Provider::Gemini, Some("full-access")) => &["--approval-mode", "yolo"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mode_becomes_its_agents_arguments() {
        assert_eq!(
            permission_args(Provider::Claude, Some("full-access")),
            ["--permission-mode", "bypassPermissions"]
        );
        assert_eq!(
            permission_args(Provider::Codex, Some("accept-edits")),
            ["--sandbox", "workspace-write"]
        );
        assert_eq!(
            permission_args(Provider::Gemini, Some("full-access")),
            ["--approval-mode", "yolo"]
        );
        // No mode, or one an agent has no switch for, adds nothing.
        assert!(permission_args(Provider::Claude, None).is_empty());
        assert!(permission_args(Provider::OpenCode, Some("full-access")).is_empty());
    }

    #[test]
    fn a_later_provider_s_conversation_is_listed_and_cannot_run() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let chats = crate::Store::at(&temp.path().join("profile"))?.chats()?;
        let known = chats.create(temp.path(), Provider::Copilot)?;
        let later = chats.create(temp.path(), Provider::Codex)?;
        chats
            .db
            .execute(
                "UPDATE chats SET provider='later' WHERE id=?",
                [later.to_string()],
            )
            .map_err(db_err)?;
        let list = chats.list()?;
        let provider = |id| list.iter().find(|c| c.id == id).unwrap().provider;
        assert_eq!(provider(known), Provider::Copilot);
        assert_eq!(provider(later), Provider::Unsupported);
        let error = provider(later).executable().unwrap_err();
        assert!(error.to_string().contains("Update Ruca"));
        assert!(chats.create(temp.path(), Provider::Unsupported).is_err());
        Ok(())
    }
}
