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

fn run(from: &Value, change: &Change, replies: &[(u16, Value)]) -> (io::Result<()>, Vec<Request>) {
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
        let (result, requests) = run(&from, &change, &[(200, from.clone()), (200, answer)]);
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
            let (result, requests) = run(&from, &change, &[(200, now)]);
            let error = result.unwrap_err().to_string();
            assert!(error.contains("nothing was sent"), "{change:?}: {error}");
            assert_eq!(writes(&requests), 0);
        }
    }
    // A moved base branch is not a different pull request.
    let moved = with(&[("/base/sha", json!("d".repeat(40)))]);
    let closed = with(&[("/state", json!("closed"))]);
    let (result, _) = run(&item(), &Change::Close, &[(200, moved), (200, closed)]);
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
    assert!(close().contains("neither origin nor upstream"));
    // This page has no account, so no selection can match it.
    git(&[
        "remote",
        "set-url",
        "origin",
        "https://github.com/owner/repo",
    ]);
    assert!(close().contains("account changed"));
    let signed_out = shown(&item()).change_at("http://127.0.0.1:9", None, &Change::Close);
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
                    run(&from, &change, &[(200, from.clone()), lost, read.clone()]);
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
        let (result, requests) = run(&from, &change, &replies);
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
            "mergeQueueEntry":null,
            "baseRef":{"target":{"oid":"c".repeat(40)},"rules":{"nodes":[]}}}});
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
            shown(&item()).revision.merge_status_at(
                &base,
                Some("local-test"),
                false,
                Duration::ZERO,
            )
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
    let mut queued = unknown.clone();
    let (at, entry) = place("MQE_a");
    *queued.pointer_mut(at).unwrap() = entry;
    let (status, requests) = read(vec![queued]);
    assert!(status.unwrap().queued.is_some() && requests.len() == 1);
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
    // Whether it conflicts is waited for also while a review is missing.
    let review = ("/pullRequest/reviewDecision", json!("REVIEW_REQUIRED"));
    let computing = repo(&[review.clone(), ("/pullRequest/mergeable", json!("UNKNOWN"))]);
    let conflict = repo(&[review, ("/pullRequest/mergeable", json!("CONFLICTING"))]);
    let status = read(vec![computing, conflict]).0.unwrap();
    assert_eq!(status.state, MergeState::ReviewRequired);
    assert_eq!(status.conflicting, Some(true));
    assert_eq!(status.base_tip, Some("c".repeat(40)));
}

#[test]
fn a_stacked_pull_request_gets_no_auto_merge_but_can_be_closed() {
    let stacked = with(&[("/stack", json!({"number":3}))]);
    let (result, requests) = run(&stacked, &SQUASH, &[(200, stacked.clone())]);
    assert!(result.unwrap_err().to_string().contains("in a stack"));
    assert_eq!(writes(&requests), 0);
    let closed = with(&[("/state", json!("closed"))]);
    let replies = [(200, stacked.clone()), (200, closed)];
    let (result, requests) = run(&stacked, &Change::Close, &replies);
    result.unwrap();
    assert_eq!(writes(&requests), 1);
}

const QUEUE: (&str, Value) = ("/pullRequest/isMergeQueueEnabled", Value::Bool(true));
const JOIN: Change = Change::MergeWhenReady(None);
const JOIN_BY_AUTO_MERGE: Change = Change::MergeWhenReady(Some(MergeStrategy::Rebase));

fn place(entry: &str) -> (&'static str, Value) {
    let entry = json!({"id":entry,"position":3,"state":"AWAITING_CHECKS"});
    ("/pullRequest/mergeQueueEntry", entry)
}

fn leave() -> Change {
    Change::LeaveQueue {
        entry: "MQE_a".into(),
    }
}

/// What GitHub's GraphQL says about a pull request of a branch with a merge queue.
fn queue(changes: &[(&str, Value)]) -> (u16, Value) {
    let mut all = vec![QUEUE];
    all.extend_from_slice(changes);
    (200, json!({"data":{"repository":repo(&all)}}))
}

#[test]
fn merge_when_ready_is_offered_where_a_queue_can_still_take_the_pull_request() {
    let offered = |changes: &[(&str, Value)]| {
        let mut all = vec![QUEUE];
        all.extend_from_slice(changes);
        Status::from_repository(&repo(&all)).when_ready
    };
    let review = || ("/pullRequest/reviewDecision", json!("REVIEW_REQUIRED"));
    let no_auto = || ("/autoMergeAllowed", json!(false));
    assert_eq!(offered(&[]), Some(JOIN_BY_AUTO_MERGE));
    assert_eq!(offered(&[review()]), Some(JOIN_BY_AUTO_MERGE));
    assert_eq!(offered(&[no_auto()]), Some(JOIN));
    // Nothing would wait for the review.
    assert_eq!(offered(&[no_auto(), review()]), None);
    for change in [
        ("/viewerPermission", json!("READ")),
        ("/pullRequest/isMergeQueueEnabled", json!(false)),
        ("/pullRequest/mergeable", json!("CONFLICTING")),
        ("/pullRequest/isDraft", json!(true)),
        (
            "/pullRequest/autoMergeRequest",
            json!({"enabledAt":"today"}),
        ),
        place("MQE_a"),
    ] {
        assert_eq!(offered(std::slice::from_ref(&change)), None, "{change:?}");
    }
    let status = Status::from_repository(&repo(&[QUEUE, place("MQE_a")]));
    let queued = status.queued.unwrap();
    assert_eq!(
        (&*queued.entry, queued.position, &*queued.state),
        ("MQE_a", Some(3), "AWAITING_CHECKS")
    );
}

