//! Observe checks for a selected pull request head and request reruns for its completed checks.
pub mod details;
mod rerun;
use super::{PullAction, check_commit, invalid, read_json, repository_url, request, token};
use reqwest::Method;
pub use rerun::rerun;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub kind: &'static str,
    pub id: u64,
    pub name: String,
    pub status: &'static str,
    pub conclusion: Option<&'static str>,
    pub url: Option<String>,
    #[serde(skip)]
    runner: Runner,
}
enum Runner {
    Actions(Option<u64>),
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

pub fn read(path: &Path, number: u64, expected: Option<&str>) -> io::Result<Report> {
    observe(
        &repository_url(path)?,
        number,
        expected,
        token(path)?.as_deref(),
    )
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
    base: &str,
    sha: &str,
    endpoint: &str,
    field: &str,
    token: Option<&str>,
    mut add: impl FnMut(T) -> io::Result<()>,
) -> io::Result<()> {
    let mut expected = None;
    let mut ids = HashSet::new();
    for page in 1..=LIMIT / PER_PAGE {
        // Always construct the next path under the pinned repository, never follow a Link URL.
        let path = format!("/commits/{sha}/{endpoint}?per_page={PER_PAGE}&page={page}");
        let mut result: Value = read_json(request(
            Method::GET,
            base,
            &path,
            "application/vnd.github+json",
            None,
            token,
        )?)?;
        if endpoint == "status"
            && result["sha"]
                .as_str()
                .is_none_or(|v| !v.eq_ignore_ascii_case(sha))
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
    if let Some(sha) = expected {
        check_commit(sha)?;
    }
    let sha = head(base, number, token)?;
    if expected.is_some_and(|v| !sha.eq_ignore_ascii_case(v)) {
        return Err(invalid("PR head differs from the expected commit"));
    }
    let mut checks = Vec::new();
    let mut represented = HashSet::new();
    pages(base, &sha, "check-runs", "check_runs", token, |r: Run| {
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
        checks.push(Check {
            runner,
            kind: "check_run",
            id: r.id,
            name: r.name,
            status,
            conclusion,
            url: r.details_url.filter(|s| !s.is_empty()).or(r.html_url),
        });
        Ok(())
    })?;
    pages(base, &sha, "status", "statuses", token, |s: Status| {
        let (status, conclusion) = match s.state.as_str() {
            "success" => ("completed", "success"),
            "failure" | "error" => ("completed", "failure"),
            "pending" | "expected" => ("queued", "pending"),
            _ => return Err(invalid("Unknown GitHub commit status")),
        };
        checks.push(Check {
            runner: Runner::Other,
            kind: "commit_status",
            id: s.id,
            name: s.context,
            status,
            conclusion: Some(conclusion),
            url: s.target_url,
        });
        Ok(())
    })?;
    pages(
        base,
        &sha,
        "check-suites",
        "check_suites",
        token,
        |s: Suite| {
            if !s.head_sha.eq_ignore_ascii_case(&sha) {
                return Err(invalid(
                    "GitHub returned a check suite for a different commit",
                ));
            }
            if s.conclusion.as_deref() == Some("action_required") && !represented.contains(&s.id) {
                let app = s
                    .app
                    .and_then(|a| a.name.or(a.slug))
                    .unwrap_or_else(|| "Check suite".to_owned());
                checks.push(Check {
                    runner: Runner::Other,
                    kind: "check_suite",
                    id: s.id,
                    name: format!("{app} #{}", s.id),
                    status: "completed",
                    conclusion: Some("action_required"),
                    url: None,
                });
            }
            Ok(())
        },
    )?;
    if head(base, number, token)? != sha {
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
