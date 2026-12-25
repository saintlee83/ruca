//! What an owner sets for one bot besides its role: a pause, and what its new chats start with.
//!
//! A paused bot starts nothing by itself. Slots, prechecked runs and queued events wait, and
//! whatever asks for a new run is refused. Its owner can still write to it, and a turn that is
//! already running goes on. An earlier Ruca knows neither the pause nor the settings.
use super::*;
use crate::chat::codex::Selection;

/// What a bot's new chats start with. None leaves it to the agent's own settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub model: Option<String>,
    /// Codex only, one of its model's levels.
    pub effort: Option<String>,
    /// One of [`options::permissions`]. Only `ask`, which cannot give a run more, is set here on
    /// every new chat. The others are for chats the owner opens, by whoever opens them.
    pub permission: Option<String>,
}

pub(in crate::chat) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_settings(
            bot TEXT PRIMARY KEY, paused INTEGER NOT NULL DEFAULT 0, model TEXT, effort TEXT, permission TEXT);
         CREATE VIEW IF NOT EXISTS paused_bots AS SELECT bot FROM bot_settings WHERE paused<>0;
         CREATE TRIGGER IF NOT EXISTS bot_settings_removed AFTER DELETE ON bots
            BEGIN DELETE FROM bot_settings WHERE bot=OLD.id; END;",
    )
    .map_err(db_err)
}

impl Settings {
    fn codex(&self) -> Selection {
        Selection {
            model: self.model.clone(),
            effort: self.effort.clone(),
        }
    }

    /// The options a new chat gets from these.
    pub(super) fn for_new_chat(&self) -> options::Options {
        // Another version of Ruca may have stored a level this one does not know.
        let effort = self
            .effort
            .clone()
            .filter(|_| self.codex().validate().is_ok());
        options::Options {
            model: self.model.clone(),
            reasoning_effort: effort,
            goal: None,
            permission: self.permission.clone().filter(|p| p == "ask"),
        }
    }

    pub fn validate(&self, provider: Provider) -> io::Result<()> {
        if let Some(model) = &self.model {
            options::validate_model(provider, model)?;
        }
        if self.effort.is_some() {
            if provider != Provider::Codex {
                return Err(invalid("Only a Codex bot has a reasoning effort"));
            }
            self.codex().validate()?;
        }
        if let Some(permission) = &self.permission
            && (provider == Provider::OpenCode
                || !options::permissions(provider).contains(&permission.as_str()))
        {
            return Err(invalid("This agent does not have that permission mode"));
        }
        Ok(())
    }
}

impl Bot {
    /// Refuses to start work for a paused bot. Read it in the transaction that claims the work.
    pub(in crate::chat) fn check_active(&self) -> io::Result<()> {
        if !self.paused {
            return Ok(());
        }
        // Not WouldBlock: some callers read that as busy and hide the reason.
        Err(io::Error::other(format!(
            "{} is paused. Resume it to run this.",
            self.role.name
        )))
    }
}

impl Chats {
    pub fn pause_bot(&self, id: Uuid, paused: bool) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        self.bot(id)?;
        tx.execute(
            "INSERT INTO bot_settings(bot,paused) VALUES(?,?) ON CONFLICT(bot) DO UPDATE SET paused=excluded.paused",
            params![id.to_string(), paused],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }

    /// Makes a bot together with its settings, or neither.
    pub fn register_bot_with(
        &self,
        cwd: &Path,
        provider: Provider,
        role: Role,
        settings: &Settings,
    ) -> io::Result<Uuid> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        settings.validate(provider)?;
        let id = self.register_bot(cwd, provider, role)?;
        self.store_settings(id, settings)?;
        tx.commit().map_err(db_err)?;
        Ok(id)
    }

    /// Chats the bot already has keep theirs.
    pub fn set_bot_settings(&self, id: Uuid, settings: &Settings) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        settings.validate(self.bot(id)?.provider)?;
        self.store_settings(id, settings)?;
        tx.commit().map_err(db_err)
    }

    /// Caller holds the transaction and has validated the settings.
    pub(super) fn store_settings(&self, id: Uuid, settings: &Settings) -> io::Result<()> {
        self.db.execute(
            "INSERT INTO bot_settings(bot,model,effort,permission) VALUES(?,?,?,?) ON CONFLICT(bot)
             DO UPDATE SET model=excluded.model,effort=excluded.effort,permission=excluded.permission",
            params![id.to_string(), settings.model, settings.effort, settings.permission],
        )
        .map(|_| ())
        .map_err(db_err)
    }

    /// Caller holds the transaction that creates the chat.
    pub(in crate::chat) fn start_with_settings(&self, chat: Uuid, bot: &Bot) -> io::Result<()> {
        let fresh = bot.settings.for_new_chat();
        if fresh == options::Options::default() {
            return Ok(());
        }
        self.db
            .execute(
                "INSERT INTO chat_options(chat,model,permission) VALUES(?,?,?)",
                params![chat.to_string(), fresh.model, fresh.permission],
            )
            .map_err(db_err)?;
        if fresh.reasoning_effort.is_some() {
            crate::chat::codex::write_effort(&self.db, chat, &bot.settings.codex())?;
        }
        Ok(())
    }
}
