mod change;
mod list;
mod mcp;
mod post;
mod state;
mod task;
use super::{DENIED, Fault, Grants, INVALID, Store, TOO_LARGE, Value, bounded, json};
use orca_workspace::linear::shared_views::{IssueRead, newest_issues_first};
use std::io;

impl Grants {
    pub fn comments(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if self.comment_names.is_empty() {
            return Err(DENIED);
        }
        let p = params.as_object().ok_or(INVALID)?;
        if p.keys()
            .any(|key| !matches!(key.as_str(), "workspaceId" | "issueId"))
        {
            return Err(INVALID);
        }
        let text = |key: &str| {
            p.get(key)
                .map(|v| {
                    v.as_str()
                        .map(str::trim)
                        .filter(|v| {
                            !v.is_empty() && v.len() <= 255 && !v.chars().any(char::is_control)
                        })
                        .ok_or(INVALID)
                })
                .transpose()
        };
        let id = text("issueId")?.ok_or(INVALID)?;
        let workspace = text("workspaceId")?;
        let account = self.account(store, &self.comment_names, workspace)?;
        let _slot = self
            .slots
            .try_acquire()
            .map_err(|_| ("busy", "Linear requests are currently busy"))?;
        match account.comments(store, id) {
            Ok(rows) => bounded(rows),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(DENIED),
            Err(e) if e.kind() == io::ErrorKind::FileTooLarge => Err(TOO_LARGE),
            Err(_) => Err((
                "linear_unavailable",
                "Could not read the selected Linear issue comments",
            )),
        }
    }

    pub fn issues(&self, store: &Store, method: &str, params: &Value) -> Result<Value, Fault> {
        if self.issue_names.is_empty() {
            return Err(DENIED);
        }
        let show = method == "linear.getIssue";
        let agent = method == "linear.agentSearchIssues";
        let p = params.as_object().ok_or(INVALID)?;
        if p.keys().any(|k| {
            !(k == "workspaceId"
                || if show {
                    k == "id"
                } else {
                    matches!(k.as_str(), "query" | "limit")
                })
        }) {
            return Err(INVALID);
        }
        let workspace = p
            .get("workspaceId")
            .map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 128)
                    .ok_or(INVALID)
            })
            .transpose()?;
        let limit = p
            .get("limit")
            .map(|v| v.as_f64().map(|n| n.clamp(1., 50.) as usize).ok_or(INVALID))
            .transpose()?
            .unwrap_or(20);
        let raw = p
            .get(if show { "id" } else { "query" })
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= if show { 255 } else { 2048 }
                    && !s.chars().any(char::is_control)
            })
            .ok_or(INVALID)?;
        let operation = if show {
            IssueRead::Show(raw)
        } else {
            IssueRead::Search {
                term: raw,
                first: limit + usize::from(agent),
                agent,
            }
        };
        let _slot = self
            .slots
            .try_acquire()
            .map_err(|_| ("busy", "Linear requests are currently busy"))?;
        let accounts = self.visible_accounts(
            store,
            &self.issue_names,
            workspace,
            workspace == Some("all"),
        )?;
        let mut issue = Value::Null;
        let mut rows = Vec::new();
        let mut total = Some(0_u64);
        let mut errors = Vec::new();
        let mut bytes = 0;
        let mut successes = 0;
        for a in &accounts {
            match a.issues(store, operation) {
                Ok(value) if show => {
                    if !value.is_null() {
                        issue = value;
                        break;
                    }
                    successes += 1;
                }
                Ok(mut value) => {
                    successes += 1;
                    total = total
                        .zip(value["total"].as_u64())
                        .and_then(|(sum, n)| sum.checked_add(n));
                    bytes += value.to_string().len();
                    if bytes > 3 * 1024 * 1024 {
                        return Err(TOO_LARGE);
                    }
                    rows.append(value["items"].as_array_mut().ok_or(INVALID)?);
                }
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(DENIED),
                Err(e) if e.kind() == io::ErrorKind::FileTooLarge => return Err(TOO_LARGE),
                Err(_) => {
                    total = None;
                    errors.push(json!({"workspace":{"id":a.workspace,"name":a.label},"code":"linear_write_failed","message":"Could not read the selected Linear workspace"}));
                }
            }
        }
        for a in &accounts {
            a.check(store).map_err(|_| DENIED)?;
        }
        if !errors.is_empty() && successes == 0 && issue.is_null() {
            return Err((
                "linear_unavailable",
                "Could not read the selected Linear issues",
            ));
        }
        if show {
            return bounded(issue);
        }
        if agent || accounts.len() > 1 {
            newest_issues_first(&mut rows, "updatedAt");
        }
        let truncated = rows.len() > limit;
        rows.truncate(limit);
        if !agent {
            return bounded(rows.into());
        }
        if accounts.is_empty() {
            return Err((
                "linear_not_connected",
                "No shared Linear account is available",
            ));
        }
        let mut meta = json!({"query":raw,"returned":rows.len(),"limit":limit,"limitReached":truncated,"partial":!errors.is_empty(),"workspaceErrors":errors});
        if let Some(n) = total {
            meta["total"] = n.into();
        }
        if let Some(id) = workspace {
            meta["workspaceId"] = id.into();
        }
        bounded(json!({"issues":rows,"truncated":truncated,"meta":meta}))
    }
}
