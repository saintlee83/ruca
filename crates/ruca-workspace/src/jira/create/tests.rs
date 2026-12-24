use super::*;
use crate::github::service_test::{Request, serve};
use serde_json::json;

fn project_row() -> Project {
    Project {
        id: "23".into(),
        key: "DEV".into(),
        name: "Development".into(),
    }
}
fn kind() -> IssueType {
    IssueType {
        id: "5".into(),
        name: "Bug".into(),
        subtask: false,
    }
}
fn who(server: bool) -> Account {
    Account {
        site: if server {
            "https://tracker.example.org/jira"
        } else {
            "https://example.atlassian.net"
        }
        .into(),
        user: if server { "ada" } else { "cloud-ada" }.into(),
        server,
        cloud_id: None,
        display_name: "Ada".into(),
    }
}
fn metadata() -> Vec<Value> {
    vec![
        json!({"fieldId":"summary","required":true}),
        json!({"fieldId":"description","required":true}),
        json!({"key":"assignee","name":"Assignee","schema":{"type":"user"}}),
        json!({"fieldKey":"customfield_12","schema":{"type":"string","custom":"jira:textarea"},"required":true}),
        json!({"key":"priority","schema":{"type":"priority"},"allowedValues":[{"id":"2","name":"High"}]}),
        json!({"key":"labels","schema":{"type":"array","items":"string"}}),
        json!({"key":"customfield_20","schema":{"type":"number"},"required":true}),
    ]
}
fn draft(server: bool) -> Draft {
    Draft {
        summary: "  Intermittent failure  ".into(),
        description: "First\nSecond".into(),
        values: [
            ("assignee", if server { "ada" } else { "cloud-ada" }),
            ("customfield_12", "Reproduce"),
            ("priority", "2"),
            ("labels", "A, B"),
            ("customfield_20", "2.5"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), vec![v.into()]))
        .collect(),
    }
}
fn replies(server: bool) -> Vec<(u16, String)> {
    vec![
        (
            200,
            json!({"active":true,"displayName":"Ada","name":"ada","accountId":"cloud-ada"})
                .to_string(),
        ),
        (
            200,
            json!({"id":"23","key":"DEV","name":"Development"}).to_string(),
        ),
        (
            200,
            json!({"values":[{"id":"5","name":"Bug"}],"startAt":0,"total":1}).to_string(),
        ),
        (
            200,
            json!({(if server {"values"}else{"fields"}):metadata(),"isLast":true}).to_string(),
        ),
    ]
}

fn submit(server: bool, replies: Vec<(u16, String)>, current: bool) -> (Submission, Vec<Request>) {
    let account = who(server);
    let screen = Screen::from_metadata(&account, &project_row(), &kind(), &metadata()).unwrap();
    serve(replies, |origin| {
        let mut client = if server {
            Jira::server(&account.site, "fixture".into(), None).unwrap()
        } else {
            Jira::new(
                &account.site,
                None,
                "a@example.org".into(),
                "fixture".into(),
                None,
            )
            .unwrap()
        };
        client.endpoint = format!(
            "{origin}{}",
            if server {
                "/jira/rest/api/2"
            } else {
                "/rest/api/3"
            }
        );
        screen.submit_at(&client, &draft(server), || current)
    })
}

#[test]
fn create_uses_numeric_ids_the_selected_account_and_the_correct_text_and_user_format() {
    for server in [false, true] {
        let mut steps = replies(server);
        steps.push((201, json!({"key":"DEV-10","id":"88"}).to_string()));
        let (result, req) = submit(server, steps, true);
        let Submission::Created { key, url } = result else {
            panic!("{result:?}")
        };
        assert_eq!(key, "DEV-10");
        assert_eq!(url, format!("{}/browse/DEV-10", who(server).site));
        assert_eq!(req.len(), 5);
        assert_eq!(req[0].method, "GET");
        assert!(req[1].target.ends_with("/project/23"));
        assert!(
            req[2]
                .target
                .ends_with("/issue/createmeta/23/issuetypes?startAt=0&maxResults=100")
        );
        assert!(
            req[3]
                .target
                .ends_with("/issue/createmeta/23/issuetypes/5?startAt=0&maxResults=100")
        );
        assert_eq!(req[4].method, "POST");
        assert_eq!(
            req[4].target,
            if server {
                "/jira/rest/api/2/issue"
            } else {
                "/rest/api/3/issue"
            }
        );
        let fields = &req[4].payload["fields"];
        assert_eq!(fields["project"], json!({"id":"23"}));
        assert_eq!(fields["issuetype"], json!({"id":"5"}));
        assert_eq!(fields["summary"], "Intermittent failure");
        assert_eq!(fields["priority"], json!({"id":"2"}));
        assert_eq!(fields["labels"], json!(["A", "B"]));
        assert_eq!(fields["customfield_20"], 2.5);
        if server {
            assert_eq!(fields["assignee"], json!({"name":"ada"}));
            assert_eq!(fields["description"], "First\nSecond");
            assert_eq!(fields["customfield_12"], "Reproduce");
        } else {
            assert_eq!(fields["assignee"], json!({"accountId":"cloud-ada"}));
            assert_eq!(
                fields["description"]["content"][1]["content"][0]["text"],
                "Second"
            );
            assert_eq!(fields["customfield_12"]["type"], "doc");
        }
    }
}

