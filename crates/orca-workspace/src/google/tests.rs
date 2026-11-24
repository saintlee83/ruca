use super::*;
use crate::github::service_test::{Request, serve, serve_raw};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::net::TcpListener;

fn client(origin: &str) -> Google {
    assert!(origin.starts_with("http://127.0.0.1:"));
    let mut g = Google::new("local-fixture-token").unwrap();
    g.test_origin = Some(origin.to_owned());
    g
}
fn reply(v: Value) -> (u16, String) {
    (200, v.to_string())
}
fn url(r: &Request) -> Url {
    Url::parse(&format!("http://localhost{}", r.target)).unwrap()
}
fn param(r: &Request, name: &str) -> Option<String> {
    url(r)
        .query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}
fn page() -> Page<'static> {
    Page {
        limit: 7,
        cursor: Some("+/= next"),
    }
}

#[test]
fn reads_cover_six_services_with_escaped_inputs_and_page_tokens() {
    let mut replies = vec![
        json!({"messages":[{"id":"mail-1"}],"nextPageToken":"next"}),
        json!({"id":"mail-1"}),
        json!({"id":"mail-1"}),
        json!({"labels":[]}),
        json!({"items":[]}),
        json!({"items":[]}),
        json!({"id":"ev1"}),
        json!({"files":[]}),
        json!({"id":"folder"}),
        json!({"documentId":"doc"}),
        json!({"spreadsheetId":"sheet"}),
        json!({"range":"'QA/Tab'!A1:B3","values":[[1]]}),
        json!({"connections":[]}),
        json!({}),
        json!({"results":[]}),
    ]
    .into_iter()
    .map(reply)
    .collect::<Vec<_>>();
    replies.push(reply(
        json!({"id":"root-real","mimeType":"application/vnd.google-apps.folder"}),
    ));
    let (_, req) = serve(replies, |origin| {
        let g = client(origin);
        assert_eq!(
            g.gmail_list(Some("from:qa@example.test & subject:(a/b)"), page())
                .unwrap()["nextPageToken"],
            "next"
        );
        g.gmail_get("mail-1", false).unwrap();
        g.gmail_get("mail-1", true).unwrap();
        g.gmail_labels().unwrap();
        g.calendars(page()).unwrap();
        g.events(
            "qa@example.test",
            Some("2026-01-02T00:00:00+09:00"),
            None,
            page(),
        )
        .unwrap();
        g.event("primary", "ev1").unwrap();
        g.drive_list(Some("folder"), Some("q'u\\x"), page())
            .unwrap();
        g.drive_file("folder").unwrap();
        g.document("doc").unwrap();
        g.spreadsheet("sheet").unwrap();
        g.sheet_values("sheet", "'QA/Tab'!A1:B3").unwrap();
        g.contacts(page()).unwrap();
        g.find_contacts("QA & +?").unwrap();
        assert_eq!(g.drive_file("root").unwrap()["id"], "root-real");
    });
    assert!(req.iter().all(|r| {
        r.method == "GET"
            && r.headers
                .contains("authorization: bearer local-fixture-token\r\n")
            && !r.target.contains("token")
    }));
    for i in [0, 4, 5, 7, 12] {
        assert_eq!(param(&req[i], "pageToken").as_deref(), Some("+/= next"));
    }
    assert_eq!(url(&req[0]).path(), "/gmail/v1/users/me/messages");
    assert_eq!(
        param(&req[0], "q").unwrap(),
        "from:qa@example.test & subject:(a/b)"
    );
    assert_eq!(
        url(&req[1])
            .query_pairs()
            .filter(|(k, _)| k == "metadataHeaders")
            .count(),
        4
    );
    assert_eq!(param(&req[2], "format").unwrap(), "full");
    assert_eq!(url(&req[3]).path(), "/gmail/v1/users/me/labels");
    assert_eq!(url(&req[4]).path(), "/calendar/v3/users/me/calendarList");
    assert_eq!(
        param(&req[5], "timeMin").unwrap(),
        "2026-01-02T00:00:00+09:00"
    );
    assert_eq!(param(&req[5], "singleEvents").as_deref(), Some("true"));
    assert_eq!(
        url(&req[6]).path(),
        "/calendar/v3/calendars/primary/events/ev1"
    );
    assert_eq!(
        param(&req[7], "q").unwrap(),
        "trashed = false and 'folder' in parents and name contains 'q\\'u\\\\x'"
    );
    assert_eq!(url(&req[8]).path(), "/drive/v3/files/folder");
    assert_eq!(url(&req[9]).path(), "/v1/documents/doc");
    assert_eq!(url(&req[10]).path(), "/v4/spreadsheets/sheet");
    assert!(url(&req[11]).path().contains("QA%2FTab"));
    assert_eq!(url(&req[12]).path(), "/v1/people/me/connections");
    assert_eq!(
        param(&req[12], "personFields").unwrap(),
        "names,emailAddresses,phoneNumbers"
    );
    assert_eq!(param(&req[13], "query").unwrap(), "");
    assert_eq!(param(&req[14], "query").unwrap(), "QA & +?");
    assert_eq!(url(&req[14]).path(), "/v1/people:searchContacts");
}

