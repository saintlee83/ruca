use super::*;
use crate::github::service_test::{Request, serve};

fn item() -> Value {
    json!({"id":42,"node_id":"PR_42","number":7,"state":"open","draft":false,"merged":false,
        "auto_merge":null,"head":{"sha":"a".repeat(40),"ref":"fix"},
        "base":{"sha":"b".repeat(40),"ref":"main","repo":{"full_name":"Owner/Repo"}}})
}

fn with(changes: &[(&str, Value)]) -> Value {
    let mut item = item();
    for (pointer, value) in changes {
        match item.pointer_mut(pointer) {
            Some(slot) => *slot = value.clone(),
            None => item[&pointer[1..]] = value.clone(),
        }
    }
    item
}

fn shown(item: &Value) -> Shown {
    Header {
        revision: Revision::from_item("owner/repo", 7, item).unwrap(),
        item: item.clone(),
        access: None,
    }
    .shown()
}

fn run(from: &Value, change: Change, replies: &[(u16, Value)]) -> (io::Result<()>, Vec<Request>) {
    let shown = shown(from);
    let steps = replies
        .iter()
        .map(|(status, body)| (*status, body.to_string()))
        .collect();
    let started = std::time::Instant::now();
    let (result, requests) = serve(steps, |origin| {
        shown.change_at(
            &format!("{origin}/repos/owner/repo"),
            Some("local-test"),
            change,
        )
    });
    assert_eq!(requests.len(), replies.len());
    // The server cannot record a surplus request. One would wait for the client's 30 second limit.
    assert!(started.elapsed() < Duration::from_secs(20));
    (result, requests)
}

fn writes(requests: &[Request]) -> usize {
    requests.iter().filter(|r| r.method != "GET").count()
}

fn graph(pull: Value) -> Value {
    json!({"data":{"result":{"pullRequest":pull}}})
}

const SQUASH: Change = Change::EnableAutoMerge(MergeStrategy::Squash);

/// Each change with the page it starts from, GitHub's answer to it and the page after it.
fn cases() -> Vec<(Change, Value, Value, Value)> {
    let closed = with(&[("/state", json!("closed"))]);
    let draft = with(&[("/draft", json!(true))]);
    let auto = with(&[("/auto_merge", json!({"merge_method":"squash"}))]);
    vec![
        (Change::Close, item(), closed.clone(), closed.clone()),
        (Change::Reopen, closed, item(), item()),
        (
            Change::Ready,
            draft,
            graph(json!({"id":"PR_42","isDraft":false})),
            item(),
        ),
        (
            SQUASH,
            item(),
            graph(json!({"id":"PR_42","autoMergeRequest":{"enabledAt":"today"}})),
            auto.clone(),
        ),
        (
            Change::DisableAutoMerge,
            auto,
            graph(json!({"id":"PR_42","autoMergeRequest":null})),
            item(),
        ),
    ]
}

#[test]
fn each_change_is_checked_and_sent_once_with_one_account() {
    for (change, from, answer, _) in cases() {
        let (result, requests) = run(&from, change, &[(200, from.clone()), (200, answer)]);
        result.unwrap();
        let sent = &requests[1];
        match change {
            Change::Close | Change::Reopen => {
                assert_eq!(
                    (&*sent.method, &*sent.target),
                    ("PATCH", "/repos/owner/repo/pulls/7")
                );
                let state = if change == Change::Close {
                    "closed"
                } else {
                    "open"
                };
                assert_eq!(sent.payload, json!({"state":state}));
            }
            _ => {
                assert_eq!((&*sent.method, &*sent.target), ("POST", "/graphql"));
                assert_eq!(sent.payload["variables"]["id"], "PR_42");
            }
        }
        if change == SQUASH {
            assert_eq!(
                sent.payload["variables"],
                json!({"id":"PR_42","sha":"a".repeat(40),"method":"SQUASH"})
            );
        }
        for request in &requests {
            assert!(request.headers.contains("authorization: bearer local-test"));
        }
    }
}

#[test]
fn a_pull_request_that_changed_since_the_page_was_read_is_never_written_to() {
    for (change, from, _, after) in cases() {
        let mut changed = vec![after];
        for (pointer, value) in [
            ("/id", json!(43)),
            ("/head/sha", json!("d".repeat(40))),
            ("/base/ref", json!("release")),
            ("/merged", json!(true)),
        ] {
            let mut now = from.clone();
            *now.pointer_mut(pointer).unwrap() = value;
            changed.push(now);
        }
        for now in changed {
            let (result, requests) = run(&from, change, &[(200, now)]);
            let error = result.unwrap_err().to_string();
            assert!(error.contains("nothing was sent"), "{change:?}: {error}");
            assert_eq!(writes(&requests), 0);
        }
    }
    // A moved base branch is not a different pull request.
    let moved = with(&[("/base/sha", json!("d".repeat(40)))]);
    let closed = with(&[("/state", json!("closed"))]);
    let (result, _) = run(&item(), Change::Close, &[(200, moved), (200, closed)]);
    result.unwrap();
}

