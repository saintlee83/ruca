use clap::{Args, Subcommand};
use ruca_workspace::composio::{Composio, Page};
use std::io;

#[derive(Args)]
pub struct Options {
    #[command(subcommand)]
    action: Action,
}
#[derive(Args)]
struct Paging {
    #[arg(long, default_value_t=20,value_parser=clap::value_parser!(u16).range(1..=100))]
    limit: u16,
    #[arg(long)]
    cursor: Option<String>,
}
impl Paging {
    fn page(&self) -> Page<'_> {
        Page {
            limit: self.limit,
            cursor: self.cursor.as_deref(),
        }
    }
}
#[derive(Subcommand)]
enum Action {
    /// Browse toolkits or search by name, slug or description.
    Toolkits {
        #[arg(long)]
        search: Option<String>,
        #[command(flatten)]
        paging: Paging,
    },
    /// Search tools, optionally within one toolkit.
    Tools {
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        toolkit: Option<String>,
        #[command(flatten)]
        paging: Paging,
    },
    /// Inspect the selected tool's input/output schemas and metadata.
    Tool { slug: String },
    /// Create a hosted sign-in link for one user and auth config.
    ConnectLink {
        #[arg(long)]
        user_id: String,
        #[arg(long)]
        auth_config_id: String,
    },
    /// Remove a private connected account belonging to the named user.
    Disconnect {
        account_id: String,
        #[arg(long)]
        user_id: String,
    },
    /// Show private connection metadata belonging to one Composio user.
    Connections {
        #[arg(long)]
        user_id: String,
        #[command(flatten)]
        paging: Paging,
    },
}
impl Options {
    pub fn run(self, json: bool) -> io::Result<()> {
        let client = Composio::from_env()?;
        let result = match self.action {
            Action::Toolkits { search, paging } => {
                serde_json::to_value(client.toolkits(search.as_deref(), paging.page())?)?
            }
            Action::Tools {
                query,
                toolkit,
                paging,
            } => serde_json::to_value(client.tools(
                query.as_deref(),
                toolkit.as_deref(),
                paging.page(),
            )?)?,
            Action::Tool { slug } => client.tool(&slug)?,
            Action::ConnectLink {
                user_id,
                auth_config_id,
            } => serde_json::to_value(client.connect_link(&user_id, &auth_config_id)?)?,
            Action::Disconnect {
                user_id,
                account_id,
            } => {
                client.disconnect(&user_id, &account_id)?;
                serde_json::json!({"removed": true, "user_id": user_id, "id": account_id})
            }
            Action::Connections { user_id, paging } => {
                serde_json::to_value(client.connections(&user_id, paging.page())?)?
            }
        };
        super::print(
            json,
            "composio",
            &result,
            [serde_json::to_string_pretty(&result)?],
        )
    }
}
