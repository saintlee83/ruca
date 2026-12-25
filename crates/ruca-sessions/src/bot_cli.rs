use super::{check_turn, read_prompt, wait_turn};
mod inbox;
use clap::Subcommand;
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats, Provider,
        bots::{Role, inbox::TreeQuery},
        schedule::{Options, Precheck},
    },
};
use std::{env, io, path::PathBuf};

#[derive(clap::Args)]
pub struct RunOptions {
    /// Minutes a run may start late after this computer was off or asleep, up to 2880. New
    /// schedules use 720.
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=2880))]
    missed_run_grace_minutes: Option<u32>,
    /// Shell command that must exit with 0 before a scheduled run starts. Pass "" to remove it.
    #[arg(long)]
    precheck: Option<String>,
    /// Seconds before the precheck is stopped and the run is skipped (default 60).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(ruca_sessions::chat::schedule::options::MAX_PRECHECK_SECONDS)))]
    precheck_timeout: Option<u32>,
    /// Extra options for the agent, such as "--model opus". Pass "" to remove them.
    #[arg(long, allow_hyphen_values = true)]
    extra_agent_args: Option<String>,
    /// Continue the last run's conversation instead of starting a new one each time.
    #[arg(long, conflicts_with = "fresh_session")]
    reuse_session: bool,
    /// Start a new conversation for every run. This is the default.
    #[arg(long)]
    fresh_session: bool,
}

impl RunOptions {
    /// What was not passed stays as it is.
    fn apply(self, mut options: Options) -> io::Result<Options> {
        options.grace_minutes = self.missed_run_grace_minutes.or(options.grace_minutes);
        let filled = |text: String| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        if let Some(command) = self.precheck {
            let timeout_seconds = options.precheck.map_or(60, |p| p.timeout_seconds);
            options.precheck = filled(command).map(|command| Precheck {
                command,
                timeout_seconds,
            });
        }
        if let Some(seconds) = self.precheck_timeout {
            options
                .precheck
                .as_mut()
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--precheck-timeout requires --precheck",
                    )
                })?
                .timeout_seconds = seconds;
        }
        if let Some(args) = self.extra_agent_args {
            options.extra_args = filled(args);
        }
        options.reuse_session =
            self.reuse_session || (options.reuse_session && !self.fresh_session);
        Ok(options)
    }
}

