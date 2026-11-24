use super::*;
use crate::github::service_test::{serve, serve_raw};
use std::{cell::Cell, net::TcpListener};
const SUBJECT: &str = "T001:C002:1770000000.000001";
fn thread() -> Thread {
    Thread::from_subject(SUBJECT).unwrap()
}
fn local(origin: &str) -> Slack {
    assert!(origin.starts_with("http://127.0.0.1:"));
    let mut s = Slack::new("local-slack-fixture").unwrap();
    s.base = Url::parse(&format!("{origin}/api/")).unwrap();
    s
}
fn ok(v: Value) -> (u16, String) {
    (200, v.to_string())
}
fn auth() -> Value {
    json!({"ok":true,"team_id":"T001","bot_id":"B001","user_id":"U001"})
}
fn channel() -> Value {
    json!({"ok":true,"channel":{"id":"C002","is_channel":true,"is_im":false,"is_archived":false,"is_shared":false,"is_ext_shared":false,"context_team_id":"T001","shared_team_ids":["T001"]}})
}
fn setup() -> Vec<(u16, String)> {
    vec![ok(auth()), ok(channel())]
}
fn post() -> Value {
    json!({"ok":true,"channel":"C002","ts":"1770000001.000002","message":{"type":"message","ts":"1770000001.000002","thread_ts":"1770000000.000001"}})
}
#[test]
fn owner_reply_and_reaction_target_the_exact_bound_item_and_return_receipts() {
    let mut steps = setup();
    steps.push(ok(post()));
    steps.extend(setup());
    steps.push(ok(json!({"ok":true})));
    steps.extend(setup());
    steps.push(ok(json!({"ok":false,"error":"already_reacted"})));
    let rechecks = Cell::new(0);
    let (_, requests) = serve(steps, |o| {
        let s = local(o);
        let t = thread();
        let ready = || {
            rechecks.set(rechecks.get() + 1);
            Ok(())
        };
        let receipt = s
            .deliver(&t, Action::Reply("Read <@U123> & <!channel>"), ready)
            .unwrap();
        assert_eq!(
            receipt,
            json!({"status":"posted","team":"T001","channel":"C002","threadTs":t.root,"timestamp":"1770000001.000002"})
        );
        assert_eq!(
            s.deliver(&t, Action::React("👍"), ready).unwrap()["status"],
            "added"
        );
        assert_eq!(
            s.deliver(&t, Action::React(":thumbsup:"), ready).unwrap()["status"],
            "already_added"
        );
    });
    assert_eq!(rechecks.get(), 3);
    for group in requests.chunks_exact(3) {
        assert_eq!(group[0].method, "POST");
        assert_eq!(group[0].target, "/api/auth.test");
        assert_eq!(group[1].method, "GET");
        assert_eq!(group[1].target, "/api/conversations.info?channel=C002");
        assert_eq!(group[2].method, "POST");
        assert!(group.iter().all(|r| {
            r.headers
                .contains("authorization: bearer local-slack-fixture")
                && !r.target.contains("token")
                && !r.payload.to_string().contains("fixture")
        }));
    }
    assert_eq!(requests[2].target, "/api/chat.postMessage");
    assert_eq!(
        requests[2].payload,
        json!({"channel":"C002","thread_ts":"1770000000.000001","text":"Read &lt;@U123&gt; &amp; &lt;!channel&gt;","mrkdwn":false,"parse":"none","link_names":false,"reply_broadcast":false,"unfurl_links":false,"unfurl_media":false})
    );
    assert_eq!(requests[5].target, "/api/reactions.add");
    assert_eq!(
        requests[5].payload,
        json!({"channel":"C002","timestamp":"1770000000.000001","name":"thumbsup"})
    );
}
#[test]
fn disallowed_bindings_and_channels_never_write() {
    for a in [
        "",
        "T001:C002",
        "T001:D002:1770000000.000001",
        "T001:C002:17701",
        "T001:C002:1770000000.000001:C003",
        "https://slack.example/thread",
    ] {
        assert!(Thread::from_subject(a).is_err());
    }
    for v in [
        json!({"ok":true,"team_id":"TOTHER","bot_id":"B001"}),
        json!({"ok":true,"team_id":"T001","user_id":"U003"}),
        json!({"ok":false,"error":"invalid_auth"}),
    ] {
        let (out, requests) = serve(vec![ok(v)], |o| {
            local(o).deliver(&thread(), Action::React("eyes"), || panic!())
        });
        assert!(out.is_err());
        assert_eq!(requests.len(), 1);
    }
    for (k, v) in [
        ("id", json!("COTHER")),
        ("context_team_id", json!("TOTHER")),
        ("is_ext_shared", true.into()),
        ("is_shared", true.into()),
        ("is_pending_ext_shared", true.into()),
        ("is_mpim", true.into()),
        ("is_archived", true.into()),
        ("is_shared", Value::Null),
        ("shared_team_ids", json!(["T001", "T002"])),
    ] {
        let mut data = channel();
        data["channel"][k] = v;
        let (out, req) = serve(vec![ok(auth()), ok(data)], |o| {
            local(o).deliver(&thread(), Action::React("eyes"), || panic!())
        });
        assert_eq!(out.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(req.len(), 2);
    }
    let (out, req) = serve(setup(), |o| {
        local(o).deliver(&thread(), Action::Reply("owner selected"), || {
            Err(invalid("trigger disabled"))
        })
    });
    assert!(out.unwrap_err().to_string().contains("trigger disabled"));
    assert_eq!(req.len(), 2);
    for action in [
        Action::Reply(""),
        Action::React("https://unrelated.invalid/x"),
        Action::React("thumbsup::skin-tone-7"),
    ] {
        assert!(
            local("http://127.0.0.1:1")
                .deliver(&thread(), action, || panic!())
                .is_err()
        );
    }
}
#[test]
fn disambiguates_200_errors_stale_receipts_and_unverified_writes() {
    let mut wrong = post();
    wrong["message"]["thread_ts"] = "1770000000.000777".into();
    let mut truncated = post();
    truncated["response_metadata"] = json!({"warnings":["message_truncated"]});
    for (last, expected) in [
        (ok(truncated), "unverified"),
        (
            ok(json!({"ok":false,"error":"missing_scope"})),
            "missing_scope",
        ),
        (
            ok(json!({"ok":false,"error":"thread_not_found"})),
            "thread_not_found",
        ),
        (ok(json!({"ok":false,"error":"fatal_error"})), "unverified"),
        (
            ok(json!({"ok":false,"error":"already_reacted"})),
            "unverified",
        ),
        (
            ok(json!({"ok":false,"error":"arbitrary user text private"})),
            "unverified",
        ),
        (ok(wrong), "unverified"),
        ((200, "not JSON".into()), "unverified"),
        ((503, "{}".into()), "unverified"),
    ] {
        let mut steps = setup();
        steps.push(last);
        let (out, requests) = serve(steps, |o| {
            local(o).deliver(&thread(), Action::Reply("private message text"), || Ok(()))
        });
        let error = out.unwrap_err().to_string();
        assert!(
            error.contains(expected)
                && !error.contains("local-slack-fixture")
                && !error.contains("private")
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.target == "/api/chat.postMessage")
                .count(),
            1
        );
    }
}
#[test]
fn rate_limits_and_redirects_report_without_retrying_or_forwarding_credentials() {
    let dest = TcpListener::bind("127.0.0.1:0").unwrap();
    dest.set_nonblocking(true).unwrap();
    for (status, headers, expected) in [
        (
            429,
            vec![("Retry-After".into(), "12".into())],
            "retry after 12 seconds",
        ),
        (
            307,
            vec![(
                "Location".into(),
                format!("http://{}/captured", dest.local_addr().unwrap()),
            )],
            "HTTP 307",
        ),
    ] {
        let mut steps = setup()
            .into_iter()
            .map(|(s, v)| (s, vec![], v.into_bytes()))
            .collect::<Vec<_>>();
        steps.push((status, headers, vec![]));
        let (out, req) = serve_raw(steps, |o| {
            local(o).deliver(&thread(), Action::React("eyes"), || Ok(()))
        });
        assert!(out.unwrap_err().to_string().contains(expected));
        assert_eq!(req.len(), 3);
    }
    assert_eq!(dest.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
}
