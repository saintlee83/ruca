//! Observe checks for a selected pull request head and request reruns for its completed checks.
pub mod details;
use super::instance;
mod list;
pub mod merge_queue;
mod polling;
pub mod refresh;
pub(super) mod rerun;
use super::{PullAction, check_commit, invalid, read_json, repository_url, request, token};
pub use rerun::rerun;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::HashSet, io, path::Path};

const PER_PAGE: usize = 100;
const LIMIT: usize = 1_000;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub number: u64,
    pub head_sha: String,
    pub summary: Summary,
    pub checks: Vec<Check>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub state: &'static str,
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub pending: usize,
    pub neutral: usize,
    pub cancelled: usize,
    pub action_required: usize,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub kind: &'static str,
    pub id: u64,
    pub name: String,
    pub status: &'static str,
    pub conclusion: Option<&'static str>,
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_run_id: Option<u64>,
    #[serde(skip)]
    suite_without_app: bool,
    #[serde(skip)]
    runtime_status: &'static str,
    #[serde(skip)]
    runtime_conclusion: Option<&'static str>,
    #[serde(skip)]
    pub runner: Runner,
}
/// A GitHub Actions job names its check suite. Another service's check cannot be rerun as a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Runner {
    Actions(Option<u64>),
    #[default]
    Other,
}
#[derive(Deserialize)]
struct SuiteId {
    id: u64,
}
#[derive(Deserialize)]
struct Run {
    id: u64,
    name: String,
    status: String,
    conclusion: Option<String>,
    head_sha: String,
    details_url: Option<String>,
    started_at: Option<String>,
    completed_at: Option<String>,
    run_id: Option<u64>,
    html_url: Option<String>,
    check_suite: Option<SuiteId>,
    app: Option<App>,
}
#[derive(Deserialize)]
struct Status {
    id: u64,
    context: String,
    state: String,
    target_url: Option<String>,
    created_at: Option<String>,
}
#[derive(Deserialize)]
struct App {
    name: Option<String>,
    slug: Option<String>,
}
#[derive(Deserialize)]
struct Suite {
    id: u64,
    head_sha: String,
    conclusion: Option<String>,
    app: Option<App>,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum View {
    Owner,
    Paired,
    Rerun,
}

pub fn valid_check_head(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit())
}
fn require_head(sha: &str) -> io::Result<()> {
    if valid_check_head(sha) {
        Ok(())
    } else {
        Err(invalid("Provide a full 40- or 64-character commit SHA"))
    }
}

pub fn read(path: &Path, number: u64, expected: Option<&str>) -> io::Result<Report> {
    read_from(path, "origin", number, expected)
}

/// [`read`] for a pull request of the repository that `remote` is.
pub fn read_from(
    path: &Path,
    remote: &str,
    number: u64,
    expected: Option<&str>,
) -> io::Result<Report> {
    let selected = instance::Target::for_remote(path, remote)?;
    let api = details::Api::for_target(
        &selected.target,
        selected.token.as_deref(),
        std::time::Duration::from_secs(30 * 34),
    )?;
    observe_with(&api, number, expected, View::Owner)
}

pub(super) fn branch_summary(
    target: &instance::Target,
    token: Option<&str>,
    number: u64,
    head: &str,
) -> io::Result<Summary> {
    let api = details::Api::for_target(target, token, std::time::Duration::from_secs(25))?;
    Ok(observe_with(&api, number, Some(head), View::Paired)?.summary)
}
fn head(base: &str, number: u64, token: Option<&str>) -> io::Result<String> {
    let value = PullAction::Show(number).send(&format!("{base}/pulls"), token)?;
    let sha = value["head"]["sha"]
        .as_str()
        .ok_or_else(|| invalid("GitHub did not return a PR head SHA"))?;
    check_commit(sha)?;
    Ok(sha.to_ascii_lowercase())
}

