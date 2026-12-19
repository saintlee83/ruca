use ruca_sessions::{
    Uuid,
    chat::{Chats, bots::inbox::Filter},
};
use serde_json::json;
use std::io;

#[derive(clap::Subcommand)]
pub enum Command {
    /// Inspect the avatar version and optionally save a new PNG file.
    Avatar {
        #[arg(long)]
        output: Option<std::path::PathBuf>,
    },
    /// Upload a square PNG or clear the avatar at its observed version.
    SetAvatar {
        #[arg(long)]
        version: u64,
        #[arg(long, conflicts_with = "clear", required_unless_present = "clear")]
        input: Option<std::path::PathBuf>,
        #[arg(long)]
        clear: bool,
    },
    /// Show threads and task titles, newest first. Messages are never searched.
    Activity {
        #[arg(long,conflicts_with_all=["query","unseen"])]
        threads: bool,
        #[arg(long, conflicts_with = "query")]
        unseen: bool,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        after: Option<Uuid>,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
    /// Acknowledge the displayed version of one chat.
    Seen {
        session_id: Uuid,
        #[arg(long)]
        version: String,
    },
    /// Generate suggestions using open board items. Does not run a provider.
    LookNow,
    /// List the bot's current review suggestions.
    UpNext,
    /// Mark through the last displayed suggestion ID.
    SeenThrough { through: u64 },
    /// Resolve a suggestion and return an unsent draft.
    Draft { suggestion_id: u64 },
    /// Hide a suggestion until this board item changes.
    Dismiss { suggestion_id: u64 },
}
impl Command {
    pub fn run(self, chats: &Chats, bot: Uuid) -> io::Result<()> {
        let value = match self {
            Self::Avatar { output } => {
                let mut portrait = chats.bot_avatar(bot)?;
                if let Some(path) = output {
                    portrait.save_new(&path)?;
                    portrait.png = None;
                }
                json!(portrait)
            }
            Self::SetAvatar { version, input, .. } => {
                let png = input
                    .as_deref()
                    .map(ruca_sessions::chat::bots::avatar::load_file)
                    .transpose()?;
                json!({"version":chats.set_bot_avatar(bot,version,png.as_deref())?})
            }
            Self::Activity {
                threads,
                unseen,
                query,
                after,
                limit,
            } => {
                let filter = if let Some(text) = &query {
                    Filter::Search(text)
                } else if threads {
                    Filter::Threads
                } else if unseen {
                    Filter::Unseen
                } else {
                    Filter::All
                };
                json!(chats.bot_activity(bot, filter, after, limit)?)
            }
            Self::Seen {
                session_id,
                version,
            } => {
                chats.mark_bot_chat_seen(bot, session_id, &version)?;
                json!({"seen":true})
            }
            Self::LookNow => json!({"suggestions":chats.suggest_board_items(bot)?}),
            Self::UpNext => json!({"suggestions":chats.bot_suggestions(bot)?}),
            Self::SeenThrough { through } => {
                json!({"marked":chats.mark_suggestions_seen(bot,through)?})
            }
            Self::Draft { suggestion_id } => {
                json!({"ask":chats.resolve_suggestion(bot,suggestion_id,true)?})
            }
            Self::Dismiss { suggestion_id } => {
                chats.resolve_suggestion(bot, suggestion_id, false)?;
                json!({"dismissed":true})
            }
        };
        println!("{}", serde_json::to_string_pretty(&value)?);
        Ok(())
    }
}