#[derive(Subcommand)]
pub enum BotAction {
    /// Link external webhook scopes to a registered bot and saved event task.
    External {
        #[command(subcommand)]
        command: super::external_cli::External,
    },
    /// Export or review a portable Ruca bot profile, then import it under a new bot ID.
    Config {
        #[command(subcommand)]
        command: super::config_cli::ConfigCommand,
    },
    /// Ask the owner which saved task, if any, may start.
    Gate {
        #[arg(long)]
        bot: Uuid,
        #[command(subcommand)]
        command: super::gate_cli::GateCommand,
    },
    /// Run human-directed discussions between local bots in isolated group threads.
    Group {
        #[command(subcommand)]
        command: super::group_cli::GroupCommand,
    },
    /// Manage a named user's local Composio tool selection for this bot.
    ComposioTools {
        #[arg(long)]
        bot: Uuid,
        #[arg(long)]
        user_id: String,
        #[command(subcommand)]
        command: ComposioTools,
    },
    /// Manage facts supplied at the start of this bot’s local conversations.
    Memory {
        #[arg(long)]
        bot: Uuid,
        /// The bot's conversation this is done in, which shows it. An agent's own chat is the default.
        #[arg(long)]
        chat: Option<Uuid>,
        #[command(subcommand)]
        command: super::memory_cli::MemoryCommand,
    },
    /// List bot activity, acknowledge updates and review unsent suggestions.
    Inbox {
        #[arg(long)]
        bot: Uuid,
        #[command(subcommand)]
        command: inbox::Command,
    },
    /// Open a bot's home or named conversation, or list its conversations.
    Thread {
        #[arg(long)]
        bot: Uuid,
        #[command(subcommand)]
        command: super::item_cli::ThreadCommand,
    },
    /// Manage the owner's local work-item board for one bot.
    Item {
        #[arg(long)]
        bot: Uuid,
        #[command(subcommand)]
        command: super::item_cli::ItemCommand,
    },
    /// Register a local bot in its workspace.
    Register {
        #[arg(long)]
        name: String,
        #[arg(long)]
        purpose: String,
        #[arg(long)]
        watches: Option<String>,
        #[arg(long)]
        does: Option<String>,
        #[arg(long)]
        reports: Option<String>,
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        #[arg(long, value_enum)]
        provider: Provider,
    },
    /// Review an unused registration. Supply its reviewed role revision to remove it, keeping the folder.
    RemoveEmpty {
        id: Uuid,
        #[arg(long)]
        revision: Option<String>,
    },
    /// List registered bots including their roles and workspaces.
    List,
    /// Create or update a named task prompt without running it.
    SavePrompt {
        id: Uuid,
        #[arg(long)]
        name: String,
        #[arg(long)]
        prompt: Option<String>,
    },
    /// List the bot's named prompts.
    Prompts { id: Uuid },
    /// Allow a source bot to hand a local saved task to one target bot.
    AllowHandoff {
        #[arg(long)]
        from: Uuid,
        #[arg(long)]
        to: Uuid,
    },
    /// Remove a directed handoff grant.
    RevokeHandoff {
        #[arg(long)]
        from: Uuid,
        #[arg(long)]
        to: Uuid,
    },
    /// List this sender's allowed target bot IDs.
    HandoffTargets { id: Uuid },
    /// Hand a target's saved task to it in a fresh conversation.
    Send {
        #[arg(long)]
        from: Uuid,
        #[arg(long)]
        parent: Uuid,
        #[arg(long)]
        to: Uuid,
        #[arg(long = "type", default_value = "handoff", value_parser = ["handoff"])]
        purpose: String,
        #[arg(long)]
        saved: String,
        /// Reuse the same UUID on every retry of this handoff.
        #[arg(long)]
        request_id: Uuid,
        #[arg(long)]
        wait: bool,
    },
    /// Read a handoff receipt and its first turn's final answer.
    Request { id: Uuid },
    /// List recent handoff receipts for a parent task.
    Requests {
        #[arg(long)]
        parent: Uuid,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
    /// Start a task in a new conversation. Read from stdin if both options are omitted.
    Run {
        id: Uuid,
        #[arg(long, conflicts_with = "saved")]
        prompt: Option<String>,
        #[arg(long)]
        saved: Option<String>,
        #[arg(long)]
        wait: bool,
    },
    /// Schedule a saved prompt on a fixed interval or a calendar.
    Schedule {
        id: Uuid,
        #[arg(long)]
        saved: String,
        #[arg(
            long,
            required_unless_present = "schedule",
            conflicts_with = "schedule"
        )]
        every_seconds: Option<u64>,
        /// Hourly, daily, weekdays, weekly, a five-field cron expression, or an Orca RRULE.
        #[arg(
            long,
            visible_aliases = ["rrule", "trigger"],
            required_unless_present = "every_seconds"
        )]
        schedule: Option<String>,
        /// 24-hour HH:MM for daily, weekdays and weekly presets (default 09:00).
        #[arg(long, requires = "schedule", conflicts_with = "every_seconds")]
        time: Option<String>,
        /// Weekday for the weekly preset, from Sunday (0) to Saturday (6). Defaults to Monday.
        #[arg(long, requires = "schedule", conflicts_with = "every_seconds", value_parser = clap::value_parser!(u8).range(0..=6))]
        day: Option<u8>,
        /// IANA timezone for a calendar schedule. Without it the schedule follows this host's zone.
        #[arg(long, requires = "schedule", conflicts_with = "every_seconds")]
        timezone: Option<String>,
        #[arg(long, requires = "every_seconds", conflicts_with = "schedule")]
        start_now: bool,
        #[arg(long)]
        disabled: bool,
        /// The bot's conversation this is done in, which shows it. An agent's own chat is the default.
        #[arg(long)]
        chat: Option<Uuid>,
        #[command(flatten)]
        options: RunOptions,
    },
    /// Change a schedule's missed-run grace, precheck, extra agent arguments or session reuse. Other settings stay.
    ScheduleOptions {
        schedule: Uuid,
        #[command(flatten)]
        options: RunOptions,
    },
    /// Bind a saved prompt to an explicitly submitted source event.
    Trigger {
        id: Uuid,
        #[arg(long)]
        saved: String,
        /// Normalized source and event, such as github.pr_opened.
        #[arg(long)]
        on: String,
        /// Limit this trigger to one exact source subject.
        #[arg(long)]
        subject: Option<String>,
        #[arg(long)]
        disabled: bool,
    },
    /// List event bindings and their saved prompts.
    Triggers {
        #[arg(long)]
        bot: Option<Uuid>,
    },
    /// List normalized source and event names accepted by this host.
    TriggerOptions,
    /// Queue a normalized event from a local producer. Repeating an event key is idempotent.
    Event {
        trigger: Uuid,
        #[arg(long)]
        source: String,
        #[arg(long)]
        event: String,
        /// Stable ID from the event source.
        #[arg(long)]
        key: String,
        #[arg(long)]
        subject: Option<String>,
        #[arg(long)]
        occurred_at_ms: Option<u64>,
    },
    /// Preview upcoming times for an RRULE or cron expression without saving it.
    SchedulePreview {
        #[arg(long)]
        schedule: String,
        #[arg(long)]
        timezone: Option<String>,
        #[arg(long)]
        after_ms: Option<u64>,
        #[arg(long,default_value_t=5,value_parser=clap::value_parser!(u8).range(1..=64))]
        count: u8,
    },
    /// Read a time schedule's run history without dispatching any work.
    ScheduleRuns {
        schedule: Uuid,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
    /// Cancel tracking for one started run by chat UUID. Its agent keeps running and future slots stay scheduled.
    ScheduleCancelRun { schedule: Uuid, run: Uuid },
    /// Show schedules, next due times, exact prompts and most recent chat IDs.
    Schedules {
        #[arg(long)]
        bot: Option<Uuid>,
    },
    /// Disable future dispatches. Already started work remains available in chat.
    Disable { schedule: Uuid },
    /// Enable a saved schedule at its next occurrence.
    Enable { schedule: Uuid },
    /// List recent task conversations and their latest states.
    Work {
        id: Uuid,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
    /// List this bot's chats, read marks and the workers started in each task.
    ChatTree {
        id: Uuid,
        #[arg(long, conflicts_with = "after")]
        chat_id: Option<Uuid>,
        #[arg(long)]
        after: Option<Uuid>,
        #[arg(long, default_value_t = 20)]
        limit: u16,
        #[arg(long,requires="chat_id",value_name="AT_MS:KEY_UUID",value_parser=worker_cursor)]
        finished_after: Option<(u64, Uuid)>,
        #[arg(long, requires = "chat_id")]
        running_after: Option<Uuid>,
    },
    /// Send a scheduled task that failed before its first turn, once in its original chat.
    SendRunAgain {
        id: Uuid,
        #[arg(long)]
        session_id: Uuid,
        #[arg(long)]
        run_id: Uuid,
    },
}

fn worker_cursor(raw: &str) -> Result<(u64, Uuid), &'static str> {
    let error = "Use the worker cursor as AT_MS:KEY_UUID";
    let (at, key) = raw.split_once(':').ok_or(error)?;
    Ok((
        at.parse().map_err(|_| error)?,
        key.parse().map_err(|_| error)?,
    ))
}

