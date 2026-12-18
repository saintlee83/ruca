//! Explicitly approved writes, with immutable request UUIDs for reply-loss recovery.
use serde_json::{Value, json};
use uuid::Uuid;
pub const CAPABILITY: &str = "ruca.github.write.v1";
#[derive(clap::Args)]
pub struct Request {
    /// Registered project ID or path. Selected edits also support slug:HOST/OWNER/REPO.
    #[arg(long, allow_hyphen_values = true)]
    pub repo: String,
    /// Reuse this UUID only to check the same request after losing a response.
    #[arg(long)]
    pub request_id: Uuid,
    #[command(subcommand)]
    pub command: Command,
}
impl Request {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let (mut method, mut params) = self.command.rpc();
        if let Some(p) = params.as_mut() {
            method = crate::github_items::select_repo(self.repo, method, p);
            p["requestId"] = json!(self.request_id);
        }
        (method, params)
    }
}
crate::rpc_commands::rpc_commands! {
    /// Create one issue in an authorized repository.
    Create => "github.createIssue" {
        #[arg(long)]title:String,
        #[arg(long,default_value="")]#[serde(default)]body:String,
    }
    /// Update the selected issue after checking the observed updatedAt value.
    EditIssue => "github.updateIssue" {
        number:u64,
        #[arg(long)]updated_at:String,
        #[arg(long)]title:Option<String>,
        #[arg(long)]body:Option<String>,
        #[arg(long)]open:Option<bool>,
    }
    /// Post one comment to an approved issue.
    Comment => "github.addIssueComment"{number:u64,#[arg(long)]body:String}
    /// Edit a selected issue comment owned by the configured author.
    EditComment=>"ruca.github.editComment"{
        number:u64, comment_id:u64, #[arg(long)]updated_at:String,#[arg(long)]body:String,
    }
    /// Delete that author's selected issue comment at the observed timestamp.
    DeleteComment=>"ruca.github.deleteComment"{
        number:u64, comment_id:u64, #[arg(long)]updated_at:String,
    }
    /// Change the description of a pull request.
    EditPr => "github.updatePR"{number:u64,#[arg(long)]updated_at:String,#[arg(long)]body:String}
    /// Change a pull request's title.
    Title => "github.updatePRTitle"{number:u64,#[arg(long)]updated_at:String,#[arg(long)]title:String}
    /// Close or reopen a pull request.
    State => "github.updatePRState"{number:u64,#[arg(long)]updated_at:String,#[arg(long,action=clap::ArgAction::Set,required=true)]open:bool}
    /// Add a review note to a changed line at the approved PR head.
    Review => "github.addPRReviewComment"{
        number:u64,path:String,#[arg(long)]head:String,#[arg(long)]line:u32,
        #[arg(long)]#[serde(default)]left:bool,#[arg(long)]body:String,
    }
    /// Reply to a top-level review note on that PR.
    Reply => "github.addPRReviewCommentReply"{
        number:u64,parent:u64,#[arg(long)]head:String,#[arg(long)]body:String,
    }
    /// Merge only the exact PR revision selected by the host operator.
    Merge => "github.mergePR"{number:u64,#[arg(long)]head:String}
}
