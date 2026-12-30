//! Owner-side time schedule writes. The schedule owns the prompt snapshot;
//! a rule with the same name must never replace a bot's reusable prompt.
use super::{
    Calendar, Chats, NewRun, Options, Provider, Schedule, TransactionBehavior, Uuid, bots, db_err,
    invalid, io, now, params,
};
use crate::agent_report;
use ruca_workspace::{Project, ProjectKind, Store, canonical_path, simplified_path};
use rusqlite::Transaction;
use std::path::{Path, PathBuf};

pub const WORKSPACE_BOT: &str = "Automations";
const WORKSPACE_PURPOSE: &str = "Runs this workspace's automations.";

/// By the whole role: a bot that only has the name is one of the user's.
pub fn workspace_helper(role: &bots::Role) -> bool {
    role.name == WORKSPACE_BOT
        && role.purpose == WORKSPACE_PURPOSE
        && role.watches.is_none()
        && role.does.is_none()
        && role.reports.is_none()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotTarget {
    pub id: Uuid,
    pub name: String,
    pub cwd: PathBuf,
    pub provider: Provider,
    pub asks: bool,
    revision: String,
    terminal_role: String,
    workspace_helper: bool,
}

impl BotTarget {
    pub fn capture(bot: &bots::Bot) -> io::Result<Self> {
        Ok(Self {
            id: bot.id,
            name: bot.role.name.clone(),
            cwd: bot.cwd.clone(),
            provider: bot.provider,
            asks: bot.settings.permission.as_deref() == Some("ask"),
            revision: bot.role.revision()?,
            terminal_role: bot.role.context("", &[]),
            workspace_helper: workspace_helper(&bot.role),
        })
    }

    pub(super) fn terminal_revision(&self) -> io::Result<String> {
        use ring::digest::{SHA256, digest};
        let key = serde_json::to_vec(&(
            self.id,
            self.provider,
            self.cwd.as_os_str(),
            self.asks,
            &self.revision,
        ))?;
        Ok(hex::encode(digest(&SHA256, &key)))
    }

    /// The exact text a terminal receives. Process arguments can be read
    /// outside Ruca, so a personal bot lends its reviewed role only.
    pub fn terminal_prompt(&self, prompt: &str) -> io::Result<String> {
        if self.is_workspace_helper() {
            return Ok(prompt.to_owned());
        }
        let text = format!("{}{prompt}", self.terminal_role);
        let normalized = text
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n");
        if ruca_workspace::redact::shown(&text) != normalized.trim() {
            return Err(invalid(
                "The bot role or prompt may contain a secret or hidden characters. Remove them or choose Chat.",
            ));
        }
        Ok(text)
    }

    /// Classify the reviewed role using the same rule as a workspace save.
    pub fn is_workspace_helper(&self) -> bool {
        self.workspace_helper
    }
}

pub enum Target<'a> {
    Workspace {
        cwd: &'a Path,
        provider: Provider,
    },
    /// Every run gets a new worktree of this Git project, from `base` or the project's own.
    NewRun {
        project: &'a Path,
        provider: Provider,
        base: Option<&'a str>,
    },
    Bot(&'a BotTarget),
}

pub enum Timing<'a> {
    Interval(u64),
    Calendar {
        expression: &'a str,
        /// None follows this computer's.
        timezone: Option<&'a str>,
    },
}

