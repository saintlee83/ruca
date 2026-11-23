use super::{check_turn, read_prompt, wait_turn};
use clap::Subcommand;
use orca_sessions::{
    Store, Uuid,
    chat::{Provider, bots::Role},
};
use std::{env, io, path::PathBuf};

#[derive(Subcommand)]
pub enum BotAction {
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
    /// Register an interval job using a snapshot of a saved prompt.
    Schedule {
        id: Uuid,
        #[arg(long)]
        saved: String,
        #[arg(long)]
        every_seconds: u64,
        #[arg(long)]
        start_now: bool,
        #[arg(long)]
        disabled: bool,
    },
    /// Show interval jobs, next due times, exact prompts and most recent chat IDs.
    Schedules {
        #[arg(long)]
        bot: Option<Uuid>,
    },
    /// Disable future dispatches. Already started work remains available in chat.
    Disable { schedule: Uuid },
    /// Enable a saved schedule. The first run is due one interval from now.
    Enable { schedule: Uuid },
    /// List recent task conversations and their latest states.
    Work {
        id: Uuid,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
}

pub fn run(store: &Store, action: BotAction) -> io::Result<()> {
    let chats = store.chats()?;
    match action {
        BotAction::Schedule {
            id,
            saved,
            every_seconds,
            start_now,
            disabled,
        } => println!(
            "{}",
            chats.schedule(id, &saved, every_seconds, start_now, !disabled)?
        ),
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
    }
    Ok(())
}
