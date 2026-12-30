use clap::Subcommand;
use ruca_sessions::{
    Uuid,
    chat::{Chats, gates::Status},
};
use std::{env, io};
#[derive(Subcommand)]
pub enum GateCommand {
    /// Ask the owner which saved task may run. Repeat --saved to offer choices.
    Create {
        #[arg(long)]
        request_id: Uuid,
        #[arg(long)]
        question: String,
        #[arg(long, required = true)]
        saved: Vec<String>,
        #[arg(long)]
        parent: Option<Uuid>,
        #[arg(long)]
        expires_at_ms: Option<u64>,
    },
    /// Page through pending, resolved, rejected, or expired gates.
    List {
        #[arg(long, value_enum)]
        status: Option<Status>,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
    /// Print a link that lets the owner review the request in the desktop without approving it.
    Link { id: Uuid },
    /// View the exact offered prompts, decision and work result.
    Show { id: Uuid },
    /// Approve one saved task or reject the entire request.
    Resolve {
        id: Uuid,
        #[arg(long, conflicts_with = "reject", required_unless_present = "reject")]
        saved: Option<String>,
        #[arg(long)]
        reject: bool,
        #[arg(long, requires = "saved")]
        wait: bool,
    },
}
pub fn run(chats: &Chats, bot: Uuid, cmd: GateCommand) -> io::Result<()> {
    match cmd {
        GateCommand::Create {
            request_id,
            question,
            saved,
            parent,
            expires_at_ms,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.create_gate(
                bot,
                request_id,
                parent,
                &question,
                &saved,
                expires_at_ms
            )?)?
        ),
        GateCommand::List {
            status,
            before,
            limit,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.gates(bot, status, before, limit)?)?
        ),
        GateCommand::Link { id } => {
            chats.gate(bot, id)?;
            println!("ruca://bot/access-request/{bot}/{id}");
        }
        GateCommand::Show { id } => {
            println!("{}", serde_json::to_string_pretty(&chats.gate(bot, id)?)?)
        }
        GateCommand::Resolve {
            id,
            saved,
            reject: _,
            wait,
        } => {
            let mut receipt =
                chats.resolve_gate(bot, id, saved.as_deref(), &env::current_exe()?)?;
            if wait && let (Some(chat), Some(turn)) = (&receipt.gate.chat, receipt.gate.turn) {
                super::wait_turn(chats, chat.parse().map_err(io::Error::other)?, turn)?;
                receipt = chats.gate(bot, id)?;
            }
            println!("{}", serde_json::to_string_pretty(&receipt)?);
            if wait && receipt.gate.state.as_deref() != Some("completed") {
                return Err(io::Error::other("Approved task did not complete"));
            }
        }
    }
    Ok(())
}
