use super::*;
use crate::github::service_test::{serve, serve_raw};
const SHA: &str = "1111111111111111111111111111111111111111";
fn selection() -> Selection<'static> {
    Selection {
        number: 3,
        commit: Some(SHA),
        check_run: Some(41),
        workflow_run: None,
        name: Some("build"),
        url: None,
    }
}
fn read_fixture(base: &str, selection: Selection<'_>) -> io::Result<Value> {
    let base = format!("{base}/repos/acme/test");
    read_at(
        &Api::open(&base, Some("fixture-only"), Duration::from_secs(25))?,
        selection,
    )
}
fn pr() -> Value {
    json!({"number":3,"head":{"sha":SHA}})
}
fn check() -> Value {
    json!({"id":41,"head_sha":SHA,"name":"build","status":"completed","conclusion":"failure","details_url":"https://github.com/acme/test/actions/runs/81/job/41","html_url":"https://github.com/acme/test/runs/41","check_suite":{"id":27},"app":{"slug":"github-actions"},"output":{"title":"Compile","summary":"one failure","text":"body","annotations_count":1}})
}
fn workflow() -> Value {
    json!({"id":81,"repository":{"full_name":"Acme/Test"},"check_suite_id":27,"head_sha":SHA})
}
fn job(id: u64, name: &str, failure: bool) -> Value {
    json!({"id":id,"run_id":81,"head_sha":SHA,"name":name,"status":"completed","conclusion":if failure{"failure"}else{"success"},"steps":[{"name":"compile","status":"completed","conclusion":"failure"}]})
}
fn ok(v: Value) -> (u16, String) {
    (200, v.to_string())
}

#[test]
fn reads_selected_check_annotations_steps_and_sanitized_log_with_head_pinned_twice() {
    let annotations = json!([{"path":"src/lib.rs","start_line":2,"end_line":3,"annotation_level":"failure","message":"compilation failed"}]);
    let (out, calls) = serve(
        vec![
            ok(pr()),
            ok(check()),
            ok(annotations),
            ok(workflow()),
            ok(json!({"jobs":[job(41,"build",true),job(42,"unselected",true)]})),
            (
                200,
                "before\r\n\x1b[31merror:\x1b[0m compilation\u{202e}\n".into(),
            ),
            ok(pr()),
        ],
        |base| read_fixture(base, selection()),
    );
    let out = out.unwrap();
    assert_eq!(out["name"], "build");
    assert_eq!(out["summary"], "one failure");
    assert_eq!(out["text"], "body");
    assert_eq!(
        out["annotations"][0],
        json!({"path":"src/lib.rs","startLine":2,"endLine":3,"annotationLevel":"failure","title":null,"message":"compilation failed","rawDetails":null})
    );
    assert_eq!(out["jobs"].as_array().unwrap().len(), 1);
    let j = &out["jobs"][0];
    assert_eq!(j["logTail"], "before\nerror: compilation\n");
    assert_eq!(j["logState"], "available");
    assert_eq!(
        j["steps"][0],
        json!({"name":"compile","status":"completed","conclusion":"failure","startedAt":null,"completedAt":null})
    );
    let targets = calls.iter().map(|r| r.target.as_str()).collect::<Vec<_>>();
    assert_eq!(
        targets,
        [
            "/repos/acme/test/pulls/3",
            "/repos/acme/test/check-runs/41",
            "/repos/acme/test/check-runs/41/annotations?per_page=20",
            "/repos/acme/test/actions/runs/81",
            "/repos/acme/test/actions/runs/81/jobs?per_page=100",
            "/repos/acme/test/actions/jobs/41/logs",
            "/repos/acme/test/pulls/3"
        ]
    );
    assert!(
        calls
            .iter()
            .all(|r| r.method == "GET" && r.headers.contains("authorization: bearer fixture-only"))
    );
}

