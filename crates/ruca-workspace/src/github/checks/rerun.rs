//! Only the selected repository's immutable commit and API-issued suite IDs choose rerun targets.
use super::{LIMIT, PER_PAGE, head, invalid, observe, read_json, repository_url, request, token};
pub(in crate::github) mod reviewed;
use reqwest::Method;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

pub fn rerun(path: &Path, number: u64, expected: &str, failed_only: bool) -> io::Result<Value> {
    rerun_at(
        &repository_url(path)?,
        number,
        expected,
        failed_only,
        token(path)?.as_deref(),
    )
}

fn workflows(
    base: &str,
    sha: &str,
    suites: &BTreeSet<u64>,
    token: Option<&str>,
) -> io::Result<BTreeSet<u64>> {
    let repo = base
        .rsplit_once("/repos/")
        .ok_or_else(|| invalid("Invalid GitHub repository endpoint"))?
        .1;
    let mut matched = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut expected = None;
    for page in 1..=LIMIT / PER_PAGE {
        let reply: Value = read_json(request(
            Method::GET,
            base,
            &format!("/actions/runs?head_sha={sha}&per_page={PER_PAGE}&page={page}"),
            "application/vnd.github+json",
            None,
            token,
        )?)?;
        let total = reply["total_count"]
            .as_u64()
            .filter(|v| *v <= LIMIT as u64)
            .ok_or_else(|| invalid("Missing or excessive GitHub workflow run count"))?
            as usize;
        let rows = reply["workflow_runs"]
            .as_array()
            .ok_or_else(|| invalid("Missing GitHub workflow runs"))?;
        if expected.replace(total).is_some_and(|n| n != total)
            || rows.len() > PER_PAGE
            || rows.is_empty() && seen.len() != total
            || seen.len() + rows.len() > total
        {
            return Err(invalid("Inconsistent GitHub workflow run page"));
        }
        for row in rows {
            let run = row["id"]
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid("Invalid workflow run ID"))?;
            if !seen.insert(run)
                || row["head_sha"]
                    .as_str()
                    .is_none_or(|s| !s.eq_ignore_ascii_case(sha))
                || row["repository"]["full_name"]
                    .as_str()
                    .is_none_or(|s| !s.eq_ignore_ascii_case(repo))
            {
                return Err(invalid(
                    "GitHub returned duplicate or foreign workflow runs",
                ));
            }
            let suite = row["check_suite_id"]
                .as_u64()
                .ok_or_else(|| invalid("Workflow run is missing its check suite"))?;
            if suites.contains(&suite) && matched.insert(suite, run).is_some() {
                return Err(invalid("Multiple workflow runs claim the same check suite"));
            }
        }
        if seen.len() == total {
            break;
        }
    }
    if Some(seen.len()) != expected || matched.len() != suites.len() {
        return Err(invalid(
            "Could not verify every selected GitHub Actions check suite",
        ));
    }
    Ok(matched.into_values().collect())
}

fn rerun_at(
    base: &str,
    number: u64,
    expected: &str,
    failed_only: bool,
    token: Option<&str>,
) -> io::Result<Value> {
    rerun_checked(base, number, expected, failed_only, token, |path| {
        request(
            Method::POST,
            base,
            path,
            "application/vnd.github+json",
            None,
            token,
        )
        .and_then(|r| {
            if r.status().as_u16() == 201 {
                Ok(())
            } else {
                Err(invalid("Expected HTTP 201 for the rerun request"))
            }
        })
    })
}

