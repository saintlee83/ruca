//! Saving a bot's profile in one step, and giving the bot another agent.
//!
//! A conversation belongs to the agent that began it, so none moves to the new one. As in Orca,
//! the Home Chat starts fresh and the one so far stays among the bot's chats. The bot starts
//! fresh in its groups too, as a member that was added again does.
use super::{delete, settings::Settings, *};
use crate::chat::{codex, options, plans, runs, vault_titles};
use rusqlite::Transaction;

#[cfg(test)]
mod tests;

const HOME: &str = "home";

/// What the owner made of the profile they were shown.
#[derive(Clone)]
pub struct Edit {
    pub bot: Uuid,
    /// The role and the agent that were shown. Another change since then refuses this one.
    pub revision: String,
    pub agent: Provider,
    pub role: Role,
    pub provider: Provider,
    pub settings: Settings,
}

/// Whether nothing was said or prepared in a chat, so that another agent can have it.
fn blank(db: &Connection, chat: Uuid) -> io::Result<bool> {
    db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM turns WHERE chat=?1
            UNION ALL SELECT 1 FROM chats WHERE id=?1 AND thread IS NOT NULL
            UNION ALL SELECT 1 FROM chat_prompts WHERE chat=?1
            UNION ALL SELECT 1 FROM chat_attachments WHERE chat=?1
            UNION ALL SELECT 1 FROM chat_options WHERE chat=?1 AND goal IS NOT NULL
            UNION ALL SELECT 1 FROM chat_provider_accounts WHERE chat=?1)",
        [chat.to_string()],
        |r| r.get(0),
    )
    .map_err(db_err)
}

/// What a change of the agent does besides, as the owner was shown it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Effects {
    /// The Home Chat has messages, so it gives way to a new one.
    pub home: bool,
    /// Conversations with messages. They go on with the agent they have.
    pub chats: u64,
    /// Messages still waiting to be sent in those.
    pub queued: u64,
    /// Groups in which the bot answered before.
    pub groups: u64,
    /// Automations whose arguments or attached files were reviewed for the previous agent.
    pub automations: Vec<String>,
    /// Look around is turned off: Ruca cannot hold the new agent to reading.
    pub look_around: bool,
}

