use super::*;
use crate::github::service_test::{serve, serve_raw};
fn ok(p: Value) -> (u16, String) {
    let mut project =
        json!({"id":"P","number":3,"title":"작업","url":"https://github.com/orgs/Acme/projects/3"});
    project
        .as_object_mut()
        .unwrap()
        .extend(p.as_object().unwrap().clone());
    (200,json!({"data":{"viewer":{"id":"U"},"repositoryOwner":{"id":"O","login":"Acme","__typename":"Organization","projectV2":project}}}).to_string())
}
fn conn(nodes: Value, next: Option<&str>) -> Value {
    json!({"nodes":nodes,"pageInfo":{"hasNextPage":next.is_some(),"endCursor":next}})
}
fn view(layout: &str) -> Value {
    json!({"id":"V2","number":2,"name":"운영","layout":layout})
}
fn view_config(layout: &str, fields: Value) -> Value {
    let mut v = view(layout);
    let m = v.as_object_mut().unwrap();
    m.insert("filter".into(), "is:open".into());
    m.insert("fields".into(), fields);
    ok_field_values(&mut v);
    v
}
fn ok_field_values(v: &mut Value) {
    v["project"] = json!({"id":"P"});
    v["groupByFields"] = conn(json!([]), None);
    v["sortByFields"] = conn(json!([]), None);
}
fn issue() -> Value {
    json!({"id":"ITEM","project":{"id":"P"},"type":"ISSUE","updatedAt":"today","content":{"__typename":"Issue","number":1,"state":"OPEN","title":"한글","body":"unrequested","repository":{"nameWithOwner":"Acme/private"}}, "fieldValues":{"pageInfo":{"hasNextPage":false},"nodes":[{"__typename":"ProjectV2ItemFieldNumberValue","field":{"id":"F"},"number":0},{"__typename":"ProjectV2ItemFieldTextValue","field":{"id":"T"},"text":"메모"}]}})
}
fn req() -> Request {
    Request::list("Acme", "organization", 3, None).unwrap()
}
fn id() -> Identity {
    Identity {
        viewer: "U".into(),
        owner: "O".into(),
        project: "P".into(),
    }
}
#[test]
fn default_view_and_items_follow_cursor_order_with_explicit_empty_filter_and_scoped_schema_fallback()
 {
    let bd = json!({"id":"B","number":1,"layout":"BOARD_LAYOUT","name":"board"});
    let ddl = json!({"errors":[{"extensions":{"code":"undefinedField","fieldName":"parent"}}]});
    let mut second = issue();
    second["id"] = "R".into();
    second["type"] = "REDACTED".into();
    let f1 = json!({"id":"F","name":"Count","dataType":"NUMBER"});
    let f2 = json!({"id":"T","name":"Note","dataType":"TEXT"});
    let first_view = view_config("TABLE_LAYOUT", conn(json!([f1]), Some("fields-2")));
    let extra = view_config("TABLE_LAYOUT", conn(json!([f2]), None));
    let inputs = vec![
        ok(json!({"views":conn(json!([bd]),Some("v2"))})),
        ok(json!({"views":conn(json!([view("TABLE_LAYOUT")]),None)})),
        ok(json!({"view":first_view})),
        ok(json!({"view":extra})),
        (200, ddl.to_string()),
        ok(
            json!({"items":{"totalCount":2,"nodes":[issue()],"pageInfo":{"hasNextPage":true,"endCursor":"item2"}}}),
        ),
        ok(json!({"items":{"totalCount":2,"nodes":[second],"pageInfo":{"hasNextPage":false}}})),
    ];
    let sel = Selector {
        query_override: Some(String::new()),
        ..Selector::default()
    };
    let (res, calls) = serve(inputs, |root| {
        read_at(
            &format!("{root}/api/v3/repos/org/repo"),
            Some("qa"),
            &req(),
            Some(&id()),
            &sel,
            || Ok(()),
        )
    });
    let r = res.unwrap();
    assert_eq!(r["ok"], true);
    let d = &r["data"];
    assert_eq!(d["selectedView"]["fields"].as_array().unwrap().len(), 2);
    assert_eq!(d["selectedView"]["filter"], "is:open");
    assert_eq!(d["parentFieldDropped"], true);
    assert_eq!(d["rows"][0]["fieldValuesByFieldId"]["F"]["number"], 0);
    assert_eq!(d["rows"][0]["content"]["body"], Value::Null);
    assert_eq!(d["rows"][1]["itemType"], "REDACTED");
    assert_eq!(d["rows"][1]["position"], 1);
    assert_eq!(d["rows"][1]["content"]["repository"], Value::Null);
    assert_eq!(d["rows"][1]["fieldValuesByFieldId"], json!({}));
    assert!(calls.iter().all(|r| r.target == "/api/graphql"));
    assert!(calls[4].payload["variables"].get("filter").is_none());
    assert!(
        !calls[4].payload["query"]
            .as_str()
            .unwrap()
            .contains("query:$filter")
    );
    assert!(
        calls[4].payload["query"]
            .as_str()
            .unwrap()
            .contains("parent{")
    );
    assert!(
        !calls[5].payload["query"]
            .as_str()
            .unwrap()
            .contains("parent{")
    );
    assert_eq!(calls[6].payload["variables"]["after"], "item2");
}
#[test]
fn selector_precedence_and_unknown_layout_count_reject_without_reading_rows() {
    let mut named = view("TABLE_LAYOUT");
    named["id"] = "named".into();
    named["number"] = 9.into();
    let mut second = view("CALENDAR_LAYOUT");
    second["name"] = "calendar".into();
    let read = vec![
        ok(json!({"views":conn(json!([named,second]),None)})),
        ok(json!({"view":view_config("CALENDAR_LAYOUT",conn(json!([]),None))})),
        ok(json!({"items":{"totalCount":34}})),
    ];
    let s = Selector {
        view_id: Some("V2".into()),
        view_name: Some("운영".into()),
        ..Selector::default()
    };
    let (res, calls) = serve(read, |root| {
        read_at(
            &format!("{root}/repos/other/repo"),
            Some("qa"),
            &req(),
            Some(&id()),
            &s,
            || Ok(()),
        )
    });
    let v = res.unwrap();
    assert_eq!(v["error"]["type"], "unsupported_layout");
    assert_eq!(v["totalCount"], 34);
    assert_eq!(calls[2].payload["operationName"], "RucaTableCount");
}
#[test]
fn large_and_changed_item_collections_cannot_return_a_partial_table() {
    let reads = || {
        vec![
            ok(json!({"views":conn(json!([view("TABLE_LAYOUT")]),None)})),
            ok(json!({"view":view_config("TABLE_LAYOUT",conn(json!([]),None))})),
        ]
    };
    let mut large = reads();
    large.push(ok(json!({"items":{"totalCount":501}})));
    let (res, _) = serve(large, |host| {
        read_at(
            &format!("{host}/repos/a/b"),
            Some("qa"),
            &req(),
            Some(&id()),
            &Selector::default(),
            || Ok(()),
        )
    });
    assert_eq!(res.unwrap()["totalCount"], 501);
    let mut data = reads();
    data.push(ok(json!({"items":{"totalCount":2,"nodes":[issue()],"pageInfo":{"hasNextPage":true,"endCursor":"x"}}})));
    data.push(ok(
        json!({"items":{"totalCount":2,"nodes":[issue()],"pageInfo":{"hasNextPage":false}}}),
    ));
    let (res, _) = serve(data, |host| {
        read_at(
            &format!("{host}/repos/a/b"),
            Some("qa"),
            &req(),
            Some(&id()),
            &Selector::default(),
            || Ok(()),
        )
    });
    assert!(res.is_err());
}

