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
        |mut r: Run| {
            // Only the Actions jobs fallback knows its containing workflow ID.
            r.run_id = None;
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
    pub(super) fn runtime(&self, web: &str, slug: &str) -> Value {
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
                    "{web}/{slug}/commits/{}/checks#check-suite-{}",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::{
        checks::{View, observe_with},
        service_test::serve,
    };
    use std::time::Duration;
    const SHA: &str = "2222222222222222222222222222222222222222";
    fn ok(v: Value) -> (u16, String) {
        (200, v.to_string())
    }
    fn pr() -> (u16, String) {
        ok(json!({"number":9,"head":{"sha":SHA}}))
    }
    fn call(base: &str) -> io::Result<Value> {
        let base = format!("{base}/repos/acme/project");
        let api = Api::open(&base, Some("fixture"), Duration::from_secs(25))?;
        Ok(observe_with(&api, 9, Some(SHA), View::Paired)?.runtime(api.web, api.slug()?))
    }
    fn check() -> Value {
        json!({"id":81,"name":"build","status":"in_progress","head_sha":SHA,"started_at":"2026-01-02T03:04:05Z","completed_at":"0001-01-01T00:00:00Z","details_url":"https://github.com/acme/project/actions/runs/55/job/81","check_suite":{"id":17}})
    }
    #[test]
    fn returns_upstream_rows_with_observed_head_times_and_only_unrepresented_statuses_and_suites() {
        let rows = json!([{"id":1,"context":"build","state":"success"},{"id":2,"context":"deploy","state":"success","created_at":"2026-02-03T00:00:00Z","target_url":"https://ci.example.invalid/result"}]);
        let (v, calls) = serve(
            vec![
                pr(),
                ok(json!({"total_count":1,"check_runs":[check()]})),
                ok(json!({"sha":SHA,"total_count":2,"statuses":rows})),
                ok(
                    json!({"total_count":2,"check_suites":[{"id":17,"head_sha":SHA,"conclusion":"action_required"},{"id":18,"head_sha":SHA,"app":{"name":"QA"},"conclusion":"action_required"}]}),
                ),
                pr(),
            ],
            call,
        );
        let v = v.unwrap();
        assert_eq!(
            v,
            json!([
                {"name":"build","status":"in_progress","conclusion":"pending","url":"https://github.com/acme/project/actions/runs/55/job/81","observedHeadSha":SHA,"checkRunId":81,"workflowRunId":55,"startedAt":"2026-01-02T03:04:05Z"},
                {"name":"deploy","status":"completed","conclusion":"success","url":"https://ci.example.invalid/result","observedHeadSha":SHA,"completedAt":"2026-02-03T00:00:00Z"},
                {"name":"QA #18","status":"completed","conclusion":"action_required","url":format!("https://github.com/acme/project/commits/{SHA}/checks#check-suite-18"),"observedHeadSha":SHA}
            ])
        );
        assert!(calls.iter().all(|r| r.method == "GET"
            && r.target.starts_with("/repos/acme/project/")
            && r.headers.contains("authorization: bearer fixture")));
    }
    fn denied() -> (u16, String) {
        (
            403,
            json!({"message":"Resource not accessible by personal access token"}).to_string(),
        )
    }
    fn workflow(repo: &str) -> Value {
        json!({"id":55,"head_sha":SHA,"check_suite_id":17,"repository":{"full_name":repo}})
    }
    #[test]
    fn bounded_actions_only_fallback_pins_repo_head_and_job_membership() {
        let jobs = json!({"total_count":1,"jobs":[{"id":81,"name":"build","run_id":55,"head_sha":SHA,"status":"completed","conclusion":"failure","html_url":"https://github.com/acme/project/actions/runs/55/job/81"}]});
        let (v, calls) = serve(
            vec![
                pr(),
                denied(),
                ok(json!({"total_count":1,"workflow_runs":[workflow("acme/project")]})),
                ok(jobs),
                ok(json!({"sha":SHA,"total_count":0,"statuses":[]})),
                denied(),
                pr(),
            ],
            call,
        );
        assert_eq!(v.unwrap()[0]["workflowRunId"], 55);
        assert_eq!(
            calls
                .iter()
                .filter(|r| r.target.contains("/actions/runs?head_sha="))
                .count(),
            1
        );
        assert_eq!(
            calls[3].target,
            "/repos/acme/project/actions/runs/55/jobs?filter=latest&per_page=100&page=1"
        );
        let (v, calls) = serve(
            vec![
                pr(),
                denied(),
                ok(json!({"total_count":1,"workflow_runs":[workflow("other/project")]})),
            ],
            call,
        );
        assert!(v.is_err());
        assert_eq!(calls.len(), 3);
        let (v, _) = serve(
            vec![
                pr(),
                ok(json!({"total_count":1,"check_runs":[check()]})),
                (403, "{}".into()),
                ok(json!({"total_count":0,"check_suites":[]})),
                pr(),
            ],
            call,
        );
        assert_eq!(v.unwrap().as_array().unwrap().len(), 1);
    }
}