#[test]
fn mail_draft_and_labels_require_provider_confirmations() {
    let eml = b"To: qa@example.test\r\nSubject: local test\r\n\r\nexample";
    let (err, req) = serve(
        vec![
            reply(json!({"id":"draft1","message":{"id":"m1"}})),
            reply(json!({"id":"m1","labelIds":["INBOX"]})),
            reply(json!({"id":"m1","labelIds":["SPAM"]})),
        ],
        |origin| {
            let g = client(origin);
            g.gmail_draft(eml).unwrap();
            g.gmail_modify("m1", &["INBOX".into()], &["SPAM".into()])
                .unwrap();
            g.gmail_modify("m1", &["INBOX".into()], &["SPAM".into()])
                .unwrap_err()
        },
    );
    assert!(err.to_string().contains("unverified"));
    assert_eq!(url(&req[0]).path(), "/gmail/v1/users/me/drafts");
    assert_eq!(
        req[0].payload["message"]["raw"],
        URL_SAFE_NO_PAD.encode(eml)
    );
    assert_eq!(url(&req[1]).path(), "/gmail/v1/users/me/messages/m1/modify");
    assert_eq!(
        req[1].payload,
        json!({"addLabelIds":["INBOX"],"removeLabelIds":["SPAM"]})
    );
    assert!(req.iter().all(|r| r.method == "POST"));
}

#[test]
fn receipt_reconciliation_uses_stable_ids_and_one_post_each() {
    let folder = json!({"id":"folder-1","name":"QA","parents":["root-real"],"mimeType":"application/vnd.google-apps.folder"});
    let event = json!({"id":"abc123","summary":"QA","start":{"date":"2028-02-29"},"end":{"date":"2028-03-01"},"etag":"\"v2\""});
    let (_, req) = serve(
        vec![
            reply(json!({"id":"root-real","mimeType":"application/vnd.google-apps.folder"})),
            reply(json!({"ids":["folder-1"]})),
            (503, "{}".into()),
            reply(folder.clone()),
            (409, "{}".into()),
            reply(event.clone()),
            reply(json!({"id":"abc123","summary":"New","etag":"\"v3\""})),
            (412, "{}".into()),
        ],
        |origin| {
            let g = client(origin);
            assert_eq!(g.create_folder("QA", Some("root")).unwrap(), folder);
            assert_eq!(
                g.create_event("primary", Some("abc123"), "QA", "2028-02-29", "2028-03-01")
                    .unwrap(),
                event
            );
            g.rename_event("primary", "abc123", "\"v2\"", "New")
                .unwrap();
            assert!(
                g.rename_event("primary", "abc123", "\"old\"", "New")
                    .unwrap_err()
                    .to_string()
                    .contains("412")
            );
        },
    );
    assert_eq!(
        req.iter().map(|r| r.method.as_str()).collect::<Vec<_>>(),
        ["GET", "GET", "POST", "GET", "POST", "GET", "PATCH", "PATCH"]
    );
    assert_eq!(url(&req[0]).path(), "/drive/v3/files/root");
    assert_eq!(url(&req[1]).path(), "/drive/v3/files/generateIds");
    assert_eq!(
        req[2].payload,
        json!({"id":"folder-1","name":"QA","parents":["root-real"],"mimeType":"application/vnd.google-apps.folder"})
    );
    assert_eq!(url(&req[3]).path(), "/drive/v3/files/folder-1");
    assert_eq!(
        req[4].payload,
        json!({"id":"abc123","summary":"QA","start":{"date":"2028-02-29"},"end":{"date":"2028-03-01"}})
    );
    assert_eq!(
        url(&req[5]).path(),
        "/calendar/v3/calendars/primary/events/abc123"
    );
    assert_eq!(param(&req[4], "sendUpdates").as_deref(), Some("none"));
    assert_eq!(req[6].payload, json!({"summary":"New"}));
    assert!(req[6].headers.contains("if-match: \"v2\""));
}