pub(super) fn rerun_checked(
    base: &str,
    number: u64,
    expected: &str,
    failed_only: bool,
    token: Option<&str>,
    mut submit: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<Value> {
    let report = observe(base, number, Some(expected), token)?;
    let mut suites = BTreeSet::new();
    let mut checks = BTreeSet::new();
    for check in report.checks {
        if check.kind != "check_run"
            || check.status != "completed"
            || failed_only
                && !matches!(
                    check.conclusion,
                    Some("failure" | "timed_out" | "cancelled")
                )
        {
            continue;
        }
        match check.runner {
            super::Runner::Actions(Some(id)) => {
                suites.insert(id);
            }
            super::Runner::Actions(None) => {
                return Err(invalid("GitHub Actions check run is missing its suite ID"));
            }
            super::Runner::Other => {
                checks.insert(check.id);
            }
        }
    }
    if suites.is_empty() && checks.is_empty() {
        return Err(invalid(
            "No eligible completed check runs for this pull request head",
        ));
    }
    let runs = if suites.is_empty() {
        BTreeSet::new()
    } else {
        workflows(base, &report.head_sha, &suites, token)?
    };
    if head(base, number, token)? != report.head_sha {
        return Err(invalid("PR head changed before requesting reruns"));
    }
    let mut accepted = Vec::new();
    let workflow_action = if failed_only {
        "rerun-failed-jobs"
    } else {
        "rerun"
    };
    let paths = runs
        .iter()
        .map(|id| format!("/actions/runs/{id}/{workflow_action}"))
        .chain(
            checks
                .iter()
                .map(|id| format!("/check-runs/{id}/rerequest")),
        );
    for path in paths {
        let status = submit(&path);
        if let Err(e) = status {
            return Err(io::Error::other(format!(
                "GitHub did not confirm {path} ({e}). Already accepted: {accepted:?}. Inspect the runs before retrying."
            )));
        }
        accepted.push(path);
    }
    Ok(
        json!({"number":number,"headSha":report.head_sha,"failedOnly":failed_only,"workflowRunIds":runs,"checkRunIds":checks}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    const SHA: &str = "1111111111111111111111111111111111111111";
    fn pr() -> Value {
        json!({"number":3,"head":{"sha":SHA}})
    }
    fn run(id: u64, slug: &str, state: &str) -> Value {
        json!({"id":id,"head_sha":SHA,"name":"test","status":"completed","conclusion":state,"app":{"slug":slug},"details_url":"https://foreign.invalid/other/repo/actions/runs/801","check_suite":{"id":7}})
    }
    fn steps() -> Vec<(u16, String)> {
        [pr(),json!({"total_count":4,"check_runs":[run(51,"github-actions","failure"),run(52,"github-actions","timed_out"),run(81,"ci","failure"),run(82,"ci","success")]}),json!({"total_count":0,"statuses":[],"sha":SHA}),json!({"total_count":0,"check_suites":[]}),pr()].map(|v|(200,v.to_string())).into()
    }
    fn runs(repo: &str) -> (u16, String) {
        (200,json!({"total_count":1,"workflow_runs":[{"id":91,"head_sha":SHA,"check_suite_id":7,"repository":{"full_name":repo}}]}).to_string())
    }
    #[test]
    fn reruns_match_fixed_repository_suite_and_head_with_explicit_partial_outcomes() {
        let mut replies = steps();
        replies.extend([
            runs("ACME/test"),
            (200, pr().to_string()),
            (201, String::new()),
            (201, String::new()),
        ]);
        let (result, requests) = serve(replies, |origin| {
            rerun_at(
                &format!("{origin}/repos/acme/test"),
                3,
                SHA,
                true,
                Some("test"),
            )
        });
        assert_eq!(result.unwrap()["workflowRunIds"], json!([91]));
        assert!(
            requests[5]
                .target
                .contains(&format!("actions/runs?head_sha={SHA}"))
        );
        assert_eq!(
            requests[7].target,
            "/repos/acme/test/actions/runs/91/rerun-failed-jobs"
        );
        assert_eq!(
            requests[8].target,
            "/repos/acme/test/check-runs/81/rerequest"
        );
        assert!(
            requests[7..]
                .iter()
                .all(|r| r.method == "POST" && r.payload.is_null())
        );
        let mut foreign = steps();
        foreign.push(runs("another/repo"));
        let (result, requests) = serve(foreign, |origin| {
            rerun_at(
                &format!("{origin}/repos/acme/test"),
                3,
                SHA,
                true,
                Some("test"),
            )
        });
        assert!(result.is_err());
        assert!(requests.iter().all(|r| r.method == "GET"));
        let mut partial = steps();
        partial.extend([
            runs("acme/test"),
            (200, pr().to_string()),
            (201, String::new()),
            (503, String::new()),
        ]);
        let (result, requests) = serve(partial, |origin| {
            rerun_at(
                &format!("{origin}/repos/acme/test"),
                3,
                SHA,
                true,
                Some("test"),
            )
        });
        let error = result.unwrap_err().to_string();
        assert!(error.contains("/actions/runs/91/rerun-failed-jobs"));
        assert!(error.contains("/check-runs/81/rerequest"));
        assert_eq!(requests.len(), 9);
    }
}
