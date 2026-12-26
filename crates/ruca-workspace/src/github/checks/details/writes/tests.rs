//! Exercise the actual request builder against a loopback repository.
use super::*;
use crate::github::service_test::{Reply, Request, serve_at};
use std::time::Duration;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const UPDATED: &str = "2026-01-15T10:00:00Z";

fn reply(value: Value) -> Reply {
    (200, vec![], serde_json::to_vec(&value).unwrap())
}
fn approved(kind: TargetKind) -> WriteTarget {
    WriteTarget {
        kind,
        repository: 31,
        actor: 79,
        item: matches!(kind, TargetKind::Issue(_) | TargetKind::Pull(_)).then_some(42),
    }
}
fn issue(repo: &str) -> Value {
    json!({"id":42,"number":7,"repository_url":repo,"state":"open","updated_at":UPDATED,
        "user":{"id":79},"title":"Issue title","body":"Text"})
}
fn pull() -> Value {
    json!({"id":42,"number":7,"node_id":"PR_42","head":{"sha":HEAD},"merged":false,
        "base":{"repo":{"id":31,"full_name":"Owner/Project"}},
        "state":"open","updated_at":UPDATED,"title":"Review","body":"Text"})
}
fn run(
    target: WriteTarget,
    change: Write<'_>,
    active: bool,
    replies: impl FnOnce(&str) -> Vec<Reply>,
) -> (io::Result<WriteReceipt>, Vec<Request>) {
    let path = |host: &str| format!("{host}/api/v3/repos/owner/project");
    let (result, requests) = serve_at(
        |host| {
            let repo = path(host);
            let mut steps = vec![
                reply(json!({"id":79,"login":"octocat"})),
                reply(json!({"id":31,"full_name":"Owner/Project","has_issues":true})),
            ];
            match target.kind {
                TargetKind::Issue(_) => steps.push(reply(issue(&repo))),
                TargetKind::Pull(_) => steps.push(reply(pull())),
                TargetKind::Create | TargetKind::Attachment => {}
            };
            steps.extend(replies(&repo));
            steps
        },
        |host| {
            let base = path(host);
            Api::open(&base, Some("fixture-only"), Duration::from_secs(4))
                .unwrap()
                .write_item(&target, change, || Ok(active))
        },
    );
    assert_eq!(requests[0].target, "/api/v3/user");
    assert_eq!(requests[1].target, "/api/v3/repos/owner/project");
    assert!(
        requests
            .iter()
            .all(|r| r.headers.contains("authorization: bearer fixture-only"))
    );
    (result, requests)
}

