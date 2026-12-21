//! Workspace storage metadata for the set selected by the host owner.
use serde_json::{Value, json};

pub const CAPABILITY: &str = "ruca.workspaceSpace.v1";
pub const STREAM: &str = "ruca.workspaceSpace.stream.v1";

#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod stream;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use stream::stream;

#[derive(clap::Subcommand)]
pub enum Cli {
    #[command(flatten)]
    Unary(Command),
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    /// Print progress and the final result as JSON lines. Ctrl-C cancels this scan.
    /// A result-ready ID selects the full rows for the page command.
    Stream {
        #[arg(long)]
        scan_id: Option<String>,
    },
}

#[derive(clap::Subcommand)]
pub enum Command {
    /// Measure the host-approved worktrees. The result reports incomplete scans.
    Analyze {
        #[arg(long)]
        scan_id: Option<String>,
    },
    /// Return the latest in-memory summary, or null if no recent scan exists.
    Cached,
    /// Start a page sequence, or resume it using the returned ID and offsets.
    Page {
        #[arg(long)]
        analysis_id: Option<String>,
        #[arg(long)]
        repo_offset: Option<u64>,
        #[arg(long)]
        worktree_offset: Option<u64>,
    },
    /// Cancel scans on the current connection only. Use Ctrl-C in a running stream.
    Cancel {
        #[arg(long)]
        scan_id: Option<String>,
    },
}

impl Command {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let mut p = json!({});
        let method = match self {
            Self::Cached => return ("workspaceSpace.getCachedAnalysis", None),
            Self::Analyze { scan_id } => {
                if let Some(id) = scan_id {
                    p["scanId"] = id.into()
                }
                "workspaceSpace.analyze"
            }
            Self::Cancel { scan_id } => {
                if let Some(id) = scan_id {
                    p["scanId"] = id.into()
                }
                "workspaceSpace.cancel"
            }
            Self::Page {
                analysis_id,
                repo_offset,
                worktree_offset,
            } => {
                if let Some(id) = analysis_id {
                    p["analysisId"] = id.into()
                }
                if let Some(v) = repo_offset {
                    p["repoOffset"] = v.into()
                }
                if let Some(v) = worktree_offset {
                    p["worktreeOffset"] = v.into()
                }
                "workspaceSpace.getAnalysisPage"
            }
        };
        (method, Some(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        action: Command,
    }
    #[test]
    fn storage_commands_send_no_paths_or_default_null_fields() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(["space"].into_iter().chain(args.iter().copied()))
                .unwrap()
                .action
                .into_rpc()
        };
        assert_eq!(
            parse(&["cached"]),
            ("workspaceSpace.getCachedAnalysis", None)
        );
        assert_eq!(
            parse(&["analyze"]),
            ("workspaceSpace.analyze", Some(json!({})))
        );
        assert_eq!(
            parse(&["cancel", "--scan-id", "first"]),
            ("workspaceSpace.cancel", Some(json!({"scanId":"first"})))
        );
        assert_eq!(
            parse(&[
                "page",
                "--analysis-id",
                "id",
                "--worktree-offset",
                "0",
                "--repo-offset",
                "3"
            ]),
            (
                "workspaceSpace.getAnalysisPage",
                Some(json!({"analysisId":"id","repoOffset":3,"worktreeOffset":0}))
            )
        );
        assert!(Cli::try_parse_from(["space", "analyze", "--path", "/private"]).is_err());
    }
}
