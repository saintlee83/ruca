use clap::Subcommand;
use ruca_sessions::{Uuid, chat::Chats};
use std::io;

#[derive(Subcommand)]
pub enum MemoryCommand {
    /// Page through current facts, newest change first.
    List {
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 50)]
        limit: u16,
    },
    /// Add a new fact or replace the exact text of an existing fact. Reads one line from stdin if --text is omitted.
    Edit {
        #[arg(long)]
        fact: Option<String>,
        #[arg(long)]
        text: Option<String>,
        #[arg(long, requires = "fact")]
        expected_revision: Option<u64>,
    },
    /// Remove a current fact by its exact words.
    Forget {
        #[arg(long)]
        fact: String,
        #[arg(long)]
        expected_revision: Option<u64>,
    },
    /// Read change history including undo receipts, newest first.
    History {
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 50)]
        limit: u16,
    },
    /// Restore the fact affected by this history entry.
    Undo { sequence: u64 },
}
/// `chat` is the bot's conversation that a change is made in, if any.
pub fn run(chats: &Chats, bot: Uuid, chat: Option<Uuid>, cmd: MemoryCommand) -> io::Result<()> {
    let chat = chats.calling_chat(bot, chat)?;
    match cmd {
        MemoryCommand::List { before, limit } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.memory_facts(bot, before, limit)?)?
        ),
        MemoryCommand::History { before, limit } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.memory_history(bot, before, limit)?)?
        ),
        MemoryCommand::Edit {
            fact,
            text,
            expected_revision,
        } => {
            let text = super::read_prompt(text)?;
            let text = text
                .strip_suffix("\r\n")
                .or_else(|| text.strip_suffix('\n'))
                .unwrap_or(&text);
            println!(
                "{}",
                serde_json::to_string_pretty(&chats.edit_memory_in(
                    chat,
                    bot,
                    fact.as_deref(),
                    Some(text),
                    expected_revision
                )?)?
            )
        }
        MemoryCommand::Forget {
            fact,
            expected_revision,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.edit_memory_in(
                chat,
                bot,
                Some(&fact),
                None,
                expected_revision
            )?)?
        ),
        MemoryCommand::Undo { sequence } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.undo_memory_in(chat, bot, sequence)?)?
        ),
    }
    Ok(())
}
