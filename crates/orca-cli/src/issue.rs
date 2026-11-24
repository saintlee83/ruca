use crate::body::Body;
use clap::{Args, Subcommand, ValueEnum};
use orca_workspace::{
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
impl Issues {
    pub fn run(self, store: &Store, json: bool) -> io::Result<()> {
        let (project, ws) = super::resolve_workspace(store, &self.worktree)?;
        if project.kind != ProjectKind::Git {
            return Err(io::Error::other("Select a registered Git worktree"));
        }
        let send = |action| issues::run(&ws.path, action);
        let (key, data) = match self.command {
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
