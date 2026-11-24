use clap::{Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Subcommand)]
pub enum Issues {
    /// List issues in the shared organizations using workflow filters or agent summaries.
    List {
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long,value_parser=["assigned","created","completed","all","open"])]
        filter: Option<String>,
        #[arg(long)]
        limit: Option<u16>,
        #[arg(long, conflicts_with = "attribute_filter")]
        agent: bool,
        /// Resolve a team ID or key for agent results.
        #[arg(long, requires = "agent")]
        team: Option<String>,
        /// Original Linear facet JSON (stateIds, priorities, assignee, labelIds).
        #[arg(long)]
        attribute_filter: Option<Value>,
    },
    /// Show one issue by UUID or identifier, including its child issue summaries.
    Show {
        id: String,
        #[arg(long)]
        workspace: Option<String>,
    },
    /// Search shared issues. Agent mode returns compact summaries, totals and per-organization errors.
    Search {
        query: String,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u16,
        #[arg(long)]
        agent: bool,
    },
}
impl Issues {
    pub(super) fn rpc(self) -> (&'static str, Option<Value>) {
        let (method, workspace, mut p) = match self {
            Self::List {
                workspace,
                filter,
                limit,
                agent,
                team,
                attribute_filter,
            } => {
                let mut p = json!({});
                if let Some(s) = filter {
                    p["filter"] = s.into();
                }
                if let Some(n) = limit {
                    p["limit"] = n.into();
                }
                if let Some(s) = team {
                    p["teamInput"] = s.into();
                }
                if let Some(v) = attribute_filter {
                    p["attributeFilter"] = v;
                }
                (
                    if agent {
                        "linear.agentIssueList"
                    } else {
                        "linear.listIssues"
                    },
                    workspace,
                    p,
                )
            }
            Self::Show { id, workspace } => ("linear.getIssue", workspace, json!({"id":id})),
            Self::Search {
                query,
                limit,
                agent,
                workspace,
            } => (
                if agent {
                    "linear.agentSearchIssues"
                } else {
                    "linear.searchIssues"
                },
                workspace,
                json!({"query":query,"limit":limit}),
            ),
        };
        if let Some(w) = workspace {
            p["workspaceId"] = w.into();
        }
        (method, Some(p))
    }
}

#[derive(Subcommand)]
pub enum Projects {
    /// List or search projects. Set --workspace all to combine shared organizations.
    List {
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        limit: Option<u16>,
        /// List every project by default and return agent summaries and per-workspace errors.
        #[arg(long)]
        agent: bool,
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
                agent,
            } => {
                let mut p = json!({});
                if let Some(limit) = limit {
                    p["limit"] = limit.into();
                }
                if let Some(q) = query {
                    p["query"] = q.into();
                }
                if let Some(w) = workspace {
                    p["workspaceId"] = w.into();
                }
                (
                    if agent {
                        "linear.agentProjectList"
                    } else {
                        "linear.listProjects"
                    },
                    p,
                )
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
    pub(super) fn rpc(
        self,
        workspace: Option<String>,
        agent: bool,
    ) -> (&'static str, Option<Value>) {
        let (direct, compact, id) = match self {
            Self::List => ("linear.listTeams", "linear.agentTeamList", None),
            Self::States { team_id } => {
                ("linear.teamStates", "linear.agentTeamStates", Some(team_id))
            }
            Self::Labels { team_id } => {
                ("linear.teamLabels", "linear.agentTeamLabels", Some(team_id))
            }
            Self::Members { team_id } => (
                "linear.teamMembers",
                "linear.agentTeamMembers",
                Some(team_id),
            ),
        };
        let mut params = json!({});
        if let Some(id) = id {
            params[if agent { "teamInput" } else { "teamId" }] = id.into();
        }
        if let Some(id) = workspace {
            params["workspaceId"] = id.into();
        }
        (if agent { compact } else { direct }, Some(params))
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
