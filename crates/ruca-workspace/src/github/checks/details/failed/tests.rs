use super::*;
use crate::github::service_test::serve;
use serde_json::json;
use std::sync::atomic::Ordering;

const SHA: &str = "1111111111111111111111111111111111111111";

fn row(id: u64) -> Value {
    json!({"id":id,"run_id":81,"head_sha":SHA,"name":"test","status":"completed","conclusion":"failure","steps":[
        {"name":"Set up job","conclusion":"success","started_at":"2026-12-29T10:00:00Z","completed_at":"2026-12-29T10:00:01Z"},
        {"name":"Run https://ada:hunter2@git.example/x","conclusion":"failure","started_at":"2026-12-29T10:00:02Z","completed_at":"2026-12-29T10:00:05Z"},
        {"name":"Post checkout","conclusion":"success","started_at":"2026-12-29T10:00:05Z","completed_at":"2026-12-29T10:00:07Z"}]})
}

fn at(second: u32, line: &str) -> String {
    format!("2026-12-29T10:00:{second:02}.1234567Z {line}\r\n")
}

fn times() -> Option<(Timestamp, Timestamp)> {
    let time = |second: u32| format!("2026-12-29T10:00:{second:02}Z").parse().unwrap();
    Some((time(2), time(5)))
}

#[test]
fn the_failed_step_ends_the_log_and_not_what_the_job_cleaned_up_after_it() {
    let log = [
        "\u{feff}".to_owned() + &at(0, "Runner image"),
        at(2, "##[group]Run cargo test"),
        at(4, "\u{1b}[31mexpected 28,\u{202e} got 29\u{1b}[0m"),
        at(5, "##[error]Process completed with exit code 1."),
        at(5, "Post job cleanup."),
        at(6, "[command]git version"),
    ]
    .concat();
    let (read, calls) = serve(vec![(200, row(41).to_string()), (200, log)], |base| {
        let base = format!("{base}/repos/acme/test");
        let api = Api::open(&base, Some("fixture-only"), Duration::from_secs(25)).unwrap();
        of_job(&api, 41, SHA)
    });
    let read = read.unwrap();
    assert_eq!(read.step.as_deref(), Some("Run https://git.example/x"));
    let said = [
        "##[group]Run cargo test",
        "expected 28, got 29",
        "##[error]Process completed with exit code 1.",
    ];
    assert_eq!(read.lines, said);
    let targets: Vec<_> = calls.iter().map(|call| call.target.as_str()).collect();
    let [job, log] = ["", "/logs"].map(|end| format!("/repos/acme/test/actions/jobs/41{end}"));
    assert_eq!(targets, [job, log]);
}

#[test]
fn a_job_without_a_readable_log_says_why_and_nothing_is_asked_after_a_cancel() {
    let read = |replies: Vec<(u16, String)>, stopped: bool| {
        let (read, calls) = serve(replies, |base| {
            let base = format!("{base}/repos/acme/test");
            let mut api = Api::open(&base, Some("fixture-only"), Duration::from_secs(25)).unwrap();
            let stop = AtomicBool::new(false);
            stop.store(stopped, Ordering::Relaxed);
            api.stop = Some(&stop);
            of_job(&api, 41, SHA).map(|log| log.lines)
        });
        (read.unwrap_err().to_string(), calls.len())
    };
    let job = || (200, row(41).to_string());
    for (status, said) in [
        (410, "The GitHub job log has expired"),
        (404, "GitHub has no log of this job"),
        (403, "GitHub refused access to this job log"),
        (429, "GitHub job log is unavailable or too large"),
        (200, "The GitHub job log is empty"),
    ] {
        let replies = vec![job(), (status, String::new())];
        assert_eq!(read(replies, false), (said.to_owned(), 2));
    }
    let mut other = row(41);
    other["head_sha"] = "2".repeat(40).into();
    let moved = "GitHub returned data for a different head commit".to_owned();
    assert_eq!(read(vec![(200, other.to_string())], false), (moved, 1));
    let cancelled = "Reading from GitHub was cancelled".to_owned();
    assert_eq!(read(vec![], true), (cancelled, 0));
}

#[test]
fn no_known_secret_of_a_log_is_left_also_not_the_end_of_one_that_began_above() {
    // Put together here, so that no scanner takes this file for a leak.
    let long = "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8";
    let access = format!("AKIA{}", "ABCDEFGHIJKLMNOP");
    let secrets = [
        format!("GET https://ada:{long}@registry.example/pkg"),
        format!("https://registry.example/pkg?access_token={long}&page=2"),
        format!("> Authorization: Bearer {long}"),
        format!("{{\"headers\":{{\"authorization\":\"Basic {long}\"}}}}"),
        format!("AWS_ACCESS_KEY_ID={access}"),
        format!("  AWS_SECRET_ACCESS_KEY: {long}"),
        format!("export DB_PASSWORD='{long} {long}'"),
        format!("DATABASE_URL=postgres://ada:{long}@db.example/app"),
        format!("MAILER_KEY={long}"),
        format!("remote used ghp_{long}"),
        "-----BEGIN RSA PRIVATE KEY-----".to_owned(),
        long.to_owned(),
        long.to_owned(),
        "-----END RSA PRIVATE KEY-----".to_owned(),
        "NPM_TOKEN: ***".to_owned(),
    ];
    let mut log: String = secrets.iter().map(|line| at(3, line)).collect();
    log += &at(4, "expected 28, got 29");
    let shown = ending(&log, times());
    for part in [long, "a1B2", "7R8", "ABCDEFGH", "ada"] {
        assert!(!shown.contains(part), "{part} in {shown}");
    }
    for kept in ["registry.example/pkg", "db.example/app", "?access_token="] {
        assert!(shown.contains(kept), "{kept} in {shown}");
    }
    assert!(shown.ends_with("\nexpected 28, got 29"), "{shown}");

    // The key begins above the first of the last lines.
    let key = |line: &str| at(3, line);
    let mut log = key("-----BEGIN PRIVATE KEY-----");
    log += &key(long).repeat(20);
    log += &key("-----END PRIVATE KEY-----");
    log += &at(4, "a word of the test").repeat(LINES - 10);
    let shown = ending(&log, times());
    assert!(
        !shown.contains("a1B2") && shown.contains("[removed]"),
        "{shown}"
    );
}

#[test]
fn the_last_lines_are_kept_and_long_ones_are_cut() {
    let mut log: String = (0..700).map(|n| at(3, &format!("line {n}"))).collect();
    log += &at(4, &"é".repeat(3000));
    let shown = ending(&log, times());
    let lines: Vec<_> = shown.lines().collect();
    assert_eq!((lines.len(), lines[0]), (LINES, "line 551"));
    assert_eq!(lines[LINES - 1], "é".repeat(250) + "…");

    // A step that ran out of time has no error of its own.
    let log = at(1, "setup") + &at(3, "hangs") + &at(6, "cleanup");
    assert_eq!(ending(&log, times()), "hangs");

    // Without the times of a step, the last error ends what is shown.
    let log = at(1, "one") + &at(2, "##[error]two") + &at(3, "cleanup");
    assert_eq!(ending(&log, None), "one\n##[error]two");
    assert_eq!(ending("no times\nat all\n", times()), "no times\nat all");

    // A line that is cut where the look at the log begins goes as a whole.
    let long = format!("password={}", "x y".repeat(SCAN));
    assert_eq!(ending(&format!("{long}\nend"), None), "end");
    assert_eq!(ending(&long, None), "");
}
