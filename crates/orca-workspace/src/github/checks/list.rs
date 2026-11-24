//! Project an immutable REST observation into Orca's paired check-picker rows.
use super::{App, LIMIT, Report, Run, Suite, SuiteId, details::Api, invalid, pages};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, io};

pub(super) fn timestamp(s: Option<String>) -> Option<String> {
    s.filter(|raw| {
        raw.parse::<jiff::Timestamp>()
            .is_ok_and(|t| t > jiff::Timestamp::UNIX_EPOCH)
    })
}
#[derive(Deserialize)]
pub(super) struct Workflow {
    id: u64,
    head_sha: String,
    check_suite_id: Option<u64>,
    conclusion: Option<String>,
    repository: Repo,
}
#[derive(Deserialize)]
struct Repo {
    full_name: String,
}
fn workflows<'a>(
    api: &Api<'_>,
    sha: &str,
    cache: &'a mut Option<Vec<Workflow>>,
) -> io::Result<&'a [Workflow]> {
    if cache.is_none() {
        let mut matched = Vec::new();
        pages(
            api,
            &format!("/actions/runs?head_sha={sha}"),
            "workflow_runs",
            None,
            |row: Workflow| {
                if matched.len() >= 100
                    || !row.head_sha.eq_ignore_ascii_case(sha)
                    || !row.repository.full_name.eq_ignore_ascii_case(api.slug()?)
                {
                    return Err(invalid(
                        "Unrelated workflow or more than 100 workflows during checks fallback",
                    ));
                }
                matched.push(row);
                Ok(())
            },
        )?;
        *cache = Some(matched);
    }
    Ok(cache.as_deref().unwrap_or_default())
}
pub(super) fn runs(
    api: &Api<'_>,
    sha: &str,
    fallback: bool,
    cache: &mut Option<Vec<Workflow>>,
) -> io::Result<Vec<Run>> {
    let mut runs = Vec::new();
    let result = pages(
        api,
        &format!("/commits/{sha}/check-runs"),
        "check_runs",
        None,
        |r| {
            runs.push(r);
            Ok(())
        },
    );
    match result {
        Ok(()) => return Ok(runs),
        Err(e) if fallback && e.kind() == io::ErrorKind::PermissionDenied => runs.clear(),
        Err(e) => return Err(e),
    }
    let mut seen = HashSet::new();
    for run in workflows(api, sha, cache)? {
        pages(
            api,
            &format!("/actions/runs/{}/jobs?filter=latest", run.id),
            "jobs",
            None,
            |mut j: Run| {
                if runs.len() >= LIMIT
                    || !seen.insert(j.id)
                    || j.run_id != Some(run.id)
                    || !j.head_sha.eq_ignore_ascii_case(sha)
                {
                    return Err(invalid("Unrelated or excessive GitHub workflow jobs"));
                }
                j.app = Some(App {
                    name: Some("GitHub Actions".into()),
                    slug: Some("github-actions".into()),
                });
                j.check_suite = run.check_suite_id.map(|id| SuiteId { id });
                j.details_url = j.html_url.clone();
                runs.push(j);
                Ok(())
            },
        )?;
    }
    Ok(runs)
}
pub(super) fn suites(
    api: &Api<'_>,
    sha: &str,
    fallback: bool,
    cache: &mut Option<Vec<Workflow>>,
) -> io::Result<Vec<Suite>> {
    let mut entries = Vec::new();
    let result = pages(
        api,
        &format!("/commits/{sha}/check-suites"),
        "check_suites",
        None,
        |s| {
            entries.push(s);
            Ok(())
        },
    );
    match result {
        Ok(()) => Ok(entries),
        Err(e) if fallback && e.kind() == io::ErrorKind::PermissionDenied => {
            Ok(workflows(api, sha, cache)?
                .iter()
                .filter_map(|r| {
                    Some(Suite {
                        id: r.check_suite_id?,
                        head_sha: r.head_sha.clone(),
                        conclusion: r.conclusion.clone(),
                        app: Some(App {
                            name: Some("GitHub Actions".into()),
                            slug: Some("github-actions".into()),
                        }),
                    })
                })
                .collect())
        }
        Err(e) => Err(e),
    }
}
impl Report {
    pub(super) fn runtime(&self, slug: &str) -> Value {
        let mut names = HashSet::new();
        let mut out = Vec::new();
        for check in &self.checks {
            if check.kind == "commit_status"
                && (check.name.is_empty() || names.contains(&check.name))
            {
                continue;
            }
            let mut row = json!({"name":check.name,"status":check.runtime_status,"conclusion":check.runtime_conclusion,"url":check.url,"observedHeadSha":self.head_sha});
            if check.kind == "check_run" {
                names.insert(&check.name);
                row["checkRunId"] = check.id.into();
            }
            if check.kind == "check_suite" {
                row["url"] = format!(
                    "https://github.com/{slug}/commits/{}/checks#check-suite-{}",
                    self.head_sha, check.id
                )
                .into();
                if check.suite_without_app {
                    row["name"] = format!("#{}", check.id).into();
                }
            }
            if let Some(run) = check.workflow_run_id {
                row["workflowRunId"] = run.into();
            }
            if let Some(time) = &check.started_at {
                row["startedAt"] = time.as_str().into();
            }
            if let Some(time) = &check.completed_at {
                row["completedAt"] = time.as_str().into();
            }
            out.push(row);
        }
        Value::Array(out)
    }
}
