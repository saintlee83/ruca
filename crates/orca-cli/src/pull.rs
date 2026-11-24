use crate::body::Body;
use clap::{Args, Subcommand, ValueEnum};
use orca_workspace::github::{self, PullAction, ReviewAction, ReviewEvent};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Args)]
pub struct Pull {
    #[arg(long, global = true, default_value = "active")]
    pub worktree: PathBuf,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    List,
    Show {
        number: u64,
    },
    /// Read the current head's check runs, legacy statuses and approval blockers.
    Checks {
        number: u64,
        /// Require this exact 40-character head SHA.
        #[arg(long)]
        commit: Option<String>,
    },
    /// Open a pull request from a published branch. For forks use OWNER:BRANCH for --head.
    Create {
        #[arg(long)]
        head: String,
        #[arg(long)]
        base: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        draft: bool,
        #[command(flatten)]
        text: Body,
    },
    Edit {
        number: u64,
        #[arg(long)]
        title: Option<String>,
        #[command(flatten)]
        text: Body,
    },
    Close {
        number: u64,
    },
    Reopen {
        number: u64,
    },
    /// Merge only if GitHub still reports the specified head SHA.
    Merge {
        number: u64,
        #[arg(long)]
        commit: String,
        #[arg(long, value_enum, default_value = "merge")]
        method: Strategy,
    },
    Diff {
        number: u64,
    },
    /// List up to 100 submitted reviews. Use --page for subsequent results.
    Reviews {
        number: u64,
        #[arg(long, default_value_t = 1)]
        page: u32,
    },
    /// List inline comments, including IDs used by the reply command.
    Comments {
        number: u64,
        #[arg(long, default_value_t = 1)]
        page: u32,
    },
    /// Publish a review on this commit of the pull request.
    Review {
        number: u64,
        #[arg(value_enum)]
        event: Event,
        #[arg(long)]
        commit: String,
        #[command(flatten)]
        text: Body,
    },
    /// Publish a line or range comment on a pull request diff.
    Comment {
        number: u64,
        #[arg(long)]
        commit: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        line: u32,
        #[arg(long)]
        start_line: Option<u32>,
        /// Anchor to the deleted side of the diff.
        #[arg(long)]
        left: bool,
        #[command(flatten)]
        text: Body,
    },
    /// Reply to a top-level inline comment.
    Reply {
        number: u64,
        comment_id: u64,
        #[command(flatten)]
        text: Body,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Event {
    Approve,
    Comment,
    RequestChanges,
}

#[derive(Clone, Copy, ValueEnum)]
enum Strategy {
    Merge,
    Squash,
    Rebase,
}
fn show_pull(path: &Path, json: bool, action: PullAction<'_>) -> io::Result<()> {
    let merged = matches!(action, PullAction::Merge { .. });
    let data = github::pull_action(path, action)?;
    let summary = if merged {
        format!("Merged {}", data["sha"].as_str().unwrap_or(""))
    } else {
        format!(
            "#{} {} [{}]\n{}",
            data["number"],
            data["title"].as_str().unwrap_or(""),
            data["state"].as_str().unwrap_or(""),
            data["html_url"].as_str().unwrap_or("")
        )
    };
    super::print(
        json,
        if merged { "merge" } else { "pullRequest" },
        &data,
        [summary],
    )
}

impl Pull {
    pub fn run(self, path: &Path, json: bool) -> io::Result<()> {
        let output = match self.action {
            Action::Checks { number, commit } => {
                let report = github::checks::read(path, number, commit.as_deref())?;
                let heading = format!(
                    "#{} {}  {} ({} passed, {} failed, {} pending, {} neutral)",
                    number,
                    report.head_sha,
                    report.summary.state,
                    report.summary.passed,
                    report.summary.failed,
                    report.summary.pending,
                    report.summary.neutral
                );
                let rows = report.checks.iter().map(|row| {
                    format!(
                        "{}  {}  {}  {}",
                        row.kind,
                        row.status,
                        row.conclusion.unwrap_or("-"),
                        row.name.escape_debug()
                    )
                });
                return super::print(
                    json,
                    "checks",
                    &report,
                    std::iter::once(heading).chain(rows),
                );
            }
            Action::Show { number } => return show_pull(path, json, PullAction::Show(number)),
            Action::Create {
                head,
                base,
                title,
                text,
                draft,
            } => {
                return show_pull(
                    path,
                    json,
                    PullAction::Create {
                        head: &head,
                        base: &base,
                        title: &title,
                        body: &text.read()?,
                        draft,
                    },
                );
            }
            Action::Edit {
                number,
                title,
                text,
            } => {
                return show_pull(
                    path,
                    json,
                    PullAction::Edit {
                        number,
                        title: title.as_deref(),
                        body: text.read_optional()?.as_deref(),
                        open: None,
                    },
                );
            }
            Action::Close { number } | Action::Reopen { number } => {
                return show_pull(
                    path,
                    json,
                    PullAction::Edit {
                        number,
                        title: None,
                        body: None,
                        open: Some(matches!(self.action, Action::Reopen { .. })),
                    },
                );
            }
            Action::Merge {
                number,
                commit,
                method,
            } => {
                return show_pull(
                    path,
                    json,
                    PullAction::Merge {
                        number,
                        commit: &commit,
                        strategy: match method {
                            Strategy::Merge => github::MergeStrategy::Merge,
                            Strategy::Squash => github::MergeStrategy::Squash,
                            Strategy::Rebase => github::MergeStrategy::Rebase,
                        },
                    },
                );
            }
            Action::List => {
                let rows = github::pulls(path)?;
                return super::print(
                    json,
                    "pullRequests",
                    &rows,
                    rows.iter().map(|r| format!("#{} {}", r.number, r.title)),
                );
            }
            Action::Diff { number } => {
                let changes = github::pull_diff(path, number)?;
                if !json && changes.truncated {
                    eprintln!("orca: showing the first 256 KiB");
                }
                return super::print(json, "diff", &changes, [&changes.text]);
            }
            Action::Reviews { number, page } => github::review(
                path,
                number,
                ReviewAction::List {
                    comments: false,
                    page,
                },
            )?,
            Action::Comments { number, page } => github::review(
                path,
                number,
                ReviewAction::List {
                    comments: true,
                    page,
                },
            )?,
            Action::Review {
                number,
                event,
                commit,
                text,
            } => {
                let event = match event {
                    Event::Approve => ReviewEvent::Approve,
                    Event::Comment => ReviewEvent::Comment,
                    Event::RequestChanges => ReviewEvent::RequestChanges,
                };
                github::review(
                    path,
                    number,
                    ReviewAction::Submit {
                        event,
                        commit: &commit,
                        body: &text.read()?,
                    },
                )?
            }
            Action::Comment {
                number,
                commit,
                path: file,
                line,
                start_line,
                left,
                text,
            } => github::review(
                path,
                number,
                ReviewAction::Comment {
                    commit: &commit,
                    file: &file,
                    line,
                    start: start_line,
                    left,
                    body: &text.read()?,
                },
            )?,
            Action::Reply {
                number,
                comment_id,
                text,
            } => github::review(
                path,
                number,
                ReviewAction::Reply {
                    comment: comment_id,
                    body: &text.read()?,
                },
            )?,
        };
        if json {
            super::print(true, "review", &output, std::iter::empty::<String>())
        } else {
            let rows = output
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(std::slice::from_ref(&output));
            for row in rows {
                println!(
                    "#{} {} {}\n{}\n{}",
                    row["id"],
                    row["user"]["login"].as_str().unwrap_or(""),
                    row["state"].as_str().or(row["path"].as_str()).unwrap_or(""),
                    row["body"].as_str().unwrap_or(""),
                    row["html_url"].as_str().unwrap_or("")
                );
            }
            Ok(())
        }
    }
}
