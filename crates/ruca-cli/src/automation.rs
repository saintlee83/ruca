//! Automations from the command line, over the same storage and checks as the editor in the window.
//! An agent can run these commands, so nothing they write runs before its user switches it on
//! there.
use super::{
    desktop::{ask, one_line},
    print, resolve_workspace,
};
use clap::{Args, Subcommand, ValueEnum};
use ruca_sessions::{
    Uuid,
    chat::{
        Chats, Provider,
        bots::Bot,
        schedule::{
            SWITCH_ON, Schedule, Setup,
            flags::{RunOptions, clock},
            local::{BotTarget, Save, Target, Timing, check_place},
            utc,
        },
    },
    desktop::Command,
    plain_transcript,
};
use ruca_workspace::{Project, Store, canonical_path};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub enum Action {
    /// List the automations with their IDs.
    List,
    /// Show one automation with all that it runs.
    Show { id: Uuid },
    /// Create an automation. It stays switched off: its user switches it on in Ruca's window.
    Create(Box<Fields>),
    /// Change an automation. A change switches it off until its user switches it on again in Ruca's
    /// window. What is not passed stays as it is.
    Edit {
        id: Uuid,
        #[command(flatten)]
        fields: Box<Fields>,
        /// Pause it.
        #[arg(long)]
        disabled: bool,
    },
    /// Start a run at once in the running app, without the precheck. Only for an automation that is
    /// on, and for the agent of a chat only when the automation may do no more than the chat.
    Run { id: Uuid },
    /// List the runs of an automation, newest first.
    Runs {
        id: Uuid,
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u16).range(1..=100))]
        limit: u16,
    },
    /// Remove an automation that was created here and that its user neither edited nor switched on.
    /// Its user deletes others in Ruca's window.
    #[command(visible_alias = "delete")]
    Remove { id: Uuid },
}

#[derive(Args)]
pub struct Fields {
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    prompt: Option<String>,
    /// hourly, daily, weekdays or weekly, a cron expression of 5 fields such as "0 9 * * 1-5", or an
    /// RRULE such as "FREQ=DAILY;BYHOUR=9;BYMINUTE=0".
    #[arg(long, visible_alias = "schedule", conflicts_with = "every_seconds")]
    trigger: Option<String>,
    /// Run at a fixed interval instead.
    #[arg(long)]
    every_seconds: Option<u64>,
    /// 24-hour time HH:MM for daily, weekdays and weekly (default 09:00).
    #[arg(long, requires = "trigger")]
    time: Option<String>,
    /// Day for weekly: 0 is Sunday, 1 Monday (default).
    #[arg(long, requires = "trigger", value_parser = clap::value_parser!(u8).range(0..=6))]
    day: Option<u8>,
    /// Time zone such as Europe/Berlin. Without one, or with "", it follows this computer's.
    #[arg(long, conflicts_with = "every_seconds")]
    timezone: Option<String>,
    #[arg(long, visible_alias = "agent", value_enum)]
    provider: Option<Provider>,
    /// Run in this workspace: a path, or "active" for the one around the current directory, which
    /// is where a new automation runs without this.
    #[arg(long, visible_alias = "workspace", conflicts_with = "repo")]
    worktree: Option<PathBuf>,
    /// Run in a new worktree of this Git project each time.
    #[arg(long)]
    repo: Option<PathBuf>,
    /// Start new worktrees from this branch. Pass "" for the project's default.
    #[arg(long, conflicts_with = "worktree")]
    base_branch: Option<String>,
    /// Whether new worktrees run the project's setup script, as it reads now, before the agent.
    #[arg(long, value_enum, conflicts_with = "worktree")]
    setup: Option<RunSetup>,
    /// Where the agent of a run works.
    #[arg(long, value_enum)]
    open_in: Option<Place>,
    #[command(flatten)]
    run: RunOptions,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum RunSetup {
    Run,
    Skip,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Place {
    Chat,
    Terminal,
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why)
}

/// The rule of a preset as the editor in the window writes it, or `raw` itself.
fn calendar(raw: String, time: Option<&str>, day: Option<u8>) -> io::Result<String> {
    if day.is_some() && raw != "weekly" {
        return Err(invalid("--day is used with the weekly preset."));
    }
    let on = |days: &str| {
        let (hour, minute) = clock(time)?;
        Ok(format!("{minute} {hour} * * {days}"))
    };
    match raw.as_str() {
        "daily" => on("*"),
        "weekdays" => on("1-5"),
        "weekly" => on(&day.unwrap_or(1).to_string()),
        _ if time.is_some() => Err(invalid(
            "--time is used with the daily, weekdays and weekly presets.",
        )),
        "hourly" => Ok("0 * * * *".to_owned()),
        _ => Ok(raw),
    }
}

fn denied(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why.into())
}