fn calendar_expression(raw: String, time: Option<String>, day: Option<u8>) -> io::Result<String> {
    let bad = |s| io::Error::new(io::ErrorKind::InvalidInput, s);
    if day.is_some() && raw != "weekly" {
        return Err(bad("--day is used with the weekly preset"));
    }
    let frequency = match raw.as_str() {
        "daily" => "FREQ=DAILY".to_owned(),
        "weekdays" => "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR".to_owned(),
        "weekly" => {
            let day = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"][usize::from(day.unwrap_or(1))];
            format!("FREQ=WEEKLY;BYDAY={day}")
        }
        _ if time.is_some() => {
            return Err(bad("--time is used with daily, weekdays or weekly presets"));
        }
        "hourly" => return Ok("FREQ=HOURLY;BYMINUTE=0".into()),
        _ => return Ok(raw),
    };
    let time = time.as_deref().unwrap_or("09:00");
    let (hour, minute) = time
        .split_once(':')
        .filter(|(h, m)| h.len() <= 2 && m.len() == 2)
        .ok_or_else(|| bad("expected a 24-hour time HH:MM"))?;
    let digits = |s: &str, max: u8| {
        s.bytes()
            .all(|ch| ch.is_ascii_digit())
            .then(|| s.parse::<u8>().ok())
            .flatten()
            .filter(|n| *n <= max)
    };
    let hour = digits(hour, 23).ok_or_else(|| bad("invalid calendar hour"))?;
    let minute = digits(minute, 59).ok_or_else(|| bad("invalid calendar minute"))?;
    Ok(format!("{frequency};BYHOUR={hour};BYMINUTE={minute}"))
}

