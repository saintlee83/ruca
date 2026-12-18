//! Read only keys the host selected. Search text never becomes JQL.
use serde_json::{Value, json};
pub const IMAGE: &str = "ruca.jira.attachmentImage.v1";
pub const CAPABILITY: &str = "ruca.jira.approvedIssues.v1";
#[derive(clap::Args)]
pub struct Request {
    #[arg(long)]
    pub site: String,
    #[command(subcommand)]
    pub command: Command,
}
impl Request {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let (method, mut params) = self.command.rpc();
        if let Some(value) = params.as_mut() {
            value["siteId"] = json!(self.site);
        }
        (method, params)
    }
}
fn page() -> u16 {
    8
}
fn comments() -> u32 {
    50
}
crate::rpc_commands::rpc_commands! {
    /// List approved keys and summaries, optionally after a returned key.
    List=>"jira.listIssues"{
        #[arg(long)]after:Option<String>,
        #[arg(long,default_value_t=page())]#[serde(default="page")]limit:u16,
    }
    /// Match approved keys and summaries locally, one page at a time.
    Search=>"jira.searchIssues"{
        query:String,
        #[arg(long)]after:Option<String>,
        #[arg(long,default_value_t=page())]#[serde(default="page")]limit:u16,
    }
    /// Read the complete approved issue as a bounded JSON reply.
    Get=>"jira.getIssue"{key:String}
    /// Save one approved image attachment to a new local file.
    Image=>"jira.attachmentImage"{
        key:String,attachment_id:String,
        #[arg(long,required=true)] #[serde(skip)] output:Option<std::path::PathBuf>,
    }
    /// Read one comment page using the verified numeric issue ID.
    Comments=>"jira.issueComments"{
        key:String,
        #[arg(long="start",default_value_t=0)]#[serde(default)]start_at:u32,
        #[arg(long="limit",default_value_t=comments())]#[serde(default="comments")]max_results:u32,
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn save_image(
    result: &Value,
    key: &str,
    id: &str,
    path: &std::path::Path,
) -> anyhow::Result<Value> {
    use anyhow::{Context, ensure};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ring::digest::{SHA256, digest};
    use std::io::Write;
    let data = result["contentBase64"]
        .as_str()
        .filter(|s| s.len() < 3 * 1024 * 1024)
        .context("Invalid Jira image reply")?;
    let bytes = STANDARD.decode(data)?;
    let mime =
        ruca_workspace::file_metadata::inline_image_mime(&bytes).context("Unknown image format")?;
    let sha: String = digest(&SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    ensure!(
        result["key"] == key.trim().to_ascii_uppercase()
            && result["attachmentId"] == id
            && bytes.len() <= 2 * 1024 * 1024
            && result["mimeType"] == mime
            && result["bytes"] == bytes.len()
            && result["sha256"] == sha,
        "Jira image receipt mismatch"
    );
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(json!({"key":key,"attachmentId":id,"mimeType":mime,"bytes":bytes.len(),"sha256":sha}))
}