#[test]
fn docs_mutations_are_revision_locked_and_confirmed() {
    let doc = json!({"documentId":"doc","title":"QA"});
    let receipt =
        json!({"documentId":"doc","replies":[{}],"writeControl":{"requiredRevisionId":"next"}});
    let (err, req) = serve(
        vec![
            reply(doc),
            reply(receipt.clone()),
            reply(
                json!({"documentId":"doc","replies":[{"replaceAllText":{"occurrencesChanged":1}}]}),
            ),
            reply(json!({"documentId":"other","replies":[{}]})),
        ],
        |origin| {
            let g = client(origin);
            g.create_document("QA").unwrap();
            g.edit_document("doc", "r1", "New\n", None).unwrap();
            g.edit_document("doc", "r2", "", Some("old")).unwrap();
            g.edit_document("doc", "r2", "new", None).unwrap_err()
        },
    );
    assert!(err.to_string().contains("unverified"));
    assert_eq!(req[0].payload, json!({"title":"QA"}));
    assert_eq!(url(&req[1]).path(), "/v1/documents/doc:batchUpdate");
    assert_eq!(
        req[1].payload,
        json!({"requests":[{"insertText":{"endOfSegmentLocation":{},"text":"New\n"}}],"writeControl":{"requiredRevisionId":"r1"}})
    );
    assert_eq!(
        req[2].payload["requests"][0]["replaceAllText"],
        json!({"containsText":{"text":"old","matchCase":true},"replaceText":""})
    );
}

#[test]
fn sheets_raw_values_match_written_coordinates_numbers_and_empty_cells() {
    let written = json!({"spreadsheetId":"doc","updatedRange":"Tab!A1:C1","updatedData":{"range":"Tab!A1:F9","values":[["=formula",2.0]]}});
    let appended = json!({"spreadsheetId":"doc","updates":{"spreadsheetId":"doc","updatedRange":"Tab!A5:A5","updatedData":{"range":"Tab!A5","values":[[true]]}}});
    let other = json!({"spreadsheetId":"doc","updatedRange":"Other!A3:A3","updatedData":{"range":"Other!A3","values":[[true]]}});
    let wrong = json!({"spreadsheetId":"doc","updatedRange":"Tab!A1","updatedData":{"range":"Tab!A1","values":[[false]]}});
    let ((), req) = serve(
        vec![
            reply(json!({"spreadsheetId":"doc","properties":{"title":"QA"}})),
            reply(written),
            reply(appended),
            reply(other),
            reply(wrong),
        ],
        |origin| {
            let g = client(origin);
            g.create_sheet("QA").unwrap();
            g.write_sheet("doc", "Tab!A1:F9", &json!([["=formula", 2, ""]]), false)
                .unwrap();
            g.write_sheet("doc", "Tab!A1:A9", &json!([[true]]), true)
                .unwrap();
            assert!(
                g.write_sheet("doc", "Tab!A3", &json!([[true]]), false)
                    .unwrap_err()
                    .to_string()
                    .contains("unverified")
            );
            assert!(
                g.write_sheet("doc", "Tab!A1", &json!([[true]]), false)
                    .unwrap_err()
                    .to_string()
                    .contains("unverified")
            );
        },
    );
    assert_eq!(req[0].payload, json!({"properties":{"title":"QA"}}));
    assert_eq!(req[1].method, "PUT");
    assert_eq!(req[2].method, "POST");
    assert!(url(&req[2]).path().ends_with("Tab!A1:A9:append"));
    assert_eq!(param(&req[1], "valueInputOption").unwrap(), "RAW");
    assert_eq!(param(&req[2], "insertDataOption").unwrap(), "INSERT_ROWS");
    assert_eq!(
        req[1].payload,
        json!({"range":"Tab!A1:F9","majorDimension":"ROWS","values":[["=formula",2,""]]})
    );
}

