use super::*;
use crate::github::service_test::{serve, serve_raw};
use serde_json::json;

fn client(origin: &str) -> Composio {
    assert!(origin.starts_with("http://127.0.0.1:"));
    let mut c = Composio::new("local-project-key").unwrap();
    c.origin = Url::parse(&format!("{origin}/api/v3")).unwrap();
    c
}

fn page() -> Page<'static> {
    Page {
        limit: 5,
        cursor: Some("next+/="),
    }
}
fn ok(data: Value) -> (u16, String) {
    (200, data.to_string())
}

#[test]
fn discovers_but_does_not_execute_remote_tools() {
    let tool = json!({"slug":"MAIL_READ","toolkit":{"slug":"mail"},"input_parameters":{"id":{"type":"string"}}});
    let mut list = json!({"items":[{"slug":"mail","name":"Mail"}],"next_cursor":"abc"});
    let kits = ok(list.clone());
    list["items"] = json!([tool.clone()]);
    let (_, requests) = serve(vec![kits, ok(list), ok(tool.clone())], |origin| {
        let c = client(origin);
        let kits = c.toolkits(Some("mail & docs"), page()).unwrap();
        assert_eq!(kits.items[0]["slug"], "mail");
        assert_eq!(kits.next_cursor.as_deref(), Some("abc"));
        let tools = c.tools(Some("read docs"), Some("mail"), page()).unwrap();
        assert_eq!(tools.items[0]["slug"], "MAIL_READ");
        assert_eq!(c.tool("MAIL_READ").unwrap(), tool);
    });
    assert_eq!(requests.len(), 3);
    for r in &requests {
        assert_eq!(r.method, "GET");
        assert!(r.headers.contains("x-api-key: local-project-key"));
        assert!(!r.target.contains("local-project-key"));
        assert!(r.bytes.is_empty());
    }
    assert_eq!(
        requests[0].target,
        "/api/v3/toolkits?search=mail+%26+docs&limit=5&cursor=next%2B%2F%3D"
    );
    assert_eq!(
        requests[1].target,
        "/api/v3/tools?toolkit_versions=latest&query=read+docs&toolkit_slug=mail&limit=5&cursor=next%2B%2F%3D"
    );
    assert_eq!(
        requests[2].target,
        "/api/v3/tools/MAIL_READ?toolkit_versions=latest"
    );
}

#[test]
fn returns_only_connection_metadata_for_the_exact_named_user() {
    let user = "ops+fixture@example.invalid";
    let mut account = json!({"id":"ca_test","user_id":user,"status":"ACTIVE","toolkit":{"slug":"mail","token":"secret"},"experimental":{"account_type":"PRIVATE"},"state":{"val":{"oauth_token":"secret"}},"data":{"api_key":"secret"},"status_reason":"secret"});
    let page_reply = |a: &Value| ok(json!({"items":[a],"next_cursor":null}));
    let mut replies = vec![page_reply(&account)];
    account["user_id"] = "other".into();
    replies.push(page_reply(&account));
    account["user_id"] = user.into();
    account["experimental"]["account_type"] = "SHARED".into();
    replies.push(page_reply(&account));
    account.as_object_mut().unwrap().remove("user_id");
    replies.push(page_reply(&account));
    let (_, requests) = serve(replies, |origin| {
        let c = client(origin);
        let filtered = c.connections(user, page()).unwrap();
        assert_eq!(
            serde_json::to_value(filtered).unwrap(),
            json!({"items":[{"id":"ca_test","user_id":user,"status":"ACTIVE","toolkit":{"slug":"mail"}}],"next_cursor":null})
        );
        for _ in 0..2 {
            let err = c.connections(user, page()).err().unwrap();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            assert!(!err.to_string().contains("other"));
        }
        let err = c.connections(user, page()).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(!err.to_string().contains("secret"));
    });
    assert!(requests.iter().all(|r|r.target=="/api/v3/connected_accounts?user_ids=ops%2Bfixture%40example.invalid&account_type=PRIVATE&limit=5&cursor=next%2B%2F%3D"));
}

