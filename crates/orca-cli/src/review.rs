use super::{body::Body, print, resolve_workspace};
use clap::{Args, Subcommand};
use orca_workspace::{Store, index::stack};
use std::{io, path::PathBuf};

#[derive(Args)]
pub struct Options {
    #[arg(long, default_value = "active", global = true)]
    worktree: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Compare a stack in base-to-tip order using local refs and origin tracking data.
    Plan {
        #[arg(long)]
        base: String,
        #[arg(required = true)]
        branches: Vec<String>,
    },
    /// Open a review for one published pair in the selected GitHub or GitLab repository.
    Create {
        #[arg(long)]
        base: String,
        #[arg(long)]
        head: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        draft: bool,
        #[command(flatten)]
        text: Body,
    },
}
impl Options {
    pub fn run(self, store: &Store, json: bool) -> io::Result<()> {
        let (_, ws) = resolve_workspace(store, &self.worktree)?;
        match self.action {
            Action::Plan { base, branches } => {
                let result = stack::plan(&ws.path, &base, &branches)?;
                print(
                    json,
                    "stack",
                    &result,
                    [serde_json::to_string_pretty(&result)?],
                )
            }
            Action::Create {
                base,
                head,
                title,
                draft,
                text,
            } => {
                let pairs = stack::plan(&ws.path, &base, &[head])?;
                let result = stack::create(&ws.path, &pairs[0], &title, &text.read()?, draft)?;
                print(
                    json,
                    "review",
                    &result,
                    [serde_json::to_string_pretty(&result)?],
                )
            }
        }
    }
}
