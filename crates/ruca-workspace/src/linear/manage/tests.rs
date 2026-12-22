use super::*;
use crate::github::service_test::{Request, serve};
const A: &str = "00000000-0000-4000-8000-000000000001";
const B: &str = "00000000-0000-4000-8000-000000000002";
const TEAM: &str = "00000000-0000-4000-8000-000000000003";
const WRITE: &str = "00000000-0000-4000-8000-000000000004";
fn local<T>(steps: Vec<Value>, f: impl FnOnce(&Linear) -> T) -> (T, Vec<Request>) {
    serve(
        steps.into_iter().map(|v| (200, v.to_string())).collect(),
        |origin| {
            let mut client = Linear::new("qa-fake").unwrap();
            client.endpoint = format!("{origin}/graphql");
            f(&client)
        },
    )
}
fn selected(id: &str, key: &str) -> Value {
    json!({"data":{"issue":{"id":id,"identifier":key}}})
}
#[test]
fn issue_write_ids_reconcile_requested_fields_and_never_overwrite_a_collision() {
    let fields = IssueFields {
        title: Some("Fix".into()),
        description: Some("details".into()),
        priority: Some(1),
        ..Default::default()
    };
    let row =
        json!({"id":WRITE,"team":{"id":TEAM},"title":"Fix","description":"details","priority":1});
    let (result, req) = local(
        vec![
            json!({"errors":[{"message":"duplicate ID"}]}),
            json!({"data":{"issue":row}}),
        ],
        |l| l.create_issue(TEAM, &fields, Some(WRITE)),
    );
    assert_eq!(result.unwrap()["id"], WRITE);
    assert_eq!(
        req[0].payload["variables"]["input"],
        json!({"id":WRITE,"teamId":TEAM,"title":"Fix","description":"details","priority":1})
    );
    assert_eq!(req[1].payload["operationName"], "SelectedIssue");
    let (result, req) = local(
        vec![
            json!({"errors":[{"message":"duplicate ID"}]}),
            selected(WRITE, "F-1"),
        ],
        |l| l.create_issue(TEAM, &fields, Some(WRITE)),
    );
    assert!(result.unwrap_err().to_string().contains(WRITE));
    assert_eq!(req.len(), 2);
    let update = IssueFields {
        assignee: Some(None),
        project: Some(Some(B.into())),
        ..Default::default()
    };
    let (result, req) = local(
        vec![
            selected(A, "ENG-5"),
            json!({"data":{"issueUpdate":{"success":true,"issue":{"id":A,"project":{"id":B},"assignee":null}}}}),
        ],
        |l| l.update_issue("ENG-5", &update),
    );
    assert!(result.is_ok());
    assert_eq!(
        req[1].payload["variables"],
        json!({"id":A,"input":{"projectId":B,"assigneeId":null}})
    );
}
#[test]
fn estimates_and_dates_require_the_requested_value_in_the_write_reply() {
    let set = IssueFields {
        title: Some("Plan".into()),
        estimate: Some(Some(0)),
        due_date: Some(Some("2028-02-29".into())),
        ..Default::default()
    };
    let row =
        json!({"id":WRITE,"team":{"id":TEAM},"title":"Plan","estimate":0.0,"dueDate":"2028-02-29"});
    let (r, requests) = local(
        vec![json!({"data":{"issueCreate":{"success":true,"issue":row}}})],
        |client| client.create_issue(TEAM, &set, Some(WRITE)),
    );
    assert!(r.is_ok());
    assert_eq!(
        requests[0].payload["variables"]["input"],
        json!({"title":"Plan","estimate":0,"dueDate":"2028-02-29","teamId":TEAM,"id":WRITE})
    );
    let clear = IssueFields {
        estimate: Some(None),
        due_date: Some(None),
        ..Default::default()
    };
    for (reply, confirmed) in [
        (json!({"id":A,"estimate":null,"dueDate":null}), true),
        (json!({"id":A,"estimate":null}), false),
        (json!({"id":A,"dueDate":null}), false),
        (json!({"id":A,"estimate":0,"dueDate":null}), false),
    ] {
        let (r, req) = local(
            vec![
                selected(A, "QA-1"),
                json!({"data":{"issueUpdate":{"success":true,"issue":reply}}}),
            ],
            |client| client.update_issue("QA-1", &clear),
        );
        assert_eq!(r.is_ok(), confirmed);
        assert_eq!(
            req[1].payload["variables"]["input"],
            json!({"dueDate":null,"estimate":null})
        );
    }
    for date in [
        "2027-02-29",
        "2028-2-29",
        "2028-02-29T00:00:00Z",
        "2028-01-01 ",
    ] {
        let fields = IssueFields {
            due_date: Some(Some(date.into())),
            ..Default::default()
        };
        assert!(fields.input().is_err());
    }
    assert!(
        IssueFields {
            estimate: Some(Some(-1)),
            ..Default::default()
        }
        .input()
        .is_err()
    );
}