#[test]
fn never_prints_error_bodies_or_follows_redirects_and_rejects_invalid_selectors() {
    let replies = vec![
        (401, vec![], b"reflected-api-key".to_vec()),
        (
            302,
            vec![("Location".into(), "http://127.0.0.1:1/secret".into())],
            vec![],
        ),
        (200, vec![], br#"{"slug":"OTHER"}"#.to_vec()),
    ];
    let (_, requests) = serve_raw(replies, |origin| {
        let c = client(origin);
        let e = c.tools(None, None, page()).err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert!(!e.to_string().contains("reflected"));
        assert!(c.tool("MAIL_READ").unwrap_err().to_string().contains("302"));
        assert!(c.tool("MAIL_READ").is_err());
        assert!(c.tool("../execute").is_err());
        assert!(c.connections("first,second", page()).is_err());
        assert!(c.connections("", page()).is_err());
        assert!(c.tools(None, Some("mail,docs"), page()).is_err());
        assert!(
            c.toolkits(
                None,
                Page {
                    limit: 101,
                    cursor: None
                }
            )
            .is_err()
        );
        assert!(c.toolkits(Some(&"x".repeat(513)), page()).is_err());
        assert!(
            c.toolkits(
                None,
                Page {
                    limit: 1,
                    cursor: Some("a\nb")
                }
            )
            .is_err()
        );
    });
    assert_eq!(requests.len(), 3);
}

#[test]
fn creates_one_private_hosted_link_and_exposes_only_user_facing_fields() {
    let url = "https://connect.composio.dev/link/ln_fixture";
    let mut link = json!({
        "connected_account_id":"ca_fixture","expires_at":"2026-11-24T15:00:00Z",
        "redirect_url":url,"link_token":"private-raw-token","data":{"access_token":"private-secret"},
        "experimental":{"account_type":"PRIVATE"}
    });
    let mut replies = vec![(201, link.to_string())];
    link["experimental"]["account_type"] = "SHARED".into();
    replies.push((201, link.to_string()));
    link["experimental"]["account_type"] = "PRIVATE".into();
    link["redirect_url"] = "https://unexpected.invalid/link/private-secret".into();
    replies.push((201, link.to_string()));
    replies.push((403, "private-secret".into()));
    let (_, requests) = serve(replies, |origin| {
        let c = client(origin);
        let invoke = || c.connect_link("person@example.invalid", "ac_fixture");
        let result = serde_json::to_value(invoke().unwrap()).unwrap();
        assert_eq!(
            result,
            json!({"connected_account_id":"ca_fixture","expires_at":"2026-11-24T15:00:00Z","redirect_url":url})
        );
        for kind in [
            io::ErrorKind::InvalidData,
            io::ErrorKind::InvalidData,
            io::ErrorKind::PermissionDenied,
        ] {
            let err = invoke().err().unwrap();
            assert_eq!(err.kind(), kind);
            assert!(!err.to_string().contains("private-"));
        }
        assert!(c.connect_link("first,second", "ac_fixture").is_err());
        assert!(c.connect_link("first", "https://other.invalid").is_err());
    });
    assert_eq!(requests.len(), 4);
    for r in requests {
        assert_eq!(r.method, "POST");
        assert_eq!(r.target, "/api/v3/connected_accounts/link");
        assert!(r.headers.contains("content-type: application/json"));
        assert!(r.headers.contains("x-api-key: local-project-key"));
        assert_eq!(
            r.payload,
            json!({"user_id":"person@example.invalid","auth_config_id":"ac_fixture"})
        );
    }
}

#[test]
fn connect_links_require_the_hosted_https_link_path() {
    for url in [
        "http://connect.composio.dev/link/ln_a",
        "https://connect.composio.dev.example/link/ln_a",
        "https://connect.composio.dev@elsewhere.invalid/link/ln_a",
        "https://a@connect.composio.dev/link/ln_a",
        "https://connect.composio.dev:444/link/ln_a",
        "https://connect.composio.dev/link/",
        "https://connect.composio.dev/link/..",
        "https://connect.composio.dev/link/%2e%2e",
        "https://connect.composio.dev/link/ln_a?callback_url=https://elsewhere.invalid",
        "https://connect.composio.dev/link/ln_a#fragment",
    ] {
        assert!(!hosted_url(url));
    }
}

#[test]
fn disconnect_checks_owner_visibility_and_exact_id_before_removing_once() {
    let account = json!({"id":"ca_one","user_id":"user+one","status":"ACTIVE","toolkit":{"slug":"mail"},"experimental":{"account_type":"PRIVATE"}});
    let listing = |account: &Value| ok(json!({"items":[account],"next_cursor":null}));
    let mut replies = vec![listing(&account), ok(json!({"success":true}))];
    for (field, value) in [
        ("user_id", json!("other")),
        ("experimental", json!({"account_type":"SHARED"})),
        ("id", json!("ca_other")),
    ] {
        let mut other = account.clone();
        other[field] = value;
        replies.push(listing(&other));
    }
    replies.push(ok(json!({"items":[]})));
    replies.push(ok(json!({"items":[account,account]})));
    replies.push(ok(json!({"items":[account],"next_cursor":"more"})));
    for result in [
        ok(json!({"success":false})),
        ok(json!({"account_token":"fixture-secret"})),
        (403, "fixture-secret".into()),
    ] {
        replies.extend([listing(&account), result]);
    }
    let (_, requests) = serve(replies, |origin| {
        let c = client(origin);
        assert!(c.disconnect("invalid,user", "ca_one").is_err());
        assert!(c.disconnect("user+one", "../ca_one").is_err());
        let disconnect = || c.disconnect("user+one", "ca_one");
        disconnect().unwrap();
        for kind in [
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::NotFound,
            io::ErrorKind::InvalidData,
            io::ErrorKind::InvalidData,
            io::ErrorKind::InvalidData,
            io::ErrorKind::InvalidData,
            io::ErrorKind::PermissionDenied,
        ] {
            let error = disconnect().unwrap_err();
            assert_eq!(error.kind(), kind);
            assert!(!error.to_string().contains("fixture-secret"));
        }
    });
    let deletes = [1, 9, 11, 13];
    assert_eq!(requests.len(), 14);
    for (i, request) in requests.iter().enumerate() {
        assert!(request.headers.contains("x-api-key: local-project-key"));
        assert!(request.bytes.is_empty());
        if deletes.contains(&i) {
            assert_eq!(request.method, "DELETE");
            assert_eq!(request.target, "/api/v3/connected_accounts/ca_one");
        } else {
            assert_eq!(request.method, "GET");
            assert_eq!(
                request.target,
                "/api/v3/connected_accounts?user_ids=user%2Bone&account_type=PRIVATE&connected_account_ids=ca_one&limit=2"
            );
        }
    }
}

#[test]
fn paired_discovery_projects_bounded_fields_and_pins_private_users_and_toolkits() {
    use paired::Read;
    let entry = json!({"slug":"MAIL_READ","name":"Read mail","toolkit":{"slug":"mail"},
        "input_parameters":{"default":"secret"},"auth_config":{"key":"secret"},"owner":"other"});
    let account = json!({"id":"private-id","user_id":"chosen-user","toolkit":{"slug":"mail"},"status":"ACTIVE","data":{"token":"private"}});
    let mut wrong = account.clone();
    wrong["user_id"] = "forbidden".into();
    let answers = vec![
        ok(
            json!({"items":[{"slug":"mail","name":"Mail","secret":"private"}],"next_cursor":"opaque"}),
        ),
        ok(json!({"items":[entry]})),
        ok(entry.clone()),
        ok(json!({"items":[entry]})),
        ok(json!({"items":[account]})),
        ok(json!({"items":[wrong]})),
        ok(json!({"items":[{"slug":"mail","description":"local-project-key"}]})),
    ];
    let (_, requests) = serve(answers, |origin| {
        let api = client(origin);
        assert_eq!(
            api.read_for_runtime(Read::Apps(None, page())).unwrap(),
            json!({"items":[{"slug":"mail","name":"Mail"}],"next":"opaque"})
        );
        let tool = json!({"slug":"MAIL_READ","name":"Read mail","app":"mail"});
        assert_eq!(
            api.read_for_runtime(Read::App("mail", None, page()))
                .unwrap()["items"][0],
            tool
        );
        assert_eq!(api.read_for_runtime(Read::Tool("MAIL_READ")).unwrap(), tool);
        assert!(
            api.read_for_runtime(Read::App("other", None, page()))
                .is_err()
        );
        assert_eq!(
            api.read_for_runtime(Read::Accounts("chosen-user", page()))
                .unwrap(),
            json!({"items":[{"app":"mail","status":"ACTIVE"}],"next":null})
        );
        assert!(
            api.read_for_runtime(Read::Accounts("chosen-user", page()))
                .is_err()
        );
        assert!(api.read_for_runtime(Read::Apps(None, page())).is_err());
    });
    assert!(
        requests
            .iter()
            .all(|r| r.method == "GET" && r.bytes.is_empty())
    );
}