fn pages<T: DeserializeOwned>(
    api: &details::Api<'_>,
    endpoint: &str,
    field: &str,
    status_sha: Option<&str>,
    mut add: impl FnMut(T) -> io::Result<()>,
) -> io::Result<()> {
    let mut expected = None;
    let mut ids = HashSet::new();
    for page in 1..=LIMIT / PER_PAGE {
        // Always construct the next path under the pinned repository, never follow a Link URL.
        let separator = if endpoint.contains('?') { '&' } else { '?' };
        let mut result = api.json(&format!(
            "{endpoint}{separator}per_page={PER_PAGE}&page={page}"
        ))?;
        if let Some(sha) = status_sha
            && !result["sha"]
                .as_str()
                .is_some_and(|v| v.eq_ignore_ascii_case(sha))
        {
            return Err(invalid("GitHub returned statuses for a different commit"));
        }
        let total = result["total_count"]
            .as_u64()
            .filter(|&n| n <= LIMIT as u64)
            .ok_or_else(|| {
                invalid("Invalid GitHub checks total or more than 1000 records in one collection")
            })? as usize;
        if expected.replace(total).is_some_and(|old| old != total) {
            return Err(invalid("PR checks changed during pagination"));
        }
        let rows = result[field]
            .as_array_mut()
            .ok_or_else(|| invalid("GitHub checks page is missing records"))?;
        if rows.len() > PER_PAGE
            || rows.len() + ids.len() > total
            || (rows.is_empty() && ids.len() != total)
        {
            return Err(invalid("Incomplete or inconsistent GitHub checks page"));
        }
        for row in rows.drain(..) {
            let id = row["id"]
                .as_u64()
                .filter(|&n| n > 0)
                .ok_or_else(|| invalid("Missing GitHub check or status ID"))?;
            if !ids.insert(id) {
                return Err(invalid(
                    "Repeated GitHub check or status ID during pagination",
                ));
            }
            add(serde_json::from_value(row)?)?;
        }
        if ids.len() == total {
            return Ok(());
        }
    }
    Err(invalid("GitHub checks exceeded the page limit"))
}

