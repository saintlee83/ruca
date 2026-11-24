use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    thread,
};
const SHA: &str = "1111111111111111111111111111111111111111";
const MERGE: &str = "2222222222222222222222222222222222222222";
const MR: &str = "/api/v4/projects/local%2Ftarget/merge_requests/7";
fn pipeline(project: u64, commit: &str, branch: &str) -> Value {
    json!({"id":40,"project_id":project,"sha":commit,"ref":branch,"status":"running",
        "web_url":"https://untrusted.example/pipelines/other","unusedCredentials":"SECRET_FIXTURE"})
}
fn mr(p: Value) -> Value {
    json!({"id":910,"iid":7,"project_id":10,"target_project_id":10,"source_project_id":32,
        "sha":SHA,"diff_refs":{"head_sha":SHA},"web_url":"https://gitlab.com/local/target/-/merge_requests/7","head_pipeline":p})
}
fn job(id: u64, p: &Value) -> Value {
    json!({"id":id,"name":"tests","stage":"build","status":"failed","allow_failure":true,
        "pipeline":p,"commit":{"id":p["sha"]},"runner":{"token":"SECRET_FIXTURE"},"user":{"private_email":"SECRET_FIXTURE"},"trace":"SECRET_FIXTURE"})
}
type Step = (String, &'static str, Value);
fn step(path: &str, value: Value) -> Step {
    (path.into(), "", value)
}
fn fixture(steps: Vec<Step>, expected: Option<&str>) -> io::Result<Value> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    // Keep the port bound until the wakeup connection can no longer reach a different fixture.
    let _binding = listener.try_clone()?;
    let api = GitLab {
        instance: crate::gitlab::instance_origin("gitlab.com").unwrap(),
        client: api::client()?,
        base: Url::parse(&format!("http://{addr}/api/v4/projects/local%2Ftarget")).unwrap(),
        project: "local/target".into(),
        token: Some(HeaderValue::from_static("fake-gitlab-only")),
    };
    let incoming = thread::spawn(move || {
        for (path, extra, body) in steps {
            let (mut stream, _) = listener.accept().unwrap();
            let mut r = BufReader::new(&mut stream);
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
            let mut headers = String::new();
            loop {
                line.clear();
                assert!(r.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                };
                headers.push_str(&line.to_ascii_lowercase());
            }
            assert!(headers.contains("private-token: fake-gitlab-only\r\n"));
            assert!(!headers.contains("authorization:"));
            let body = body.to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        }
    });
    let outcome = api.mr_pipeline("!7", expected);
    // Wake an expected-but-missing request if the call returned early.
    let _ = TcpStream::connect(addr);
    incoming.join().unwrap();
    outcome
}
#[test]
fn source_fork_pipeline_pages_jobs_and_filters_private_fields_and_downstream_links() {
    let p = pipeline(32, SHA, "feature");
    let record = mr(p.clone());
    let base = "/api/v4/projects/32/pipelines/40";
    let first: Vec<_> = (1..=100).map(|id| job(id, &p)).collect();
    let mut bridge = job(200, &p);
    bridge["downstream_pipeline"] = json!({"id":332,"project_id":99,"status":"pending","web_url":"https://untrusted.example/foreign"});
    let mut finished = record.clone();
    finished["head_pipeline"]["status"] = "success".into();
    let result=fixture(vec![step(MR,record),step(base,p.clone()),
        (format!("{base}/jobs?per_page=100&page=1"),"X-Total: 101\r\nX-Total-Pages: 2\r\nX-Next-Page: 2\r\nLink: <http://127.0.0.1:1/other>; rel=\"next\"\r\n",json!(first)),
        (format!("{base}/jobs?per_page=100&page=2"),"X-Total: 101\r\nX-Next-Page: \r\n",json!([job(101,&p)])),
        step(&format!("{base}/bridges?per_page=100&page=1"),json!([bridge])),step(MR,finished)],Some(SHA)).unwrap();
    assert_eq!(result["jobs"].as_array().unwrap().len(), 101);
    assert_eq!(result["jobStatusCounts"]["failed"], 101);
    assert_eq!(result["jobs"][0]["allowFailure"], true);
    assert_eq!(result["pipeline"]["status"], "success");
    assert_eq!(result["pipeline"]["projectId"], 32);
    assert_eq!(result["bridges"][0]["downstream"]["status"], "pending");
    assert!(
        !result.to_string().contains("SECRET_FIXTURE")
            && !result.to_string().contains("untrusted.example")
    );
}
#[test]
fn merge_trains_pin_the_synthetic_revision_and_reject_different_refs_or_pipeline_owners() {
    let p = pipeline(10, MERGE, "refs/merge-requests/7/train");
    let record = mr(p.clone());
    let base = "/api/v4/projects/10/pipelines/40";
    let start = || {
        vec![
            step(MR, record.clone()),
            step(base, p.clone()),
            step(&format!("{base}/jobs?per_page=100&page=1"), json!([])),
            step(&format!("{base}/bridges?per_page=100&page=1"), json!([])),
        ]
    };
    let mut complete = start();
    complete.push(step(MR, record.clone()));
    let out = fixture(complete, Some(SHA)).unwrap();
    assert_eq!(out["pipeline"]["kind"], "merge_train");
    assert_eq!(out["pipeline"]["sha"], MERGE);
    assert_eq!(out["headSha"], SHA);
    assert!(fixture(vec![step(MR, record.clone())], Some(MERGE)).is_err());
    let mut changed = start();
    changed.push(step(MR, mr(pipeline(10, SHA, "main"))));
    assert!(fixture(changed, None).is_err());
    for other in [
        pipeline(99, SHA, "feature"),
        pipeline(32, MERGE, "refs/merge-requests/7/train"),
        pipeline(10, MERGE, "refs/merge-requests/6/merge"),
        pipeline(32, MERGE, "feature"),
    ] {
        assert!(fixture(vec![step(MR, mr(other))], None).is_err());
    }
    let none = mr(Value::Null);
    let out = fixture(vec![step(MR, none.clone()), step(MR, none)], Some(SHA)).unwrap();
    assert!(out["pipeline"].is_null());
    for (headers, items) in [
        ("X-Next-Page: 4\r\n", json!([])),
        ("X-Total: 3\r\nX-Next-Page: \r\n", json!([])),
        ("", json!([job(1, &p), job(1, &p)])),
        ("", json!([job(1, &pipeline(99, SHA, "other"))])),
    ] {
        assert!(
            fixture(
                vec![
                    step(MR, record.clone()),
                    step(base, p.clone()),
                    (format!("{base}/jobs?per_page=100&page=1"), headers, items)
                ],
                None
            )
            .is_err()
        );
    }
}