#[test]
fn creates_edits_and_comments_use_distinct_resources_and_verify_the_author() {
    let (created, requests) = run(
        approved(TargetKind::Create),
        Write::Create {
            title: "Issue title",
            body: "Text",
        },
        true,
        |repo| vec![reply(issue(repo))],
    );
    assert_eq!(
        created.unwrap(),
        WriteReceipt {
            object: 42,
            number: 7
        }
    );
    let post = &requests[2];
    assert_eq!(post.method, "POST");
    assert_eq!(post.target, "/api/v3/repos/owner/project/issues");
    assert_eq!(post.payload, json!({"title":"Issue title","body":"Text"}));
    let (edited, requests) = run(
        approved(TargetKind::Issue(7)),
        Write::Edit {
            updated: UPDATED,
            title: None,
            body: Some(""),
            open: Some(false),
        },
        true,
        |repo| {
            let mut saved = issue(repo);
            saved["state"] = "closed".into();
            saved["body"] = Value::Null;
            vec![reply(saved)]
        },
    );
    assert_eq!(edited.unwrap().object, 42);
    let patch = &requests[3];
    assert_eq!(patch.method, "PATCH");
    assert_eq!(patch.target, "/api/v3/repos/owner/project/issues/7");
    assert_eq!(patch.payload, json!({"body":"","state":"closed"}));
    for actor in [79, 80] {
        let (posted, requests) = run(
            approved(TargetKind::Issue(7)),
            Write::Comment { body: "hello" },
            true,
            |repo| {
                vec![reply(
                    json!({"user":{"id":actor},"id":97,"body":"hello","issue_url":format!("{repo}/issues/7")}),
                )]
            },
        );
        assert_eq!(posted.is_ok(), actor == 79);
        assert_eq!(
            requests[3].target,
            "/api/v3/repos/owner/project/issues/7/comments"
        );
        assert_eq!(requests[3].payload, json!({"body":"hello"}));
    }
}
#[test]
fn pr_review_reply_merge_and_edits_use_the_selected_commit_and_parent() {
    let pr = approved(TargetKind::Pull(7));
    let (edit, requests) = run(
        pr.clone(),
        Write::Edit {
            updated: UPDATED,
            title: Some("Renamed"),
            body: None,
            open: None,
        },
        true,
        |_| {
            let mut saved = pull();
            saved["title"] = "Renamed".into();
            vec![reply(saved)]
        },
    );
    assert_eq!(edit.unwrap().number, 7);
    assert_eq!(requests[3].target, "/api/v3/repos/owner/project/pulls/7");
    assert_eq!(requests[3].payload, json!({"title":"Renamed"}));
    let (review, requests) = run(
        pr.clone(),
        Write::Review {
            head: HEAD,
            path: "a.rs",
            line: 8,
            left: true,
            body: "check",
        },
        true,
        |repo| {
            vec![reply(json!({
                "id":71,"user":{"id":79},"body":"check","pull_request_url":format!("{repo}/pulls/7"),
                "commit_id":HEAD,"path":"a.rs","side":"LEFT","line":8
            }))]
        },
    );
    assert_eq!(review.unwrap().object, 71);
    assert_eq!(
        requests[3].target,
        "/api/v3/repos/owner/project/pulls/7/comments"
    );
    assert_eq!(
        requests[3].payload,
        json!({"body":"check","commit_id":HEAD,"path":"a.rs","line":8,"side":"LEFT"})
    );
    let (answer, requests) = run(
        pr.clone(),
        Write::Reply {
            head: HEAD,
            parent: 71,
            body: "ok",
        },
        true,
        |repo| {
            vec![
                reply(json!({"id":71,"pull_request_url":format!("{repo}/pulls/7")})),
                reply(
                    json!({"user":{"id":79},"id":72,"in_reply_to_id":71,"body":"ok","pull_request_url":format!("{repo}/pulls/7")}),
                ),
            ]
        },
    );
    assert_eq!(answer.unwrap().object, 72);
    assert_eq!(requests[3].method, "GET");
    assert_eq!(
        requests[3].target,
        "/api/v3/repos/owner/project/pulls/comments/71"
    );
    assert_eq!(
        requests[4].target,
        "/api/v3/repos/owner/project/pulls/7/comments/71/replies"
    );
    let (merged, requests) = run(pr, Write::Merge { head: HEAD }, true, |_| {
        vec![reply(json!({"merged":true,"sha":"b".repeat(40)}))]
    });
    assert_eq!(merged.unwrap().object, 42);
    assert_eq!(requests[3].method, "PUT");
    assert_eq!(
        requests[3].target,
        "/api/v3/repos/owner/project/pulls/7/merge"
    );
    assert_eq!(
        requests[3].payload,
        json!({"sha":HEAD,"merge_method":"merge"})
    );
}

#[test]
fn stale_author_repository_item_revision_or_revocation_fail_before_submission() {
    let pr = approved(TargetKind::Pull(7));
    let other = "c".repeat(40);
    for (target, change, active) in [
        (
            WriteTarget {
                actor: 1,
                ..pr.clone()
            },
            Write::Merge { head: HEAD },
            true,
        ),
        (
            WriteTarget {
                repository: 32,
                ..pr.clone()
            },
            Write::Merge { head: HEAD },
            true,
        ),
        (
            WriteTarget {
                item: Some(55),
                ..pr.clone()
            },
            Write::Merge { head: HEAD },
            true,
        ),
        (pr.clone(), Write::Merge { head: &other }, true),
        (pr.clone(), Write::Merge { head: HEAD }, false),
        (
            pr.clone(),
            Write::Edit {
                updated: "stale",
                title: Some("test"),
                body: None,
                open: None,
            },
            true,
        ),
        (
            pr.clone(),
            Write::Review {
                head: HEAD,
                path: "../outside",
                line: 1,
                left: false,
                body: "bad",
            },
            true,
        ),
        (
            approved(TargetKind::Issue(7)),
            Write::Merge { head: HEAD },
            true,
        ),
    ] {
        let (result, requests) = run(target, change, active, |_| vec![]);
        assert!(result.is_err());
        assert!(requests.iter().all(|r| r.method == "GET"));
    }
    let (reply_result, requests) = run(
        pr,
        Write::Reply {
            head: HEAD,
            parent: 5,
            body: "ok",
        },
        true,
        |repo| {
            vec![reply(
                json!({"id":5,"pull_request_url":format!("{repo}/pulls/8")}),
            )]
        },
    );
    assert!(reply_result.is_err());
    assert!(requests.iter().all(|r| r.method == "GET"));
}
#[test]
fn an_unconfirmed_result_is_never_retried_or_followed() {
    for behavior in 0..3 {
        let (result, requests) = run(
            approved(TargetKind::Issue(7)),
            Write::Edit {
                updated: UPDATED,
                title: Some("New"),
                body: None,
                open: None,
            },
            true,
            |repo| {
                let mut item = issue(repo);
                item["title"] = "New".into();
                item["id"] = json!(57);
                vec![match behavior {
                    0 => reply(item),
                    1 => (
                        307,
                        vec![("Location".into(), format!("{repo}/issues/8"))],
                        vec![],
                    ),
                    _ => (502, vec![], vec![]),
                }]
            },
        );
        assert!(result.is_err());
        assert_eq!(requests.iter().filter(|r| r.method == "PATCH").count(), 1);
    }
}