fn run_outcome(run: &Run) -> io::Result<(&'static str, Option<&'static str>)> {
    let phase = match run.status.as_str() {
        "queued" | "requested" | "waiting" | "pending" => "queued",
        "in_progress" => "in_progress",
        "completed" => "completed",
        _ => return Err(invalid("Unknown GitHub check run status")),
    };
    let conclusion = if phase != "completed" {
        Some("pending")
    } else {
        match run.conclusion.as_deref() {
            Some("success") => Some("success"),
            Some("failure" | "stale" | "startup_failure") => Some("failure"),
            Some("cancelled") => Some("cancelled"),
            Some("timed_out") => Some("timed_out"),
            Some("skipped") => Some("skipped"),
            Some("neutral") => Some("neutral"),
            Some("action_required") => Some("action_required"),
            None => None,
            _ => return Err(invalid("Unknown GitHub check run conclusion")),
        }
    };
    Ok((phase, conclusion))
}
fn observe(
    base: &str,
    number: u64,
    expected: Option<&str>,
    token: Option<&str>,
) -> io::Result<Report> {
    let api = details::Api::open(base, token, std::time::Duration::from_secs(30 * 34))?;
    observe_with(&api, number, expected, View::Rerun)
}
fn observe_with(
    api: &details::Api<'_>,
    number: u64,
    expected: Option<&str>,
    view: View,
) -> io::Result<Report> {
    if !(1..=9_007_199_254_740_991).contains(&number) {
        return Err(invalid("Expected a positive GitHub pull request number"));
    }
    let actions_fallback = view != View::Rerun;
    if let Some(sha) = expected {
        require_head(sha)?;
    }
    let sha = api.head(number)?;
    if expected.is_some_and(|v| !sha.eq_ignore_ascii_case(v)) {
        return Err(invalid("PR head differs from the expected commit"));
    }
    api.set_list_head(number, &sha);
    let slug = api.slug()?;
    let mut checks = Vec::new();
    let mut represented = HashSet::new();
    let mut workflows = None;
    let runs = list::runs(api, &sha, actions_fallback, &mut workflows)?;
    for r in runs {
        if !r.head_sha.eq_ignore_ascii_case(&sha) {
            return Err(invalid(
                "GitHub returned a check run for a different commit",
            ));
        }
        if let Some(s) = &r.check_suite {
            represented.insert(s.id);
        }
        let (status, conclusion) = run_outcome(&r)?;
        let runner = if r.app.as_ref().and_then(|app| app.slug.as_deref()) == Some("github-actions")
        {
            Runner::Actions(r.check_suite.as_ref().map(|s| s.id).filter(|id| *id > 0))
        } else {
            Runner::Other
        };
        let url = r.details_url.filter(|s| !s.is_empty()).or(r.html_url);
        let workflow_run_id = r.run_id.or_else(|| {
            url.as_deref()
                .and_then(|u| details::actions_run_url(api.web, slug, u))
        });
        checks.push(Check {
            runner,
            kind: "check_run",
            id: r.id,
            name: r.name,
            status,
            conclusion,
            url,
            workflow_run_id,
            started_at: list::timestamp(r.started_at),
            completed_at: list::timestamp(r.completed_at),
            suite_without_app: false,
            runtime_status: if matches!(r.status.as_str(), "queued" | "in_progress") {
                status
            } else {
                "completed"
            },
            runtime_conclusion: conclusion,
        });
    }
    let mut statuses = Vec::new();
    let status_result = pages(
        api,
        &format!("/commits/{sha}/status"),
        "statuses",
        Some(&sha),
        |s: Status| {
            statuses.push(s);
            Ok(())
        },
    );
    let optional = |e: &io::Error| {
        view == View::Paired
            && matches!(
                e.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::Other
            )
    };
    let mut incomplete = false;
    if let Err(e) = status_result {
        if !optional(&e) {
            return Err(e);
        }
        statuses.clear();
        incomplete = true;
    }
    for s in statuses {
        let (status, conclusion) = match s.state.as_str() {
            "success" => ("completed", "success"),
            "failure" | "error" => ("completed", "failure"),
            "pending" | "expected" => ("queued", "pending"),
            _ => return Err(invalid("Unknown GitHub commit status")),
        };
        let workflow_run_id = s
            .target_url
            .as_deref()
            .and_then(|u| details::actions_run_url(api.web, slug, u));
        checks.push(Check {
            runner: Runner::Other,
            kind: "commit_status",
            id: s.id,
            name: s.context,
            status,
            conclusion: Some(conclusion),
            url: s.target_url,
            workflow_run_id,
            started_at: None,
            completed_at: if status == "completed" {
                list::timestamp(s.created_at)
            } else {
                None
            },
            suite_without_app: false,
            runtime_status: if s.state == "expected" {
                "completed"
            } else {
                status
            },
            runtime_conclusion: if s.state == "expected" {
                None
            } else {
                Some(conclusion)
            },
        });
    }
    let suites = match list::suites(api, &sha, actions_fallback, &mut workflows) {
        Ok(rows) => rows,
        Err(e) if optional(&e) => {
            incomplete = true;
            Vec::new()
        }
        Err(e) => return Err(e),
    };
    for s in suites {
        if !s.head_sha.eq_ignore_ascii_case(&sha) {
            return Err(invalid(
                "GitHub returned a check suite for a different commit",
            ));
        }
        if s.conclusion.as_deref() == Some("action_required") && !represented.contains(&s.id) {
            let app = s.app.and_then(|a| a.name.or(a.slug));
            let suite_without_app = app.is_none();
            let app = app.unwrap_or_else(|| "Check suite".into());
            checks.push(Check {
                runner: Runner::Other,
                kind: "check_suite",
                id: s.id,
                name: format!("{app} #{}", s.id),
                status: "completed",
                conclusion: Some("action_required"),
                url: None,
                workflow_run_id: None,
                started_at: None,
                completed_at: None,
                suite_without_app,
                runtime_status: "completed",
                runtime_conclusion: Some("action_required"),
            });
        }
    }
    if incomplete && checks.is_empty() {
        return Err(io::Error::other(
            "GitHub did not return a complete empty checks observation",
        ));
    }
    if api.head(number)? != sha {
        return Err(invalid(
            "PR head changed during checks observation; refresh to read its new head",
        ));
    }
    let mut summary = Summary {
        total: checks.len(),
        ..Summary::default()
    };
    for row in &checks {
        match row.conclusion {
            Some("success" | "skipped") => summary.passed += 1,
            Some("cancelled") => {
                summary.failed += 1;
                summary.cancelled += 1
            }
            Some("failure" | "timed_out") => summary.failed += 1,
            Some("action_required") => {
                summary.pending += 1;
                summary.action_required += 1
            }
            Some("pending") => summary.pending += 1,
            _ => summary.neutral += 1,
        }
    }
    summary.state = if checks.is_empty() {
        "none"
    } else if summary.failed > 0 {
        "failure"
    } else if summary.pending > 0 {
        "pending"
    } else if summary.passed > 0 {
        "success"
    } else {
        "neutral"
    };
    Ok(Report {
        number,
        head_sha: sha,
        summary,
        checks,
    })
}

#[cfg(test)]
mod tests;
