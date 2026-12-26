use crate::body::Body;
use clap::{Args, Subcommand, ValueEnum};
use ruca_workspace::{
    ProjectKind, Store,
    github::issues::{self, Action, State},
};
use std::{io, path::PathBuf};

#[derive(Args)]
pub struct Issues {
    #[arg(long, global = true, default_value = "active")]
    worktree: PathBuf,
    #[command(subcommand)]
    command: Command,
}
#[derive(Args)]
struct Page {
    #[arg(long,default_value_t=1,value_parser=clap::value_parser!(u32).range(1..))]
    page: u32,
    #[arg(long,default_value_t=30,value_parser=clap::value_parser!(u16).range(1..=100))]
    limit: u16,
}
#[derive(Clone, Copy, ValueEnum)]
enum Filter {
    Open,
    Closed,
    All,
}
#[derive(Subcommand)]
enum Command {
    /// Typed GitHub issue and PR listings, counts and repository-specific reads.
    WorkItem(Items),
    /// Upload an image for use in an issue or pull request and print its attachment URL.
    UploadAttachment {
        image: PathBuf,
        #[command(flatten)]
        source: RepositorySelection,
    },
    /// List labels from the selected checkout's GitHub repository.
    Labels {
        #[command(flatten)]
        page: Page,
    },
    Assignees {
        #[command(flatten)]
        page: Page,
    },
    /// Read the GitHub API quota for the selected account.
    RateLimit,
    /// Test the selected account with GitHub and show its verified login.
    TestConnection,
    List {
        #[arg(long, value_enum, default_value = "open")]
        state: Filter,
        #[command(flatten)]
        page: Page,
    },
    Show {
        number: u64,
    },
    Create {
        #[arg(long)]
        title: String,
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
    Comments {
        number: u64,
        #[command(flatten)]
        page: Page,
    },
    Comment {
        number: u64,
        #[command(flatten)]
        text: Body,
    },
}
#[derive(Args)]
struct Items {
    #[command(flatten)]
    source: RepositorySelection,
    #[command(subcommand)]
    action: WorkItem,
}
#[derive(Args)]
struct RepositorySelection {
    /// Select the registered checkout's upstream remote.
    #[arg(long, global = true, conflicts_with = "repository")]
    upstream: bool,
    /// Select an exact GitHub.com OWNER/REPO using this checkout's account.
    #[arg(long, global = true)]
    repository: Option<String>,
}
#[derive(Args)]
struct Terms {
    #[arg(long, value_enum, default_value = "open")]
    state: Filter,
    /// Plain keywords in the title. Search qualifiers are supplied by the client.
    #[arg(long)]
    query: Option<String>,
}
#[derive(Clone, Copy, ValueEnum)]
enum WorkKind {
    Issue,
    Pr,
}
#[derive(Subcommand)]
enum WorkItem {
    Source,
    Count {
        #[command(flatten)]
        terms: Terms,
    },
    /// Each item kind has its own page and count. Results are sorted by most recent update.
    List {
        #[command(flatten)]
        terms: Terms,
        #[command(flatten)]
        page: Page,
    },
    Show {
        number: u64,
        #[arg(long, value_enum)]
        kind: Option<WorkKind>,
    },
}
impl Filter {
    fn text(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::All => "all",
        }
    }
}
impl RepositorySelection {
    fn get(&self) -> ruca_workspace::github::work_items::Source<'_> {
        use ruca_workspace::github::work_items::Source;
        if self.upstream {
            Source::Upstream
        } else if let Some(s) = &self.repository {
            Source::Repository(s)
        } else {
            Source::Origin
        }
    }
}
impl Items {
    fn read(&self, path: &std::path::Path) -> io::Result<serde_json::Value> {
        use ruca_workspace::github::work_items::{self, Items};
        let action = match &self.action {
            WorkItem::Source => Items::Source,
            WorkItem::Count { terms } => Items::Count {
                state: terms.state.text(),
                query: terms.query.as_deref(),
            },
            WorkItem::List { terms, page } => Items::List {
                state: terms.state.text(),
                query: terms.query.as_deref(),
                page: page.page,
                limit: page.limit,
            },
            WorkItem::Show { number, kind } => Items::Show {
                number: *number,
                kind: kind.map(|k| match k {
                    WorkKind::Issue => "issue",
                    WorkKind::Pr => "pr",
                }),
            },
        };
        work_items::read(path, self.source.get(), action)
    }
}
impl Issues {
    pub fn run(self, store: &Store, json: bool) -> io::Result<()> {
        let (project, ws) = super::resolve_workspace(store, &self.worktree)?;
        if project.kind != ProjectKind::Git {
            return Err(io::Error::other("Select a registered Git worktree"));
        }
        let send = |action| issues::run(&ws.path, action);
        use ruca_workspace::github::lookup::{self, Lookup};
        let catalog = |action| lookup::run(&ws.path, action);
        let (key, data) = match self.command {
            Command::WorkItem(items) => ("workItems", items.read(&ws.path)?),
            Command::UploadAttachment { image, source } => (
                "attachment",
                ruca_workspace::github::attachments::upload(&ws.path, source.get(), None, &image)?,
            ),
            Command::Labels { page } => (
                "labels",
                catalog(Lookup::Labels {
                    page: page.page,
                    limit: page.limit,
                })?,
            ),
            Command::Assignees { page } => (
                "assignees",
                catalog(Lookup::Assignees {
                    page: page.page,
                    limit: page.limit,
                })?,
            ),
            Command::TestConnection => ("connection", catalog(Lookup::Auth)?),
            Command::RateLimit => ("rateLimit", catalog(Lookup::Rate)?),
            Command::List { state, page } => (
                "issues",
                send(Action::List {
                    state: match state {
                        Filter::Open => State::Open,
                        Filter::Closed => State::Closed,
                        Filter::All => State::All,
                    },
                    page: page.page,
                    limit: page.limit,
                })?,
            ),
            Command::Show { number } => ("issue", send(Action::Show(number))?),
            Command::Create { title, text } => (
                "issue",
                issues::run(
                    &ws.path,
                    Action::Create {
                        title: &title,
                        body: &text.read()?,
                    },
                )?,
            ),
            Command::Edit {
                number,
                title,
                text,
            } => (
                "issue",
                issues::run(
                    &ws.path,
                    Action::Edit {
                        number,
                        title: title.as_deref(),
                        body: text.read_optional()?.as_deref(),
                        open: None,
                    },
                )?,
            ),
            Command::Reopen { number } | Command::Close { number } => (
                "issue",
                send(Action::Edit {
                    number,
                    title: None,
                    body: None,
                    open: Some(matches!(self.command, Command::Reopen { .. })),
                })?,
            ),
            Command::Comments { number, page } => (
                "comments",
                send(Action::Comments {
                    number,
                    page: page.page,
                    limit: page.limit,
                })?,
            ),
            Command::Comment { number, text } => (
                "comment",
                issues::run(
                    &ws.path,
                    Action::Comment {
                        number,
                        body: &text.read()?,
                    },
                )?,
            ),
        };
        super::print(json, key, &data, [serde_json::to_string_pretty(&data)?])
    }
}
