use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread::{self, JoinHandle},
};

const CLOUD: &str = "00000000-0000-4000-8000-000000000001";
struct Step {
    method: &'static str,
    target: &'static str,
    body: Option<Value>,
    status: u16,
    reply: Value,
}
fn get(target: &'static str, reply: Value) -> Step {
    Step {
        method: "GET",
        target,
        body: None,
        status: 200,
        reply,
    }
}
fn write(
    method: &'static str,
    target: &'static str,
    body: Value,
    status: u16,
    reply: Value,
) -> Step {
    Step {
        method,
        target,
        body: Some(body),
        status,
        reply,
    }
}
fn fake(cloud: Option<&str>, steps: Vec<Step>) -> (Jira, JoinHandle<()>) {
    fixture(cloud, steps, false)
}
fn fixture(cloud: Option<&str>, steps: Vec<Step>, server: bool) -> (Jira, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut api = if server {
        Jira::server(
            "https://jira.example.test/tracker",
            "secret-pat".into(),
            None,
        )
        .unwrap()
    } else {
        Jira::new(
            "https://example.atlassian.net",
            cloud,
            "local@test".into(),
            "x".into(),
            None,
        )
        .unwrap()
    };
    api.site = if server {
        format!("http://{addr}/tracker")
    } else {
        format!("http://{addr}")
    };
    api.endpoint = format!("{}/rest/api/{}", api.site, if server { 2 } else { 3 });
    let job = thread::spawn(move || {
        for step in steps {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(
                line,
                format!("{} {} HTTP/1.1\r\n", step.method, step.target)
            );
            let mut length = 0;
            let mut auth = None;
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                let (k, v) = line.split_once(':').unwrap();
                let v = v.trim();
                if k.eq_ignore_ascii_case("content-length") {
                    length = v.parse::<usize>().unwrap()
                }
                if k.eq_ignore_ascii_case("authorization") {
                    auth = Some(v.to_owned())
                }
            }
            // Tenant discovery must not send the scoped API token.
            if step.target == "/_edge/tenant_info" {
                assert!(auth.is_none())
            } else {
                assert_eq!(
                    auth.as_deref(),
                    Some(if server {
                        "Bearer secret-pat"
                    } else {
                        "Basic bG9jYWxAdGVzdDp4"
                    })
                )
            }
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes).unwrap();
            if let Some(expected) = step.body {
                let data: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(data, expected);
            } else {
                assert!(bytes.is_empty())
            }
            if step.status == 0 {
                continue;
            }
            let body = if step.status == 204 {
                String::new()
            } else {
                step.reply.to_string()
            };
            write!(
                stream,
                "HTTP/1.1 {} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                step.status,
                body.len()
            )
            .unwrap();
        }
    });
    (api, job)
}
#[test]
fn scoped_token_tenant_binding_and_confirmed_mutations() {
    for site in [
        "http://tenant.atlassian.net",
        "https://tenant.atlassian.net.example.com",
        "https://tenant.atlassian.net@else.test",
        "https://else.test@tenant.atlassian.net",
        "https://name.tenant.atlassian.net",
        "https://tenant.atlassian.net/path",
        "https://tenant.atlassian.net:8443",
    ] {
        assert!(Jira::new(site, None, "local@test".into(), "x".into(), None).is_err());
    }
    let scope = Jira::new(
        "https://tenant.atlassian.net",
        Some(CLOUD),
        "local@test".into(),
        "x".into(),
        Some("tenant"),
    )
    .unwrap();
    assert_eq!(
        scope.endpoint,
        format!("https://api.atlassian.com/ex/jira/{CLOUD}/rest/api/3")
    );
    assert!(
        Jira::new(
            "https://tenant.atlassian.net",
            Some(CLOUD),
            "local@test".into(),
            "x".into(),
            Some("other")
        )
        .is_err()
    );
    let (wrong, job) = fake(
        Some(CLOUD),
        vec![get("/_edge/tenant_info", json!({"cloudId":"other"}))],
    );
    assert!(
        wrong
            .priority("QA-1", Some("2"))
            .unwrap_err()
            .to_string()
            .contains("does not match")
    );
    job.join().unwrap();

    let doc = json!({"version":1,"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"first"}]},{"type":"paragraph","content":[]},{"type":"paragraph","content":[{"type":"text","text":"second"}]}]});
    let options =
        json!({"transitions":[{"id":"12","name":"Begin","to":{"id":"10","name":"In Progress"}}]});
    let (api, job) = fake(
        Some(CLOUD),
        vec![
            get("/_edge/tenant_info", json!({"cloudId":CLOUD})),
            write(
                "POST",
                "/rest/api/3/issue",
                json!({"fields":{"project":{"key":"QA"},"issuetype":{"id":"5"},"summary":"Real confirmation","description":doc,"customfield_10":[{"accountId":"A"}]}}),
                201,
                json!({"id":"20","key":"QA-1"}),
            ),
            get("/rest/api/3/issue/QA-1/transitions", options),
            write(
                "POST",
                "/rest/api/3/issue/QA-1/transitions",
                json!({"transition":{"id":"12"}}),
                204,
                Value::Null,
            ),
            get(
                "/rest/api/3/issue/QA-1?fields=status",
                json!({"fields":{"status":{"id":"10"}}}),
            ),
            write(
                "PUT",
                "/rest/api/3/issue/QA-1/assignee",
                json!({"accountId":null}),
                204,
                Value::Null,
            ),
            get(
                "/rest/api/3/issue/QA-1?fields=assignee",
                json!({"fields":{"assignee":null}}),
            ),
            write(
                "PUT",
                "/rest/api/3/issue/QA-1",
                json!({"update":{"labels":[{"add":"backend"}]}}),
                204,
                Value::Null,
            ),
            get(
                "/rest/api/3/issue/QA-1?fields=labels",
                json!({"fields":{"labels":["prior","backend"]}}),
            ),
            write(
                "POST",
                "/rest/api/3/issue/QA-1/comment",
                json!({"body":doc}),
                201,
                json!({"id":"42","body":doc}),
            ),
            write(
                "PUT",
                "/rest/api/3/issue/QA-1",
                json!({"fields":{"priority":{"id":"3"}}}),
                204,
                Value::Null,
            ),
            get(
                "/rest/api/3/issue/QA-1?fields=priority",
                json!({"fields":{"priority":{"id":"5"}}}),
            ),
            write(
                "POST",
                "/rest/api/3/issue/QA-1/comment",
                json!({"body":doc}),
                0,
                Value::Null,
            ),
        ],
    );
    let create = Create {
        project: "qa",
        kind: "5",
        title: "Real confirmation",
        body: "first\n\nsecond",
        fields: json!({"customfield_10":["A"]}),
        user_fields: &["customfield_10".to_owned()],
    };
    assert_eq!(api.create(create).unwrap()["key"], "QA-1");
    assert_eq!(
        api.transition("QA-1", Some("in progress"), None).unwrap()["ok"],
        true
    );
    assert_eq!(api.assignee("QA-1", None).unwrap()["value"], Value::Null);
    assert_eq!(
        api.labels("QA-1", Labels::Add, &["backend".into(), "backend".into()])
            .unwrap()["ok"],
        true
    );
    assert_eq!(
        api.add_comment("qa-1", "first\n\nsecond").unwrap()["id"],
        "42"
    );
    assert!(
        api.priority("QA-1", Some("3"))
            .unwrap_err()
            .to_string()
            .contains("read-back")
    );
    assert!(
        api.add_comment("QA-1", "first\n\nsecond")
            .unwrap_err()
            .to_string()
            .contains("unverified")
    );
    job.join().unwrap();
}
#[test]
fn paginated_projects_bound_all_issue_search_and_queries_use_encoded_parameters() {
    let fields = json!([
        "summary",
        "status",
        "assignee",
        "reporter",
        "updated",
        "project",
        "priority",
        "labels",
        "issuetype",
        "duedate"
    ]);
    let request = json!({"jql":"project in (101,102) AND statusCategory != Done ORDER BY updated DESC","maxResults":7,"fields":fields,"nextPageToken":"token"});
    let (api, job) = fake(
        None,
        vec![
            get(
                "/rest/api/3/project/search?startAt=0&maxResults=100",
                json!({"startAt":0,"values":[{"id":"102"}],"isLast":false}),
            ),
            get(
                "/rest/api/3/project/search?startAt=1&maxResults=100",
                json!({"startAt":1,"values":[{"id":"101"}],"isLast":true}),
            ),
            write(
                "POST",
                "/rest/api/3/search/jql",
                request,
                200,
                json!({"isLast":true,"issues":[{"key":"QA-1"}]}),
            ),
            get(
                "/rest/api/3/issue/createmeta/QA/issuetypes?startAt=10&maxResults=50",
                json!({"issueTypes":[]}),
            ),
            get(
                "/rest/api/3/issue/createmeta/QA/issuetypes/3?startAt=0&maxResults=50",
                json!({"fields":[]}),
            ),
            get(
                "/rest/api/3/user/assignable/search?issueKey=QA-1&startAt=0&maxResults=50&query=A%26B",
                json!([]),
            ),
            get(
                "/rest/api/3/issue/QA-1/transitions",
                json!({"transitions":[{"id":"1","name":"Done"},{"id":"2","name":"done"}]}),
            ),
        ],
    );
    assert_eq!(
        api.list(Filter::All, 7, Some("token")).unwrap()["issues"][0]["key"],
        "QA-1"
    );
    assert!(api.types("qa", 10, 50).unwrap()["issueTypes"].is_array());
    assert!(api.fields("QA", "3", 0, 50).unwrap()["fields"].is_array());
    assert!(
        api.assignees("QA-1", Some("A&B"), 0, 50)
            .unwrap()
            .is_array()
    );
    assert!(api.transition("QA-1", Some("done"), None).is_err());
    assert!(api.issue("QA-1?x=1").is_err());
    job.join().unwrap();
}

#[test]
fn favourites_summary_users_and_verified_board_column_order() {
    let (api, server) = fake(
        None,
        vec![
            get(
                "/rest/api/3/filter/favourite?expand=jql",
                json!([{"id":1,"name":" Team ","jql":" project = ENG "},{"id":"1","name":"same","jql":"same"},{"id":"","jql":"invalid"}]),
            ),
            get(
                "/rest/api/3/issue/ENG-1?fields=summary%2Cproject%2Cissuetype%2Cstatus%2Ccreated%2Cupdated",
                json!({"key":"ENG-1","fields":{"summary":"one"}}),
            ),
            get(
                "/rest/api/3/user/search?query=first+%26+last&startAt=0&maxResults=10",
                json!([]),
            ),
            get(
                "/rest/agile/1.0/board?projectKeyOrId=ENG&maxResults=2",
                json!({"values":[{"id":7}],"total":1}),
            ),
            get(
                "/rest/agile/1.0/board/7/configuration",
                json!({"id":7,"columnConfig":{"columns":[{"name":"Todo","statuses":[{"id":"1"},{"id":"2"}]},{"name":"Done","statuses":[{"id":"2"},{"id":"3"}]}]}}),
            ),
            get(
                "/rest/agile/1.0/board?projectKeyOrId=ENG&maxResults=2",
                json!({"values":[{"id":7}],"isLast":false,"total":2}),
            ),
        ],
    );
    let result = api.favourites().unwrap();
    assert_eq!(result["truncated"], true);
    assert_eq!(
        result["filters"],
        json!([{"id":"1","name":"Team","jql":"project = ENG","siteId":api.site}])
    );
    assert_eq!(api.summary("eng-1").unwrap()["key"], "ENG-1");
    assert_eq!(api.users("first & last", 0, 10).unwrap(), json!([]));
    assert_eq!(
        api.status_order("eng").unwrap()["statusIdsByColumn"],
        json!([["1", "2"], ["3"]])
    );
    assert_eq!(
        api.status_order("ENG").unwrap(),
        json!({"statusIdsByColumn":[]})
    );
    server.join().unwrap();
}

#[test]
fn connection_exposes_only_selected_tenant_and_identity() {
    let (api, server) = fake(
        None,
        vec![get(
            "/rest/api/3/myself",
            json!({"accountId":"id","active":true,"displayName":"QA","emailAddress":"hidden@example.test"}),
        )],
    );
    let result = api.test_connection().unwrap();
    assert_eq!(
        result,
        json!({"authenticated":true,"site":api.site,"displayName":"QA","accountId":"id"})
    );
    server.join().unwrap();
}

#[test]
fn server_pat_pins_context_uses_offset_pages_and_classic_mutation_fields() {
    for site in [
        "http://jira.example/tracker",
        "https://user@jira.example/a",
        "https://jira.example/%2e%2e/x",
        "https://jira.example/path/../x",
        "https://jira.example/a//b",
        "https://jira.example/x?a=1",
        "https://jira.example/#x",
    ] {
        assert!(server_site(site).is_err(), "{site}");
    }
    assert_eq!(
        server_site("https://jira.example:8443/tracker/").unwrap(),
        "https://jira.example:8443/tracker"
    );
    assert!(
        Jira::server(
            "https://jira.example/tracker",
            "a".into(),
            Some("https://jira.example")
        )
        .is_err()
    );
    let fields = json!([
        "summary",
        "status",
        "assignee",
        "reporter",
        "updated",
        "project",
        "priority",
        "labels",
        "issuetype",
        "duedate"
    ]);
    let (api, server) = fixture(
        None,
        vec![
            get(
                "/tracker/rest/api/2/myself",
                json!({"name":"owner","key":"user-7","displayName":"Owner","active":true}),
            ),
            get(
                "/tracker/rest/api/2/project",
                json!([{"id":"1"},{"id":"2"}]),
            ),
            write(
                "POST",
                "/tracker/rest/api/2/search",
                json!({"jql":"project = ENG","fields":fields,"startAt":1,"maxResults":1}),
                200,
                json!({"issues":[{"key":"ENG-2"}],"startAt":1,"total":3}),
            ),
            get(
                "/tracker/rest/api/2/user/assignable/search?issueKey=ENG-2&startAt=0&maxResults=20&username=Alice",
                json!([{"name":"alice"}]),
            ),
            write(
                "POST",
                "/tracker/rest/api/2/issue/ENG-2/comment",
                json!({"body":"two\nlines"}),
                201,
                json!({"id":"15"}),
            ),
            write(
                "PUT",
                "/tracker/rest/api/2/issue/ENG-2/assignee",
                json!({"name":"alice"}),
                204,
                Value::Null,
            ),
            get(
                "/tracker/rest/api/2/issue/ENG-2?fields=assignee",
                json!({"key":"ENG-2","fields":{"assignee":{"name":"alice"}}}),
            ),
            Step {
                method: "GET",
                target: "/tracker/rest/api/2/issue/ENG-2",
                body: None,
                status: 403,
                reply: json!({"errorMessages":["denied Bearer secret-pat"]}),
            },
        ],
        true,
    );
    assert_eq!(api.test_connection().unwrap()["accountId"], "owner");
    assert_eq!(api.projects(1, 1).unwrap()["values"], json!([{"id":"2"}]));
    assert_eq!(
        api.search("project = ENG", 1, Some("1")).unwrap()["nextPageToken"],
        "2"
    );
    assert!(api.search("project = ENG", 1, Some("cloud-token")).is_err());
    assert_eq!(
        api.assignees("ENG-2", Some("Alice"), 0, 20).unwrap()[0]["name"],
        "alice"
    );
    assert_eq!(api.add_comment("ENG-2", "two\nlines").unwrap()["id"], "15");
    assert_eq!(api.assignee("ENG-2", Some("alice")).unwrap()["ok"], true);
    let err = api.issue("ENG-2").unwrap_err().to_string();
    assert!(err.contains("403") && !err.contains("secret"));
    let url = api.image_url("15", "résumé 2.png").unwrap();
    assert!(
        url.path()
            .ends_with("/tracker/secure/attachment/15/r%C3%A9sum%C3%A9%202.png")
    );
    assert!(api.image_url("15", "../x").is_err());
    server.join().unwrap();
}

#[test]
fn an_empty_cloud_list_is_only_believed_from_a_signed_in_account() {
    let empty = || {
        let fields: Vec<_> =
            "summary status assignee reporter updated project priority labels issuetype duedate"
                .split(' ')
                .collect();
        let jql = "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC";
        write(
            "POST",
            "/rest/api/3/search/jql",
            json!({"jql":jql,"maxResults":7,"fields":fields}),
            200,
            json!({"isLast":true,"issues":[]}),
        )
    };
    let myself = |status, reply| Step {
        status,
        ..get("/rest/api/3/myself", reply)
    };
    let expired = || {
        let text = "Client must be authenticated to access this resource.";
        myself(401, json!({"errorMessages":[text]}))
    };
    let none = || {
        get(
            "/rest/api/3/project/search?startAt=0&maxResults=100",
            json!({"startAt":0,"values":[],"isLast":true}),
        )
    };
    let (api, job) = fake(None, vec![empty(), expired(), none(), expired()]);
    for filter in [Filter::Assigned, Filter::All] {
        let error = api.list(filter, 7, None).unwrap_err().to_string();
        assert!(error.contains("HTTP 401"), "{error}");
    }
    job.join().unwrap();
    let account = json!({"accountId":"owner","active":true});
    let (api, job) = fake(None, vec![empty(), myself(200, account)]);
    let page = api.list(Filter::Assigned, 7, None).unwrap();
    assert_eq!(page["issues"], json!([]));
    job.join().unwrap();
}
