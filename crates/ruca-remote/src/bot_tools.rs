//! A host maps this bot to one private Composio user. Neither an account ID
//! nor a provider credential is accepted from the runtime.
use serde_json::Value;
use uuid::Uuid;
pub const CAPABILITY: &str = "ruca.bots.composio.v1";

#[derive(clap::Args)]
pub struct Request {
    #[arg(long)]
    pub bot: Uuid,
    #[command(subcommand)]
    pub command: Command,
}
impl Request {
    pub(super) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let (method, mut params) = self.command.rpc();
        params.as_mut().expect("typed command")["botId"] = self.bot.to_string().into();
        (method, params)
    }
}
fn page() -> u16 {
    20
}
crate::rpc_commands::rpc_commands! {
    /// Show configuration and available operations without contacting Composio.
    Status=>"bots.composio.status"{}
    /// Read the selected Composio tools and revision.
    List=>"bots.tools.list"{}
    /// Compare this bot's selected tools with the owner's editable set.
    Context=>"bots.tools.context"{}
    /// Select an approved tool at the observed configuration version.
    Add=>"bots.tools.add"{name:String,#[arg(long)]version:String}
    /// Deselect an approved tool.
    Remove=>"bots.tools.remove"{name:String,#[arg(long)]version:String}
    /// Replace the editable subset while preserving owner-only selections.
    Update=>"bots.tools.update"{
        #[arg(long="tool",required_unless_present="clear",conflicts_with="clear")]#[serde(default)]tools:Vec<String>,
        #[arg(long)]#[serde(default)]clear:bool,#[arg(long)]version:String,
    }
    /// List or search public toolkit names.
    Apps=>"bots.composio.apps"{
        #[arg(long)]search:Option<String>,#[arg(long)]cursor:Option<Uuid>,
        #[arg(long,default_value_t=20)]#[serde(default="page")]limit:u16,
    }
    /// List tools published under one toolkit.
    App=>"bots.composio.app"{
        app:String,#[arg(long)]search:Option<String>,#[arg(long)]cursor:Option<Uuid>,
        #[arg(long,default_value_t=20)]#[serde(default="page")]limit:u16,
    }
    /// Read the public name and description of an exact tool.
    Details=>"bots.tools.details"{name:String}
    /// Inspect private toolkit connection states for the host-selected user.
    Connections=>"bots.composio.connections"{
        #[arg(long)]cursor:Option<Uuid>,#[arg(long,default_value_t=20)]#[serde(default="page")]limit:u16,
    }
}