pub enum Save<'a> {
    Create {
        enabled: bool,
    },
    Edit(&'a Schedule),
    /// From the command line: a new automation, or a change of this one. It is off until its user
    /// switches it on in the window, see [`super::Proposed`].
    Propose(Option<&'a Schedule>),
}

/// What the editor and the command line look at before they save an automation of a workspace or a
/// bot: that `folder` is an active workspace of `project` as it is registered now, or for a New run
/// the Git project itself, and that an agent in a terminal would be heard.
pub fn check_place(
    store: &Store,
    project: &Project,
    folder: &Path,
    provider: Provider,
    new_run: bool,
    terminal: bool,
) -> io::Result<()> {
    if terminal && let Some(why) = agent_report::unavailable(store.profile_dir(), provider) {
        return Err(io::Error::other(why));
    }
    let owner = store.get(&project.path)?;
    ruca_workspace::reach::answers(&owner.path)?;
    // New runs make their own worktrees, so a bare repository needs none.
    if owner.kind != project.kind
        || owner.path != project.path
        || !(new_run && owner.is_bare()
            || store
                .workspaces(&owner, false)?
                .iter()
                .any(|w| simplified_path(&w.path) == simplified_path(folder)))
        || canonical_path(folder)? != simplified_path(folder)
    {
        return Err(io::Error::other(
            "Choose an active workspace. The selected folder is no longer registered here.",
        ));
    }
    if new_run
        && (owner.kind != ProjectKind::Git
            || simplified_path(&owner.path) != simplified_path(folder))
    {
        return Err(io::Error::other("Choose a Git project for New run."));
    }
    Ok(())
}

impl Schedule {
    /// Names, cadence, prompt and owner are the reviewed definition. Run
    /// claims and pause/resume change independently of an open editor.
    pub fn same_definition(&self, other: &Self) -> bool {
        self.id == other.id
            && self.bot == other.bot
            && self.name == other.name
            && self.prompt == other.prompt
            && self.files == other.files
            && self.files_need_review == other.files_need_review
            && self.every_seconds == other.every_seconds
            && self.schedule == other.schedule
            && self.timezone == other.timezone
            && self.new_run == other.new_run
            && self.options == other.options
    }
}

impl Chats {
    pub(super) fn checked_schedule(&self, expected: &Schedule) -> io::Result<Schedule> {
        let current = self.schedule_by_id(expected.id)?;
        if !current.same_definition(expected) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "The automation changed. Refresh it and review the current settings.",
            ));
        }
        Ok(current)
    }

    /// Resolve a target inside the same write transaction. An absent or
    /// changed personal bot is never substituted with a workspace helper.
    fn schedule_target(&self, target: Target<'_>, original: Option<&Schedule>) -> io::Result<Uuid> {
        match target {
            Target::Bot(view) => {
                let selected = self.bot(view.id)?;
                if BotTarget::capture(&selected)? != *view
                    || selected.cwd.canonicalize()? != selected.cwd
                    || !selected.cwd.is_dir()
                {
                    return Err(invalid("The selected bot changed. Select the bot again."));
                }
                Ok(selected.id)
            }
            Target::Workspace { cwd, provider }
            | Target::NewRun {
                project: cwd,
                provider,
                ..
            } => {
                let cwd = cwd.canonicalize()?;
                if !cwd.is_dir() {
                    return Err(invalid("Choose a workspace directory"));
                }
                let matches = |bot: &bots::Bot| {
                    bot.cwd == cwd && bot.provider == provider && workspace_helper(&bot.role)
                };
                if let Some(saved) = original
                    && matches(&self.bot(saved.bot)?)
                {
                    return Ok(saved.bot);
                }
                if let Some(bot) = self.bots()?.into_iter().find(matches) {
                    return Ok(bot.id);
                }
                self.register_bot(
                    &cwd,
                    provider,
                    bots::Role {
                        name: WORKSPACE_BOT.into(),
                        purpose: WORKSPACE_PURPOSE.into(),
                        watches: None,
                        does: None,
                        reports: None,
                    },
                )
            }
        }
    }

    /// Save without touching the run options: an edit keeps them, a new schedule gets the defaults.
    pub fn save_local_schedule(
        &self,
        action: Save<'_>,
        target: Target<'_>,
        name: &str,
        prompt: &str,
        timing: Timing<'_>,
    ) -> io::Result<Schedule> {
        self.save_schedule(action, target, name, prompt, timing, None)
    }

    /// Update a row in place so claims, run history, links and pause state
    /// survive. An unchanged cadence also retains its exact next occurrence.
    pub fn save_schedule(
        &self,
        action: Save<'_>,
        target: Target<'_>,
        name: &str,
        prompt: &str,
        timing: Timing<'_>,
        options: Option<Options>,
    ) -> io::Result<Schedule> {
        self.save_schedule_with_files(action, target, (name, prompt), timing, options, None)
    }

    /// A change to the file list is explicit and atomic with the reviewed
    /// schedule definition. Text-only callers cannot replace or move files.
    pub fn save_schedule_with_files(
        &self,
        action: Save<'_>,
        target: Target<'_>,
        (name, prompt): (&str, &str),
        timing: Timing<'_>,
        options: Option<Options>,
        changes: Option<crate::chat::copies::Changes<'_>>,
    ) -> io::Result<Schedule> {
        let name = bots::validate_prompt(name, prompt)?;
        let local_zone = matches!(timing, Timing::Calendar { timezone: None, .. });
        let (seconds, expression, rule) = match timing {
            Timing::Interval(seconds) if (1..=366 * 24 * 3600).contains(&seconds) => {
                (Some(seconds), None, None)
            }
            Timing::Interval(_) => {
                return Err(invalid(
                    "Schedule intervals range from 1 second to 366 days.",
                ));
            }
            Timing::Calendar {
                expression,
                timezone,
            } => (
                None,
                Some(expression.trim()),
                Some(Calendar::parse(expression, timezone)?),
            ),
        };
        let zone = rule.as_ref().map(Calendar::timezone);
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.follow_zone()?;
        let proposed = matches!(action, Save::Propose(_));
        let original = match action {
            Save::Edit(previous) | Save::Propose(Some(previous)) => {
                Some(self.checked_schedule(previous)?)
            }
            Save::Create { .. } | Save::Propose(None) => None,
        };
        let new_run = match &target {
            Target::NewRun { base, .. } => Some(NewRun {
                base: base.map(str::to_owned),
            }),
            _ => None,
        };
        let bot = self.schedule_target(target, original.as_ref())?;
        let files = original
            .as_ref()
            .map_or(&[][..], |job| job.files.as_slice());
        if proposed && (changes.is_some() || !files.is_empty())
            || !files.is_empty()
                && changes.is_none()
                && original.as_ref().is_some_and(|old| old.bot != bot)
        {
            return Err(invalid(
                "Review the attached files in Ruca before changing this automation.",
            ));
        }
        let at = now();
        let interval = seconds.map(|s| s * 1000);
        let next = if let Some(old) = &original
            && old.every_seconds == seconds
            && old.schedule.as_deref() == expression
            && old.timezone.as_deref() == zone.filter(|_| !local_zone)
        {
            old.next_ms
        } else if let Some(rule) = rule.as_ref() {
            rule.next(at)?
        } else {
            at.checked_add(interval.expect("interval cadence"))
                .ok_or_else(|| invalid("Schedule timestamp overflow"))?
        };
        let options = options
            .or_else(|| original.as_ref().map(|job| job.options.clone()))
            .unwrap_or_default();
        if proposed && let Some(old) = &original {
            let wanted = Schedule {
                bot,
                name: name.to_owned(),
                prompt: prompt.to_owned(),
                every_seconds: seconds,
                schedule: expression.map(str::to_owned),
                timezone: zone.filter(|_| !local_zone).map(str::to_owned),
                new_run: new_run.clone(),
                options: options.clone(),
                ..old.clone()
            };
            if old.same_definition(&wanted) {
                // Nothing changes, so it does not go off either.
                return Ok(old.clone());
            }
        }
        let (id, enabled) = match action {
            Save::Create { .. } | Save::Propose(None) => {
                let enabled = matches!(action, Save::Create { enabled: true });
                let id = Uuid::new_v4();
                tx.execute("INSERT INTO bot_schedules(id,bot,name,prompt,interval_ms,expression,timezone,next_ms,enabled,created)
                    VALUES(?,?,?,?,?,?,?,?,?,?)",params![id.to_string(),bot.to_string(),name,prompt,interval,expression,zone,next,enabled,at]).map_err(db_err)?;
                (id, enabled)
            }
            Save::Edit(previous) | Save::Propose(Some(previous)) => {
                let changed=tx.execute("UPDATE bot_schedules SET bot=?,name=?,prompt=?,interval_ms=?,expression=?,timezone=?,next_ms=? WHERE id=?",
                    params![bot.to_string(),name,prompt,interval,expression,zone,next,previous.id.to_string()]).map_err(db_err)?;
                if changed != 1 {
                    return Err(invalid("The automation is no longer available."));
                }
                let on = original.as_ref().is_some_and(|job| job.enabled);
                (previous.id, on && !proposed)
            }
        };
        if let Some(changes) = changes {
            let any = !changes.keep.is_empty() || !changes.attach.is_empty();
            changes.save(&tx, id, files)?;
            self.approve_copies(id, bot, any)?;
        }
        self.store_definition(id, bot, new_run.as_ref(), &options, enabled)?;
        self.store_local_zone(&id.to_string(), local_zone)?;
        if !proposed && options.terminal {
            let target = BotTarget::capture(&self.bot(bot)?)?;
            self.review_terminal_role(id, &target, prompt)?;
        }
        if proposed {
            self.propose(id, original.is_none())?;
        } else {
            self.keep_edited(id)?;
        }
        let saved = self.schedule_by_id(id)?;
        tx.commit().map_err(db_err)?;
        Ok(saved)
    }
}

#[cfg(test)]
mod tests;
