use super::*;
use crate::github::service_test::{Request, serve};
const ISSUE: &str = "00000000-0000-4000-8000-000000000001";
const OTHER: &str = "00000000-0000-4000-8000-000000000002";
const TEAM: &str = "00000000-0000-4000-8000-000000000003";
const WRITE: &str = "00000000-0000-4000-8000-000000000004";
const ACTOR: &str = "00000000-0000-4000-8000-000000000005";
const ORG: &str = "00000000-0000-4000-8000-000000000006";
fn uuid(value: &str) -> Uuid {
    value.parse().unwrap()
}
fn selected() -> Value {
    json!({"viewer":{"id":ACTOR,"organization":{"id":ORG}},
        "team":{"id":TEAM},"issue":{"id":ISSUE,"title":"Before","updatedAt":"observed"},
        "other":{"id":OTHER}})
}
fn run(steps: Vec<Value>, change: Change<'_>, active: bool) -> (io::Result<Value>, Vec<Request>) {
    let account = Account {
        name: "named".into(),
        token_env: "UNUSED".into(),
        registration: Uuid::new_v4(),
        viewer: ACTOR.into(),
        workspace: ORG.into(),
        label: "fixture".into(),
        identity: Default::default(),
    };
    serve(
        steps
            .into_iter()
            .map(|v| (200, json!({"data":v}).to_string()))
            .collect(),
        |url| {
            let mut client = Linear::new("test-only").unwrap();
            client.endpoint = format!("{url}/graphql");
            account.change_with(
                &client,
                change,
                || if active { Ok(()) } else { Err(denied()) },
            )
        },
    )
}

#[test]
fn issue_creation_and_project_receipts_exclude_bodies_and_recover_by_exact_uuid() {
    let fields = IssueFields {
        title: Some("Task".into()),
        priority: Some(2),
        due_date: Some(Some("2027-01-07".into())),
        ..Default::default()
    };
    let saved = json!({"id":WRITE,"title":"Task","team":{"id":TEAM},"priority":2,"dueDate":"2027-01-07","description":"PRIVATE"});
    let (value, req) = run(
        vec![selected(), json!({}), json!({"issue":saved})],
        Change::Issue {
            team: uuid(TEAM),
            id: uuid(WRITE),
            fields: &fields,
        },
        true,
    );
    let value = value.unwrap();
    assert_eq!(
        value,
        json!({"id":WRITE,"workspaceId":ORG,"unchanged":false})
    );
    assert_eq!(req[0].payload["operationName"], "ApprovedTeam");
    assert_eq!(req[1].payload["operationName"], "CreateIssue");
    assert_eq!(
        req[1].payload["variables"]["input"],
        json!({"title":"Task","teamId":TEAM,"priority":2,"dueDate":"2027-01-07","id":WRITE})
    );
    assert_eq!(req[2].payload["operationName"], "SelectedIssue");
    assert_eq!(req[2].payload["variables"]["id"], WRITE);
    let created = json!({"projectCreate":{"success":true,"project":{"id":WRITE,"name":"Build","teams":{"nodes":[{"id":TEAM}],"pageInfo":{"hasNextPage":false}}}}});
    let (project, req) = run(
        vec![selected(), created],
        Change::Project {
            team: uuid(TEAM),
            id: uuid(WRITE),
            name: "Build",
            description: None,
        },
        true,
    );
    assert_eq!(project.unwrap()["id"], WRITE);
    assert_eq!(
        req[1].payload["variables"]["input"]["teamIds"],
        json!([TEAM])
    );
}
#[test]
fn stale_edit_unexpected_viewer_team_or_target_and_revocation_prevent_mutations() {
    let fields = IssueFields {
        title: Some("Task".into()),
        ..Default::default()
    };
    for (path, active) in [
        ("/viewer/id", true),
        ("/viewer/organization/id", true),
        ("/team/id", true),
        ("/team/id", false),
    ] {
        let mut v = selected();
        if active {
            *v.pointer_mut(path).unwrap() = json!(OTHER);
        }
        let (result, req) = run(
            vec![v],
            Change::Issue {
                team: uuid(TEAM),
                id: uuid(WRITE),
                fields: &fields,
            },
            active,
        );
        assert!(result.is_err());
        assert_eq!(req.len(), 1);
    }
    let (result, req) = run(
        vec![selected()],
        Change::Edit {
            issue: uuid(ISSUE),
            updated_at: "stale",
            fields: &fields,
        },
        true,
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(req.len(), 1);
    let (result, req) = run(
        vec![selected()],
        Change::Relate {
            issue: uuid(ISSUE),
            other: uuid(TEAM),
            id: uuid(WRITE),
            kind: Relation::Blocks,
        },
        true,
    );
    assert!(result.is_err());
    assert_eq!(req.len(), 1);
    let (result, req) = run(
        vec![],
        Change::Link {
            issue: uuid(ISSUE),
            id: uuid(WRITE),
            title: "Bad",
            url: "https://token@example.invalid",
        },
        true,
    );
    assert!(result.is_err());
    assert!(req.is_empty());
}
#[test]
fn edit_confirmation_and_scoped_links_and_relations_verify_the_submitted_values() {
    let fields = IssueFields {
        title: Some("Revised".into()),
        estimate: Some(None),
        ..Default::default()
    };
    let edit = || Change::Edit {
        issue: uuid(ISSUE),
        updated_at: "observed",
        fields: &fields,
    };
    let mut updated = selected();
    updated["issue"]["title"] = json!("Revised");
    updated["issue"]["estimate"] = Value::Null;
    let (result, req) = run(vec![selected(), json!({}), updated.clone()], edit(), true);
    assert_eq!(result.unwrap()["id"], ISSUE);
    assert_eq!(
        req[1].payload["variables"]["input"],
        json!({"title":"Revised","estimate":null})
    );
    assert_eq!(req[2].payload["operationName"], "ApprovedIssue");
    let (result, req) = run(vec![updated], edit(), true);
    assert_eq!(result.unwrap()["unchanged"], true);
    assert_eq!(req.len(), 1);
    let url = "https://example.invalid/guide";
    let link = json!({"attachmentCreate":{"success":true,"attachment":{"id":WRITE,"title":"Guide","url":url,"issue":{"id":ISSUE}}}});
    let (result, req) = run(
        vec![selected(), link],
        Change::Link {
            issue: uuid(ISSUE),
            id: uuid(WRITE),
            title: "Guide",
            url,
        },
        true,
    );
    assert_eq!(result.unwrap()["id"], WRITE);
    assert_eq!(req[1].payload["variables"]["input"]["issueId"], ISSUE);
    let relation = json!({"issueRelationCreate":{"success":true,"issueRelation":{"id":WRITE,"issue":{"id":OTHER},"relatedIssue":{"id":ISSUE},"type":"blocks"}}});
    let (result, req) = run(
        vec![selected(), relation],
        Change::Relate {
            issue: uuid(ISSUE),
            other: uuid(OTHER),
            id: uuid(WRITE),
            kind: Relation::BlockedBy,
        },
        true,
    );
    assert_eq!(result.unwrap()["id"], WRITE);
    assert_eq!(
        req[1].payload["variables"]["input"],
        json!({"id":WRITE,"type":"blocks","issueId":OTHER,"relatedIssueId":ISSUE})
    );
}