#[test]
fn comment_changes_require_the_original_owner_issue_and_reviewed_timestamp() {
    let comment = |repo: &str| json!({"issue_url":format!("{repo}/issues/7"),"user":{"id":79},"id":19,"body":"before","updated_at":UPDATED});
    let edit = Write::ChangeComment {
        id: 19,
        updated: UPDATED,
        body: Some("after"),
    };
    let (result, requests) = run(approved(TargetKind::Issue(7)), edit, true, |repo| {
        let mut saved = comment(repo);
        saved["body"] = json!("after");
        vec![reply(comment(repo)), reply(saved)]
    });
    assert_eq!(result.unwrap().object, 19);
    assert_eq!(requests[3].method, "GET");
    assert_eq!(
        requests[4].target,
        "/api/v3/repos/owner/project/issues/comments/19"
    );
    assert_eq!(requests[4].method, "PATCH");
    assert_eq!(requests[4].payload, json!({"body":"after"}));
    let remove = || Write::ChangeComment {
        id: 19,
        updated: UPDATED,
        body: None,
    };
    for field in ["id", "issue_url", "user", "updated_at"] {
        let (result, requests) = run(approved(TargetKind::Issue(7)), remove(), true, |repo| {
            let mut current = comment(repo);
            current[field] = match field {
                "id" => json!(21),
                "issue_url" => json!(format!("{repo}/issues/8")),
                "user" => json!({"id":18}),
                _ => json!("changed"),
            };
            vec![reply(current)]
        });
        assert!(result.is_err());
        assert!(requests.iter().all(|request| request.method == "GET"));
    }
    let (result, requests) = run(approved(TargetKind::Issue(7)), remove(), true, |repo| {
        vec![reply(comment(repo)), (204, vec![], vec![])]
    });
    assert_eq!(result.unwrap().object, 19);
    assert_eq!(requests[4].method, "DELETE");
    assert!(requests[4].bytes.is_empty());
}

#[test]
fn reviewer_edits_verify_membership_and_graph_writes_stay_on_the_matching_pull() {
    use crate::github::{MergeStrategy, manage::Change};
    let selection = || approved(TargetKind::Pull(7));
    let names = vec!["reviewer".into()];
    let action = || Write::Reviewers {
        head: HEAD,
        users: &names,
        teams: &[],
        add: true,
    };
    let (result, requests) = run(selection(), action(), true, |_| {
        vec![
            reply(pull()),
            reply(json!({})),
            reply(json!({"users":[{"login":"REVIEWER"}],"teams":[]})),
        ]
    });
    assert_eq!(result.unwrap().object, 42);
    assert_eq!(requests[4].method, "POST");
    assert_eq!(
        requests[4].target,
        "/api/v3/repos/owner/project/pulls/7/requested_reviewers"
    );
    assert_eq!(
        requests[4].payload,
        json!({"reviewers":["reviewer"],"team_reviewers":[]})
    );
    let (result, requests) = run(selection(), action(), true, |_| {
        let mut changed = pull();
        changed["head"]["sha"] = json!("a".repeat(40));
        vec![reply(changed)]
    });
    assert!(result.is_err());
    assert!(requests.iter().all(|r| r.method == "GET"));
    let (result, requests) = run(
        selection(),
        Write::Manage {
            head: HEAD,
            change: Change::Thread {
                node: "THREAD",
                resolved: true,
            },
        },
        true,
        |_| {
            vec![reply(
                json!({"data":{"node":{"id":"THREAD","pullRequest":{"id":"PR_43"}}}}),
            )]
        },
    );
    assert!(result.is_err());
    assert_eq!(requests[3].target, "/api/graphql");
    assert!(
        requests[3].payload["query"]
            .as_str()
            .unwrap()
            .starts_with("query(")
    );
    let (result, requests) = run(
        selection(),
        Write::Manage {
            head: HEAD,
            change: Change::AutoMerge {
                commit: HEAD,
                method: MergeStrategy::Squash,
            },
        },
        true,
        |_| {
            vec![
                reply(pull()),
                reply(
                    json!({"data":{"result":{"pullRequest":{"id":"PR_42","autoMergeRequest":{"enabledAt":"today"}}}}}),
                ),
            ]
        },
    );
    assert_eq!(result.unwrap().object, 42);
    assert_eq!(requests[4].target, "/api/graphql");
    assert_eq!(
        requests[4].payload["variables"],
        json!({"id":"PR_42","sha":HEAD,"method":"SQUASH"})
    );
}

