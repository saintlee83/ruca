use super::*;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    thread,
};

const SHA: &str = "3333333333333333333333333333333333333333";
const OTHER: &str = "4444444444444444444444444444444444444444";
fn pull(sha: &str) -> Value {
    json!({"number":7,"head":{"sha":sha}})
}
fn endpoint(segment: &str, page: u32) -> String {
    format!("/commits/{SHA}/{segment}?per_page=100&page={page}")
}
fn run(id: u64, status: &str, conclusion: Option<&str>) -> Value {
    json!({"id":id,"head_sha":SHA,"name":"Build","status":status,"conclusion":conclusion,
        "details_url":"https://example.test/jobs/1","check_suite":{"id":9}})
}
// An untrusted pagination Link cannot select the next credential destination.
fn fixture(steps: Vec<(String, Value)>, expected: Option<&str>) -> io::Result<Report> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let base = format!("http://{address}/repos/acme/test");
    let server = thread::spawn(move || {
        for (path, body) in steps {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            assert_eq!(first, format!("GET /repos/acme/test{path} HTTP/1.1\r\n"));
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                headers.push_str(&line.to_ascii_lowercase());
            }
            assert!(headers.contains("authorization: bearer fake-test-only\r\n"));
            let body = body.to_string();
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nLink: <http://127.0.0.1:1/wrong>; rel=\"next\"\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
        }
    });
    let result = observe(&base, 7, expected, Some("fake-test-only"));
    // If observation stopped before issuing a required request, wake accept so the assertion
    // reports the missing GET rather than hanging the test process.
    let _ = TcpStream::connect(address);
    server.join().unwrap();
    result
}

#[test]
fn a_reader_that_github_refuses_is_told_how_to_sign_in() {
    let read = |token: Option<&str>| {
        let steps = vec![(401, String::new())];
        let (result, _) = crate::github::service_test::serve(steps, |origin| {
            observe(&format!("{origin}/repos/acme/test"), 7, None, token)
        });
        result.err().unwrap()
    };
    assert!(crate::github::sign_in_helps(&read(None)));
    let refused = || drop(read(Some("s3cret-checks")));
    let ask_again = crate::accounts::gh_sign_in::tests::forgotten_after("s3cret-checks", refused);
    assert!(ask_again);
}

#[test]
fn pinned_pages_include_legacy_statuses_and_approval_without_a_run() {
    let mut runs: Vec<_> = (1..=100)
        .map(|id| run(id, "completed", Some("success")))
        .collect();
    runs[1] = run(2, "in_progress", None);
    runs[2] = run(3, "waiting", None);
    runs[3] = run(4, "completed", Some("cancelled"));
    runs[4] = run(5, "completed", Some("skipped"));
    let report=fixture(vec![
        ("/pulls/7".into(),pull(SHA)),
        (endpoint("check-runs",1),json!({"total_count":101,"check_runs":runs})),
        (endpoint("check-runs",2),json!({"total_count":101,"check_runs":[run(101,"completed",Some("neutral"))]})),
        (endpoint("status",1),json!({"sha":SHA,"total_count":2,"statuses":[{"id":31,"context":"Build","state":"error","target_url":"https://example.test/build"},{"id":33,"context":"lint","state":"pending"}]})),
        (endpoint("check-suites",1),json!({"total_count":2,"check_suites":[{"id":9,"head_sha":SHA,"conclusion":"action_required"},{"id":10,"head_sha":SHA,"conclusion":"action_required","app":{"name":"Actions"}}]})),
        ("/pulls/7".into(),pull(SHA))
    ],Some(SHA)).unwrap();
    assert_eq!(report.head_sha, SHA);
    assert_eq!(report.summary.total, 104);
    assert_eq!(report.summary.state, "failure");
    assert_eq!(
        (
            report.summary.passed,
            report.summary.failed,
            report.summary.pending,
            report.summary.neutral
        ),
        (97, 2, 4, 1)
    );
    assert_eq!(
        (report.summary.action_required, report.summary.cancelled),
        (1, 1)
    );
    assert_eq!(report.checks[100].id, 101);
    assert_eq!(report.checks[101].kind, "commit_status");
    assert_eq!(report.checks[103].name, "Actions #10");
}

#[test]
fn stale_heads_and_incomplete_collections_return_no_report() {
    let pr = || ("/pulls/7".to_owned(), pull(SHA));
    assert!(fixture(vec![pr()], Some(OTHER)).is_err());
    let end = vec![
        pr(),
        (
            endpoint("check-runs", 1),
            json!({"total_count":0,"check_runs":[]}),
        ),
        (
            endpoint("status", 1),
            json!({"total_count":0,"sha":SHA,"statuses":[]}),
        ),
        (
            endpoint("check-suites", 1),
            json!({"total_count":0,"check_suites":[]}),
        ),
    ];
    let mut current = end.clone();
    current.push(pr());
    assert_eq!(fixture(current, None).unwrap().summary.state, "none");
    let mut changed = end;
    changed.push(("/pulls/7".into(), pull(OTHER)));
    assert!(fixture(changed, None).is_err());
    let mut row = run(1, "completed", Some("success"));
    row["head_sha"] = OTHER.into();
    for value in [
        json!({"total_count":1,"check_runs":[row]}),
        json!({"total_count":1,"check_runs":[]}),
        json!({"total_count":1001,"check_runs":[]}),
        json!({"total_count":2,"check_runs":[run(1,"queued",None),run(1,"queued",None)]}),
    ] {
        assert!(fixture(vec![pr(), (endpoint("check-runs", 1), value)], None).is_err());
    }
    assert!(
        fixture(
            vec![
                pr(),
                (
                    endpoint("check-runs", 1),
                    json!({"total_count":0,"check_runs":[]})
                ),
                (
                    endpoint("status", 1),
                    json!({"total_count":0,"sha":OTHER,"statuses":[]})
                ),
            ],
            None
        )
        .is_err()
    );
    assert!(
        fixture(
            vec![
                pr(),
                (
                    endpoint("check-runs", 1),
                    json!({"total_count":2,"check_runs":[run(1,"queued",None)]})
                ),
                (
                    endpoint("check-runs", 2),
                    json!({"total_count":3,"check_runs":[run(2,"queued",None)]})
                ),
            ],
            None
        )
        .is_err()
    );
}
