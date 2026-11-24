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