#[derive(Subcommand)]
pub enum ComposioTools {
    /// Show the saved tool slugs.
    List,
    /// Replace the selection atomically with the given catalog slugs.
    Set {
        #[arg(required = true, num_args = 1..)]
        tools: Vec<String>,
    },
    /// Remove this bot and user's selection.
    Clear,
}

pub fn run(store: &Store, action: BotAction) -> io::Result<()> {
    let chats = store.chats()?;
    match action {
        BotAction::External { command } => super::external_cli::run(&chats, command)?,
        BotAction::Config { command } => super::config_cli::run(&chats, command)?,
        BotAction::Gate { bot, command } => super::gate_cli::run(&chats, bot, command)?,
        BotAction::Group { command } => super::group_cli::run(&chats, command)?,
        BotAction::ComposioTools {
            bot,
            user_id,
            command,
        } => {
            let tools = match command {
                ComposioTools::List => chats.composio_tools(bot, &user_id)?,
                ComposioTools::Set { tools } => chats.set_composio_tools(bot, &user_id, tools)?,
                ComposioTools::Clear => chats.set_composio_tools(bot, &user_id, Vec::new())?,
            };
            println!("{}", serde_json::to_string_pretty(&tools)?);
        }
        BotAction::Memory { bot, chat, command } => {
            super::memory_cli::run(&chats, bot, chat, command)?
        }
        BotAction::Inbox { bot, command } => command.run(&chats, bot)?,
        BotAction::Thread { bot, command } => super::item_cli::thread(&chats, bot, command)?,
        BotAction::Item { bot, command } => super::item_cli::item(&chats, bot, command)?,
        BotAction::AllowHandoff { from, to } => chats.allow_handoff(from, to)?,
        BotAction::RevokeHandoff { from, to } => chats.revoke_handoff(from, to)?,
        BotAction::HandoffTargets { id } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.handoff_targets(id)?)?
        ),
        BotAction::Send {
            from,
            parent,
            to,
            purpose: _,
            saved,
            request_id,
            wait,
        } => {
            let mut receipt =
                chats.send_handoff(request_id, from, parent, to, &saved, &env::current_exe()?)?;
            if wait && matches!(receipt.state.as_str(), "running" | "queued") {
                let child = receipt.child_chat.parse().map_err(io::Error::other)?;
                wait_turn(&chats, child, receipt.turn)?;
                receipt = chats.handoff(request_id)?;
            }
            println!("{}", serde_json::to_string_pretty(&receipt)?);
            if wait && receipt.state != "completed" {
                return Err(io::Error::other("handoff did not complete"));
            }
        }
        BotAction::Request { id } => {
            println!("{}", serde_json::to_string_pretty(&chats.handoff(id)?)?)
        }
        BotAction::Requests { parent, limit } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.handoffs(parent, limit)?)?
        ),
        BotAction::Schedule {
            id,
            saved,
            every_seconds,
            schedule,
            timezone,
            time,
            day,
            start_now,
            disabled,
            chat,
            options,
        } => {
            let options = options.apply(Options::default())?;
            let chat = chats.calling_chat(id, chat)?;
            let create = |chats: &Chats| match (every_seconds, schedule) {
                (Some(step), None) => chats.schedule(id, &saved, step, start_now, !disabled),
                (None, Some(raw)) => {
                    let expression = calendar_expression(raw, time, day)?;
                    chats.schedule_calendar(id, &saved, &expression, timezone.as_deref(), !disabled)
                }
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "choose one schedule cadence",
                )),
            };
            let create = |chats: &Chats| {
                let schedule = create(chats)?;
                if let Some(chat) = chat {
                    chats.record_schedule_chat(schedule, chat)?;
                }
                Ok(schedule)
            };
            println!("{}", chats.create_schedule_with(&options, create)?);
        }
        BotAction::ScheduleOptions { schedule, options } => {
            let options = options.apply(chats.schedule_by_id(schedule)?.options)?;
            let saved = chats.set_schedule_options(schedule, &options)?;
            println!("{}", serde_json::to_string_pretty(&saved)?);
        }
        BotAction::Trigger {
            id,
            saved,
            on,
            subject,
            disabled,
        } => println!(
            "{}",
            chats.register_event_trigger(id, &saved, &on, subject.as_deref(), !disabled)?
        ),
        BotAction::Triggers { bot } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.event_triggers(bot)?)?
        ),
        BotAction::TriggerOptions => {
            let kinds = std::collections::BTreeMap::from_iter(
                ruca_sessions::chat::events::KINDS.iter().copied(),
            );
            println!("{}", serde_json::to_string_pretty(&kinds)?);
        }
        BotAction::Event {
            trigger,
            source,
            event,
            key,
            subject,
            occurred_at_ms,
        } => println!(
            "{}",
            serde_json::to_string(&chats.accept_event(
                trigger,
                &source,
                &event,
                &key,
                subject.as_deref(),
                occurred_at_ms
            )?)?
        ),
        BotAction::SchedulePreview {
            schedule,
            timezone,
            after_ms,
            count,
        } => {
            let expr = calendar_expression(schedule, None, None)?;
            let preview = ruca_sessions::chat::schedule::preview_calendar(
                &expr,
                timezone.as_deref(),
                after_ms,
                count,
            )?;
            println!("{}", serde_json::to_string_pretty(&preview)?);
        }
        BotAction::ScheduleRuns {
            schedule,
            before,
            limit,
        } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&chats.schedule_runs(schedule, before, limit)?)?
            );
        }
        BotAction::ScheduleCancelRun { schedule, run } => {
            println!("{:#}", chats.cancel_schedule_run(schedule, run)?);
        }
        BotAction::Schedules { bot } => {
            println!("{}", serde_json::to_string_pretty(&chats.schedules(bot)?)?)
        }
        BotAction::Disable { schedule } => chats.set_schedule_enabled(schedule, false)?,
        BotAction::Enable { schedule } => chats.set_schedule_enabled(schedule, true)?,
        BotAction::Register {
            name,
            purpose,
            watches,
            does,
            reports,
            cwd,
            provider,
        } => {
            println!(
                "{}",
                chats.register_bot(
                    &cwd,
                    provider,
                    Role {
                        name,
                        purpose,
                        watches,
                        does,
                        reports
                    }
                )?
            );
        }
        BotAction::RemoveEmpty { id, revision } => {
            let result = match revision {
                None => serde_json::to_value(chats.review_bot_removal(id)?)?,
                Some(version) => {
                    serde_json::json!({"botId":id,"deleted":true,"folderDeleted":false,"replayed":!chats.remove_empty_bot(id,&version)?})
                }
            };
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        BotAction::List => println!("{}", serde_json::to_string_pretty(&chats.bots()?)?),
        BotAction::SavePrompt { id, name, prompt } => {
            chats.save_prompt(id, &name, &read_prompt(prompt)?)?
        }
        BotAction::Prompts { id } => {
            println!("{}", serde_json::to_string_pretty(&chats.prompts(id)?)?)
        }
        BotAction::Run {
            id,
            prompt,
            saved,
            wait,
        } => {
            let (prompt, saved) = match saved {
                Some(label) => (label, true),
                None => (read_prompt(prompt)?, false),
            };
            let (chat, turn) = chats.run_task(id, &prompt, saved, &env::current_exe()?)?;
            if wait {
                let result = wait_turn(&chats, chat, turn)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({"chat":chat,"turn":result}))?
                );
                check_turn(&result)?;
            } else {
                println!("{}", serde_json::json!({"chat":chat,"turn":turn}));
            }
        }
        BotAction::Work { id, limit } => {
            println!("{}", serde_json::to_string_pretty(&chats.work(id, limit)?)?)
        }
        BotAction::ChatTree {
            id,
            chat_id,
            after,
            limit,
            finished_after,
            running_after,
        } => {
            let query = TreeQuery {
                chat_id,
                after,
                limit,
                finished_after,
                running_after,
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&chats.bot_chat_tree(id, query, None)?)?
            )
        }
        BotAction::SendRunAgain {
            id,
            session_id,
            run_id,
        } => {
            let review = chats.review_bot_run(id, session_id, run_id)?;
            let chat = chats.send_bot_run_again(&review, &env::current_exe()?)?;
            println!("{}", serde_json::json!({"sessionId": chat}));
        }
    }
    Ok(())
}
