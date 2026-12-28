use super::*;
use crate::github::{
    badges::Outcome,
    service_test::serve,
    sidebar::{Answers, read_both},
};

fn pull(number: u64, state: &str, head: &str, repo: &str) -> Value {
    json!({"number":number,"title":format!("Change {number}"),"state":state,"isDraft":number == 8,
        "headRefName":head,"baseRefName":"main","headRefOid":"a".repeat(40),
        "headRepository":{"nameWithOwner":repo},"mergeable":"CONFLICTING",
        "statusCheckRollup":{"state":"SUCCESS"}})
}

fn answer(upstream: Value) -> Value {
    json!({"data":{"fork":{"nameWithOwner":"Me/app-fork","defaultBranchRef":{"name":"trunk"}},"upstream":upstream}})
}

/// What cards know about `me/app-fork`, whose list has `own`, with `team/app` as upstream.
fn cards(
    own: (u16, String),
    upstream: (u16, Value),
    linked: &[(String, u64)],
) -> (Reviews, Vec<crate::github::service_test::Request>) {
    let steps = vec![own, (upstream.0, upstream.1.to_string())];
    let (found, requests) = serve(steps, |server| {
        read_both(
            &format!("{server}/repos/me/app-fork"),
            Some(&format!("{server}/repos/team/app")),
            Some("test"),
            false,
            &[("patch-1".into(), None), ("docs".into(), None)],
            linked,
            &Answers::default(),
        )
    });
    (found.unwrap(), requests)
}

fn none() -> (u16, String) {
    (200, "[]".into())
}

#[test]
fn one_question_finds_the_forks_branches_and_linked_ones_in_the_original_project() {
    let upstream = json!({"nameWithOwner":"Team/App",
        // Another fork has a branch of that name too, and so has the original.
        "o0":{"nodes":[pull(30, "OPEN", "patch-1", "you/app"), pull(12, "OPEN", "patch-1", "me/app-fork"),
            pull(31, "OPEN", "patch-1", "team/app"), {"number":32,"headRepository":null}]},
        "c0":{"nodes":[pull(5, "CLOSED", "patch-1", "me/app-fork")]},
        "o1":{"nodes":[]},
        "c1":{"nodes":[pull(6, "MERGED", "docs", "me/app-fork"),
            // The fork's default branch goes on after it.
            pull(33, "MERGED", "trunk", "me/app-fork"), pull(7, "MERGED", "docs", "you/app")]},
        "l0":pull(8, "OPEN", "other", "you/app"),
        "l1":pull(9, "MERGED", "other", "you/app")});
    let linked = [
        ("team/app".to_owned(), 8),
        ("team/app".to_owned(), 9),
        ("gone/app".to_owned(), 10),
    ];
    let (found, requests) = cards(none(), (200, answer(upstream)), &linked);
    // The list of origin as ever, and one more question.
    let targets: Vec<_> = requests.iter().map(|r| &*r.target).collect();
    assert_eq!(
        targets,
        [
            "/repos/me/app-fork/pulls?state=open&per_page=100&page=1",
            "/graphql"
        ]
    );
    let asked = &requests[1].payload;
    let query = asked["query"].as_str().unwrap();
    assert!(!query.contains("patch-1") && !query.contains("team"));
    assert_eq!(asked["variables"]["b0"], "patch-1");
    assert_eq!(asked["variables"]["name"], "app");
    assert_eq!(asked["variables"]["forkName"], "app-fork");
    assert!(query.contains("l1:pullRequest(number:9)") && !query.contains("number:10"));

    assert_eq!(found.repo.as_deref(), Some("me/app-fork"));
    assert!(found.open.is_empty() && found.linked.is_empty() && found.badges.is_empty());
    let there = found.upstream.as_deref().unwrap();
    assert_eq!(there.repo.as_deref(), Some("team/app"));
    let numbers = |rows: &[PullRequest]| rows.iter().map(|row| row.number).collect::<Vec<_>>();
    assert_eq!(numbers(&there.open), [12]);
    let ended: Vec<_> = there
        .finished
        .iter()
        .map(|f| (f.pull.number, f.merged))
        .collect();
    assert_eq!(ended, [(5, false), (6, true)]);
    let standing: Vec<_> = there
        .linked
        .iter()
        .map(|l| (l.pull.number, l.standing))
        .collect();
    assert_eq!(standing, [(8, Standing::Draft), (9, Standing::Merged)]);
    assert_eq!(there.linked[1].commit, Some("a".repeat(40)));
    assert_eq!(
        (&*there.seen.open, &*there.seen.closed),
        (&[12, 8][..], &[5, 6, 33, 9][..])
    );
    assert!(!there.seen.all_open);
    assert_eq!(there.badges[&12].outcome, Outcome::Passing);
    assert!(there.badges[&12].conflicting);
}