/// One automation as the page of the window lists it: a bot's Look around is none.
fn find(chats: &Chats, id: Uuid) -> io::Result<(Schedule, Bot)> {
    let found = chats.schedules(None)?.into_iter().find(|job| job.id == id);
    let job = found.ok_or_else(|| {
        let why = format!("Ruca has no automation {id}. `ruca automation list` lists them.");
        io::Error::new(io::ErrorKind::NotFound, why)
    })?;
    let bot = chats.bot(job.bot)?;
    Ok((job, bot))
}

/// The bot an automation belongs to, unless it is one of a workspace.
fn owner(bot: &Bot) -> io::Result<Option<&str>> {
    let helper = BotTarget::capture(bot)?.is_workspace_helper();
    Ok((!helper).then_some(bot.role.name.as_str()))
}

fn state(job: &Schedule, bot: &Bot) -> &'static str {
    match (job.proposed, job.enabled) {
        (Some(_), _) => "not switched on",
        (None, false) => "paused",
        (None, true) if bot.paused => "bot paused",
        (None, true) => "on",
    }
}

fn agent(provider: Provider) -> String {
    let value = provider.to_possible_value();
    value.map_or_else(String::new, |value| value.get_name().to_owned())
}

fn cadence(job: &Schedule) -> String {
    match (&job.schedule, job.every_seconds) {
        (Some(rule), _) => match &job.timezone {
            Some(zone) => format!("{rule} ({zone})"),
            None => rule.clone(),
        },
        (None, seconds) => format!("every {} seconds", seconds.unwrap_or_default()),
    }
}

fn described(job: &Schedule, bot: &Bot) -> io::Result<Value> {
    let mut value = serde_json::to_value(job)?;
    let next = job.enabled.then(|| utc(job.next_ms)).transpose()?;
    for (key, more) in [
        ("state", json!(state(job, bot))),
        ("provider", json!(agent(bot.provider))),
        ("workspace", json!(bot.cwd.to_string_lossy())),
        ("botName", json!(owner(bot)?)),
        // Without `ask`, runs have what the agent's own settings allow.
        ("asks", json!(asks(bot))),
        ("nextRun", json!(next)),
    ] {
        value[key] = more;
    }
    Ok(value)
}

fn asks(bot: &Bot) -> bool {
    bot.settings.permission.as_deref() == Some("ask")
}

fn lines(job: &Schedule, bot: &Bot) -> io::Result<Vec<String>> {
    let options = &job.options;
    let mut rows = vec![
        ("ID", job.id.to_string()),
        ("Name", job.name.clone()),
        ("State", state(job, bot).to_owned()),
        ("Schedule", cadence(job)),
        ("Agent", agent(bot.provider)),
        ("Workspace", bot.cwd.to_string_lossy().into_owned()),
    ];
    if job.enabled {
        rows.push(("Next run", utc(job.next_ms)?));
    }
    if let Some(name) = owner(bot)? {
        rows.push(("Bot", name.to_owned()));
    }
    let permissions = match asks(bot) {
        true => "ask for approval",
        false => "the agent's own settings",
    };
    rows.push(("Permissions", permissions.to_owned()));
    if let Some(new_run) = &job.new_run {
        let base = new_run.base.as_deref().unwrap_or("the project's default");
        rows.push(("New run", format!("new worktree from {base}")));
    }
    let place = match options.terminal {
        true => "terminal",
        false => "chat",
    };
    rows.push(("Open in", place.to_owned()));
    if options.reuse_session {
        rows.push(("Session", "reuse the last one".to_owned()));
    }
    let grace = options.grace_minutes;
    let grace = grace.map_or_else(|| "no limit".to_owned(), |m| format!("{m} minutes"));
    rows.push(("Missed-run grace", grace));
    if let Some(args) = &options.extra_args {
        rows.push(("Extra agent arguments", args.clone()));
    }
    let mut lines: Vec<_> = rows
        .iter()
        .map(|(title, text)| format!("{title}: {}", one_line(text)))
        .collect();
    let precheck = options.precheck.as_ref().map(|check| {
        let title = format!("Precheck, {} seconds", check.timeout_seconds);
        (title, &check.command)
    });
    let setup = (options.setup.as_ref()).map(|setup| ("Setup".to_owned(), &setup.script));
    let prompt = Some(("Prompt".to_owned(), &job.prompt));
    for (title, text) in [precheck, setup, prompt].into_iter().flatten() {
        lines.push(format!("{title}:\n{}", plain_transcript(text.as_bytes())));
    }
    Ok(lines)
}