fn refuse(db: &Connection, key: &str) -> io::Result<()> {
    delete::working(db, key, "change its agent")?;
    // Its tasks were reviewed with the agent that carries them out.
    let run: Option<String> = db
        .query_row(
            "SELECT r.objective FROM run_tasks k JOIN local_runs r ON r.id=k.run
             WHERE k.bot=? AND r.state IN ('active','stopping') ORDER BY k.seq DESC LIMIT 1",
            [key],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    match run {
        None => Ok(()),
        Some(run) => Err(invalid(&format!(
            "This bot has a task in the run “{}”, which is not over. Stop that run first, then change the agent.",
            vault_titles::display_text(&run, 96).unwrap_or(run)
        ))),
    }
}

impl Chats {
    /// Caller holds the transaction that uses the answer.
    fn check_edit(&self, edit: &Edit) -> io::Result<()> {
        let current = self.bot(edit.bot)?;
        if current.provider != edit.agent || current.role.revision()? != edit.revision {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "This bot was changed elsewhere since you opened it. Nothing was saved. Close this and open it again.",
            ));
        }
        Ok(())
    }

    fn store_edit(&self, edit: &Edit) -> io::Result<()> {
        let mut role = edit.role.clone();
        role.validate()?;
        edit.settings.validate(edit.provider)?;
        self.db
            .execute(
                "UPDATE bots SET role=?,provider=? WHERE id=?",
                params![
                    serde_json::to_string(&role)?,
                    edit.provider.name(),
                    edit.bot.to_string()
                ],
            )
            .map_err(db_err)?;
        self.store_settings(edit.bot, &edit.settings)
    }

    /// Saves a profile whose agent stays.
    pub fn edit_bot(&self, edit: &Edit) -> io::Result<Bot> {
        if edit.provider != edit.agent {
            return Err(invalid("Review what changes with the agent first"));
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.check_edit(edit)?;
        self.store_edit(edit)?;
        let bot = self.bot(edit.bot)?;
        tx.commit().map_err(db_err)?;
        Ok(bot)
    }

    fn effects(&self, edit: &Edit) -> io::Result<Effects> {
        let key = edit.bot.to_string();
        let count = |sql: &str| delete::count(&self.db, sql, &key);
        let chats = delete::CHATS;
        let home = self.home_of(&key)?;
        Ok(Effects {
            home: match home {
                Some(home) => !blank(&self.db, home)?,
                None => false,
            },
            chats: count(&format!(
                "SELECT count(*) FROM {chats} c WHERE EXISTS(SELECT 1 FROM turns WHERE chat=c.chat)"
            ))?,
            queued: count(&format!(
                "SELECT count(*) FROM chat_prompts WHERE chat IN {chats}"
            ))?,
            groups: count(
                "SELECT count(DISTINCT c.g) FROM bot_group_chats c JOIN bot_group_members m
                    ON m.g=c.g AND m.bot=c.bot AND m.generation=c.generation WHERE c.bot=?1",
            )?,
            automations: self
                .schedules(Some(edit.bot))?
                .into_iter()
                .filter(|job| job.options.extra_args.is_some() || !job.files.is_empty())
                .map(|job| job.name)
                .collect(),
            look_around: !schedule::look_around::supported(edit.provider)
                && self.look_schedule(edit.bot)?.is_some_and(|job| job.enabled),
        })
    }

    fn home_of(&self, bot: &str) -> io::Result<Option<Uuid>> {
        self.db
            .query_row(
                "SELECT chat FROM bot_threads WHERE bot=? AND name=?",
                [bot, HOME],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_err)?
            .map(|id| id.parse().map_err(io::Error::other))
            .transpose()
    }

    /// What this change of the agent does, or why it cannot be made now.
    pub fn review_bot_agent(&self, edit: &Edit) -> io::Result<Effects> {
        let key = edit.bot.to_string();
        self.settle(delete::CHATS, &key)?;
        let _tx = self.db.unchecked_transaction().map_err(db_err)?;
        self.check_edit(edit)?;
        refuse(&self.db, &key)?;
        self.effects(edit)
    }

    /// Saves the profile with its new agent. A new Home Chat gets the bot's permission mode, or
    /// else `permission`, as one the owner opens. The answer is the Home Chat so far with the
    /// name it has now, when it had messages.
    pub fn switch_bot_agent(
        &self,
        edit: &Edit,
        shown: &Effects,
        permission: Option<&str>,
    ) -> io::Result<Option<(Uuid, String)>> {
        let key = edit.bot.to_string();
        self.settle(delete::CHATS, &key)?;
        // The bot's finished tasks stay readable only with its current views.
        runs::ensure_schema(&self.db)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.check_edit(edit)?;
        refuse(&tx, &key)?;
        if self.effects(edit)? != *shown {
            return Err(invalid(
                "This bot changed since you were asked. Nothing was saved. Check it again.",
            ));
        }
        for job in self.schedules(Some(edit.bot))? {
            if job.enabled && (job.options.extra_args.is_some() || !job.files.is_empty()) {
                self.store_enabled(&job.id.to_string(), false)?;
            }
        }
        if shown.look_around
            && let Some(job) = self.look_schedule(edit.bot)?
        {
            self.stop_looks(&job)?;
        }
        tx.execute(
            "UPDATE bot_group_members SET generation=? WHERE bot=?",
            [&Uuid::new_v4().to_string(), &key],
        )
        .map_err(db_err)?;
        // A room that still shows the agent so far has to be read again before it sends.
        tx.execute(
            "UPDATE bot_groups SET revision=revision+1 WHERE id IN (SELECT g FROM bot_group_members WHERE bot=?)",
            [&key],
        )
        .map_err(db_err)?;
        self.store_edit(edit)?;
        let mut kept = None;
        if let Some(mut home) = self.home_of(&key)? {
            let mut chosen = None;
            if shown.home {
                let name = self.free_thread_name(&key, &format!("Home Chat · {:?}", edit.agent))?;
                tx.execute(
                    "UPDATE bot_threads SET name=? WHERE chat=?",
                    params![name, home.to_string()],
                )
                .map_err(db_err)?;
                kept = Some((home, name));
                home = self.find_or_open_thread(edit.bot, HOME)?;
            } else {
                // Nothing was said in it yet, so the same chat goes to the new agent.
                let id = home.to_string();
                chosen = self.stored_options(home)?.permission;
                tx.execute(
                    "UPDATE chats SET provider=? WHERE id=?",
                    [edit.provider.name(), &id],
                )
                .map_err(db_err)?;
                tx.execute("DELETE FROM chat_options WHERE chat=?", [&id])
                    .map_err(db_err)?;
                codex::write_effort(&tx, home, &codex::Selection::default())?;
                plans::set(&tx, &id, false)?;
                self.start_with_settings(home, &self.bot(edit.bot)?)?;
            }
            let known = |mode: &&str| {
                edit.provider != Provider::OpenCode
                    && options::permissions(edit.provider).contains(mode)
            };
            if let Some(mode) = (chosen.as_deref().filter(known))
                .or(edit.settings.permission.as_deref())
                .or(permission)
                .filter(known)
            {
                self.set_permission(home, Some(mode))?;
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(kept)
    }

    fn free_thread_name(&self, bot: &str, name: &str) -> io::Result<String> {
        for n in 1.. {
            let tried = if n == 1 {
                name.to_owned()
            } else {
                format!("{name} {n}")
            };
            let taken: bool = self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM bot_threads WHERE bot=? AND name=?)",
                    [bot, &tried],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            if !taken {
                return Ok(tried);
            }
        }
        unreachable!()
    }
}
