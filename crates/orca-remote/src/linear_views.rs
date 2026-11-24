use clap::{Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Subcommand)]
pub enum Projects {
    /// List or search projects. Set --workspace all to combine shared organizations.
    List {
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
    /// Show milestones, resources and the most recent project update.
    Show {
        id: String,
        #[arg(long)]
        workspace: String,
    },
    /// List issues belonging to one project.
    Issues {
        id: String,
        #[arg(long)]
        workspace: String,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
}
impl Projects {
    pub(super) fn rpc(self) -> (&'static str, Option<Value>) {
        let (method, params) = match self {
            Self::List {
                query,
                workspace,
                limit,
            } => {
                let mut p = json!({"limit":limit});
                if let Some(q) = query {
                    p["query"] = q.into();
                }
                if let Some(w) = workspace {
                    p["workspaceId"] = w.into();
                }
                ("linear.listProjects", p)
            }
            Self::Show { id, workspace } => (
                "linear.getProject",
                json!({"id":id,"workspaceId":workspace}),
            ),
            Self::Issues {
                id,
                workspace,
                limit,
            } => (
                "linear.listProjectIssues",
                json!({"projectId":id,"workspaceId":workspace,"limit":limit}),
            ),
        };
        (method, Some(params))
    }
}

#[derive(Subcommand)]
pub enum Teams {
    List,
    States { team_id: String },
    Labels { team_id: String },
    Members { team_id: String },
}
impl Teams {
    pub(super) fn rpc(self, workspace: Option<String>) -> (&'static str, Option<Value>) {
        let (method, id) = match self {
            Self::List => ("linear.listTeams", None),
            Self::States { team_id } => ("linear.teamStates", Some(team_id)),
            Self::Labels { team_id } => ("linear.teamLabels", Some(team_id)),
            Self::Members { team_id } => ("linear.teamMembers", Some(team_id)),
        };
        let mut params = json!({});
        if let Some(id) = id {
            params["teamId"] = id.into();
        }
        if let Some(id) = workspace {
            params["workspaceId"] = id.into();
        }
        (method, Some(params))
    }
}

#[derive(Clone, Copy, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Model {
    Issue,
    Project,
}
#[derive(Subcommand)]
pub enum Views {
    /// List saved views. Use --workspace all to combine the shared organizations.
    List {
        #[arg(value_enum)]
        model: Model,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
    Show {
        #[arg(value_enum)]
        model: Model,
        id: String,
        #[arg(long)]
        workspace: String,
    },
    Issues {
        id: String,
        #[arg(long)]
        workspace: String,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
    Projects {
        id: String,
        #[arg(long)]
        workspace: String,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
}
impl Views {
    pub(super) fn rpc(self) -> (&'static str, Option<Value>) {
        let (method, params) = match self {
            Self::List {
                model,
                workspace,
                limit,
            } => {
                let mut p = json!({"model":model,"limit":limit});
                if let Some(w) = workspace {
                    p["workspaceId"] = w.into();
                }
                ("linear.listCustomViews", p)
            }
            Self::Show {
                model,
                id,
                workspace,
            } => (
                "linear.getCustomView",
                json!({"model":model,"viewId":id,"workspaceId":workspace}),
            ),
            Self::Issues {
                id,
                workspace,
                limit,
            } => (
                "linear.listCustomViewIssues",
                json!({"viewId":id,"workspaceId":workspace,"limit":limit}),
            ),
            Self::Projects {
                id,
                workspace,
                limit,
            } => (
                "linear.listCustomViewProjects",
                json!({"viewId":id,"workspaceId":workspace,"limit":limit}),
            ),
        };
        (method, Some(params))
    }
}