#[test]
fn a_job_after_the_first_hundred_is_found_by_its_id_or_name() {
    let mut check = check();
    check["output"]["annotations_count"] = json!(0);
    // Two of the first jobs have the name of the one that was opened.
    let first: Vec<_> = (100..200)
        .map(|n| job(n, if n < 102 { "build" } else { "other" }, false))
        .collect();
    let first = ok(json!({"jobs":first}));
    let second = ok(json!({"jobs":[job(40,"test",true),job(41,"build",true)]}));
    let page = |call: &str| format!("/repos/acme/test/actions/runs/81/jobs?per_page=100{call}");
    let (out, calls) = serve(
        vec![
            ok(pr()),
            ok(check.clone()),
            ok(workflow()),
            first.clone(),
            second.clone(),
            (200, "it broke\n".into()),
            ok(pr()),
        ],
        |base| read_fixture(base, selection()),
    );
    let jobs = out.unwrap()["jobs"].take();
    assert_eq!(jobs.as_array().unwrap().len(), 1);
    assert_eq!(jobs[0]["logTail"], "it broke\n");
    assert_eq!(jobs[0]["steps"][0]["name"], "compile");
    assert_eq!(
        [&calls[3].target, &calls[4].target],
        [&page(""), &page("&page=2")]
    );

    let run = || Selection {
        check_run: None,
        workflow_run: Some(81),
        name: Some("test"),
        ..selection()
    };
    let (out, _) = serve(
        vec![
            ok(pr()),
            ok(workflow()),
            first.clone(),
            second,
            (200, "it broke\n".into()),
            ok(pr()),
        ],
        |base| read_fixture(base, run()),
    );
    let jobs = out.unwrap()["jobs"].take();
    assert_eq!(jobs.as_array().unwrap().len(), 1);
    assert_eq!(jobs[0]["name"], "test");

    // A job that ran again has another ID. The one of its name stands for it.
    let again = ok(json!({"jobs":[job(50,"lint",false),job(51,"test",false)]}));
    let (out, _) = serve(
        vec![
            ok(pr()),
            ok(check.clone()),
            ok(workflow()),
            first.clone(),
            again,
            ok(pr()),
        ],
        |base| {
            let name = Some("test");
            read_fixture(
                base,
                Selection {
                    name,
                    ..selection()
                },
            )
        },
    );
    let jobs = out.unwrap()["jobs"].take();
    assert_eq!(jobs.as_array().unwrap().len(), 1);
    assert_eq!(jobs[0]["id"], 51);

    // Late, the check shows without a further search.
    let (out, calls) = serve(
        vec![ok(pr()), ok(workflow()), first.clone(), ok(pr())],
        |base| {
            let base = format!("{base}/repos/acme/test");
            let api = Api::open(&base, Some("fixture-only"), Duration::from_secs(9))?;
            read_at(&api, run())
        },
    );
    assert!(out.is_ok());
    assert_eq!(calls.len(), 4);

    // The search has an end, and then shows the first jobs as before.
    let mut answers = vec![ok(pr()), ok(workflow())];
    answers.extend(std::iter::repeat_n(first, 10));
    answers.push(ok(pr()));
    let (out, calls) = serve(answers, |base| read_fixture(base, run()));
    assert_eq!(out.unwrap()["jobs"].as_array().unwrap().len(), 100);
    assert_eq!(calls[11].target, page("&page=10"));
    assert_eq!(calls.len(), 13);
}

