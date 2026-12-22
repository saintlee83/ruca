use super::*;
use crate::github::service_test::{Request, serve};
use serde_json::json;

const SHA: &str = "1111111111111111111111111111111111111111";
type Step = (u16, String);

fn ok(body: Value) -> Step {
    (200, body.to_string())
}
fn pr(sha: &str) -> Step {
    ok(json!({"number":7,"head":{"sha":sha}}))
}
fn job(id: u64, suite: u64, slug: &str, state: Option<&str>) -> Value {
    json!({"id":id,"head_sha":SHA,"name":"test","app":{"slug":slug},"check_suite":{"id":suite},
        "status":if state.is_some() {"completed"} else {"in_progress"},"conclusion":state})
}
/// What reading the checks of the pull request takes.
fn checks(jobs: &[Value]) -> Vec<Step> {
    vec![
        pr(SHA),
        ok(json!({"total_count":jobs.len(),"check_runs":jobs})),
        ok(json!({"total_count":0,"statuses":[],"sha":SHA})),
        ok(json!({"total_count":0,"check_suites":[]})),
        pr(SHA),
    ]
}
/// Run 90 + n belongs to suite n.
fn listed(suites: &[u64]) -> Step {
    let runs: Vec<_> = suites
        .iter()
        .map(|suite| {
            json!({"id":90 + suite,"head_sha":SHA,"check_suite_id":suite,
                "repository":{"full_name":"acme/test"}})
        })
        .collect();
    ok(json!({"total_count":runs.len(),"workflow_runs":runs}))
}
fn attempt(id: u64, attempt: u64) -> Value {
    json!({"id":id,"head_sha":SHA,"name":format!("CI {id}"),"run_attempt":attempt,
        "status":"completed","created_at":jiff::Timestamp::now().to_string()})
}
fn sent(status: u16) -> Step {
    (status, String::new())
}

fn run(steps: Vec<Step>, failed_only: bool) -> (io::Result<usize>, Vec<Request>) {
    let expected = steps.len();
    let begun = std::time::Instant::now();
    let (result, requests) = serve(steps, |origin| {
        let base = format!("{origin}/repos/acme/test");
        rerun(&base, 7, SHA, failed_only, Some("local-test"))
    });
    assert_eq!(requests.len(), expected);
    // The server cannot record a surplus request. One would wait for the client's 30 second limit.
    assert!(begun.elapsed() < Duration::from_secs(20));
    assert!(
        requests
            .iter()
            .all(|r| r.headers.contains("authorization: bearer local-test"))
    );
    (result, requests)
}
/// One failed run up to the write, then `after`.
fn one(after: Vec<Step>) -> (io::Result<usize>, Vec<Request>) {
    let mut steps = checks(&[job(1, 1, "github-actions", Some("failure"))]);
    steps.extend([listed(&[1]), ok(attempt(91, 1)), pr(SHA)]);
    steps.extend(after);
    run(steps, true)
}
fn posts(requests: &[Request]) -> Vec<&str> {
    requests
        .iter()
        .filter(|r| r.method != "GET")
        .map(|r| r.target.as_str())
        .collect()
}
const FAILED_JOBS: &str = "/repos/acme/test/actions/runs/91/rerun-failed-jobs";

#[test]
fn failed_and_all_choose_finished_actions_runs_and_send_each_once() {
    let jobs = [
        job(1, 1, "github-actions", Some("failure")),
        job(2, 1, "github-actions", Some("success")),
        job(3, 2, "github-actions", Some("success")),
        job(4, 3, "github-actions", Some("failure")),
        job(5, 3, "github-actions", None),
        job(6, 4, "other-service", Some("failure")),
    ];
    let mut steps = checks(&jobs);
    steps.extend([listed(&[1, 2, 3]), ok(attempt(91, 1)), pr(SHA), sent(201)]);
    let (result, requests) = run(steps, true);
    assert_eq!(result.unwrap(), 1);
    assert_eq!(posts(&requests), [FAILED_JOBS]);

    let mut steps = checks(&jobs);
    steps.extend([listed(&[1, 2, 3]), ok(attempt(91, 1)), ok(attempt(92, 4))]);
    steps.extend([pr(SHA), sent(201), sent(201)]);
    let (result, requests) = run(steps, false);
    assert_eq!(result.unwrap(), 2);
    assert_eq!(
        posts(&requests),
        [
            "/repos/acme/test/actions/runs/91/rerun",
            "/repos/acme/test/actions/runs/92/rerun"
        ]
    );
}