#[test]
fn a_pull_request_in_a_stack_is_told_so_before_anything_is_sent() {
    use crate::github::{MergeStrategy, STACK_AUTO_MERGE, STACK_MERGE, manage::Change};
    let automatic = Change::AutoMerge {
        commit: HEAD,
        method: MergeStrategy::Merge,
    };
    for (write, why) in [
        (Write::Merge { head: HEAD }, STACK_MERGE),
        (
            Write::Manage {
                head: HEAD,
                change: automatic,
            },
            STACK_AUTO_MERGE,
        ),
    ] {
        let mut stacked = pull();
        stacked["stack"] = json!({"number":5,"position":2,"size":2});
        let steps = [
            json!({"id":79,"login":"octocat"}),
            json!({"id":31,"full_name":"Owner/Project"}),
            stacked,
        ];
        let (result, requests) = serve_at(
            |_| steps.map(reply).into(),
            |host| {
                let base = format!("{host}/api/v3/repos/owner/project");
                Api::open(&base, Some("fixture-only"), Duration::from_secs(4))
                    .unwrap()
                    .write_item(&approved(TargetKind::Pull(7)), write, || {
                        panic!("it is not to be sent")
                    })
            },
        );
        let refused = result.unwrap_err();
        assert_eq!(refused.to_string(), why);
        assert_eq!(refused.kind(), io::ErrorKind::Unsupported);
        assert!(requests.iter().all(|r| r.method == "GET"));
    }
}

#[test]
fn rerun_uses_only_failed_checks_for_the_selected_head_and_rechecks_before_submission() {
    let change = || Write::Rerun {
        head: HEAD,
        failed_only: true,
    };
    for moved in [false, true] {
        let (result, requests) = run(approved(TargetKind::Pull(7)), change(), true, |_| {
            let mut latest = pull();
            if moved {
                latest["head"]["sha"] = json!("b".repeat(40));
            }
            let mut replies = vec![
                reply(pull()),
                reply(json!({"total_count":2,"check_runs":[
                    {"id":12,"head_sha":HEAD,"name":"build","status":"completed","conclusion":"failure","app":{"slug":"external-ci"}},
                    {"id":13,"head_sha":HEAD,"name":"other","status":"completed","conclusion":"success","app":{"slug":"external-ci"}}
                ]})),
                reply(json!({"total_count":0,"statuses":[],"sha":HEAD})),
                reply(json!({"total_count":0,"check_suites":[]})),
                reply(pull()),
                reply(pull()),
                reply(latest),
            ];
            if !moved {
                replies.push((201, vec![], vec![]));
            }
            replies
        });
        assert_eq!(result.is_ok(), !moved);
        let sent = requests
            .iter()
            .filter(|r| r.method == "POST")
            .collect::<Vec<_>>();
        if moved {
            assert!(sent.is_empty());
        } else {
            assert_eq!(sent.len(), 1);
            assert_eq!(
                sent[0].target,
                "/api/v3/repos/owner/project/check-runs/12/rerequest"
            );
        }
    }
}

#[test]
fn paired_upload_uses_server_repository_id_and_generated_name_and_redacts_private_urls() {
    let request = uuid::Uuid::new_v4();
    let image = b"\x89PNG\r\n\x1a\nfixture";
    for (actor, suffix, ok) in [
        (79, "image-123", true),
        (79, "asset?token=unsafe", false),
        (79, "fixture-only", false),
        (91, "wrong", false),
    ] {
        let (receipt, posts) = serve_at(
            |_| {
                let mut rows = vec![
                    reply(json!({"id":actor,"login":"reviewer"})),
                    reply(json!({"id":31,"full_name":"owner/project"})),
                ];
                if actor == 79 {
                    rows.push(reply(json!({"url":format!("https://github.com/user-attachments/assets/{suffix}")})));
                }
                rows
            },
            |host| {
                let base = format!("{host}/repos/owner/project");
                let api = Api::open(&base, Some("fixture-only"), Duration::from_secs(4)).unwrap();
                api.upload(
                    &approved(TargetKind::Attachment),
                    request,
                    image.to_vec(),
                    &format!("{host}/upload"),
                    || Ok(()),
                )
            },
        );
        assert_eq!(receipt.is_ok(), ok);
        if actor != 79 {
            assert_eq!(posts.len(), 2);
            continue;
        }
        assert_eq!(posts[2].method, "POST");
        assert_eq!(
            posts[2].target,
            format!("/upload?name=image-{request}.png&content_type=image%2Fpng&repository_id=31")
        );
        assert_eq!(posts[2].bytes, image);
    }
}
