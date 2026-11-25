use clap::Subcommand;
use ruca_sessions::{
    Uuid,
    chat::{
        Chats,
        external::{ExternalAction, ExternalScope},
    },
};
use std::{io, num::NonZeroU64};

#[derive(Subcommand)]
pub enum External {
    /// List linked scopes and their current defaults.
    List,
    /// Manage a GitHub organization installation for one repository.
    Github {
        #[arg(long)]
        organization_id: NonZeroU64,
        #[arg(long)]
        installation_id: NonZeroU64,
        #[arg(long)]
        repository_id: NonZeroU64,
        #[command(subcommand)]
        action: Action,
    },
    /// Manage a Linear workspace and team.
    Linear {
        #[arg(long)]
        organization_id: Uuid,
        #[arg(long)]
        team_id: Uuid,
        #[command(subcommand)]
        action: Action,
    },
}
#[derive(Subcommand)]
pub enum Action {
    State,
    Link,
    /// Select a registered local bot and its existing enabled provider event trigger.
    SetDefault {
        bot: Uuid,
        trigger: Uuid,
    },
    ClearDefault,
    Unlink,
}

pub fn run(chats: &Chats, command: External) -> io::Result<()> {
    let (scope, action) = match command {
        External::List => {
            println!(
                "{}",
                serde_json::to_string_pretty(&chats.external_scopes()?)?
            );
            return Ok(());
        }
        External::Github {
            organization_id,
            installation_id,
            repository_id,
            action,
        } => (
            ExternalScope::Github {
                organization_id,
                installation_id,
                repository_id,
            },
            action,
        ),
        External::Linear {
            organization_id,
            team_id,
            action,
        } => (
            ExternalScope::Linear {
                organization_id,
                team_id,
            },
            action,
        ),
    };
    let action = match action {
        Action::State => ExternalAction::State,
        Action::Link => ExternalAction::Link,
        Action::SetDefault { bot, trigger } => ExternalAction::Set { bot, trigger },
        Action::ClearDefault => ExternalAction::Clear,
        Action::Unlink => ExternalAction::Unlink,
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&chats.manage_external(scope, action)?)?
    );
    Ok(())
}