/// Where the runs of an automation work.
struct Destination {
    project: Project,
    folder: PathBuf,
    provider: Provider,
    /// Each run gets a worktree of its own, from this base or the project's.
    new_run: Option<Option<String>>,
}

impl Fields {
    fn is_empty(&self) -> bool {
        let Self {
            name,
            prompt,
            trigger,
            every_seconds,
            time: _,
            day: _,
            timezone,
            provider,
            worktree,
            repo,
            base_branch,
            setup,
            open_in,
            run,
        } = self;
        name.is_none()
            && prompt.is_none()
            && trigger.is_none()
            && every_seconds.is_none()
            && timezone.is_none()
            && provider.is_none()
            && worktree.is_none()
            && repo.is_none()
            && base_branch.is_none()
            && setup.is_none()
            && open_in.is_none()
            && run.is_empty()
    }

    fn destination(
        &self,
        store: &Store,
        old: Option<(&Schedule, &Bot)>,
    ) -> io::Result<Destination> {
        let provider = self.provider.or(old.map(|(_, bot)| bot.provider));
        let provider = provider.ok_or_else(|| invalid("Choose the agent with --provider."))?;
        let kept = old.filter(|_| self.worktree.is_none() && self.repo.is_none());
        let old_run = old.and_then(|(job, _)| job.new_run.as_ref());
        let project = match (&self.repo, kept) {
            (Some(repo), _) => Some(store.get(&canonical_path(repo)?)?),
            (None, Some((_, bot))) if old_run.is_some() => Some(store.get(&bot.cwd)?),
            _ => None,
        };
        let Some(project) = project else {
            if self.base_branch.is_some() || self.setup.is_some() {
                return Err(invalid(
                    "--base-branch and --setup need --repo, which gives each run a new worktree.",
                ));
            }
            let chosen = kept.map(|(_, bot)| bot.cwd.as_path());
            let chosen = chosen.or(self.worktree.as_deref());
            let (project, workspace) =
                resolve_workspace(store, chosen.unwrap_or(Path::new("active")))?;
            return Ok(Destination {
                project,
                folder: workspace.path,
                provider,
                new_run: None,
            });
        };
        let base = match &self.base_branch {
            Some(base) => Some(base.trim().to_owned()).filter(|base| !base.is_empty()),
            None => kept.and(old_run).and_then(|new_run| new_run.base.clone()),
        };
        Ok(Destination {
            folder: project.path.clone(),
            project,
            provider,
            new_run: Some(base),
        })
    }

