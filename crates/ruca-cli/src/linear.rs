use crate::body::Body;
use clap::{Args, Subcommand, ValueEnum};
use ruca_workspace::linear::{Filter, IssueFields, Linear, Relation, TeamView, ViewModel};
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
    /// Verify the selected Linear viewer and workspace.
    TestConnection,
    /// Create an issue on a team UUID. A write UUID allows verification after an interrupted response.
    Create {
        #[arg(long)]
        team: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        write_id: Option<String>,
        #[command(flatten)]
        fields: Fields,
    },
    Update {
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[command(flatten)]
        fields: Fields,
    },
    /// Attach an external HTTP(S) link to this issue.
    AttachLink {
        id: String,
        url: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        write_id: Option<String>,
    },
    #[command(subcommand)]
    Relation(Relations),
    #[command(subcommand)]
    View(View),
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
#[derive(Args)]
pub struct Fields {
    #[command(flatten)]
    body: Body,
    #[arg(long,value_parser=clap::value_parser!(u8).range(0..=4))]
    priority: Option<u8>,
    /// Estimate points for the issue.
    #[arg(long, value_parser = clap::value_parser!(i32).range(0..), conflicts_with = "clear_estimate")]
    estimate: Option<i32>,
    #[arg(long)]
    clear_estimate: bool,
    /// Issue due date in YYYY-MM-DD format.
    #[arg(long, conflicts_with = "clear_due_date")]
    due_date: Option<String>,
    #[arg(long)]
    clear_due_date: bool,
    #[arg(long, conflicts_with = "unassign")]
    assignee: Option<String>,
    #[arg(long)]
    unassign: bool,
    #[arg(long, conflicts_with = "clear_project")]
    project: Option<String>,
    #[arg(long)]
    clear_project: bool,
}
impl Fields {
    fn values(self, title: Option<String>) -> io::Result<IssueFields> {
        Ok(IssueFields {
            title,
            description: self.body.read_optional()?,
            priority: self.priority,
            estimate: if self.clear_estimate {
                Some(None)
            } else {
                self.estimate.map(Some)
            },
            due_date: if self.clear_due_date {
                Some(None)
            } else {
                self.due_date.map(Some)
            },
            assignee: if self.unassign {
                Some(None)
            } else {
                self.assignee.map(Some)
            },
            project: if self.clear_project {
                Some(None)
            } else {
                self.project.map(Some)
            },
            ..Default::default()
        })
    }
}
#[derive(Clone, Copy, ValueEnum)]
pub enum RelationKind {
    Blocks,
    BlockedBy,
    RelatedTo,
    DuplicateOf,
}
#[derive(Subcommand)]
pub enum Relations {
    /// Link two issue identifiers or UUIDs. The first operand is the relationship subject.
    Add {
        id: String,
        #[arg(value_enum)]
        kind: RelationKind,
        other: String,
        #[arg(long)]
        write_id: Option<String>,
    },
    /// Remove a relationship UUID after verifying membership in this issue.
    Remove { id: String, relation_id: String },
}
#[derive(Clone, Copy, ValueEnum)]
pub enum Model {
    Issue,
    Project,
}
impl From<Model> for ViewModel {
    fn from(m: Model) -> Self {
        match m {
            Model::Issue => Self::Issue,
            Model::Project => Self::Project,
        }
    }
}
#[derive(Subcommand)]
pub enum View {
    List {
        #[arg(value_enum)]
        model: Model,
        #[command(flatten)]
        page: Page,
    },
    Show {
        id: String,
    },
    Items {
        id: String,
        #[arg(value_enum)]
        model: Model,
        #[command(flatten)]
        page: Page,
    },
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
    Show {
        id: String,
    },
    Issues {
        id: String,
        #[command(flatten)]
        page: Page,
    },
    Create {
        #[arg(long)]
        name: String,
        #[arg(long = "team", required = true)]
        teams: Vec<String>,
        #[arg(long)]
        write_id: Option<String>,
        #[command(flatten)]
        body: Body,
    },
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
    /// Delete this comment UUID after checking it belongs to the selected issue.
    Delete { issue: String, id: String },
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
        Action::TestConnection => ("connection", client.test_connection()?),
        Action::Create {
            team,
            title,
            fields,
            write_id,
        } => (
            "issue",
            client.create_issue(&team, &fields.values(Some(title))?, write_id.as_deref())?,
        ),
        Action::Update { id, title, fields } => {
            ("issue", client.update_issue(&id, &fields.values(title)?)?)
        }
        Action::AttachLink {
            id,
            url,
            title,
            write_id,
        } => (
            "attachment",
            client.attach_link(&id, &title, &url, write_id.as_deref())?,
        ),
        Action::Relation(Relations::Add {
            id,
            kind,
            other,
            write_id,
        }) => (
            "relation",
            client.add_relation(
                &id,
                &other,
                match kind {
                    RelationKind::Blocks => Relation::Blocks,
                    RelationKind::BlockedBy => Relation::BlockedBy,
                    RelationKind::RelatedTo => Relation::RelatedTo,
                    RelationKind::DuplicateOf => Relation::DuplicateOf,
                },
                write_id.as_deref(),
            )?,
        ),
        Action::Relation(Relations::Remove { id, relation_id }) => {
            ("deleted", client.remove_relation(&id, &relation_id)?)
        }
        Action::Comment(Comment::Delete { issue, id }) => {
            ("deleted", client.remove_comment(&issue, &id)?)
        }
        Action::View(View::Show { id }) => ("view", client.view(&id)?),
        Action::View(View::List { model, page }) => (
            "views",
            client.views(Some(model.into()), None, page.limit, page.cursor.as_deref())?,
        ),
        Action::View(View::Items { id, model, page }) => (
            "items",
            client.view_items(&id, model.into(), page.limit, page.cursor.as_deref())?,
        ),
        Action::Project(Project::Show { id }) => ("project", client.project(&id)?),
        Action::Project(Project::Issues { id, page }) => (
            "issues",
            client.project_issues(&id, page.limit, page.cursor.as_deref())?,
        ),
        Action::Project(Project::Create {
            name,
            teams,
            body,
            write_id,
        }) => (
            "project",
            client.create_project(
                &name,
                &teams,
                body.read_optional()?.as_deref(),
                write_id.as_deref(),
            )?,
        ),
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
            client.projects(query.as_deref(), None, page.limit, page.cursor.as_deref())?,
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
