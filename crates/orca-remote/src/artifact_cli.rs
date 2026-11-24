use clap::{Args, Subcommand};
use orca_remote::{ArtifactQuery, RuntimeRequest};
#[derive(Args)]
pub struct Options {
    /// Registered worktree path or ID from worktrees.
    #[arg(long)]
    worktree: String,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    List {
        #[arg(long)]
        cursor: Option<String>,
        #[arg(long, default_value_t = 30)]
        limit: u32,
    },
    Show {
        slug: String,
    },
    /// Read bytes as base64 for the published revision.
    Read {
        slug: String,
        #[arg(long)]
        revision: u64,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, default_value_t = 65536)]
        length: u32,
    },
}
impl Options {
    pub fn request(self) -> RuntimeRequest {
        let operation = match self.action {
            Action::List { cursor, limit } => ArtifactQuery::List { cursor, limit },
            Action::Show { slug } => ArtifactQuery::Show { slug },
            Action::Read {
                slug,
                revision,
                offset,
                length,
            } => ArtifactQuery::Read {
                slug,
                revision,
                offset,
                length,
            },
        };
        RuntimeRequest::Artifact {
            worktree: self.worktree,
            operation,
        }
    }
}
