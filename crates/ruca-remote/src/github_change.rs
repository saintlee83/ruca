//! Explicitly approved writes, with immutable request UUIDs for reply-loss recovery.
use serde_json::{Value, json};
use uuid::Uuid;
pub const IMAGE: &str = "ruca.github.uploadImage.v1";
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
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    Off,
    Merge,
    Squash,
    Rebase,
}
fn image_file(path: &str) -> Result<String, String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::io::Read;
    let path = std::path::Path::new(path);
    if !path.is_file() {
        return Err("Choose a regular PNG or JPEG file".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(2 * 1024 * 1024 + 1).read_to_end(&mut bytes))
        .map_err(|_| "Could not read the image")?;
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return Err("Choose a nonempty image up to 2 MiB".into());
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    ruca_sessions::chat::attachments::temporary_image_suffix(&bytes)
        .map_err(|_| "Invalid PNG or JPEG")?;
    Ok(STANDARD.encode(bytes))
}
crate::rpc_commands::rpc_commands! {
    /// Upload one local PNG or JPEG without exposing its filename or posting an issue.
    Upload=>"github.uploadAttachment"{
        #[arg(long="input",value_name="FILE",value_parser=image_file)] content_base64:String,
    }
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
    /// Convert this open pull request to a draft.
    Draft=>"github.markPRDraft"{number:u64,#[arg(long)]head:String}
    /// Mark this pull request ready for review.
    Ready=>"github.markPRReadyForReview"{number:u64,#[arg(long)]head:String}
    /// Request reviews from selected users or teams.
    RequestReviewers=>"github.requestPRReviewers"{
        number:u64,#[arg(long)]head:String,#[arg(long="user")]#[serde(default)]users:Vec<String>,
        #[arg(long="team")]#[serde(default)]teams:Vec<String>,
    }
    /// Remove selected reviewers while retaining other requests.
    RemoveReviewers=>"github.removePRReviewers"{
        number:u64,#[arg(long)]head:String,#[arg(long="user")]#[serde(default)]users:Vec<String>,
        #[arg(long="team")]#[serde(default)]teams:Vec<String>,
    }
    /// Resolve or reopen a review thread belonging to this PR.
    Thread=>"github.resolveReviewThread"{
        number:u64,node:String,#[arg(long)]head:String,
        #[arg(long,action=clap::ArgAction::Set,required=true)]resolved:bool,
    }
    /// Add or remove one reaction to an existing PR comment.
    Reaction=>"github.setPRCommentReaction"{
        number:u64,node:String,#[arg(long)]head:String,
        #[arg(long,value_parser=["THUMBS_UP","THUMBS_DOWN","LAUGH","HOORAY","CONFUSED","HEART","ROCKET","EYES"])]content:String,
        #[arg(long,action=clap::ArgAction::Set,required=true)]add:bool,
    }
    /// Mark a changed file viewed or unviewed for the host account.
    Viewed=>"github.setPRFileViewed"{
        number:u64,path:String,#[arg(long)]head:String,
        #[arg(long,action=clap::ArgAction::Set,required=true)]viewed:bool,
    }
    /// Enable a specific auto-merge strategy or turn it off.
    AutoMerge=>"github.setPRAutoMerge"{number:u64,#[arg(long)]head:String,#[arg(long)]strategy:Strategy}
    /// Request failed checks again, or all completed checks with --all.
    Rerun=>"github.rerunPRChecks"{number:u64,#[arg(long)]head:String,#[arg(long)]#[serde(default)]all:bool}
    /// Merge only the exact PR revision selected by the host operator.
    Merge => "github.mergePR"{number:u64,#[arg(long)]head:String}
}
