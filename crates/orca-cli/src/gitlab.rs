use crate::{body::Body, resolve_workspace};
use clap::{Args, Subcommand, ValueEnum};
use orca_workspace::{
    ProjectKind, Store,
    gitlab::{GitLab, Page, Position, Resource},
};
use std::{io, path::PathBuf};

#[derive(Args)]
pub struct Gitlab {
    #[arg(long, global = true, default_value = "active")]
    worktree: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    #[command(subcommand)]
    Issue(Issue),
    #[command(subcommand, visible_alias = "merge-request")]
    Mr(Mr),
}
#[derive(Args, Clone, Copy)]
struct Paging {
    #[arg(long, default_value_t=1,value_parser=clap::value_parser!(u32).range(1..))]
    page: u32,
    #[arg(long, default_value_t=20,value_parser=clap::value_parser!(u32).range(1..=100))]
    limit: u32,
}
impl From<Paging> for Page {
    fn from(p: Paging) -> Self {
        Self {
            page: p.page,
            limit: p.limit,
        }
    }
}
#[derive(Clone, Copy, ValueEnum)]
enum State {
    Opened,
    Closed,
    Merged,
    All,
}
#[derive(Args)]
struct List {
    #[arg(long, value_enum, default_value = "opened")]
    state: State,
    #[arg(long)]
    search: Option<String>,
    #[command(flatten)]
    page: Paging,
}
impl List {
    fn fetch(self, api: &GitLab, r: Resource) -> io::Result<serde_json::Value> {
        let s = match self.state {
            State::Opened => "opened",
            State::Closed => "closed",
            State::Merged => "merged",
            State::All => "all",
        };
        api.list(r, s, self.search.as_deref(), self.page.into())
    }
}
#[derive(Subcommand)]
enum Issue {
    List(List),
    Show {
        iid: String,
    },
    Create {
        #[arg(long)]
        title: String,
        #[command(flatten)]
        text: Body,
    },
    Comment {
        iid: String,
        #[command(flatten)]
        text: Body,
    },
    Discussions {
        iid: String,
        #[command(flatten)]
        page: Paging,
    },
}
#[derive(Subcommand)]
enum Mr {
    /// Read the current MR pipeline, jobs and downstream trigger states.
    #[command(visible_alias = "checks")]
    Pipeline {
        iid: String,
        /// Require this exact MR source commit (merged-result pipelines can have a separate SHA).
        #[arg(long)]
        sha: Option<String>,
    },
    List(List),
    Show {
        iid: String,
    },
    Comment {
        iid: String,
        #[command(flatten)]
        text: Body,
    },
    Discussions {
        iid: String,
        #[command(flatten)]
        page: Paging,
    },
    /// Start a general review discussion.
    Discuss {
        iid: String,
        #[command(flatten)]
        text: Body,
    },
    /// Start a discussion on a new-side diff line, using diff_refs from mr show.
    Inline {
        iid: String,
        #[arg(long)]
        base_sha: String,
        #[arg(long)]
        start_sha: String,
        #[arg(long)]
        head_sha: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        old_path: Option<String>,
        #[arg(long)]
        line: u32,
        #[command(flatten)]
        text: Body,
    },
    /// Reply using the discussion string ID printed by discussions.
    Reply {
        iid: String,
        discussion: String,
        #[command(flatten)]
        text: Body,
    },
    /// Resolve a thread, or reopen it with --unresolve.
    Resolve {
        iid: String,
        discussion: String,
        #[arg(long)]
        unresolve: bool,
    },
    /// Merge the exact source commit using the project's configured merge strategy.
    Merge {
        iid: String,
        #[arg(long)]
        sha: String,
        #[arg(long)]
        squash: bool,
    },
}
impl Gitlab {
    pub fn run(self, store: &Store, as_json: bool) -> io::Result<()> {
        let (project, ws) = resolve_workspace(store, &self.worktree)?;
        if project.kind != ProjectKind::Git {
            return Err(io::Error::other(
                "GitLab requires a registered Git worktree",
            ));
        }
        let api = GitLab::for_worktree(&ws.path)?;
        let issue = Resource::Issue;
        let mr = Resource::MergeRequest;
        let (name, data) = match self.action {
            Action::Issue(Issue::List(q)) => ("issues", q.fetch(&api, issue)?),
            Action::Issue(Issue::Show { iid }) => ("issue", api.show(issue, &iid)?),
            Action::Issue(Issue::Create { title, text }) => {
                ("issue", api.create_issue(&title, &text.read()?)?)
            }
            Action::Issue(Issue::Comment { iid, text }) => {
                ("comment", api.comment(issue, &iid, &text.read()?)?)
            }
            Action::Issue(Issue::Discussions { iid, page }) => {
                ("discussions", api.discussions(issue, &iid, page.into())?)
            }
            Action::Mr(Mr::Pipeline { iid, sha }) => {
                ("pipeline", api.mr_pipeline(&iid, sha.as_deref())?)
            }
            Action::Mr(Mr::List(q)) => ("mergeRequests", q.fetch(&api, mr)?),
            Action::Mr(Mr::Show { iid }) => ("mergeRequest", api.show(mr, &iid)?),
            Action::Mr(Mr::Comment { iid, text }) => {
                ("comment", api.comment(mr, &iid, &text.read()?)?)
            }
            Action::Mr(Mr::Discussions { iid, page }) => {
                ("discussions", api.discussions(mr, &iid, page.into())?)
            }
            Action::Mr(Mr::Discuss { iid, text }) => {
                ("discussion", api.discuss(&iid, &text.read()?, None)?)
            }
            Action::Mr(Mr::Inline {
                iid,
                base_sha,
                start_sha,
                head_sha,
                path,
                old_path,
                line,
                text,
            }) => (
                "discussion",
                api.discuss(
                    &iid,
                    &text.read()?,
                    Some(Position {
                        base_sha,
                        start_sha,
                        head_sha,
                        new_path: path,
                        old_path,
                        new_line: line,
                    }),
                )?,
            ),
            Action::Mr(Mr::Reply {
                iid,
                discussion,
                text,
            }) => ("note", api.reply(&iid, &discussion, &text.read()?)?),
            Action::Mr(Mr::Resolve {
                iid,
                discussion,
                unresolve,
            }) => ("discussion", api.resolve(&iid, &discussion, !unresolve)?),
            Action::Mr(Mr::Merge { iid, sha, squash }) => {
                ("mergeRequest", api.merge(&iid, &sha, squash)?)
            }
        };
        super::print(as_json, name, &data, [serde_json::to_string_pretty(&data)?])
    }
}