    /// Off until its user switches it on. Without `old`, a new one.
    fn save(
        self,
        store: &Store,
        chats: &Chats,
        old: Option<(&Schedule, &Bot)>,
    ) -> io::Result<Schedule> {
        let place = self.destination(store, old)?;
        let job = old.map(|(job, _)| job);
        let name = self.name.as_deref().or(job.map(|job| job.name.as_str()));
        let name = name.ok_or_else(|| invalid("Give it a name with --name."))?;
        let prompt = self
            .prompt
            .as_deref()
            .or(job.map(|job| job.prompt.as_str()));
        let prompt = prompt.ok_or_else(|| invalid("Say what the agent does with --prompt."))?;

        let kept = job.filter(|_| self.every_seconds.is_none() && self.trigger.is_none());
        let every = self
            .every_seconds
            .or(kept.and_then(|job| job.every_seconds));
        let rule = match self.trigger {
            Some(raw) => Some(calendar(raw, self.time.as_deref(), self.day)?),
            None => kept.and_then(|job| job.schedule.clone()),
        };
        let zone = self.timezone.map(|zone| zone.trim().to_owned());
        let timing = match (every, &rule) {
            (_, Some(expression)) => Timing::Calendar {
                expression,
                timezone: match &zone {
                    Some(zone) => Some(zone.as_str()).filter(|zone| !zone.is_empty()),
                    None => job.and_then(|job| job.timezone.as_deref()),
                },
            },
            (Some(_), None) if zone.is_some() => {
                return Err(invalid("A fixed interval has no time zone."));
            }
            (Some(seconds), None) => Timing::Interval(seconds),
            (None, None) => {
                return Err(invalid(
                    "Say when it runs with --trigger or --every-seconds.",
                ));
            }
        };

        let mut options = job.map(|job| job.options.clone()).unwrap_or_default();
        if let Some(open_in) = self.open_in {
            options.terminal = open_in == Place::Terminal;
        }
        if place.new_run.is_some() {
            if self.run.reuse_session {
                return Err(invalid(
                    "A new worktree for each run has no session to reuse.",
                ));
            }
            options.reuse_session = false;
        }
        options.setup = match (&place.new_run, self.setup) {
            (Some(base), Some(RunSetup::Run)) => {
                let script = store.new_worktree_setup(&place.project, base.as_deref())?;
                let script = script.ok_or_else(|| {
                    invalid("A new worktree of this project has no setup script to run.")
                })?;
                Some(Setup {
                    project: place.folder.clone(),
                    script: script.content,
                })
            }
            // Its text was read for this project, and stays the one that runs.
            (Some(_), None) => options.setup.filter(|setup| setup.project == place.folder),
            _ => None,
        };
        let options = self.run.apply(options)?;

        place.provider.executable()?;
        check_place(
            store,
            &place.project,
            &place.folder,
            place.provider,
            place.new_run.is_some(),
            options.terminal,
        )?;
        let target = match &place.new_run {
            Some(base) => Target::NewRun {
                project: &place.folder,
                provider: place.provider,
                base: base.as_deref(),
            },
            None => Target::Workspace {
                cwd: &place.folder,
                provider: place.provider,
            },
        };
        chats.save_schedule(
            Save::Propose(job),
            target,
            name,
            prompt,
            timing,
            Some(options),
        )
    }
}

fn answer(
    chats: &Chats,
    json: bool,
    field: &str,
    job: &Schedule,
    message: String,
) -> io::Result<()> {
    let mut value = described(job, &chats.bot(job.bot)?)?;
    value["message"] = message.as_str().into();
    print(json, field, &value, [job.id.to_string(), message])
}

fn edit(
    store: &Store,
    chats: &Chats,
    id: Uuid,
    fields: Fields,
    disabled: bool,
    json: bool,
) -> io::Result<()> {
    let (old, bot) = find(chats, id)?;
    if fields.is_empty() && !disabled {
        return Err(invalid(
            "Say what to change. `ruca automation edit --help` lists it.",
        ));
    }
    let mut saved = old.clone();
    if !fields.is_empty() {
        if let Some(name) = owner(&bot)? {
            return Err(denied(format!(
                "This automation belongs to the bot “{}”. Its user edits it in Ruca: Automations, a right-click on its name, Edit. Only --disabled works here.",
                one_line(name)
            )));
        }
        saved = fields.save(store, chats, Some((&old, &bot)))?;
    }
    let changed = !saved.same_definition(&old);
    if disabled && saved.enabled {
        chats.set_reviewed_schedule_enabled(&saved, false)?;
        saved = find(chats, id)?.0;
    }
    let message = match (changed, old.enabled, saved.proposed) {
        (true, true, _) => {
            format!("Saved. It is switched off now, because what it runs changed. {SWITCH_ON}")
        }
        (true, false, _) => format!("Saved. It is switched off. {SWITCH_ON}"),
        (false, _, Some(_)) => format!("Nothing changed. It is switched off. {SWITCH_ON}"),
        (false, _, None) if disabled => "It is paused. Its user resumes it in Ruca.".to_owned(),
        (false, _, None) => "Nothing changed.".to_owned(),
    };
    answer(chats, json, "automation", &saved, message)
}

