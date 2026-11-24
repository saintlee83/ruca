use clap::{Args, Subcommand};
use orca_workspace::{self as ws, ChangeView, GitInspect, ProjectKind, Store};
use serde_json::json;
use std::{io, path::PathBuf};

#[derive(Args)]
pub struct Git {
    #[arg(long, global = true, default_value = "active")]
    worktree: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    Status,
    Diff {
        #[arg(long)]
        staged: bool,
    },
    /// List local branches, their tips and latest commit subjects.
    Branches,
    /// Show commit IDs and subjects on the current branch.
    History {
        #[arg(long, default_value_t = 30, value_parser=clap::value_parser!(u16).range(1..=1000))]
        limit: u16,
        #[arg(long, default_value_t = 0)]
        skip: u32,
        #[arg(long)]
        path: Option<PathBuf>,
    },
    CommitDiff {
        commit: String,
        #[arg(long)]
        path: Option<PathBuf>,
    },
    Blame {
        path: PathBuf,
        #[arg(long, requires = "end")]
        start: Option<u32>,
        #[arg(long, requires = "start")]
        end: Option<u32>,
    },
    /// Stage the named files or directories. Paths are literal and relative to the worktree root.
    Stage {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Unstage the named paths while retaining their working files.
    Unstage {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Commit the existing index, honoring the repository's Git hooks and signing settings.
    Commit {
        #[arg(
            short = 'm',
            long,
            required_unless_present = "message_file",
            conflicts_with = "message_file"
        )]
        message: Option<String>,
        #[arg(short = 'F', long, required_unless_present = "message")]
        message_file: Option<PathBuf>,
    },
}
impl Git {
    pub fn run(self, store: &Store, json_output: bool) -> io::Result<()> {
        let (project, workspace) = super::resolve_workspace(store, &self.worktree)?;
        if project.kind != ProjectKind::Git {
            return Err(io::Error::other("Select a Git project"));
        }
        let print_view = |key: &str, data: ws::Changes| {
            if data.truncated && !json_output {
                eprintln!("orca: showing the first 256 KiB");
            }
            super::print(json_output, key, &data, [&data.text])
        };
        match self.action {
            Action::Status => print_view(
                "changes",
                ws::read_changes(&workspace.path, ChangeView::Summary)?,
            ),
            Action::Diff { staged } => {
                let view = if staged {
                    ChangeView::Staged
                } else {
                    ChangeView::Unstaged
                };
                print_view("changes", ws::read_changes(&workspace.path, view)?)
            }
            Action::Branches => print_view(
                "branches",
                ws::inspect_git(&workspace.path, GitInspect::Branches)?,
            ),
            Action::History { limit, skip, path } => print_view(
                "history",
                ws::inspect_git(
                    &workspace.path,
                    GitInspect::History {
                        limit,
                        skip,
                        path: path.as_deref(),
                    },
                )?,
            ),
            Action::CommitDiff { commit, path } => print_view(
                "diff",
                ws::inspect_git(
                    &workspace.path,
                    GitInspect::CommitDiff {
                        commit: &commit,
                        path: path.as_deref(),
                    },
                )?,
            ),
            Action::Blame { path, start, end } => print_view(
                "blame",
                ws::inspect_git(
                    &workspace.path,
                    GitInspect::Blame {
                        path: &path,
                        lines: start.zip(end),
                    },
                )?,
            ),
            Action::Stage { ref paths } | Action::Unstage { ref paths } => {
                let stage = matches!(self.action, Action::Stage { .. });
                ws::stage_paths(&workspace.path, paths, stage)?;
                super::print(
                    json_output,
                    if stage { "staged" } else { "unstaged" },
                    &paths,
                    paths.iter().map(|p| p.display()),
                )
            }
            Action::Commit {
                message,
                message_file,
            } => {
                let message = crate::body::read_text(message, message_file)?;
                let output = ws::commit_staged(&workspace.path, &message)?;
                super::print(json_output, "commit", &json!({"output":output}), [&output])
            }
        }
    }
}