#[test]
fn relations_are_directional_and_deletions_are_scoped() {
    let relation = json!({"id":WRITE,"type":"blocks","issue":{"id":B},"relatedIssue":{"id":A}});
    let (result, req) = local(
        vec![
            selected(A, "ENG-1"),
            selected(B, "ENG-2"),
            json!({"data":{"issueRelationCreate":{"success":true,"issueRelation":relation}}}),
        ],
        |l| l.add_relation("ENG-1", "ENG-2", Relation::BlockedBy, Some(WRITE)),
    );
    assert!(result.is_ok());
    assert_eq!(
        req[2].payload["variables"]["input"],
        json!({"id":WRITE,"type":"blocks","issueId":B,"relatedIssueId":A})
    );
    let (result, req) = local(
        vec![
            selected(A, "ENG-1"),
            json!({"data":{"issueRelation":{"id":WRITE,"issue":{"id":B},"relatedIssue":{"id":TEAM}}}}),
        ],
        |l| l.remove_relation("ENG-1", WRITE),
    );
    assert!(result.is_err());
    assert_eq!(req.len(), 2);
    let (result, req) = local(
        vec![
            selected(A, "ENG-1"),
            json!({"data":{"comment":{"id":WRITE,"issue":{"id":A}}}}),
            json!({"data":{"commentDelete":{"success":true,"entityId":WRITE}}}),
        ],
        |l| l.remove_comment("ENG-1", WRITE),
    );
    assert!(result.is_ok());
    assert_eq!(req[2].payload["operationName"], "DeleteComment");
}
#[test]
fn project_view_and_links_confirm_targets_and_cursors() {
    let project = json!({"id":WRITE,"name":"Sprint","teams":{"pageInfo":{"hasNextPage":false},"nodes":[{"id":TEAM}]}});
    let (result, req) = local(
        vec![json!({"data":{"projectCreate":{"success":true,"project":project}}})],
        |l| l.create_project("Sprint", &[TEAM.into()], None, Some(WRITE)),
    );
    assert_eq!(result.unwrap()["name"], "Sprint");
    assert_eq!(
        req[0].payload["variables"]["input"]["teamIds"],
        json!([TEAM])
    );
    let (result, req) = local(
        vec![
            json!({"data":{"customView":{"id":WRITE,"modelName":"Issue","issues":{"nodes":[],"pageInfo":{"endCursor":"end"}}}}}),
        ],
        |l| l.view_items(WRITE, ViewModel::Issue, 8, Some("start")),
    );
    assert_eq!(result.unwrap()["pageInfo"]["endCursor"], "end");
    assert_eq!(req[0].payload["variables"]["after"], "start");
    let link = "https://docs.example.test/note";
    let (result, req) = local(
        vec![
            selected(A, "ENG-1"),
            json!({"data":{"attachmentCreate":{"success":true,"attachment":{"id":WRITE,"issue":{"id":A},"title":"note","url":link}}}}),
        ],
        |l| l.attach_link("ENG-1", "note", link, Some(WRITE)),
    );
    assert!(result.is_ok());
    assert_eq!(req[1].payload["variables"]["input"]["issueId"], A);
    assert!(
        req.iter()
            .all(|x| x.target == "/graphql" && x.headers.contains("authorization: qa-fake"))
    );
}

#[test]
fn connection_returns_only_the_selected_viewer_and_workspace() {
    let (r, req) = local(
        vec![
            json!({"data":{"viewer":{"id":A,"displayName":"Local","email":"hidden@example.test","organization":{"id":B,"name":"Team","urlKey":"team"}}}}),
        ],
        |l| l.test_connection(),
    );
    assert_eq!(
        r.unwrap(),
        json!({"authenticated":true,"id":A,"displayName":"Local","organization":{"id":B,"name":"Team","urlKey":"team"}})
    );
    assert_eq!(req[0].payload["operationName"], "Connection");
}