/// The window starts it, which has the environment, the trusted folders and the timers of a run.
fn start(store: &Store, chats: &Chats, id: Uuid, json: bool) -> io::Result<()> {
    let (job, _) = find(chats, id)?;
    if job.proposed.is_some() {
        return Err(denied(format!(
            "This automation is not switched on, so it cannot run. {SWITCH_ON}"
        )));
    }
    if !job.enabled {
        return Err(denied(
            "This automation is paused, so it cannot run. Its user resumes it in Ruca: Automations, a right-click on its name, Resume.",
        ));
    }
    chats.check_run_caller(&job)?;
    ask(store, &Command::RunAutomation { id }).map_err(|e| {
        let runs = "`ruca automation runs` with its ID lists the run if it began.";
        match e.kind() {
            io::ErrorKind::TimedOut => io::Error::new(e.kind(), format!("{e} {runs}")),
            _ => e,
        }
    })?;
    let message = format!(
        "Started a run of “{}”. `ruca automation runs {id}` lists it.",
        one_line(&job.name)
    );
    print(
        json,
        "run",
        &json!({"id": id, "message": message}),
        [&message],
    )
}

fn runs(chats: &Chats, id: Uuid, limit: u16, json: bool) -> io::Result<()> {
    find(chats, id)?;
    let (mut rows, mut lines) = (Vec::new(), Vec::new());
    for run in chats.schedule_history(id, limit)? {
        let started = utc(run.created_ms)?;
        let error = run.error.as_deref().map(one_line).unwrap_or_default();
        lines.push(format!("{}\t{}\t{started}\t{error}", run.id, run.state));
        rows.push(json!({
            "id": run.id,
            "chat": run.chat,
            "terminal": run.session,
            "state": run.state,
            "started": started,
            "slot": utc(run.slot_ms)?,
            "workspace": run.workspace.to_string_lossy(),
            "error": run.error,
        }));
    }
    print(json, "runs", &rows, lines)
}

pub fn run(store: &Store, action: Action, json: bool) -> io::Result<()> {
    let chats = ruca_sessions::Store::at(store.profile_dir())?.chats()?;
    match action {
        Action::List => {
            let (mut rows, mut lines) = (Vec::new(), Vec::new());
            for job in chats.schedules(None)? {
                let bot = chats.bot(job.bot)?;
                rows.push(described(&job, &bot)?);
                lines.push(format!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    job.id,
                    state(&job, &bot),
                    one_line(&job.name),
                    one_line(&cadence(&job)),
                    agent(bot.provider),
                    one_line(&bot.cwd.to_string_lossy())
                ));
            }
            print(json, "automations", &rows, lines)
        }
        Action::Show { id } => {
            let (job, bot) = find(&chats, id)?;
            print(
                json,
                "automation",
                &described(&job, &bot)?,
                lines(&job, &bot)?,
            )
        }
        Action::Create(fields) => {
            let job = fields.save(store, &chats, None)?;
            let message = format!("Created. It is switched off. {SWITCH_ON}");
            answer(&chats, json, "automation", &job, message)
        }
        Action::Edit {
            id,
            fields,
            disabled,
        } => edit(store, &chats, id, *fields, disabled, json),
        Action::Run { id } => start(store, &chats, id, json),
        Action::Runs { id, limit } => runs(&chats, id, limit, json),
        Action::Remove { id } => {
            let (job, _) = find(&chats, id)?;
            chats.remove_proposed(&job)?;
            let message = format!("Removed “{}”.", one_line(&job.name));
            let removed = json!({"id": id, "message": message});
            print(json, "removed", &removed, [&message])
        }
    }
}
