//! Runtime skill transfers use one connection. The client checks both ends of
//! the transfer against the digest provided by the operator.
use super::{AsyncRead, AsyncWrite, Connection, Query};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ruca_workspace::managed_skills::{MAX_PACKAGE, Package};
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(clap::Args)]
pub struct Request {
    #[arg(long, allow_hyphen_values = true)]
    pub worktree: String,
    #[command(subcommand)]
    pub action: Action,
}

#[derive(clap::Subcommand)]
pub enum Action {
    /// Show managed installs in this workspace.
    List,
    /// Verify every installed file and show metadata for one bundle.
    Inspect { name: String },
    /// Verify a local directory and transfer its exact contents to the host.
    Push {
        path: PathBuf,
        /// Portable digest from ruca skills inspect.
        #[arg(long)]
        hash: String,
        /// Required for replacement. Use the currently installed digest.
        #[arg(long)]
        expected: Option<String>,
        /// Check the upload and report the destination without installing.
        #[arg(long)]
        preview: bool,
    },
    /// Write an approved bundle to a new, unmanaged local directory.
    Pull {
        name: String,
        #[arg(long)]
        hash: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Remove an approved unmodified install or verify the deletion first.
    Remove {
        name: String,
        #[arg(long)]
        expected: String,
        #[arg(long)]
        preview: bool,
    },
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<S> {
    pub(super) async fn skills(&mut self, request: Request) -> Result<Value> {
        let Request { worktree, action } = request;
        let capability = match &action {
            Action::List | Action::Inspect { .. } => "ruca.skills.list.v1",
            Action::Push { .. } => "ruca.skills.upload.v1",
            Action::Pull { .. } => "ruca.skills.share.v1",
            Action::Remove { .. } => "ruca.skills.remove.v1",
        };
        let status = self.call(Query::Status.method(), None).await?;
        ensure!(
            status["result"]["capabilities"]
                .as_array()
                .is_some_and(|a| a.iter().any(|s| s == capability)),
            "The host did not enable this skill operation"
        );
        match action {
            Action::List => {
                self.call(
                    "skills.listManagedInstalls",
                    Some(json!({"worktree":worktree})),
                )
                .await
            }
            Action::Inspect { name } => {
                self.call(
                    "skills.discover",
                    Some(json!({"worktree":worktree,"name":name})),
                )
                .await
            }
            Action::Remove {
                name,
                expected,
                preview,
            } => {
                self.call(
                    if preview {
                        "skills.previewDelete"
                    } else {
                        "skills.removeInstall"
                    },
                    Some(json!({"worktree":worktree,"name":name,"hash":expected})),
                )
                .await
            }
            Action::Push {
                path,
                hash,
                expected,
                preview,
            } => {
                let package = Package::read(&path)?;
                ensure!(
                    package.hash() == hash,
                    "Local bundle differs from the inspected SHA-256"
                );
                let bytes = package.encode();
                let begin=self.call("skills.beginUpload",Some(json!({"worktree":worktree,"hash":hash,"expected":expected,"total":bytes.len()}))).await?;
                if begin["ok"] != true {
                    return Ok(begin);
                }
                let id = begin["result"]["uploadId"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .context("Host did not return a valid upload ID")?;
                let transfer = json!({"worktree":worktree,"uploadId":id});
                let mut offset = 0;
                for block in bytes.chunks(192 * 1024) {
                    let ack=self.call("skills.uploadChunk",Some(json!({"worktree":worktree,"uploadId":id,"offset":offset,"data":STANDARD.encode(block)}))).await?;
                    if ack["ok"] != true {
                        return Ok(ack);
                    }
                    offset += block.len();
                    ensure!(
                        ack["result"]["offset"] == offset,
                        "Host acknowledged an unexpected skill chunk"
                    );
                }
                let verified = self
                    .call("skills.commitUpload", Some(transfer.clone()))
                    .await?;
                if verified["ok"] != true {
                    return Ok(verified);
                }
                ensure!(
                    verified["result"]["sha256"] == hash
                        && verified["result"]["name"] == package.name(),
                    "Host verified a different skill bundle"
                );
                let reply = self
                    .call(
                        if preview {
                            "skills.previewInstall"
                        } else {
                            "skills.installBundle"
                        },
                        Some(transfer.clone()),
                    )
                    .await?;
                if preview {
                    let _ = self.call("skills.cancelUpload", Some(transfer)).await;
                }
                if reply["ok"] == true {
                    ensure!(
                        reply["result"]["bundle"]["sha256"] == hash
                            && (preview || reply["result"]["installed"] == true),
                        "Unexpected skill installation receipt"
                    );
                }
                Ok(reply)
            }
            Action::Pull { name, hash, output } => {
                let mut bytes = Vec::new();
                let mut expected = None;
                loop {
                    let params =
                        json!({"worktree":worktree,"name":name,"hash":hash,"offset":bytes.len()});
                    let mut reply = self.call("skills.share", Some(params)).await?;
                    if reply["ok"] != true {
                        return Ok(reply);
                    }
                    let row = &reply["result"];
                    let total = row["total"]
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|n| *n <= MAX_PACKAGE)
                        .context("Invalid bundle length")?;
                    ensure!(
                        expected.get_or_insert(total) == &total
                            && row["hash"] == hash
                            && row["offset"] == bytes.len(),
                        "Host changed the requested bundle"
                    );
                    let data = row["data"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 256 * 1024)
                        .context("Invalid bundle chunk")?;
                    bytes.extend_from_slice(&STANDARD.decode(data)?);
                    ensure!(bytes.len() <= total, "Bundle exceeds its declared length");
                    if bytes.len() == total {
                        let package = Package::decode(&bytes)?;
                        ensure!(
                            package.hash() == hash && package.name() == name,
                            "Downloaded bundle failed verification"
                        );
                        package.export(&output)?;
                        reply["result"] = json!({"bundle":package.info(),"output":output});
                        return Ok(reply);
                    }
                }
            }
        }
    }
}