#[test]
fn issue_and_project_creation_confirm_the_team_and_reconcile_one_uuid_without_resending() {
    let viewer = json!({"id":A,"displayName":"Lee","organization":{"id":B,"name":"Orbit"}});
    let issue = json!({"id":WRITE,"title":"Prepare demo","team":{"id":TEAM},"priority":2,
        "assignee":{"id":A},"dueDate":"2027-01-03","identifier":"ENG-9"});
    let (result, requests) = local(
        vec![
            json!({"data":{"viewer":viewer}}),
            json!({"data":{"issueCreate":{"success":true,"issue":issue}}}),
        ],
        |client| {
            let actor = client.test_connection()?;
            let fields = IssueFields {
                title: Some("Prepare demo".into()),
                priority: Some(2),
                assignee: Some(Some(actor["id"].as_str().unwrap().into())),
                due_date: Some(Some("2027-01-03".into())),
                ..Default::default()
            };
            client.create_issue(TEAM, &fields, Some(WRITE))
        },
    );
    assert_eq!(result.unwrap()["identifier"], "ENG-9");
    assert_eq!(requests[0].payload["operationName"], "Connection");
    assert_eq!(
        requests[1].payload["variables"]["input"],
        json!({
            "id":WRITE,"teamId":TEAM,"title":"Prepare demo","priority":2,"assigneeId":A,"dueDate":"2027-01-03"
        })
    );

    let project = json!({"id":WRITE,"name":"Release","description":"December",
        "teams":{"nodes":[{"id":TEAM}],"pageInfo":{"hasNextPage":false}}});
    let (result, requests) = local(
        vec![
            json!({"errors":[{"message":"Inconclusive response"}]}),
            json!({"data":{"project":project}}),
        ],
        |client| {
            client.create_project("Release", &[TEAM.to_owned()], Some("December"), Some(WRITE))
        },
    );
    assert_eq!(result.unwrap()["id"], WRITE);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].payload["operationName"], "CreateProject");
    assert_eq!(
        requests[0].payload["variables"]["input"],
        json!({"id":WRITE,"teamIds":[TEAM],"name":"Release","description":"December"})
    );
    assert_eq!(requests[1].payload["operationName"], "ProjectById");
    assert_eq!(requests[1].payload["variables"]["id"], WRITE);
}

#[test]
fn project_and_view_lists_send_the_team_and_report_archived_or_missing_ones() {
    let empty = json!({"nodes":[],"pageInfo":{"hasNextPage":false}});
    let (_, req) = local(
        vec![
            json!({"data":{"projects":empty}}),
            json!({"data":{"customViews":empty}}),
            json!({"data":{"customViews":empty}}),
        ],
        |l| {
            l.projects(Some("app"), Some(TEAM), 36, Some("next"))
                .unwrap();
            l.views(None, Some(TEAM), 36, None).unwrap();
            l.views(Some(ViewModel::Project), None, 36, None).unwrap();
        },
    );
    assert_eq!(
        req[0].payload["variables"],
        json!({"first":36,"after":"next","filter":{
            "name":{"containsIgnoreCase":"app"},"accessibleTeams":{"some":{"id":{"eq":TEAM}}}}})
    );
    assert_eq!(
        req[1].payload["variables"]["filter"],
        json!({"modelName":{"in":["Issue","Project"]},"team":{"id":{"eq":TEAM}}})
    );
    assert_eq!(
        req[2].payload["variables"]["filter"],
        json!({"modelName":{"in":["Project"]}})
    );
    let when = "2026-12-01T00:00:00Z";
    let (_, _) = local(
        vec![
            json!({"data":{"project":{"id":WRITE,"archivedAt":when,"issues":empty}}}),
            json!({"data":{"customView":{"id":WRITE,"modelName":"Project","archivedAt":when,"projects":empty}}}),
            json!({"errors":[{"message":"Entity not found: Project"}]}),
        ],
        |l| {
            assert_eq!(
                l.project_issues(WRITE, 36, None).unwrap()["archivedAt"],
                when
            );
            let page = l.view_items(WRITE, ViewModel::Project, 36, None).unwrap();
            assert_eq!(page["archivedAt"], when);
            let error = l.project_issues(WRITE, 36, None).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::NotFound);
        },
    );
}
