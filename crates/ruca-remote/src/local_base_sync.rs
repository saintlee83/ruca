//! One operation ID follows a reviewed local base sync through status and Undo.
use serde_json::{Value, json};

pub const CAPABILITY: &str = "ruca.git.localBaseSync.v1";

#[derive(clap::Args)]
pub struct Request {
    /// The exact registered checkout named by the host.
    #[arg(long)]
    pub worktree: String,
    /// Runtime repository ID from the workspace catalog.
    #[arg(long)]
    pub repo_id: String,
    /// Owner-approved identifier. Reuse this value after a lost response.
    #[arg(long, value_parser=operation_id)]
    pub operation_id: String,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(clap::Subcommand)]
pub enum Command {
    /// Move the unused local base to an existing tracked tip, keeping a backup branch.
    Sync {
        #[arg(long)]
        local_branch: String,
        #[arg(long)]
        local_oid: String,
        #[arg(long)]
        remote_oid: String,
        #[arg(long)]
        remote_tracking_ref: String,
    },
    /// Look up the original sync, including after a lost response.
    Status,
    /// Restore the saved local commit once. The backup branch remains.
    Undo,
}

pub fn valid_operation_id(id: &str) -> bool {
    (16..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
fn operation_id(id: &str) -> Result<String, String> {
    valid_operation_id(id)
        .then(|| id.to_owned())
        .ok_or_else(|| "Use 16 to 64 ASCII letters, digits or hyphens".into())
}

impl Request {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let mut params =
            json!({"worktree":self.worktree,"repoId":self.repo_id,"operationId":self.operation_id});
        let method = match self.command {
            Command::Status => "git.localBaseBranchSyncStatus",
            Command::Undo => "git.undoLocalBaseBranchSync",
            Command::Sync {
                local_branch,
                local_oid,
                remote_oid,
                remote_tracking_ref,
            } => {
                params["localBranch"] = local_branch.into();
                params["localOid"] = local_oid.into();
                params["remoteOid"] = remote_oid.into();
                params["remoteTrackingRef"] = remote_tracking_ref.into();
                "git.syncLocalBaseBranch"
            }
        };
        (method, Some(params))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        request: Request,
    }
    #[test]
    fn status_and_undo_only_send_the_selected_operation() {
        let base = [
            "local-base-sync",
            "--worktree",
            "/work",
            "--repo-id",
            "repo",
            "--operation-id",
            "1234-5678-9012-3456",
        ];
        for (sub, method) in [
            ("status", "git.localBaseBranchSyncStatus"),
            ("undo", "git.undoLocalBaseBranchSync"),
        ] {
            let parsed = Cli::try_parse_from(base.into_iter().chain([sub])).unwrap();
            assert_eq!(
                parsed.request.into_rpc(),
                (
                    method,
                    Some(
                        json!({"worktree":"/work","repoId":"repo","operationId":"1234-5678-9012-3456"})
                    )
                )
            );
        }
        let parsed = Cli::try_parse_from(base.into_iter().chain([
            "sync",
            "--local-branch",
            "main",
            "--local-oid",
            "old",
            "--remote-oid",
            "new",
            "--remote-tracking-ref",
            "refs/remotes/origin/main",
        ]))
        .unwrap();
        let (method, Some(params)) = parsed.request.into_rpc() else {
            panic!()
        };
        assert_eq!(method, "git.syncLocalBaseBranch");
        assert_eq!(params["remoteTrackingRef"], "refs/remotes/origin/main");
        assert_eq!(params.as_object().unwrap().len(), 7);
        for id in ["short", "0123456789012345!", "/one/two/three/four"] {
            assert!(!valid_operation_id(id));
        }
    }
}