#[test]
fn refuses_unrelated_heads_workflows_and_rechecks_pr_after_optional_sections() {
    let mut only = selection();
    only.check_run = None;
    only.workflow_run = Some(83);
    let (r, _) = serve(vec![ok(pr()), (404, "{}".into())], |b| {
        read_fixture(b, only)
    });
    assert!(r.is_err());
    let mut capture = check();
    capture["head_sha"] = json!("9999999999999999999999999999999999999999");
    let (r, calls) = serve(vec![ok(pr()), ok(capture)], |b| {
        read_fixture(b, selection())
    });
    assert!(r.is_err());
    assert_eq!(calls.len(), 2);
    let mut c = check();
    c["output"]["annotations_count"] = json!(0);
    let mut other = workflow();
    other["repository"]["full_name"] = json!("acme/private");
    let (r, _) = serve(vec![ok(pr()), ok(c.clone()), ok(other)], |b| {
        read_fixture(b, selection())
    });
    assert!(r.is_err());
    let mut j = job(41, "build", true);
    j["run_id"] = json!(50);
    let (r, _) = serve(
        vec![
            ok(pr()),
            ok(c.clone()),
            ok(workflow()),
            ok(json!({"jobs":[j]})),
        ],
        |b| read_fixture(b, selection()),
    );
    assert!(r.is_err());
    let mut changed = pr();
    changed["head"]["sha"] = json!("2222222222222222222222222222222222222222");
    let (r, _) = serve(
        vec![
            ok(pr()),
            ok(c),
            ok(workflow()),
            (403, "{}".into()),
            ok(changed),
        ],
        |b| read_fixture(b, selection()),
    );
    assert!(r.is_err());
}

#[test]
fn fallback_checks_permissions_and_caps_log_reads_per_report() {
    let items: Vec<_> = (1..=7).map(|n| job(n, "job", n != 7)).collect();
    let mut fallback = job(41, "build", true);
    fallback["run_id"] = json!(81);
    let mut steps = vec![
        ok(pr()),
        (
            403,
            json!({"message":"Resource not accessible by personal access token"}).to_string(),
        ),
        ok(fallback),
        ok(workflow()),
        ok(json!({"jobs":items})),
    ];
    steps.extend([
        (200, "".into()),
        (410, "expired".into()),
        (403, "{}".into()),
        (500, "{}".into()),
        (200, "z".into()),
        ok(pr()),
    ]);
    let (r, requests) = serve(steps, |b| read_fixture(b, selection()));
    let rows = r.unwrap()["jobs"].as_array().unwrap().clone();
    assert_eq!(
        rows.iter()
            .map(|r| r["logState"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "empty",
            "error",
            "error",
            "error",
            "available",
            "not_requested",
            "not_requested"
        ]
    );
    // Each reason has its own message. A server error has no reason to give.
    assert_eq!(
        rows[1..4]
            .iter()
            .map(|r| r["logError"].as_str())
            .collect::<Vec<_>>(),
        [Some("expired"), Some("denied"), None]
    );
    assert!(!requests.iter().any(|r| r.target.contains("annotations")));
    let (r, calls) = serve(
        vec![
            ok(pr()),
            (403, json!({"message":"Rate limited"}).to_string()),
        ],
        |b| read_fixture(b, selection()),
    );
    assert!(r.is_err());
    assert_eq!(calls.len(), 2);
}
#[test]
fn log_download_uses_an_independent_credential_free_request_and_rejects_redirect_chains() {
    for invalid in [
        "http://blob.blob.core.windows.net/log",
        "https://blob.core.windows.net.evil.invalid/log",
        "https://evil.invalid/log",
        "https://127.0.0.1/log",
        "https://token@job.actions.githubusercontent.com/log",
        "https://job.actions.githubusercontent.com:88/log",
    ] {
        assert!(
            signed_url(instance::PUBLIC, None, invalid).is_none(),
            "{invalid}"
        );
    }
    assert!(
        signed_url(
            instance::PUBLIC,
            None,
            "https://logs.blob.core.windows.net/job?sig=fixture"
        )
        .is_some()
    );
    let (status, calls) = serve_raw(
        vec![(
            302,
            vec![("Location".into(), "http://127.0.0.1/private".into())],
            vec![],
        )],
        |base| {
            fetch_signed_log(
                &crate::api::client().unwrap(),
                Url::parse(&format!("{base}/signed?sig=fixture")).unwrap(),
                Duration::from_secs(1),
            )
            .unwrap()
            .status()
        },
    );
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].headers.contains("authorization"));
    assert!(!calls[0].headers.contains("x-github-api-version"));
    assert!(
        actions_run_url(
            instance::PUBLIC,
            "acme/test",
            "https://github.com/other/test/actions/runs/81"
        )
        .is_none()
    );
}
#[test]
fn keeps_early_error_context_and_utf8_byte_limit() {
    let hidden = "good\x1b]0;title \x1b[31mERROR: hidden\x07 tail";
    assert_eq!(excerpt::tail(hidden), "good tail");
    let mut hidden_early = vec!["normal"; 250];
    hidden_early[15] = hidden;
    assert!(!excerpt::tail(&hidden_early.join("\n")).contains("… earlier errors …"));
    let mut s = vec!["normal"; 300];
    s[49] = "preceding";
    s[50] = "##[error] old failure";
    s[51] = "following";
    s[260] = "latest";
    let out = excerpt::tail(&s.join("\n"));
    for v in [
        "preceding",
        "old failure",
        "following",
        "… earlier errors …",
        "latest",
    ] {
        assert!(out.contains(v), "{v}");
    }
    assert!(out.lines().count() <= 131);
    let out = excerpt::tail(&format!("{}끝", "강".repeat(100_000)));
    assert!(out.len() <= 16384);
    assert!(out.ends_with("끝"));
    assert_eq!(
        excerpt::tail("a\t\u{202e}b\x1b]52;;discard\x07c\x1b[31md\x1b[0m"),
        "a\tbcd"
    );
}