#[test]
fn an_older_schema_rejects_a_nonempty_filter_without_reading_unfiltered_items() {
    let replies=vec![ok(json!({"views":conn(json!([view("TABLE_LAYOUT")]),None)})),ok(json!({"view":view_config("TABLE_LAYOUT",conn(json!([]),None))})),(200,json!({"errors":[{"extensions":{"code":"argumentNotAccepted","name":"items","argumentName":"query"}}]}).to_string())];
    let (result, calls) = serve(replies, |host| {
        read_at(
            &format!("{host}/api/v3/repos/a/b"),
            Some("qa"),
            &req(),
            Some(&id()),
            &Selector::default(),
            || Ok(()),
        )
    });
    assert_eq!(
        failure(result.unwrap_err())["error"]["type"],
        "schema_drift"
    );
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].payload["variables"]["filter"], "is:open");
}
#[test]
fn only_an_open_project_this_account_and_token_may_change_is_editable() {
    let open = json!({"viewerCanUpdate":true,"closed":false});
    for (project, scopes, editable) in [
        (&open, None, true),
        (&open, Some("gist, project"), true),
        (&open, Some("repo, read:project"), false),
        (&open, Some(""), false),
        (&json!({"viewerCanUpdate":true,"closed":true}), None, false),
        (
            &json!({"viewerCanUpdate":false,"closed":false}),
            None,
            false,
        ),
        (&json!({}), None, false),
    ] {
        let mut config = project.clone();
        config["view"] = view_config("BOARD_LAYOUT", conn(json!([]), None));
        let replies = [
            json!({"views":conn(json!([view("BOARD_LAYOUT")]),None)}),
            config,
            json!({"items":{"totalCount":0,"nodes":[],"pageInfo":{"hasNextPage":false}}}),
        ]
        .map(|reply| {
            let (status, body) = ok(reply);
            let header = scopes.map(|s| ("X-OAuth-Scopes".to_owned(), s.to_owned()));
            (status, Vec::from_iter(header), body.into_bytes())
        });
        let (result, _) = serve_raw(replies.into(), |root| {
            let base = format!("{root}/repos/other/repo");
            read_at(
                &base,
                Some("qa"),
                &req(),
                Some(&id()),
                &Selector::default(),
                || Ok(()),
            )
        });
        let result = result.unwrap();
        assert_eq!(
            result["data"]["project"]["editable"], editable,
            "{project} {scopes:?} {result}"
        );
    }
}
