use super::*;
use crate::github::service_test::serve;
fn response(
    viewer: &str,
    owner_id: &str,
    project_id: &str,
    nodes: Value,
    next: Option<&str>,
) -> (u16, String) {
    (200,json!({"data":{"viewer":{"id":viewer},"repositoryOwner":{"id":owner_id,"__typename":"Organization","login":"aCme_org","projectV2":{"id":project_id,"number":7,"title":"운영","views":{"nodes":nodes,"pageInfo":{"hasNextPage":next.is_some(),"endCursor":next}}}}}}).to_string())
}
fn row() -> Value {
    json!({"id":"V1","number":1,"name":"할 일","layout":"TABLE_LAYOUT","filter":"private"})
}
#[test]
fn references_are_limited_to_positive_project_numbers_and_approved_host() {
    let expected = Request::list("Acme_org", "organization", 7, Some("gh.example:8443")).unwrap();
    let req = Request::resolve(
        " http://gh.example:8443/orgs/Acme_org/projects/7/views/4?itemId=5#x ",
        Some("GH.example:8443"),
    )
    .unwrap();
    assert!(req.matches(&expected));
    assert_eq!(req.view, Some(4));
    let bare = Request::resolve("Acme_org/07", Some("GH.example:8443")).unwrap();
    assert!(bare.matches(&expected));
    assert!(
        !Request::resolve("Acme_org/7", None)
            .unwrap()
            .matches(&expected)
    );
    assert!(
        !Request::resolve(
            "https://gh.example:8443/users/Acme_org/projects/7",
            Some("gh.example:8443")
        )
        .unwrap()
        .matches(&expected)
    );
    for bad in [
        "Acme_org#7",
        "7",
        "Acme_org/0",
        "_owner/7",
        "Acme_org/-4",
        "Acme_org/2147483648",
        "https://x@github.com/orgs/Acme_org/projects/7",
        "https://other.example/orgs/Acme_org/projects/7",
        "https://github.com/orgs/Acme_org/projects/7evil",
        "https://github.com/orgs/Acme_org/projects/7/items/4",
    ] {
        assert!(
            Request::resolve(bad, Some("gh.example:8443")).is_err(),
            "{bad}"
        );
    }
    assert_eq!(
        failure(Request::resolve("", None).err().unwrap())["error"]["reason"],
        "input_required"
    );
    assert_eq!(
        failure(Request::resolve(&"x".repeat(2049), None).err().unwrap())["error"]["reason"],
        "input_too_large"
    );
}
#[test]
fn list_projects_only_four_summary_fields_in_page_order_and_resolves_direct_view_links() {
    let r = Request::list("Acme_org", "organization", 7, None).unwrap();
    let mut second = row();
    second["id"] = "V2".into();
    second.as_object_mut().unwrap().remove("name");
    second.as_object_mut().unwrap().remove("number");
    let data = vec![
        response("U1", "O1", "P1", json!([]), None),
        response(
            "U1",
            "O1",
            "P1",
            json!([row(),null,{"id":"skip"}]),
            Some("c2"),
        ),
        response("U1", "O1", "P1", json!([second]), None),
        response("U1", "O1", "P1", json!([]), None),
    ];
    let (_, requests) = serve(data, |root| {
        let base = format!("{root}/api/v3/repos/account/checkout");
        let granted = pin(&base, Some("fake"), &r).unwrap();
        let list = read_at(&base, Some("fake"), &r, Some(&granted), || Ok(())).unwrap();
        assert_eq!(
            list,
            json!({"ok":true,"views":[{"id":"V1","layout":"TABLE_LAYOUT","name":"할 일","number":1},{"id":"V2","layout":"TABLE_LAYOUT","name":"","number":0}]})
        );
        let req = Request::resolve(
            "https://gh.example/orgs/Acme_org/projects/7/views/5",
            Some("gh.example"),
        )
        .unwrap();
        assert_eq!(
            read_at(&base, Some("fake"), &req, Some(&granted), || Ok(())).unwrap(),
            json!({"ok":true,"owner":"Acme_org","ownerType":"organization","number":7,"title":"운영","host":"gh.example","viewNumber":5})
        );
    });
    assert_eq!(requests.len(), 4);
    assert!(requests.iter().all(|r| r.target == "/api/graphql"));
    assert_eq!(requests[0].payload["variables"]["list"], false);
    assert_eq!(requests[2].payload["variables"]["after"], "c2");
    assert_eq!(requests[3].payload["variables"]["list"], false);
}
#[test]
fn replaced_owner_project_viewer_and_repeated_cursor_return_no_partial_views() {
    let req = Request::list("acme_org", "organization", 7, None).unwrap();
    for (user, owner, project, next) in [
        ("U2", "O1", "P1", None),
        ("U1", "O2", "P1", None),
        ("U1", "O1", "P2", None),
        ("U1", "O1", "P1", Some("loop")),
    ] {
        let data = vec![
            response("U1", "O1", "P1", json!([row()]), Some("loop")),
            response(user, owner, project, json!([row()]), next),
        ];
        let (result, requests) = serve(data, |root| {
            read_at(
                &format!("{root}/repos/account/checkout"),
                Some("fake"),
                &req,
                None,
                || Ok(()),
            )
        });
        assert!(result.is_err());
        assert_eq!(requests.len(), 2);
    }
}