#[test]
fn changed_site_identity_or_screen_stops_before_any_post() {
    for (i, response) in [
        (
            0,
            json!({"active":true,"accountId":"other","displayName":"Ada"}),
        ),
        (1, json!({"id":"42","key":"DEV"})),
        (2, json!({"issueTypes":[{"id":"8","name":"Bug"}]})),
        (3, json!({"fields":[{"fieldId":"summary"}]})),
    ] {
        let mut steps = replies(false);
        steps[i].1 = response.to_string();
        steps.truncate(i + 1);
        let (result, requests) = submit(false, steps, true);
        assert!(matches!(result, Submission::Blocked(_)));
        assert!(requests.iter().all(|r| r.method == "GET"));
    }
    let (result, req) = submit(true, replies(true), false);
    assert!(matches!(result, Submission::Blocked(_)));
    assert!(req.iter().all(|r| r.method == "GET"));
}

#[test]
fn a_lost_or_wrong_project_confirmation_never_creates_a_second_issue() {
    for (code, value) in [(503, json!({})), (201, json!({"id":"97","key":"OTHER-1"}))] {
        let mut steps = replies(false);
        steps.push((code, value.to_string()));
        let (result, requests) = submit(false, steps, true);
        assert!(matches!(result, Submission::Unconfirmed(_)));
        assert_eq!(requests.iter().filter(|r| r.method == "POST").count(), 1);
    }
}

#[test]
fn a_refused_create_does_not_claim_that_an_issue_may_exist() {
    let mut steps = replies(false);
    let refusal = json!({"errors":{"summary":"Summary is not allowed."}});
    steps.push((400, refusal.to_string()));
    let (result, _) = submit(false, steps, true);
    let Submission::Blocked(message) = result else {
        panic!("{result:?}")
    };
    assert!(message.contains("Summary is not allowed."), "{message}");
}

#[test]
fn metadata_pages_and_required_fields_fail_closed_on_missing_or_unexpected_values() {
    let rows = collect("fields", |start, _| {
        Ok(if start == 0 {
            json!({"startAt":0,"total":2,"fields":{"summary":{"name":"Summary"}}})
        } else {
            json!({"startAt":1,"total":2,"values":[{"key":"parent","schema":{"type":"issuelink"}}]})
        })
    })
    .unwrap();
    assert_eq!(rows[0]["fieldId"], "summary");
    assert!(collect("fields", |_, _| Ok(json!([]))).is_err());
    assert!(collect("fields", |_, _| Ok(json!({"startAt":1,"values":[]}))).is_err());
    let mut subtask = kind();
    subtask.subtask = true;
    let screen = Screen::from_metadata(&who(false), &project_row(), &subtask, &rows).unwrap();
    let mut child = Draft {
        summary: "Child".into(),
        ..Default::default()
    };
    assert!(screen.validate(&child).is_err());
    child.values.insert("parent".into(), vec!["OTHER-3".into()]);
    assert!(screen.validate(&child).is_err());
    child.values.insert("parent".into(), vec!["dev-3".into()]);
    assert_eq!(
        screen.payload(&child).unwrap().0["parent"],
        json!({"key":"DEV-3"})
    );
    let full = Screen::from_metadata(&who(false), &project_row(), &kind(), &metadata()).unwrap();
    for (field, value) in [
        ("customfield_12", ""),
        ("customfield_20", "nan"),
        ("priority", "999"),
        ("unknown", "injected"),
    ] {
        let mut draft = draft(false);
        draft.values.insert(field.into(), vec![value.into()]);
        assert!(full.validate(&draft).is_err(), "{field}");
    }
}

#[test]
fn assignee_search_uses_the_project_and_returns_only_active_server_specific_identifiers() {
    for server in [false, true] {
        let account = who(server);
        let screen = Screen::from_metadata(&account, &project_row(), &kind(), &metadata()).unwrap();
        let response = json!([
            {"active":true,"displayName":"User A","name":"server-user","accountId":"cloud-user"},
            {"active":false,"displayName":"Former","name":"old","accountId":"old"},
        ]);
        let (data, reqs) = serve(vec![(200, response.to_string())], |base| {
            let mut api = if server {
                Jira::server(&account.site, "fixture".into(), None).unwrap()
            } else {
                Jira::new(
                    &account.site,
                    None,
                    "a@example.org".into(),
                    "fixture".into(),
                    None,
                )
                .unwrap()
            };
            api.endpoint = base.into();
            screen.assignees_at(&api, "User A")
        });
        let expected = if server { "server-user" } else { "cloud-user" };
        assert_eq!(data.unwrap(), vec![(expected.into(), "User A".into())]);
        let param = if server { "username" } else { "query" };
        assert_eq!(
            reqs[0].target,
            format!("/user/assignable/search?project=DEV&{param}=User+A&maxResults=25")
        );
    }
}

#[test]
fn unrecognized_required_choices_cannot_be_sent_as_arbitrary_text() {
    let screen=Screen::from_metadata(&who(false),&project_row(),&kind(),&[
        json!({"fieldId":"summary"}),
        json!({"fieldId":"customfield_8","required":true,"schema":{"type":"string"},"allowedValues":[{"nested":{"id":"8"}}]})
    ]).unwrap();
    let mut input = Draft {
        summary: "New issue".into(),
        ..Default::default()
    };
    input
        .values
        .insert("customfield_8".into(), vec!["text".into()]);
    assert!(screen.validate(&input).is_err());
}