#[test]
fn a_changed_head_a_running_run_or_another_service_sends_nothing() {
    let other = "2".repeat(40);
    // The new head is noticed on the first read, and again just before the write.
    let mut steps = checks(&[]);
    for index in [0, 4] {
        steps[index] = pr(&other);
    }
    steps[2] = ok(json!({"total_count":0,"statuses":[],"sha":other}));
    let failed = job(1, 1, "github-actions", Some("failure"));
    let mut late = checks(std::slice::from_ref(&failed));
    late.extend([listed(&[1]), ok(attempt(91, 1)), pr(&other)]);
    for steps in [steps, late] {
        let (result, requests) = run(steps, true);
        assert!(result.unwrap_err().to_string().contains("new head commit"));
        assert!(posts(&requests).is_empty());
    }
    let mut running = attempt(91, 1);
    running["status"] = "in_progress".into();
    let mut hidden_jobs = checks(&[failed]);
    hidden_jobs.extend([listed(&[1]), ok(running)]);
    for steps in [
        hidden_jobs,
        checks(&[job(1, 1, "other-service", Some("failure"))]),
        checks(&[job(1, 1, "github-actions", None)]),
    ] {
        let (result, requests) = run(steps, true);
        assert!(result.unwrap_err().to_string().contains("Nothing was sent"));
        assert!(posts(&requests).is_empty());
    }
    let signed_out = rerun("http://127.0.0.1:1/repos/acme/test", 7, SHA, true, None);
    assert_eq!(
        signed_out.unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn a_lost_reply_is_settled_by_the_attempt_number_and_never_sent_again() {
    let (result, requests) = one(vec![sent(502), ok(attempt(91, 2))]);
    assert_eq!(result.unwrap(), 1);
    assert_eq!(posts(&requests), [FAILED_JOBS]);
    for (after, says) in [
        (
            ok(attempt(91, 1)),
            "still at attempt 1, so it was not rerun",
        ),
        (sent(500), "unknown whether CI 91 was rerun"),
    ] {
        let (result, requests) = one(vec![sent(502), after]);
        let error = result.unwrap_err().to_string();
        assert!(error.contains(says), "{error}");
        assert_eq!(posts(&requests), [FAILED_JOBS]);
    }
}

#[test]
fn missing_permission_an_old_run_and_a_running_one_are_different_messages() {
    let mut old = attempt(91, 1);
    old["created_at"] = "2020-01-01T00:00:00Z".into();
    let mut steps = checks(&[job(1, 1, "github-actions", Some("failure"))]);
    steps.extend([listed(&[1]), ok(old.clone()), pr(SHA), sent(403), ok(old)]);
    let (result, _) = run(steps, true);
    assert!(result.unwrap_err().to_string().contains("too old to rerun"));

    let (result, _) = one(vec![sent(403), ok(attempt(91, 1))]);
    let error = result.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("may write to Actions"));

    let (result, _) = one(vec![sent(403), ok(attempt(91, 2))]);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("already started again"), "{error}");
}

#[test]
fn an_old_run_does_not_stop_the_others_but_an_unknown_outcome_does() {
    let two = |after: Vec<Step>, first: Value| {
        let mut steps = checks(&[
            job(1, 1, "github-actions", Some("failure")),
            job(2, 2, "github-actions", Some("timed_out")),
        ]);
        steps.extend([listed(&[1, 2]), ok(first), ok(attempt(92, 1)), pr(SHA)]);
        steps.extend(after);
        run(steps, true)
    };
    let mut old = attempt(91, 1);
    old["created_at"] = "2020-01-01T00:00:00Z".into();
    let (result, requests) = two(vec![sent(403), ok(old.clone()), sent(201)], old);
    let error = result.unwrap_err().to_string();
    assert!(
        error.starts_with("1 of 2 reruns were confirmed."),
        "{error}"
    );
    assert_eq!(posts(&requests).len(), 2);

    let (result, requests) = two(vec![sent(502), sent(500)], attempt(91, 1));
    let error = result.unwrap_err().to_string();
    assert!(
        error.starts_with("0 of 2 reruns were confirmed."),
        "{error}"
    );
    assert_eq!(posts(&requests), [FAILED_JOBS]);
}