#[test]
fn inputs_fail_before_network_and_redirects_or_private_errors_never_forward_tokens() {
    let g = client("http://127.0.0.1:1");
    assert!(Google::from_env("a-b").is_err());
    assert!(Google::new("fake\nheader").is_err());
    assert!(
        g.gmail_list(
            None,
            Page {
                limit: 101,
                cursor: None
            }
        )
        .is_err()
    );
    assert!(g.gmail_get("../other", true).is_err());
    assert!(g.gmail_modify("m", &["A".into()], &["A".into()]).is_err());
    assert!(g.gmail_draft(b"unfinished").is_err());
    assert!(
        g.create_event("primary", Some("abc123"), "QA", "2026-02-29", "2026-03-01")
            .is_err()
    );
    assert!(
        g.create_event("primary", Some("short!"), "QA", "2028-02-29", "2028-03-01")
            .is_err()
    );
    assert!(
        g.rename_event("primary", "a", "\"one\",\"two\"", "QA")
            .is_err()
    );
    assert!(g.sheet_values("doc", "..").is_err());
    assert!(
        g.write_sheet("doc", "A1", &json!([[9_007_199_254_740_993_i64]]), false)
            .is_err()
    );
    assert!(g.write_sheet("doc", "A1", &json!([[null]]), false).is_err());
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}/private", other.local_addr().unwrap());
    let (errors, _) = serve_raw(
        vec![
            (302, vec![("Location".into(), origin)], vec![]),
            (
                403,
                vec![],
                br#"{"error":"PRIVATE response oauth value"}"#.to_vec(),
            ),
            (200, vec![], br#"{"id":"somebody-else"}"#.to_vec()),
        ],
        |origin| {
            let g = client(origin);
            [
                g.document("doc").unwrap_err(),
                g.gmail_labels().unwrap_err(),
                g.event("primary", "selected").unwrap_err(),
            ]
            .map(|e| e.to_string())
        },
    );
    assert!(errors[0].contains("redirect"));
    assert!(errors[1].contains("HTTP 403"));
    assert!(errors[2].contains("another event"));
    assert!(
        errors
            .iter()
            .all(|e| !e.contains("PRIVATE") && !e.contains("local-fixture-token"))
    );
    other.set_nonblocking(true).unwrap();
    assert_eq!(
        other.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn rejected_mutations_remain_distinct_from_ambiguous_or_conflicting_receipts() {
    let ((), requests) = serve(
        vec![
            (403, "{}".into()),
            reply(json!({"ids":["folder1"]})),
            (400, "{}".into()),
            (409, "{}".into()),
            reply(
                json!({"id":"abc123","summary":"Existing","start":{"date":"2028-02-29"},"end":{"date":"2028-03-01"}}),
            ),
            (503, "{}".into()),
        ],
        |origin| {
            let g = client(origin);
            assert_eq!(
                g.create_event(
                    "primary",
                    Some("abc123"),
                    "Requested",
                    "2028-02-29",
                    "2028-03-01"
                )
                .unwrap_err()
                .kind(),
                io::ErrorKind::PermissionDenied
            );
            assert_eq!(
                g.create_folder("QA", None).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
            let conflict = g
                .create_event(
                    "primary",
                    Some("abc123"),
                    "Requested",
                    "2028-02-29",
                    "2028-03-01",
                )
                .unwrap_err();
            assert!(
                conflict
                    .to_string()
                    .contains("abc123 could not be confirmed")
            );
            assert!(
                g.create_document("QA")
                    .unwrap_err()
                    .to_string()
                    .contains("unverified")
            );
        },
    );
    assert_eq!(
        requests
            .iter()
            .map(|r| r.method.as_str())
            .collect::<Vec<_>>(),
        ["POST", "GET", "POST", "POST", "GET", "POST"]
    );
}
