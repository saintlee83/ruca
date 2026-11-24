use crate::body::Body;
use clap::{Args, Subcommand, ValueEnum};
use orca_workspace::linear::{Filter, Linear, TeamView};
use std::io;

#[derive(Args)]
pub struct Page {
    #[arg(long,default_value_t=20,value_parser=clap::value_parser!(u32).range(1..=100))]
    limit: u32,
    /// endCursor returned by the preceding page.
    #[arg(long)]
    cursor: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Which {
    Assigned,
    Created,
    All,
    Open,
    Completed,
}
#[derive(Subcommand)]
pub enum Action {
    Issue {
        id: String,
        #[arg(long)]
        comments: bool,
    },
    Search {
        query: String,
        #[command(flatten)]
        page: Page,
    },
    List {
        #[arg(long, value_enum, default_value = "assigned")]
        filter: Which,
        #[arg(long)]
        team: Option<String>,
        #[command(flatten)]
        page: Page,
    },
    #[command(subcommand)]
    Team(Team),
    #[command(subcommand)]
    Project(Project),
    #[command(subcommand)]
    Status(Status),
    #[command(subcommand)]
    Comment(Comment),
}
#[derive(Subcommand)]
pub enum Team {
    Members {
        #[arg(long)]
        team: String,
        #[command(flatten)]
        page: Page,
    },
    States {
        #[arg(long)]
        team: String,
        #[command(flatten)]
        page: Page,
    },
    Labels {
        #[arg(long)]
        team: String,
        #[command(flatten)]
        page: Page,
    },

    List {
        #[command(flatten)]
        page: Page,
    },
}
#[derive(Subcommand)]
pub enum Project {
    List {
        #[arg(long)]
        query: Option<String>,
        #[command(flatten)]
        page: Page,
    },
}
#[derive(Subcommand)]
pub enum Status {
    Set {
        id: String,
        #[arg(long)]
        to: String,
    },
}
#[derive(Subcommand)]
pub enum Comment {
    Add {
        id: String,
        #[command(flatten)]
        text: Body,
        #[arg(long)]
        reply_to: Option<String>,
        #[arg(long)]
        write_id: Option<String>,
    },
    Edit {
        id: String,
        #[command(flatten)]
        text: Body,
    },
}

pub fn run(action: Action, path: &std::path::Path, json: bool) -> io::Result<()> {
    let client = Linear::for_path(path)?;
    let (name, data) = match action {
        Action::Issue { id, comments } => ("issue", client.issue(&id, comments)?),
        Action::Search { query, page } => (
            "issues",
            client.search(&query, page.limit, page.cursor.as_deref())?,
        ),
        Action::List { filter, team, page } => {
            let f = match filter {
                Which::Assigned => Filter::Assigned,
                Which::Created => Filter::Created,
                Which::All => Filter::All,
                Which::Open => Filter::Open,
                Which::Completed => Filter::Completed,
            };
            (
                "issues",
                client.list(f, team.as_deref(), page.limit, page.cursor.as_deref())?,
            )
        }
        Action::Project(Project::List { query, page }) => (
            "projects",
            client.projects(query.as_deref(), page.limit, page.cursor.as_deref())?,
        ),
        Action::Status(Status::Set { id, to }) => ("issue", client.set_status(&id, &to)?),
        Action::Team(Team::Members { team, page }) => (
            "members",
            client.team_view(&team, TeamView::Members, page.limit, page.cursor.as_deref())?,
        ),
        Action::Team(Team::Labels { team, page }) => (
            "labels",
            client.team_view(&team, TeamView::Labels, page.limit, page.cursor.as_deref())?,
        ),
        Action::Team(Team::States { team, page }) => (
            "states",
            client.team_view(&team, TeamView::States, page.limit, page.cursor.as_deref())?,
        ),
        Action::Team(Team::List { page }) => {
            ("teams", client.teams(page.limit, page.cursor.as_deref())?)
        }
        Action::Comment(Comment::Add {
            id,
            text,
            reply_to,
            write_id,
        }) => (
            "comment",
            client.add_comment(&id, &text.read()?, reply_to.as_deref(), write_id.as_deref())?,
        ),
        Action::Comment(Comment::Edit { id, text }) => {
            ("comment", client.edit_comment(&id, &text.read()?)?)
        }
    };
    super::print(json, name, &data, [serde_json::to_string_pretty(&data)?])
}
