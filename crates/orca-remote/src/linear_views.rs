use clap::{Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::{Value, json};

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
