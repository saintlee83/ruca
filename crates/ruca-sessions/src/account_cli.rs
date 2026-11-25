use clap::{
    Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use ruca_sessions::chat::{Chats, Provider};
use std::{io, path::PathBuf};

fn managed_provider() -> impl TypedValueParser<Value = Provider> {
    PossibleValuesParser::new(["codex", "claude"]).map(|s| {
        if s == "codex" {
            Provider::Codex
        } else {
            Provider::Claude
        }
    })
}

#[derive(Subcommand)]
pub enum AccountAction {
    /// Register a private provider home. Omitting --home creates a new, empty directory.
    Add {
        #[arg(long, value_parser = managed_provider())]
        provider: Provider,
        name: String,
        #[arg(long)]
        home: Option<PathBuf>,
    },
    /// Show the active accounts and provider home paths in this owner profile.
    List,
    /// Disable use by new and resumed conversations. Keep the directory and any stored history.
    Remove {
        #[arg(long, value_parser = managed_provider())]
        provider: Provider,
        name: String,
    },
}
pub fn run(chats: &Chats, action: AccountAction) -> io::Result<()> {
    match action {
        AccountAction::Add {
            provider,
            name,
            home,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.add_account(provider, &name, home.as_deref())?)?
        ),
        AccountAction::List => println!("{}", serde_json::to_string_pretty(&chats.accounts()?)?),
        AccountAction::Remove { provider, name } => chats.remove_account(provider, &name)?,
    }
    Ok(())
}