#[test]
fn the_queue_takes_and_gives_back_exactly_the_pull_request_that_was_shown() {
    let auto = graph(json!({"id":"PR_42","autoMergeRequest":{"enabledAt":"today"}}));
    let before = [(200, item()), queue(&[]), (200, auto)];
    let (result, requests) = run(&item(), &JOIN_BY_AUTO_MERGE, &before);
    result.unwrap();
    assert_eq!(
        requests[2].payload["variables"],
        json!({"id":"PR_42","sha":"a".repeat(40),"method":"REBASE"})
    );
    // The direct ways carry an ID of their own, which the answer repeats. The mock cannot,
    // so the pull request is asked instead of believing it.
    let no_auto = ("/autoMergeAllowed", json!(false));
    let (without, with) = (queue(&[no_auto]), queue(&[place("MQE_a")]));
    for (change, before, after, sent) in [
        (JOIN, without.clone(), with.clone(), "enqueuePullRequest("),
        (leave(), with, without, "dequeuePullRequest("),
    ] {
        let ack = json!({"data":{"result":{"clientMutationId":"other"}}});
        let replies = [(200, item()), before, (200, ack), (200, item()), after];
        let (result, requests) = run(&item(), &change, &replies);
        result.unwrap();
        let payload = &requests[2].payload;
        assert!(payload["query"].as_str().unwrap().contains(sent));
        assert_eq!(payload["variables"]["id"], "PR_42");
        if change == JOIN {
            assert_eq!(payload["variables"]["head"], "a".repeat(40));
        }
        let mutations = requests.iter().filter(|request| {
            let query = request.payload["query"].as_str();
            query.is_some_and(|query| query.starts_with("mutation"))
        });
        assert_eq!(mutations.count(), 1);
    }
}

#[test]
fn a_queue_that_is_not_as_it_was_shown_is_never_written_to() {
    let no_auto = || ("/autoMergeAllowed", json!(false));
    for (change, now) in [
        // It joined, or auto-merge would now wait where the page said it joins at once.
        (JOIN, queue(&[no_auto(), place("MQE_a")])),
        (JOIN, queue(&[])),
        // The branch lost its queue: auto-merge would merge with a method nobody chose.
        (
            JOIN_BY_AUTO_MERGE,
            queue(&[("/pullRequest/isMergeQueueEnabled", json!(false))]),
        ),
        (
            JOIN_BY_AUTO_MERGE,
            queue(&[("/pullRequest/mergeable", json!("CONFLICTING"))]),
        ),
        (leave(), queue(&[])),
        (leave(), queue(&[place("MQE_b")])),
    ] {
        let (result, requests) = run(&item(), &change, &[(200, item()), now]);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("nothing was sent"), "{change:?}: {error}");
        assert_eq!(requests.len(), 2);
    }
}

#[test]
fn a_lost_answer_of_the_queue_is_settled_by_its_entry() {
    let no_auto = || ("/autoMergeAllowed", json!(false));
    let (without, with) = (queue(&[no_auto()]), queue(&[place("MQE_a")]));
    let merged = with_merged();
    for (change, before, replies, expected) in [
        (
            JOIN,
            &without,
            vec![(200, item()), without.clone()],
            Some("You can try again"),
        ),
        (JOIN, &without, vec![(200, merged.clone())], None),
        (
            JOIN,
            &without,
            vec![(200, item()), (502, json!({}))],
            Some("unknown whether"),
        ),
        (
            leave(),
            &with,
            vec![(200, item()), with.clone()],
            Some("You can try again"),
        ),
        // The queue was faster.
        (
            leave(),
            &with,
            vec![(200, merged)],
            Some("this change was not made"),
        ),
    ] {
        let mut all = vec![(200, item()), before.clone(), (502, json!({}))];
        all.extend(replies);
        let (result, _) = run(&item(), &change, &all);
        match expected {
            None => result.unwrap(),
            Some(text) => {
                let error = result.unwrap_err().to_string();
                assert!(error.contains(text), "{change:?}: {error}");
            }
        }
    }
    let no = json!({"data":{"result":null},"errors":[{"type":"UNPROCESSABLE"}]});
    let all = [
        (200, item()),
        without.clone(),
        (200, no),
        (200, item()),
        without,
    ];
    let error = run(&item(), &JOIN, &all).0.unwrap_err().to_string();
    assert!(
        error.contains("required checks may not be finished"),
        "{error}"
    );
}

fn with_merged() -> Value {
    with(&[("/merged", json!(true)), ("/state", json!("closed"))])
}
