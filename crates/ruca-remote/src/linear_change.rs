//! Commands with a single explicit Linear organization and exact UUIDs.
use serde_json::{Value, json};
use uuid::Uuid;
pub const WRITE: &str = "ruca.linear.change.v1";
pub const READ: &str = "ruca.linear.context.v1";
#[derive(clap::Args)]
pub struct Request {
    #[arg(long = "workspace")]
    pub workspace_id: Uuid,
    #[command(subcommand)]
    pub command: Command,
}
impl Request {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let (method, mut params) = self.command.rpc();
        if let Some(obj) = params.as_mut() {
            obj["workspaceId"] = json!(self.workspace_id);
        }
        (method, params)
    }
}
#[derive(Clone, Copy, clap::ValueEnum, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Relation {
    Blocks,
    BlockedBy,
    RelatedTo,
    DuplicateOf,
}
crate::rpc_commands::rpc_commands! {
    /// Read one approved issue and optionally its comments.
    Context=>"linear.issueContext"{
        issue_id:Uuid,
        #[arg(long,default_value_t=0,value_parser=clap::value_parser!(u8).range(0..=5))]
        #[serde(default)]comments:u8,
    }
    /// Create an issue with a caller-chosen version 4 UUID.
    Create=>"linear.createIssue"{
        #[arg(long="team")]team_id:Uuid,
        #[arg(long)]write_id:Uuid, #[arg(long)]title:String, #[arg(long)]description:Option<String>,
    }
    /// Create a planned task with optional scheduling and estimate fields.
    Task=>"linear.issueCreate"{
        #[arg(long="team")]team_id:Uuid,
        #[arg(long)]write_id:Uuid, #[arg(long)]title:String, #[arg(long)]description:Option<String>,
        #[arg(long)]priority:Option<u8>,#[arg(long)]estimate:Option<i32>,#[arg(long)]due_date:Option<String>,
    }
    /// Create one project for the selected team.
    Project=>"linear.createProject"{
        #[arg(long="team")]team_id:Uuid, #[arg(long)]write_id:Uuid, #[arg(long)]name:String,
        #[arg(long)]description:Option<String>,
    }
    /// Change an issue's text at the observed updatedAt timestamp.
    Edit=>"linear.updateIssue"{
        issue_id:Uuid, #[arg(long)]updated_at:String,
        #[arg(long)]title:Option<String>, #[arg(long)]description:Option<String>,
    }
    /// Save text, priority, estimate or due date together at the observed timestamp.
    Save=>"linear.saveIssue"{
        issue_id:Uuid, #[arg(long)]updated_at:String,
        #[arg(long)]title:Option<String>, #[arg(long)]description:Option<String>,
        #[arg(long)]priority:Option<u8>,#[arg(long)]estimate:Option<i32>,
        #[arg(long,conflicts_with="estimate")]#[serde(default)]clear_estimate:bool,
        #[arg(long)]due_date:Option<String>,
        #[arg(long,conflicts_with="due_date")]#[serde(default)]clear_due_date:bool,
    }
    /// Attach a reviewed HTTP(S) link to one approved issue.
    Link=>"linear.issueAttachLink"{
        issue_id:Uuid, #[arg(long)]write_id:Uuid, #[arg(long)]title:String, #[arg(long)]url:String,
    }
    /// Add a directed relationship between two explicitly approved issues.
    Relate=>"linear.issueRelationWrite"{
        issue_id:Uuid, other:Uuid, #[arg(long)]write_id:Uuid, #[arg(long)]relation:Relation,
    }
}
