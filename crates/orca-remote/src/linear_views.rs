use clap::{Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Subcommand)]
pub enum Issues {
    /// Show the selected issue in an approved worktree, using an explicit host directory or terminal.
    Current(CurrentIssue),
    /// Query issues by team, project, cycle, release, date, or assignee, and resume a returned cursor.
    Query(Box<TrackerQuery>),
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
        #[arg(long, value_parser=|s: &str| serde_json::from_str::<Value>(s))]
        attribute_filter: Option<Value>,
    },
    /// Set an approved issue's workflow state by ID, name, or lifecycle type.
    SetState {
        #[arg(required_unless_present = "current", conflicts_with = "current")]
        issue_id: Option<uuid::Uuid>,
        /// Change the selected issue in a separately shared host worktree.
        #[arg(long)]
        current: bool,
        #[command(flatten)]
        context: CurrentIssue,
        #[arg(long)]
        workspace: String,
        #[arg(long)]
        to: String,
    },
    /// Update one task field of an approved issue or the current selection in a shared worktree.
    UpdateTask {
        #[arg(required_unless_present = "current", conflicts_with = "current")]
        issue_id: Option<uuid::Uuid>,
        #[arg(long)]
        current: bool,
        #[command(flatten)]
        context: CurrentIssue,
        #[arg(long)]
        workspace: String,
        #[command(subcommand)]
        operation: crate::linear_task::Operation,
    },
    /// Replace the body of the individually approved comment.
    EditComment {
        comment_id: uuid::Uuid,
        #[arg(long)]
        workspace: String,
        #[arg(long)]
        body: String,
    },
    /// Remove the individually approved comment.
    DeleteComment {
        comment_id: uuid::Uuid,
        #[arg(long)]
        workspace: String,
    },
    /// Post to the approved issue UUID. Reuse the write ID when retrying the same comment.
    AddComment {
        #[arg(required_unless_present = "current", conflicts_with = "current")]
        issue_id: Option<String>,
        /// Post to the selected issue in a separately approved host worktree.
        #[arg(long, conflicts_with = "legacy")]
        current: bool,
        #[command(flatten)]
        context: CurrentIssue,
        #[arg(long)]
        workspace: String,
        #[arg(long)]
        body: String,
        #[arg(long)]
        write_id: Option<uuid::Uuid>,
        #[arg(long)]
        reply_to: Option<uuid::Uuid>,
        /// Use the simple issue comment RPC.
        #[arg(long, conflicts_with_all=["write_id","reply_to","cwd","worktree_id","terminal_handle","remote"])]
        legacy: bool,
    },
    /// Read the latest 50 comments on an issue, oldest first.
    Comments {
        issue_id: String,
        #[arg(long)]
        workspace: Option<String>,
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
#[derive(clap::Args, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentIssue {
    /// Absolute directory on the runtime host.
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_handle: Option<String>,
    /// The caller's directory belongs to another machine. Require a verified host terminal.
    #[arg(long)]
    pub remote: bool,
}

impl CurrentIssue {
    fn apply(self, p: &mut Value, issue_id: Option<uuid::Uuid>, current: bool) {
        if let Some(id) = issue_id {
            p["input"] = json!(id);
        }
        if current {
            p["current"] = true.into();
        }
        if current
            || self.remote
            || self.cwd.is_some()
            || self.worktree_id.is_some()
            || self.terminal_handle.is_some()
        {
            p["context"] = json!(self);
        }
    }
}

#[derive(clap::Args, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerQuery {
    #[arg(long)]
    team: Option<String>,
    #[arg(long)]
    cycle: Option<String>,
    #[arg(long)]
    label: Option<String>,
    #[arg(long)]
    query: Option<String>,
    #[arg(long)]
    state: Option<String>,
    #[arg(long)]
    cursor: Option<String>,
    #[arg(long)]
    project: Option<String>,
    #[arg(long)]
    release: Option<String>,
    #[arg(long)]
    assignee: Option<String>,
    #[arg(long)]
    delegate: Option<String>,
    #[arg(long)]
    parent_id: Option<String>,
    #[arg(long)]
    created_at: Option<String>,
    #[arg(long)]
    updated_at: Option<String>,
    #[arg(long, value_name = "ORG", visible_alias = "workspace")]
    workspace_id: Option<String>,
    #[arg(long,value_parser=clap::value_parser!(u16).range(1..=250))]
    limit: Option<u16>,
    #[arg(long,value_parser=clap::value_parser!(u8).range(0..=4))]
    priority: Option<u8>,
    #[arg(long,value_parser=["createdAt","updatedAt"])]
    order_by: Option<String>,
    #[arg(long)]
    include_archived: bool,
}

