//! Bind GitHub check reads to the approved primary checkout, origin and GitHub account.
use super::{DENIED, Fault, Grant, Grants, INVALID, Root, State};
use anyhow::{Result, ensure};
use orca_workspace::{
    Store,
    github::checks::{
        details::{RunSelection, RuntimeBinding},
        refresh::{Cache, Cadence, Intent},
    },
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub(crate) struct CheckGrants {
    projects: Grants,
    bindings: BTreeMap<PathBuf, (RuntimeBinding, Cache, tokio::sync::Semaphore)>,
    cadence: Cadence,
    type_edits: BTreeMap<PathBuf, orca_workspace::github::projects::issue_types::Authority>,
}
fn binding(grant: &Grant, store: &Store) -> Result<RuntimeBinding, Fault> {
    let (State::Ready(Some(repo)), Root::Git(pin)) = (grant.active(store)?, &grant.root) else {
        return Err(DENIED);
    };
    let url = crate::git_inspection::source_links::direct_origin(&repo, &pin.admin_dir()?)?;
    RuntimeBinding::pin(store, &grant.project, url.as_deref().ok_or(DENIED)?).map_err(|_| DENIED)
}
impl CheckGrants {
    pub fn open(store: &Store, paths: &[PathBuf], credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            paths.len() <= 128,
            "Share at most 128 GitHub check projects"
        );
        let projects = Grants::open(store, paths, credentials)?;
        let mut bindings = BTreeMap::new();
        for project in &projects.0 {
            let pinned=binding(project,store).map_err(|_|anyhow::anyhow!("Choose a registered primary Git checkout with one direct GitHub origin matching the selected account"))?;
            bindings.insert(
                project.project.path.clone(),
                (pinned, Cache::default(), tokio::sync::Semaphore::new(4)),
            );
        }
        Ok(Self {
            projects,
            bindings,
            cadence: Cadence::Default,
            type_edits: BTreeMap::new(),
        })
    }
    pub async fn for_type_edits(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        let mut grants = Self::open(store, paths, credentials)?;
        if !paths.is_empty() {
            grants = tokio::task::spawn_blocking(move || -> Result<_> {
                for (path, (pin, _, _)) in &grants.bindings {
                    grants
                        .type_edits
                        .insert(path.clone(), pin.issue_type_authority()?);
                }
                Ok(grants)
            })
            .await??;
        }
        Ok(grants)
    }
    pub fn project_options(
        &self,
        store: &Store,
        method: &str,
        params: &Value,
    ) -> Result<Value, Fault> {
        use orca_workspace::github::lookup::field_options::FieldOptions;
        let assignees = method == "github.project.listAssignableUsersBySlug";
        let edit = method == "github.project.updateIssueTypeBySlug";
        if !self.enabled() {
            return Err(DENIED);
        }
        if params.as_object().is_none_or(|m| {
            m.keys().any(|k| {
                !(matches!(k.as_str(), "owner" | "repo" | "host")
                    || assignees && k == "seedLogins"
                    || edit && matches!(k.as_str(), "number" | "issueTypeId"))
            })
        }) {
            return Err(INVALID);
        }
        let part = |k: &str| {
            params[k]
                .as_str()
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 100
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
                })
                .ok_or(INVALID)
        };
        let slug = format!("{}/{}", part("owner")?, part("repo")?);
        let host = params
            .get("host")
            .map(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                    .ok_or(INVALID)
            })
            .transpose()?;
        let mut candidates = self.projects.0.iter().filter_map(|g| {
            let (pinned, _, slots) = self.bindings.get(&g.project.path)?;
            (pinned.slug().eq_ignore_ascii_case(&slug)
                && host.is_none_or(|h| pinned.matches_host(h))
                && binding(g, store).is_ok_and(|now| now == *pinned))
            .then_some((g, pinned, slots))
        });
        let (grant, pin, slots) = candidates.next().ok_or(DENIED)?;
        if candidates.next().is_some() {
            return Err(DENIED);
        }
        let _slot = slots
            .try_acquire_many(if edit { 4 } else { 1 })
            .map_err(|_| ("github_busy", "This project's GitHub requests are busy"))?;
        let result = match method {
            "github.project.updateIssueTypeBySlug" => {
                let authority = self.type_edits.get(&grant.project.path).ok_or(DENIED)?;
                let number = params["number"]
                    .as_u64()
                    .filter(|n| (1..=i32::MAX as u64).contains(n))
                    .ok_or(INVALID)? as u32;
                let kind = match params.get("issueTypeId") {
                    Some(Value::Null) => None,
                    Some(Value::String(s)) if s.is_empty() => None,
                    Some(Value::String(s)) if s.len() <= 256 => Some(s.as_str()),
                    _ => return Err(INVALID),
                };
                Ok(pin
                    .update_issue_type(authority, number, kind, || {
                        binding(grant, store).is_ok_and(|now| now == *pin)
                    })
                    .unwrap_or_else(issue_type_failure))
            }
            "github.project.listIssueTypesBySlug" => pin.issue_types().map_err(|_| {
                (
                    "github_issue_types_unavailable",
                    "Could not read issue types for the selected GitHub repository",
                )
            }),
            "github.project.listLabelsBySlug" | "github.project.listAssignableUsersBySlug" => {
                let seeds = match params.get("seedLogins") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(values)) if values.len() <= 256 => values
                        .iter()
                        .map(|v| {
                            v.as_str()
                                .filter(|s| {
                                    !s.is_empty()
                                        && s.len() <= 100
                                        && !s.chars().any(char::is_control)
                                })
                                .map(str::to_owned)
                                .ok_or(INVALID)
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                    _ => return Err(INVALID),
                };
                let field = if assignees {
                    FieldOptions::Assignees(&seeds)
                } else {
                    FieldOptions::Labels
                };
                pin.field_options(field, || binding(grant, store).is_ok_and(|now| now == *pin))
                    .map_err(|_| {
                        (
                            "github_field_options_unavailable",
                            "Could not read field options for the selected GitHub repository",
                        )
                    })
            }
            _ => Err(INVALID),
        };
        if binding(grant, store)? != *pin {
            return Err(DENIED);
        }
        result
    }
    pub fn with_cadence(mut self, cadence: Cadence) -> Self {
        self.cadence = cadence;
        self
    }
    pub fn enabled(&self) -> bool {
        self.projects.is_enabled()
    }
    pub fn query(&self, store: &Store, method: &str, params: &Value) -> Result<Value, Fault> {
        let project = self.projects.select(store, params)?;
        let (pinned, cache, slots) = self.bindings.get(&project.project.path).ok_or(DENIED)?;
        let permits = if method == "github.prMergeQueueStatus" {
            4
        } else {
            1
        };
        let _slot = slots.try_acquire_many(permits).map_err(|_| {
            (
                "github_busy",
                "This project is at its GitHub read concurrency limit",
            )
        })?;
        let check_binding = || {
            if binding(project, store).is_ok_and(|current| current == *pinned) {
                Ok(())
            } else {
                cache.forget_lists();
                Err(DENIED)
            }
        };
        check_binding()?;
        if let Some(target) = params.get("prRepo").filter(|v| !v.is_null()) {
            let owner = target["owner"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(INVALID)?;
            let repo = target["repo"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(INVALID)?;
            if !format!("{owner}/{repo}").eq_ignore_ascii_case(pinned.slug())
                || target["host"]
                    .as_str()
                    .filter(|h| !h.is_empty())
                    .is_some_and(|h| !pinned.matches_host(h))
            {
                return Err(DENIED);
            }
        }
        let number = |k: &str| {
            params
                .get(k)
                .map(|v| {
                    let n = v
                        .as_f64()
                        .filter(|n| n.fract() == 0.0 && (1.0..=9_007_199_254_740_991.0).contains(n))
                        .ok_or(INVALID)?;
                    Ok::<u64, Fault>(n as u64)
                })
                .transpose()
        };
        let optional = |k: &str, max: usize| {
            params[k]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| if s.len() <= max { Ok(s) } else { Err(INVALID) })
                .transpose()
        };
        let policy = if method == "github.prChecks" {
            store.github_check_policy().map_err(|_| DENIED)?
        } else {
            Default::default()
        };
        let response = match method {
            "github.prMergeQueueStatus" => {
                if params.as_object().is_none_or(|o| {
                    o.keys()
                        .any(|k| !matches!(k.as_str(), "repo" | "prNumber" | "headSha" | "prRepo"))
                }) {
                    return Err(INVALID);
                }
                let pr = number("prNumber")?
                    .filter(|n| *n <= i32::MAX as u64)
                    .ok_or(INVALID)?;
                let head = params
                    .get("headSha")
                    .map(|v| {
                        v.as_str()
                            .filter(|s| orca_workspace::github::checks::valid_check_head(s))
                            .ok_or(INVALID)
                    })
                    .transpose()?;
                pinned.merge_queue(pr, head)
            }
            "github.prChecks" => {
                for k in ["noCache", "userRefresh"] {
                    if params.get(k).is_some_and(|v| !v.is_boolean()) {
                        return Err(INVALID);
                    }
                }
                let head = optional("headSha", 64)?;
                if head.is_some_and(|s| !orca_workspace::github::checks::valid_check_head(s)) {
                    return Err(INVALID);
                }
                let intent = if params["noCache"] == true || params["userRefresh"] == true {
                    Intent::Fresh
                } else if params["reason"] == "swr" {
                    Intent::Timed(policy.cadence.unwrap_or(self.cadence))
                } else {
                    Intent::Ordinary
                };
                pinned.poll(
                    number("prNumber")?.ok_or(INVALID)?,
                    head,
                    cache,
                    intent,
                    policy,
                )
            }
            "github.prCheckDetails" => pinned.read_shared(
                RunSelection {
                    check_run: number("checkRunId")?,
                    workflow_run: number("workflowRunId")?,
                    name: optional("checkName", 4096)?,
                    url: optional("url", 8192)?,
                },
                cache,
            ),
            _ => return Err(INVALID),
        }
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::TimedOut {
                ("github_timeout", "Timed out reading GitHub data")
            } else if method == "github.prMergeQueueStatus" {
                (
                    "github_queue_unavailable",
                    "Could not read the selected pull request merge queue",
                )
            } else {
                (
                    "github_check_unavailable",
                    "Could not read the selected GitHub checks",
                )
            }
        })?;
        check_binding()?;
        if method == "github.prChecks" && store.github_check_policy().map_err(|_| DENIED)? != policy
        {
            return Err(DENIED);
        }
        if serde_json::to_vec(&response).map_err(|_| INVALID)?.len() > 4 * 1024 * 1024 - 4096 {
            return Err((
                "result_too_large",
                "The check detail response exceeds the paired frame limit",
            ));
        }
        Ok(response)
    }
}

fn issue_type_failure(error: std::io::Error) -> Value {
    use std::io::ErrorKind;
    let problem = match error.kind() {
        ErrorKind::NotFound => {
            serde_json::json!({"type":"not_found", "reason":"issue_not_found", "message":"Issue not found."})
        }
        ErrorKind::PermissionDenied => {
            serde_json::json!({"type":"scope_missing", "message":"GitHub did not authorize this issue type change for the selected account."})
        }
        ErrorKind::InvalidInput => {
            serde_json::json!({"type":"validation_error", "reason":"request_invalid", "message":"Could not verify the issue or its type. Refresh before editing."})
        }
        _ if error.to_string() == "GitHub rate-limited the selected account" => {
            serde_json::json!({"type":"rate_limited", "message":"GitHub rate-limited the selected account."})
        }
        _ => {
            serde_json::json!({"type":"network_error", "reason":"request_failed", "message":"Could not confirm the issue type change. Refresh before retrying."})
        }
    };
    serde_json::json!({"ok":false,"error":problem})
}