#[test]
fn a_changed_origin_or_account_stops_before_any_request() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        crate::git::checked(crate::git::git(dir.path()).args(args).output().unwrap()).unwrap()
    };
    git(&["init", "-q"]);
    git(&["remote", "add", "origin", "https://github.com/other/repo"]);
    let close = || {
        let result = shown(&item()).change(dir.path(), Change::Close);
        result.unwrap_err().to_string()
    };
    assert!(close().contains("origin changed"));
    // This page has no account, so no selection can match it.
    git(&[
        "remote",
        "set-url",
        "origin",
        "https://github.com/owner/repo",
    ]);
    assert!(close().contains("account changed"));
    let signed_out = shown(&item()).change_at("http://127.0.0.1:9", None, Change::Close);
    assert_eq!(
        signed_out.unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn a_lost_reply_is_settled_by_reading_the_pull_request_and_never_sent_again() {
    for (change, from, _, after) in cases() {
        for (read, expected) in [
            ((200, after), None),
            ((200, from.clone()), Some("You can try again")),
            ((502, json!({})), Some("unknown whether")),
        ] {
            // A gateway error and an unreadable success both hide what GitHub did.
            for lost in [(502, json!({})), (200, json!({"data":{},"number":7}))] {
                let (result, requests) =
                    run(&from, change, &[(200, from.clone()), lost, read.clone()]);
                match expected {
                    None => result.unwrap(),
                    Some(text) => {
                        let error = result.unwrap_err().to_string();
                        assert!(error.contains(text), "{change:?}: {error}");
                    }
                }
                assert_eq!(writes(&requests), 1);
            }
        }
    }
}

#[test]
fn a_refusal_says_why_and_is_not_retried() {
    let closed = with(&[("/state", json!("closed"))]);
    let clean = with(&[("/mergeable_state", json!("clean"))]);
    let no = |kind: &str| json!({"data":{"result":null},"errors":[{"type":kind}]});
    for (change, from, refused, after, reason) in [
        (Change::Close, item(), (403, json!({})), item(), "HTTP 403"),
        (
            Change::Reopen,
            closed.clone(),
            (422, json!({})),
            closed,
            "branch may be deleted",
        ),
        (
            SQUASH,
            item(),
            (200, no("UNPROCESSABLE")),
            clean,
            "Use Merge instead of auto-merge",
        ),
        (
            SQUASH,
            item(),
            (200, no("UNPROCESSABLE")),
            item(),
            "does not allow this change",
        ),
        (
            SQUASH,
            item(),
            (200, no("FORBIDDEN")),
            item(),
            "denied access",
        ),
    ] {
        let replies = [(200, from.clone()), refused, (200, after)];
        let (result, requests) = run(&from, change, &replies);
        let error = result.unwrap_err().to_string();
        assert!(error.contains(reason), "{change:?}: {error}");
        assert_eq!(writes(&requests), 1);
    }
}

fn repo(changes: &[(&str, Value)]) -> Value {
    let mut repo = json!({"nameWithOwner":"Owner/Repo","viewerPermission":"WRITE",
        "viewerDefaultMergeMethod":"REBASE","autoMergeAllowed":true,"mergeCommitAllowed":true,
        "squashMergeAllowed":true,"rebaseMergeAllowed":true,
        "pullRequest":{"number":7,"headRefOid":"a".repeat(40),"state":"OPEN","isDraft":false,
            "mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","reviewDecision":null,
            "autoMergeRequest":null,"statusCheckRollup":null,"isMergeQueueEnabled":false,
            "baseRef":{"rules":{"nodes":[]}}}});
    for (pointer, value) in changes {
        *repo.pointer_mut(pointer).unwrap() = value.clone();
    }
    repo
}

const MERGE: &str = "/pullRequest/mergeStateStatus";

#[test]
fn the_merge_state_names_what_holds_the_merge_back() {
    let rollup = |state: &str| ("/pullRequest/statusCheckRollup", json!({"state":state}));
    let review = |state: &str| ("/pullRequest/reviewDecision", json!(state));
    let blocked = || (MERGE, json!("BLOCKED"));
    for (changes, state) in [
        (vec![], MergeState::Ready),
        (vec![rollup("FAILURE")], MergeState::ChecksFailed),
        (vec![rollup("PENDING")], MergeState::ChecksPending),
        (
            vec![blocked(), review("REVIEW_REQUIRED")],
            MergeState::ReviewRequired,
        ),
        (
            vec![blocked(), review("CHANGES_REQUESTED")],
            MergeState::ChangesRequested,
        ),
        (vec![(MERGE, json!("DIRTY"))], MergeState::Conflicts),
        (vec![(MERGE, json!("BEHIND"))], MergeState::Behind),
        (vec![blocked()], MergeState::Blocked),
        (
            vec![("/pullRequest/isMergeQueueEnabled", json!(true))],
            MergeState::Queue,
        ),
        (
            vec![
                ("/pullRequest/mergeable", json!("UNKNOWN")),
                (MERGE, json!("UNKNOWN")),
            ],
            MergeState::Checking,
        ),
    ] {
        assert_eq!(Status::from_repository(&repo(&changes)).state, state);
    }
}

#[test]
fn auto_merge_is_offered_only_where_the_repository_and_the_state_allow_it() {
    use MergeStrategy::{Merge, Rebase, Squash};
    let methods = |changes: &[(&str, Value)]| {
        let mut all = vec![(MERGE, json!("BLOCKED"))];
        all.extend_from_slice(changes);
        Status::from_repository(&repo(&all)).auto_methods
    };
    assert_eq!(methods(&[]), [Rebase, Squash, Merge]);
    assert_eq!(
        methods(&[("/rebaseMergeAllowed", json!(false))]),
        [Squash, Merge]
    );
    let rule = json!([{"type":"PULL_REQUEST","parameters":{"allowedMergeMethods":["SQUASH"]}}]);
    assert_eq!(
        methods(&[("/pullRequest/baseRef/rules/nodes", rule)]),
        [Squash]
    );
    for change in [
        ("/autoMergeAllowed", json!(false)),
        ("/autoMergeAllowed", Value::Null),
        ("/viewerPermission", json!("READ")),
        (MERGE, json!("CLEAN")),
        ("/pullRequest/mergeable", json!("CONFLICTING")),
        ("/pullRequest/isMergeQueueEnabled", json!(true)),
        (
            "/pullRequest/autoMergeRequest",
            json!({"enabledAt":"today"}),
        ),
    ] {
        assert!(
            methods(std::slice::from_ref(&change)).is_empty(),
            "{change:?}"
        );
    }
}

#[test]
fn the_allowed_merge_methods_are_known_in_every_state_with_the_default_first() {
    use MergeStrategy::{Merge, Rebase, Squash};
    let rules = |rules: Value| ("/pullRequest/baseRef/rules/nodes", rules);
    let linear = json!([{"type":"REQUIRED_LINEAR_HISTORY","parameters":null}]);
    let only = |methods: Value| json!([{"type":"PULL_REQUEST","parameters":{"allowedMergeMethods":methods}}]);
    for (changes, expected) in [
        (vec![], Some(vec![Rebase, Squash, Merge])),
        (
            vec![("/viewerDefaultMergeMethod", json!("MERGE"))],
            Some(vec![Merge, Squash, Rebase]),
        ),
        (
            vec![
                ("/rebaseMergeAllowed", json!(false)),
                ("/mergeCommitAllowed", json!(false)),
            ],
            Some(vec![Squash]),
        ),
        (vec![rules(linear)], Some(vec![Rebase, Squash])),
        (vec![rules(only(json!(["MERGE"])))], Some(vec![Merge])),
        (
            vec![
                rules(only(json!(["MERGE"]))),
                ("/mergeCommitAllowed", json!(false)),
            ],
            Some(vec![]),
        ),
        // One that GitHub does not tell about is not one it forbids.
        (vec![("/squashMergeAllowed", Value::Null)], None),
    ] {
        for state in ["CLEAN", "BLOCKED", "UNKNOWN"] {
            let mut changes = changes.clone();
            changes.push((MERGE, json!(state)));
            let status = Status::from_repository(&repo(&changes));
            assert_eq!(status.methods, expected, "{changes:?}");
        }
    }
}

#[test]
fn an_unfinished_merge_state_is_read_again_a_bounded_number_of_times() {
    let read = |replies: Vec<Value>| {
        let steps = replies
            .into_iter()
            .map(|repo| (200, json!({"data":{"repository":repo}}).to_string()))
            .collect();
        serve(steps, |origin| {
            let base = format!("{origin}/repos/owner/repo");
            shown(&item())
                .revision
                .merge_status_at(&base, Some("local-test"), Duration::ZERO)
        })
    };
    let unknown = repo(&[
        ("/pullRequest/mergeable", json!("UNKNOWN")),
        (MERGE, json!("UNKNOWN")),
    ]);
    let (status, requests) = read(vec![unknown.clone(), repo(&[])]);
    assert_eq!(
        (status.unwrap().state, requests.len()),
        (MergeState::Ready, 2)
    );
    let (status, requests) = read(vec![unknown; 5]);
    assert_eq!(
        (status.unwrap().state, requests.len()),
        (MergeState::Checking, 5)
    );
    for change in [
        ("/nameWithOwner", json!("other/repo")),
        ("/pullRequest/headRefOid", json!("d".repeat(40))),
        ("/pullRequest/state", json!("MERGED")),
    ] {
        assert!(read(vec![repo(&[change])]).0.is_err());
    }
}

#[test]
fn a_stacked_pull_request_gets_no_auto_merge_but_can_be_closed() {
    let stacked = with(&[("/stack", json!({"number":3}))]);
    let (result, requests) = run(&stacked, SQUASH, &[(200, stacked.clone())]);
    assert!(result.unwrap_err().to_string().contains("in a stack"));
    assert_eq!(writes(&requests), 0);
    let closed = with(&[("/state", json!("closed"))]);
    let replies = [(200, stacked.clone()), (200, closed)];
    let (result, requests) = run(&stacked, Change::Close, &replies);
    result.unwrap();
    assert_eq!(writes(&requests), 1);
}