impl Issues {
    pub(super) fn rpc(self) -> (&'static str, Option<Value>) {
        let (method, workspace, mut p) = match self {
            Self::Current(context) => return ("linear.resolveCurrentIssue", Some(json!(context))),
            Self::Query(q) => {
                let mut p = json!(q);
                p.as_object_mut().unwrap().retain(|_, v| !v.is_null());
                return ("linear.mcpListIssues", Some(p));
            }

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
            Self::SetState {
                issue_id,
                current,
                context,
                workspace,
                to,
            } => {
                let mut p = json!({"to":to});
                context.apply(&mut p, issue_id, current);
                ("linear.issueSetState", Some(workspace), p)
            }
            Self::UpdateTask {
                issue_id,
                current,
                context,
                workspace,
                operation,
            } => {
                let mut p = operation.params();
                context.apply(&mut p, issue_id, current);
                ("linear.issueUpdateTask", Some(workspace), p)
            }
            Self::EditComment {
                comment_id,
                workspace,
                body,
            } => (
                "linear.commentEdit",
                Some(workspace),
                json!({"commentId":comment_id,"body":body}),
            ),
            Self::DeleteComment {
                comment_id,
                workspace,
            } => (
                "linear.commentDelete",
                Some(workspace),
                json!({"commentId":comment_id}),
            ),
            Self::AddComment {
                issue_id,
                current,
                context,
                workspace,
                body,
                write_id,
                reply_to,
                legacy,
            } => {
                if legacy {
                    (
                        "linear.addIssueComment",
                        Some(workspace),
                        json!({"issueId":issue_id,"body":body}),
                    )
                } else {
                    let id = write_id.unwrap_or_else(|| {
                        let id = uuid::Uuid::new_v4();
                        eprintln!("Linear comment write ID for retry: {id}");
                        id
                    });
                    let mut p = json!({"body":body,"writeId":id});
                    if let Some(id) = issue_id {
                        p["input"] = id.into();
                    }
                    if current {
                        p["current"] = true.into();
                    }
                    if current
                        || context.cwd.is_some()
                        || context.worktree_id.is_some()
                        || context.terminal_handle.is_some()
                        || context.remote
                    {
                        p["context"] = json!(context);
                    }
                    if let Some(id) = reply_to {
                        p["replyTo"] = id.to_string().into();
                    }
                    ("linear.issueAddComment", Some(workspace), p)
                }
            }
            Self::Comments {
                issue_id,
                workspace,
            } => (
                "linear.issueComments",
                workspace,
                json!({"issueId":issue_id}),
            ),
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        issue: Issues,
    }
    #[test]
    fn facet_cli_sends_an_object_and_rejects_invalid_json() {
        let parse = |s: &str| Cli::try_parse_from(["issues", "list", "--attribute-filter", s]);
        let (_, p) = parse(r#"{"stateIds":[],"priorities":[3],"labelIds":[],"assignee":null}"#)
            .unwrap()
            .issue
            .rpc();
        assert_eq!(p.unwrap()["attributeFilter"]["priorities"], json!([3]));
        assert!(parse("invalid").is_err());
        let q = Cli::try_parse_from([
            "issues",
            "query",
            "--workspace",
            "example",
            "--include-archived",
            "--label",
            "qa",
            "--priority",
            "1",
        ])
        .unwrap();
        assert_eq!(
            q.issue.rpc(),
            (
                "linear.mcpListIssues",
                Some(
                    json!({"workspaceId":"example","includeArchived":true,"label":"qa","priority":1})
                )
            )
        );
    }
}

#[cfg(test)]
mod current_issue_arguments {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct LinearIssues {
        #[command(subcommand)]
        command: Issues,
    }

    #[test]
    fn set_state_sources_are_exclusive_and_preserve_the_explicit_request() {
        let id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let parse = |args: &[&str]| {
            LinearIssues::try_parse_from(
                [
                    "linear-issues",
                    "set-state",
                    "--workspace",
                    "org",
                    "--to",
                    "Done",
                ]
                .into_iter()
                .chain(args.iter().copied()),
            )
        };
        assert_eq!(
            parse(&[id]).unwrap().command.rpc().1.unwrap(),
            json!({"input":id,"to":"Done","workspaceId":"org"})
        );
        assert_eq!(
            parse(&["--current", "--cwd", "/approved"])
                .unwrap()
                .command
                .rpc()
                .1
                .unwrap(),
            json!({"current":true,"context":{"cwd":"/approved","remote":false},"to":"Done","workspaceId":"org"})
        );
        assert!(parse(&[]).is_err());
        assert!(parse(&[id, "--current"]).is_err());
    }

    #[test]
    fn current_comment_keeps_the_retry_id_and_rejects_ambiguous_targets() {
        let id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let parse = |extra: &[&str]| {
            LinearIssues::try_parse_from(
                [
                    "linear-issues",
                    "add-comment",
                    "--body",
                    "hello",
                    "--workspace",
                    "org",
                    "--write-id",
                    id,
                ]
                .into_iter()
                .chain(extra.iter().copied()),
            )
        };
        let p = parse(&["--current", "--cwd", "/work"])
            .unwrap()
            .command
            .rpc();
        assert_eq!(
            p,
            (
                "linear.issueAddComment",
                Some(
                    json!({"current":true,"context":{"cwd":"/work","remote":false},"body":"hello","workspaceId":"org","writeId":id})
                )
            )
        );
        assert!(parse(&[id, "--current"]).is_err());
        assert!(parse(&[]).is_err());
    }

    #[test]
    fn current_issue_accepts_a_worktree_id_starting_with_a_dash() {
        let parsed = LinearIssues::try_parse_from([
            "linear-issues",
            "current",
            "--worktree-id",
            "-example::/checkout",
        ])
        .unwrap();
        assert_eq!(
            parsed.command.rpc(),
            (
                "linear.resolveCurrentIssue",
                Some(json!({"worktreeId":"-example::/checkout","remote":false}))
            )
        );
    }
}