#[test]
fn what_one_repository_does_not_tell_leaves_the_other_ones_cards() {
    // A renamed fork is asked for by its old name, and its pull requests have the new one.
    let upstream = json!({"nameWithOwner":"team/app",
        "o0":{"nodes":[pull(12, "OPEN", "patch-1", "me/app-fork")]},"l0":null});
    let mut reply = answer(upstream);
    reply["errors"] = json!([{"type":"NOT_FOUND","path":["upstream","l0"]},
        {"type":"FORBIDDEN","path":["upstream","o0","nodes",0,"statusCheckRollup"]}]);
    let renamed = (301, "{}".to_owned());
    let (found, _) = cards(renamed, (200, reply), &[("team/app".into(), 40)]);
    assert_eq!(found.repo.as_deref(), Some("me/app-fork"));
    assert_eq!(found.upstream.unwrap().open.len(), 1);

    let hidden = json!({"data":{"fork":null,"upstream":null},
        "errors":[{"type":"NOT_FOUND","path":["upstream"]}]});
    let moved = answer(json!({"nameWithOwner":"team/renamed",
        "o0":{"nodes":[pull(12, "OPEN", "patch-1", "me/app-fork")]}}));
    let own = json!([{"number":3,"title":"Mine","head":{"ref":"docs","sha":"a".repeat(40),
        "repo":{"full_name":"me/app-fork"}},"base":{"ref":"main","repo":{"full_name":"me/app-fork"}}}]);
    // The badges of origin's own are asked for as well.
    for unread in [(200, hidden), (200, moved), (500, json!({}))] {
        let steps = vec![
            (200, own.to_string()),
            (500, "{}".into()),
            (unread.0, unread.1.to_string()),
        ];
        let (found, _) = serve(steps, |server| {
            read_both(
                &format!("{server}/repos/me/app-fork"),
                Some(&format!("{server}/repos/team/app")),
                Some("test"),
                false,
                &[("docs".into(), None)],
                &[],
                &Answers::default(),
            )
        });
        let found = found.unwrap();
        assert_eq!(found.open.len(), 1);
        // Its name stays, so that a link to one of its pull requests is not taken for origin's.
        let there = found.upstream.unwrap();
        assert_eq!(there.repo.as_deref(), Some("team/app"));
        assert!(there.open.is_empty());
    }
}

#[test]
fn without_an_upstream_or_a_sign_in_nothing_more_is_asked() {
    for (upstream, token) in [(false, Some("test")), (true, None)] {
        let (found, requests) = serve(vec![none()], |server| {
            read_both(
                &format!("{server}/repos/me/app-fork"),
                upstream
                    .then(|| format!("{server}/repos/team/app"))
                    .as_deref(),
                token,
                false,
                &[("docs".into(), None)],
                &[],
                &Answers::default(),
            )
        });
        assert_eq!(requests.len(), 1);
        assert_eq!(found.unwrap().upstream.is_some(), upstream);
    }
}
