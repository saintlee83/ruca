mod agent;
mod changes;
mod issues;

use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Result, ensure};
use ruca_workspace::{
    Store,
    accounts::Service,
    linear::shared_views::{Account, Read, TeamRead},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

#[derive(clap::Args)]
pub(super) struct Options {
    #[command(flatten)]
    changes: changes::Options,
    /// Share saved views and their issue/project contents from this named Linear account. May be repeated.
    #[arg(long, value_name = "ACCOUNT")]
    share_linear_views: Vec<String>,
    /// Share a named organization's teams, workflow states, labels and member directory (including email).
    #[arg(long, value_name = "ACCOUNT")]
    share_linear_teams: Vec<String>,
    /// Share a named organization's projects, project details and project issues.
    #[arg(long, value_name = "ACCOUNT")]
    share_linear_projects: Vec<String>,
    /// Share this named organization's issue search, issue details and child summaries.
    #[arg(long, value_name = "ACCOUNT")]
    share_linear_issues: Vec<String>,
    /// Read issue comment text, author display names and expiring embedded file URLs for this account.
    #[arg(long, value_name = "ACCOUNT")]
    share_linear_comments: Vec<String>,
    /// Allow a desktop to post comments to only this immutable issue of the named Linear account.
    #[arg(long,num_args=2,value_names=["ACCOUNT","ISSUE_UUID"],action=clap::ArgAction::Append)]
    allow_linear_comment: Vec<String>,
    /// Allow changes to the workflow state of this one issue in the named account.
    #[arg(long, num_args=2, value_names=["ACCOUNT","ISSUE_UUID"], action=clap::ArgAction::Append)]
    allow_linear_state: Vec<String>,
    /// Allow a desktop to change task fields of this issue in the named Linear account.
    #[arg(long, num_args=2, value_names=["ACCOUNT","ISSUE_UUID"], action=clap::ArgAction::Append)]
    allow_linear_task: Vec<String>,
    /// Permit editing exactly this comment from the named account and issue.
    #[arg(long, num_args=3, value_names=["ACCOUNT","ISSUE_UUID","COMMENT_UUID"], action=clap::ArgAction::Append)]
    edit_linear_comment: Vec<String>,
    /// Permit deleting exactly this comment from the named account and issue.
    #[arg(long, num_args=3, value_names=["ACCOUNT","ISSUE_UUID","COMMENT_UUID"], action=clap::ArgAction::Append)]
    delete_linear_comment: Vec<String>,
    /// Share cached account display names and organization IDs and allow a live Linear connection check.
    #[arg(long, value_name = "ACCOUNT")]
    share_linear_status: Vec<String>,
    /// Permit changing the profile's active Linear organization to this named account. Includes its status.
    #[arg(long, value_name = "ACCOUNT")]
    select_linear_workspace: Vec<String>,
}

pub(super) struct Grants {
    changes: changes::Permissions,
    accounts: Vec<Account>,
    view_names: BTreeSet<String>,
    team_names: BTreeSet<String>,
    project_names: BTreeSet<String>,
    issue_names: BTreeSet<String>,
    comment_names: BTreeSet<String>,
    comment_writes: BTreeSet<(String, String)>,
    state_writes: BTreeSet<(String, String)>,
    task_writes: BTreeSet<(String, String)>,
    comment_edits: BTreeMap<(String, String), String>,
    comment_deletions: BTreeMap<(String, String), String>,
    status_names: BTreeSet<String>,
    select_names: BTreeSet<String>,
    slots: tokio::sync::Semaphore,
}
impl Grants {
    pub(super) fn can_edit_comments(&self) -> bool {
        !self.comment_edits.is_empty()
    }
    pub(super) fn can_post_comments(&self) -> bool {
        !self.comment_writes.is_empty()
    }
    pub async fn open(store: &Store, args: &Options) -> Result<Self> {
        let view_names: BTreeSet<_> = args.share_linear_views.iter().cloned().collect();
        let select_names: BTreeSet<_> = args.select_linear_workspace.iter().cloned().collect();
        let status_names: BTreeSet<_> = args
            .share_linear_status
            .iter()
            .chain(&select_names)
            .cloned()
            .collect();
        let team_names: BTreeSet<_> = args.share_linear_teams.iter().cloned().collect();
        let project_names: BTreeSet<_> = args.share_linear_projects.iter().cloned().collect();
        let issue_names: BTreeSet<_> = args.share_linear_issues.iter().cloned().collect();
        let comment_names: BTreeSet<_> = args.share_linear_comments.iter().cloned().collect();
        let issue_grants = |values: &[String]| -> Result<BTreeSet<(String, String)>> {
            ensure!(
                values.len() <= 256,
                "Approve at most 128 issues per permission"
            );
            let mut rows = BTreeSet::new();
            for pair in values.chunks_exact(2) {
                let issue = uuid::Uuid::parse_str(&pair[1])?.to_string();
                ensure!(
                    rows.insert((pair[0].clone(), issue)),
                    "Duplicate Linear issue approval"
                );
            }
            Ok(rows)
        };
        let comment_writes = issue_grants(&args.allow_linear_comment)?;
        let task_writes = issue_grants(&args.allow_linear_task)?;
        let state_writes = issue_grants(&args.allow_linear_state)?;
        let parse_changes = |values: &[String]| -> Result<BTreeMap<(String, String), String>> {
            ensure!(
                values.len() <= 384,
                "Approve at most 128 individual comments per permission"
            );
            let mut rows = BTreeMap::new();
            for parts in values.chunks_exact(3) {
                let issue = uuid::Uuid::parse_str(&parts[1])?.to_string();
                let comment = uuid::Uuid::parse_str(&parts[2])?.to_string();
                ensure!(
                    rows.insert((parts[0].clone(), comment), issue).is_none(),
                    "Duplicate Linear comment approval"
                );
            }
            Ok(rows)
        };
        let comment_edits = parse_changes(&args.edit_linear_comment)?;
        let comment_deletions = parse_changes(&args.delete_linear_comment)?;
        let changes = changes::Permissions::parse(&args.changes)?;
        let granted: BTreeSet<_> = view_names
            .iter()
            .chain(changes.names())
            .chain(&status_names)
            .chain(&team_names)
            .chain(&project_names)
            .chain(&issue_names)
            .chain(&comment_names)
            .chain(
                comment_writes
                    .iter()
                    .chain(&state_writes)
                    .chain(&task_writes)
                    .map(|(name, _)| name),
            )
            .chain(
                comment_edits
                    .keys()
                    .chain(comment_deletions.keys())
                    .map(|(name, _)| name),
            )
            .collect();
        ensure!(granted.len() <= 8, "Choose up to eight Linear accounts");
        let mut accounts: Vec<Account> = vec![];
        for name in granted {
            let store = store.clone();
            let name = name.clone();
            let account =
                tokio::task::spawn_blocking(move || Account::capture(&store, &name)).await??;
            ensure!(
                !accounts.iter().any(|a| a.workspace == account.workspace),
                "Choose one Linear account per organization"
            );
            accounts.push(account);
        }
        Ok(Self {
            changes,
            accounts,
            view_names,
            team_names,
            project_names,
            issue_names,
            comment_names,
            comment_writes,
            state_writes,
            task_writes,
            comment_edits,
            comment_deletions,
            status_names,
            select_names,
            slots: tokio::sync::Semaphore::new(2),
        })
    }

    pub fn select(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if self.select_names.is_empty() {
            return Err(DENIED);
        }
        let p = params.as_object().filter(|p| p.len() == 1).ok_or(INVALID)?;
        let requested = p
            .get("workspaceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(INVALID)?;
        let approved: Vec<_> = self
            .accounts
            .iter()
            .filter(|a| self.select_names.contains(&a.name))
            .collect();
        let name = if requested == "all" {
            None
        } else {
            Some(
                approved
                    .iter()
                    .find(|a| a.workspace == requested)
                    .ok_or(DENIED)?
                    .name
                    .as_str(),
            )
        };
        Account::select(store, name, approved.iter().copied()).map_err(|_| DENIED)?;
        self.status(store, &Value::Null, false)
    }

    pub fn status(&self, store: &Store, params: &Value, refresh: bool) -> Result<Value, Fault> {
        if self.status_names.is_empty() {
            return Err(DENIED);
        }
        let requested = match params {
            Value::Null => None,
            Value::Object(p) if p.is_empty() => None,
            Value::Object(p) if refresh && p.len() == 1 => Some(
                p.get("workspaceId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 128)
                    .ok_or(INVALID)?,
            ),
            _ => return Err(INVALID),
        };
        let active: Vec<_> = self
            .accounts
            .iter()
            .filter(|a| self.status_names.contains(&a.name) && a.check(store).is_ok())
            .collect();
        let accounts = store.accounts().map_err(|_| DENIED)?;
        let selection = accounts.get(&Service::Linear);
        let selected = selection.and_then(|a| a.selected.as_ref());
        let default = active
            .iter()
            .find(|a| Some(&a.name) == selected)
            .or_else(|| active.first())
            .copied();
        if refresh {
            let account = match requested {
                None | Some("all") => default,
                Some(id) => Some(*active.iter().find(|a| a.workspace == id).ok_or(DENIED)?),
            };
            let Some(account) = account else {
                return Ok(json!({"ok":false,"error":"No shared Linear account is available"}));
            };
            let _slot = self
                .slots
                .try_acquire()
                .map_err(|_| ("busy", "Linear checks are currently busy"))?;
            return match account.connection_status(store, true) {
                Ok(row) => Ok(json!({"ok":true,"viewer":row,"workspace":row})),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(DENIED),
                Err(_) => {
                    Ok(json!({"ok":false,"error":"Linear could not verify the selected account"}))
                }
            };
        }
        let rows: Vec<_> = active
            .iter()
            .map(|a| a.connection_status(store, false).map_err(|_| DENIED))
            .collect::<Result<_, _>>()?;
        let id = default.map(|a| &a.workspace);
        let selected_id = if !rows.is_empty() && selection.is_some_and(|a| a.all_workspaces) {
            Some("all")
        } else {
            id.map(String::as_str)
        };
        let viewer = rows
            .iter()
            .find(|v| v["id"].as_str() == id.map(String::as_str));
        for a in active {
            a.check(store).map_err(|_| DENIED)?;
        }
        Ok(
            json!({"connected":!rows.is_empty(),"viewer":viewer,"workspaces":rows,"activeWorkspaceId":id,"selectedWorkspaceId":selected_id,"credentialProtection":null}),
        )
    }

    pub fn query(&self, store: &Store, method: &str, params: &Value) -> Result<Value, Fault> {
        if self.view_names.is_empty() {
            return Err(DENIED);
        }
        let p = params.as_object().ok_or(INVALID)?;
        let list = method == "linear.listCustomViews";
        let show = method == "linear.getCustomView";
        for k in p.keys() {
            if !match k.as_str() {
                "workspaceId" => p[k]
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && s.len() <= 128),
                "force" => p[k].is_boolean(),
                "model" => list || show,
                "viewId" => !list,
                "limit" => !show && p[k].is_number(),
                _ => false,
            } {
                return Err(INVALID);
            }
        }
        let model = if list || show {
            p.get("model")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "issue" | "project"))
                .ok_or(INVALID)?
        } else {
            ""
        };
        let limit = params["limit"]
            .as_f64()
            .unwrap_or(20.)
            .clamp(1., 216.)
            .floor() as usize;
        let id = if list {
            ""
        } else {
            params["viewId"]
                .as_str()
                .map(str::trim)
                .filter(|id| uuid::Uuid::parse_str(id).is_ok())
                .ok_or(INVALID)?
        };
        let op = match method {
            "linear.listCustomViews" => Read::List { model, limit },
            "linear.getCustomView" => Read::View { id, model },
            "linear.listCustomViewIssues" => Read::Issues { id, limit },
            "linear.listCustomViewProjects" => Read::Projects { id, limit },
            _ => return Err(INVALID),
        };
        let workspace = params["workspaceId"].as_str().map(str::trim);
        if !list && (workspace.is_none() || workspace == Some("all")) {
            return Err(INVALID);
        }
        self.read(store, &self.view_names, workspace, op)
    }

    pub fn projects(&self, store: &Store, method: &str, params: &Value) -> Result<Value, Fault> {
        if self.project_names.is_empty() {
            return Err(DENIED);
        }
        let agent = method == "linear.agentProjectList";
        let list = agent || method == "linear.listProjects";
        let detail = method == "linear.getProject";
        match params {
            Value::Null if list => (),
            Value::Object(p)
                if p.iter().all(|(k, v)| match k.as_str() {
                    "workspaceId" => v
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty() && s.len() <= 128),
                    "force" => v.is_boolean(),
                    "query" => list && v.as_str().is_some_and(|s| s.len() <= 2048),
                    "limit" => !detail && v.is_number(),
                    "id" => detail && v.is_string(),
                    "projectId" => !list && !detail && v.is_string(),
                    _ => false,
                }) => {}
            _ => return Err(INVALID),
        }
        let workspace = params["workspaceId"].as_str().map(str::trim);
        let limit = params["limit"].as_f64().unwrap_or(20.).clamp(1., 216.) as usize;
        let op = if list {
            let query = params["query"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            Read::ProjectCatalog {
                query,
                limit: if agent && params.get("limit").is_none() {
                    usize::MAX
                } else {
                    limit.min(50)
                },
                summary: agent,
            }
        } else {
            if workspace.is_none() || workspace == Some("all") {
                return Err(INVALID);
            }
            let id = params[if detail { "id" } else { "projectId" }]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 255 && !s.chars().any(char::is_control))
                .ok_or(INVALID)?;
            if detail {
                Read::ProjectDetail { id }
            } else {
                Read::ProjectIssues { id, limit }
            }
        };
        let mut result = self.read(store, &self.project_names, workspace, op)?;
        if !agent {
            return Ok(result);
        }
        let limit = params.get("limit").map(|_| limit.min(50));
        let provider_more = result["hasMore"] == true;
        let mut projects = result["items"].take();
        let rows = projects.as_array_mut().ok_or(INVALID)?;
        let more = provider_more || limit.is_some_and(|cap| rows.len() > cap);
        if let Some(cap) = limit {
            rows.truncate(cap);
        }
        let errors: Vec<_> = result["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| {
                json!({
            "workspace":{"id":e["workspaceId"],"name":e["workspaceName"]},
            "code":"linear_write_failed","message":e["message"]})
            })
            .collect();
        let mut meta = json!({"limit":limit,"returned":rows.len(),"hasMore":more,"partial":!errors.is_empty(),"workspaceErrors":errors});
        for key in ["query", "workspaceId"] {
            if let Some(v) = params.get(key) {
                meta[key] = v.clone();
            }
        }
        bounded(json!({"projects":projects,"truncated":more,"meta":meta}))
    }

    fn read(
        &self,
        store: &Store,
        names: &BTreeSet<String>,
        workspace: Option<&str>,
        op: Read<'_>,
    ) -> Result<Value, Fault> {
        let _slot = self
            .slots
            .try_acquire()
            .map_err(|_| ("busy", "Linear requests are currently busy"))?;
        let read = |a: &Account| {
            a.read(store, op).map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied => DENIED,
                io::ErrorKind::FileTooLarge => TOO_LARGE,
                _ => (
                    "linear_unavailable",
                    "Could not read the selected Linear resource",
                ),
            })
        };
        if workspace != Some("all") {
            let a = self.account(store, names, workspace)?;
            return bounded(read(a)?);
        }
        let mut items = vec![];
        let mut errors = vec![];
        let mut more = false;
        let mut size = 0;
        let mut queried = vec![];
        for a in &self.accounts {
            if !names.contains(&a.name) || a.check(store).is_err() {
                continue;
            }
            match read(a) {
                Ok(mut result) => {
                    size += result.to_string().len();
                    if size > 3 * 1024 * 1024 {
                        return Err(TOO_LARGE);
                    }
                    more |= result["hasMore"] == true;
                    items.append(result["items"].as_array_mut().ok_or(INVALID)?);
                }
                Err(e) if e == DENIED => continue,
                Err(_) => {
                    errors.push(json!({
                        "workspaceId": a.workspace, "workspaceName": a.label,
                        "type": "unknown", "message": "Could not read the selected Linear workspace"
                    }));
                }
            }
            queried.push(a);
        }
        // An account can be revoked while another account's request is in flight.
        for a in queried {
            a.check(store).map_err(|_| DENIED)?;
        }
        let mut result = json!({"items":items,"hasMore":more});
        if !errors.is_empty() {
            result["errors"] = json!(errors);
        }
        bounded(result)
    }

    fn account(
        &self,
        store: &Store,
        names: &BTreeSet<String>,
        workspace: Option<&str>,
    ) -> Result<&Account, Fault> {
        let selected = if workspace.is_none() && names.len() > 1 {
            store
                .accounts()
                .map_err(|_| DENIED)?
                .get(&Service::Linear)
                .and_then(|a| a.selected.clone())
        } else {
            None
        };
        self.accounts
            .iter()
            .filter(|a| names.contains(&a.name))
            .find(|a| match workspace {
                Some(id) => a.workspace == id,
                None => names.len() == 1 || selected.as_deref() == Some(a.name.as_str()),
            })
            .ok_or(DENIED)
    }

    pub fn teams(&self, store: &Store, method: &str, params: &Value) -> Result<Value, Fault> {
        if self.team_names.is_empty() {
            return Err(DENIED);
        }
        let list = method == "linear.listTeams";
        let workspace = match params.get("workspaceId") {
            None => None,
            Some(v) => Some(
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 128)
                    .ok_or(INVALID)?,
            ),
        };
        match params {
            Value::Null if list => (),
            Value::Object(p)
                if p.keys()
                    .all(|k| k == "workspaceId" || (!list && k == "teamId")) => {}
            _ => return Err(INVALID),
        }
        let op = if list {
            TeamRead::List
        } else {
            let id = params["teamId"]
                .as_str()
                .map(str::trim)
                .filter(|s| uuid::Uuid::parse_str(s).is_ok())
                .ok_or(INVALID)?;
            match method {
                "linear.teamStates" => TeamRead::States(id),
                "linear.teamLabels" => TeamRead::Labels(id),
                "linear.teamMembers" => TeamRead::Members(id),
                _ => return Err(INVALID),
            }
        };
        let _slot = self
            .slots
            .try_acquire()
            .map_err(|_| ("busy", "Linear requests are currently busy"))?;
        let multiple = list && workspace == Some("all");
        let approved = self.visible_accounts(store, &self.team_names, workspace, multiple)?;
        let (rows, _) = Self::team_rows(store, &approved, op, multiple)?;
        bounded(Value::Array(rows))
    }

    fn visible_accounts(
        &self,
        store: &Store,
        names: &BTreeSet<String>,
        workspace: Option<&str>,
        all: bool,
    ) -> Result<Vec<&Account>, Fault> {
        if all {
            Ok(self
                .accounts
                .iter()
                .filter(|a| names.contains(&a.name) && a.check(store).is_ok())
                .collect())
        } else {
            Ok(vec![self.account(
                store,
                names,
                workspace.filter(|id| *id != "all"),
            )?])
        }
    }

    fn team_rows(
        store: &Store,
        approved: &[&Account],
        op: TeamRead<'_>,
        partial: bool,
    ) -> Result<(Vec<Value>, Vec<Value>), Fault> {
        let mut errors = Vec::new();
        let mut rows = Vec::new();
        let mut bytes = 0;
        for a in approved {
            match a.teams(store, op) {
                Ok(mut page) => {
                    bytes += page.iter().map(|r| r.to_string().len() + 1).sum::<usize>();
                    if bytes > 3 * 1024 * 1024 {
                        return Err(TOO_LARGE);
                    }
                    rows.append(&mut page);
                }
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(DENIED),
                Err(e) if e.kind() == io::ErrorKind::FileTooLarge => return Err(TOO_LARGE),
                Err(_) if partial => errors.push(json!({"workspace":{"id":a.workspace,"name":a.label},
                    "code":"linear_write_failed","message":"Could not read the selected Linear workspace"})),
                Err(_) => {
                    return Err((
                        "linear_unavailable",
                        "Could not read the selected Linear team",
                    ));
                }
            }
        }
        for a in approved {
            a.check(store).map_err(|_| DENIED)?;
        }
        if matches!(op, TeamRead::List) {
            rows.sort_by_cached_key(|r| r["name"].as_str().unwrap_or("").to_lowercase());
        }
        Ok((rows, errors))
    }
}
const TOO_LARGE: Fault = ("result_too_large", "Reduce the Linear view limit");
fn bounded(value: Value) -> Result<Value, Fault> {
    if value.to_string().len() > 3 * 1024 * 1024 {
        Err(TOO_LARGE)
    } else {
        Ok(value)
    }
}
