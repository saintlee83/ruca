use super::*;
use crate::github::service_test::serve;
fn viewer() -> Value {
    json!({"id":"U1","login":"Kim","url":"https://gh.example:7443/Kim"})
}
fn card_data(org: bool, n: u32) -> Value {
    let (ty, route, id, name) = if org {
        ("Organization", "orgs", "O1", "Acme")
    } else {
        ("User", "users", "U1", "Kim")
    };
    json!({"id":format!("P_{route}_{n}"),"number":n,"title":format!("계획 {n}"),"url":format!("https://gh.example:7443/{route}/{name}/projects/{n}"),"owner":{"__typename":ty,"id":id,"login":name}})
}
fn conn(rows: Value, after: Option<&str>) -> Value {
    json!({"nodes":rows,"pageInfo":{"hasNextPage":after.is_some(),"endCursor":after}})
}
fn response(field: &str, value: Value) -> (u16, String) {
    let mut who = viewer();
    who[field] = value;
    (200, json!({"data":{"viewer":who}}).to_string())
}
fn expected() -> Viewer {
    Viewer {
        id: "U1".into(),
        login: "kim".into(),
    }
}
#[test]
fn project_picker_follows_provider_order_and_caps_personal_org_and_nested_queries() {
    let personal = |start: u32| {
        (start..start + 20)
            .map(|i| card_data(false, i))
            .collect::<Vec<_>>()
    };
    let orgs = (1..=20)
        .map(|i| json!({"id":"O1","login":"Acme","projectsV2":{"nodes":[card_data(true,i)]}}))
        .collect::<Vec<_>>();
    let replies = vec![
        response("projectsV2", conn(json!(personal(1)), Some("p2"))),
        response("projectsV2", conn(json!(personal(21)), Some("unused"))),
        response("organizations", conn(json!(orgs), Some("ignored"))),
    ];
    let (result, calls) = serve(replies, |root| {
        list_at(
            &format!("{root}/api/v3/repos/acme/tool"),
            "gh.example:7443",
            Some("qa"),
            Some(&expected()),
            || Ok(()),
        )
    });
    let v = result.unwrap();
    assert!(v.get("partialFailures").is_none());
    let cards = v["projects"].as_array().unwrap();
    assert_eq!(cards.len(), 60);
    assert_eq!(cards[0]["source"], "viewer");
    assert_eq!(cards[39]["number"], 40);
    assert_eq!(cards[40]["source"], "org:Acme");
    assert_eq!(cards[59]["number"], 20);
    assert_eq!(cards[0].as_object().unwrap().len(), 8);
    assert_eq!(calls[1].payload["variables"]["after"], "p2");
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|r| r.target == "/api/graphql"));
}
#[test]
fn failed_organization_page_returns_only_reconfirmed_personal_cards_and_sanitized_warning() {
    let earlier = response("projectsV2", conn(json!([card_data(false, 1)]), None));
    let latest = response("projectsV2", conn(json!([card_data(false, 2)]), None));
    let (out, calls) = serve(
        vec![earlier, (403, "private provider response".into()), latest],
        |root| {
            list_at(
                &format!("{root}/repos/acme/tool"),
                "gh.example:7443",
                Some("qa"),
                Some(&expected()),
                || Ok(()),
            )
        },
    );
    let out = out.unwrap();
    assert_eq!(out["projects"].as_array().unwrap().len(), 1);
    assert_eq!(out["projects"][0]["number"], 2);
    assert_eq!(out["partialFailures"][0]["owner"], "*");
    assert!(!out.to_string().contains("private provider response"));
    assert_eq!(calls.len(), 3);
}
#[test]
fn swapped_actor_project_and_cross_host_links_discard_all_partial_cards() {
    let first = || response("projectsV2", conn(json!([card_data(false, 1)]), None));
    let mut other = viewer();
    other["id"] = "U2".into();
    other["organizations"] = conn(json!([]), None);
    let mut foreign = card_data(true, 1);
    foreign["owner"]["id"] = "O2".into();
    let mut escaped = card_data(true, 1);
    escaped["url"] = "https://other.invalid/orgs/Acme/projects/1".into();
    for err in [
        (200, json!({"data":{"viewer":other}}).to_string()),
        response(
            "organizations",
            conn(
                json!([{"id":"O1","login":"Acme","projectsV2":{"nodes":[foreign]}}]),
                None,
            ),
        ),
        response(
            "organizations",
            conn(
                json!([{"id":"O1","login":"Acme","projectsV2":{"nodes":[escaped]}}]),
                None,
            ),
        ),
    ] {
        let (v, calls) = serve(vec![first(), err], |root| {
            list_at(
                &format!("{root}/repos/acme/tool"),
                "gh.example:7443",
                Some("qa"),
                Some(&expected()),
                || Ok(()),
            )
        });
        assert!(v.is_err());
        assert_eq!(calls.len(), 2);
    }
}
