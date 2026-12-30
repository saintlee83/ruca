use super::*;
use crate::github::service_test::serve;

fn item(n: u64, base: &str, head: &str, from: char, to: char) -> Value {
    json!({"number":n,"id":n+20,"state":"open","title":format!("Layer {n}"),"draft":false,
        "base":{"repo":{"full_name":"owner/repo","id":32},"ref":base,"sha":from.to_string().repeat(40)},
        "head":{"repo":{"full_name":"owner/repo","id":32},"ref":head,"sha":to.to_string().repeat(40)}})
}

fn review() -> (Revision, Value, Value) {
    let mut middle = item(4, "one", "two", 'b', 'c');
    middle["stack"] = json!({"number":8,"size":3,"position":2,"base":{"ref":"main"}});
    let first = item(1, "main", "one", 'a', 'b');
    let upper = item(7, "two", "three", 'c', 'd');
    let stack =
        json!({"number":8,"open":true,"base":{"ref":"main"},"pull_requests":[first,middle,upper]});
    let revision = Revision::from_item("owner/repo", 4, &middle).unwrap();
    (revision, middle, stack)
}

#[test]
fn the_review_includes_every_lower_pull_and_never_the_one_above() {
    let (revision, middle, stack) = review();
    let check = |stack: Value| {
        let (result, requests) = serve(
            vec![(200, middle.to_string()), (200, stack.to_string())],
            |root| {
                inspect(
                    &format!("{root}/repos/owner/repo"),
                    "fixture",
                    &revision,
                    Change::MergeThrough,
                )
            },
        );
        assert!(requests.iter().all(|r| r.method == "GET"));
        result
    };
    let (id, rows) = check(stack.clone()).unwrap();
    assert_eq!(id, Some(8));
    assert_eq!(
        rows.iter().map(|row| row.number).collect::<Vec<_>>(),
        [1, 4]
    );
    for (key, value) in [
        ("/pull_requests/0/draft", json!(true)),
        ("/pull_requests/0/head/sha", json!("e".repeat(40))),
        ("/pull_requests/0/head/repo/id", json!(33)),
        ("/pull_requests/0/number", json!(4)),
        ("/pull_requests/1/number", json!(7)),
        ("/base/ref", json!("elsewhere")),
    ] {
        let mut changed = stack.clone();
        *changed.pointer_mut(key).unwrap() = value;
        assert!(check(changed).is_err(), "{key}");
    }
}

#[test]
fn a_pending_merge_is_polled_without_a_second_write_and_queue_is_not_merged() {
    let (revision, _, _) = review();
    let uuid = uuid::Uuid::new_v4().to_string();
    let wait =
        json!({"status":"pending","details":{"uuid":uuid,"expected_head_sha":revision.head}});
    let (text, requests) = serve(
        vec![
            (202, wait.to_string()),
            (200, json!({"status":"enqueued"}).to_string()),
        ],
        |root| merge(&format!("{root}/repos/owner/repo"), "fixture", &revision),
    );
    assert!(text.unwrap().contains("queued"));
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "PUT");
    assert!(requests[0].target.ends_with("/pulls/4/merge-async"));
    assert_eq!(
        requests[0].payload,
        json!({"sha":revision.head,"merge_action":"default"})
    );
    assert_eq!(requests[1].method, "GET");
    assert!(
        requests[1]
            .target
            .ends_with(&format!("/merge-async/{uuid}"))
    );
}

#[test]
fn add_only_extends_the_reviewed_top_and_checks_the_answer() {
    for id in [None, Some(8)] {
        let reply = json!({"number":8,"open":true,"pull_requests":[{"number":1},{"number":4}]});
        let (result, requests) = serve(vec![(201, reply.to_string())], |root| {
            attach(&format!("{root}/repos/owner/repo"), "fixture", id, 1, 4)
        });
        assert!(result.unwrap().contains("stack #8"));
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "POST");
        let (url, ids) = if id.is_some() {
            ("/stacks/8/add", json!([4]))
        } else {
            ("/stacks", json!([1, 4]))
        };
        assert!(requests[0].target.ends_with(url));
        assert_eq!(requests[0].payload["pull_requests"], ids);
    }
}

#[test]
fn local_rebase_requires_the_reviewed_branch_order_and_the_selected_branch() {
    let (revision, _, stack) = review();
    let layers = stack_entries(&stack, 8)
        .unwrap()
        .iter()
        .map(Layer::read)
        .collect::<io::Result<Vec<_>>>()
        .unwrap();
    let plan = Plan {
        revision,
        account: Access::default(),
        path: PathBuf::new(),
        change: Change::RebaseLocal,
        stack: Some(8),
        layers,
        program: None,
    };
    let listed=plan.layers.iter().map(|row|json!({
        "name":row.head,"head":row.commit,"base":row.base_commit,
        "pr":{"url":format!("https://github.com/owner/repo/pull/{}",row.number),"number":row.number,"state":"OPEN"},
        "isCurrent":row.number==4,"isQueued":false,"isMerged":false
    })).collect::<Vec<_>>();
    let mut view = json!({"trunk":"main","currentBranch":"two","branches":listed});
    plan.same_local(&view).unwrap();
    view["branches"].as_array_mut().unwrap().swap(0, 2);
    assert!(plan.same_local(&view).is_err());
    view["branches"].as_array_mut().unwrap().swap(0, 2);
    view["currentBranch"] = json!("three");
    assert!(plan.same_local(&view).is_err());
}

#[test]
fn a_merged_prefix_is_never_proposed_a_second_time() {
    let (_, mut middle, mut stack) = review();
    stack["pull_requests"][0]["state"] = json!("closed");
    stack["pull_requests"][0]["merged_at"] = json!("2026-01-01T00:00:00Z");
    middle["base"]["ref"] = json!("main");
    stack["pull_requests"][1] = middle.clone();
    let revision = Revision::from_item("owner/repo", 4, &middle).unwrap();
    let (result, _) = serve(
        vec![(200, middle.to_string()), (200, stack.to_string())],
        |root| {
            inspect(
                &format!("{root}/repos/owner/repo"),
                "fixture",
                &revision,
                Change::MergeThrough,
            )
        },
    );
    let (_, layers) = result.unwrap();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].number, 4);
}