#[test]
fn enterprise_log_redirects_and_inferred_workflows_use_exact_https_authorities() {
    let instance = "https://git.enterprise.invalid:8443";
    let blob = Some("https://logs.enterprise.invalid:9443");
    for raw in [
        "/signed/log?token=abc",
        "https://git.enterprise.invalid:8443/signed/abc",
        "https://logs.enterprise.invalid:9443/dir/signed.json?expires=123",
    ] {
        assert!(signed_url(instance, blob, raw).is_some(), "{raw}");
    }
    for raw in [
        "//other.invalid/path",
        "https://git.enterprise.invalid/signed/abc",
        "http://logs.enterprise.invalid:9443/x",
        "https://logs.enterprise.invalid/x",
        "https://logs.enterprise.invalid:9443.example/x",
        "https://log.blob.core.windows.net/foreign",
        "https://user@logs.enterprise.invalid:9443/log",
        "https://logs.enterprise.invalid:9443/log#fragment",
        "/\\other.invalid/path",
    ] {
        assert!(signed_url(instance, blob, raw).is_none(), "{raw}");
    }
    assert!(signed_url(instance, None, "https://logs.enterprise.invalid:9443/log").is_none());
    assert_eq!(
        actions_run_url(
            instance,
            "owner/repo",
            "https://git.enterprise.invalid:8443/Owner/Repo/actions/runs/77/job/1"
        ),
        Some(77)
    );
    assert_eq!(
        actions_run_url(
            instance,
            "owner/repo",
            "https://git.enterprise.invalid/owner/repo/actions/runs/77"
        ),
        None
    );
    assert_eq!(
        actions_run_url(
            instance,
            "owner/repo",
            "https://github.com/owner/repo/actions/runs/77"
        ),
        None
    );
}

#[test]
fn a_log_redirect_to_an_unknown_host_is_not_followed_and_the_token_stays_with_the_api() {
    let mut selected = check();
    selected["output"]["annotations_count"] = json!(0);
    let (out, calls) = crate::github::service_test::serve_at(
        |origin| {
            let body = |v: Value| (200, vec![], v.to_string().into_bytes());
            vec![
                body(pr()),
                body(selected),
                body(workflow()),
                body(json!({"jobs":[job(41,"build",true)]})),
                (
                    302,
                    vec![("Location".into(), format!("{origin}/elsewhere?sig=1"))],
                    vec![],
                ),
                body(pr()),
            ]
        },
        |base| read_fixture(base, selection()),
    );
    let job = &out.unwrap()["jobs"][0];
    assert_eq!(job["logState"], "error");
    assert!(job["logTail"].is_null() && job.get("logError").is_none());
    assert_eq!(calls.len(), 6);
    assert!(!calls.iter().any(|r| r.target.contains("elsewhere")));
}
