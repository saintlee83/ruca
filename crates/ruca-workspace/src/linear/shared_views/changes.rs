//! Resolve exactly the authorized IDs and viewer before each mutation.
//! The same client and authorization header are kept through confirmation.
use super::{Account, Linear, Store, Value, invalid, io, json};
use crate::linear::{IssueFields, Relation};
use uuid::Uuid;

const TARGETS: &str = r#"
query ApprovedTeam($id:String!){
  viewer { id organization { id } } team(id:$id){ id }
}
query ApprovedIssue($id:String!){
  viewer { id organization { id } }
  issue(id:$id){ id title description priority updatedAt estimate dueDate }
}
query ApprovedPair($id:String!,$other:String!){
  viewer { id organization { id } } issue(id:$id){ id } other:issue(id:$other){ id }
}
"#;

pub enum Change<'a> {
    Issue {
        team: Uuid,
        id: Uuid,
        fields: &'a IssueFields,
    },
    Project {
        team: Uuid,
        id: Uuid,
        name: &'a str,
        description: Option<&'a str>,
    },
    Edit {
        issue: Uuid,
        updated_at: &'a str,
        fields: &'a IssueFields,
    },
    Link {
        issue: Uuid,
        id: Uuid,
        title: &'a str,
        url: &'a str,
    },
    Relate {
        issue: Uuid,
        other: Uuid,
        id: Uuid,
        kind: Relation,
    },
}

fn validate_fields(fields: &IssueFields) -> io::Result<Value> {
    if fields.assignee.is_some() || fields.project.is_some() {
        return Err(invalid(
            "Assignment and project moves require separate permissions",
        ));
    }
    fields.input()
}
fn draft(id: Uuid) -> io::Result<String> {
    if id.get_version_num() != 4 || id.get_variant() != uuid::Variant::RFC4122 {
        return Err(invalid(
            "Choose a version 4 UUID to identify the new record",
        ));
    }
    Ok(id.to_string())
}
fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}
impl Account {
    pub fn change(&self, store: &Store, change: Change<'_>) -> io::Result<Value> {
        self.with_client(store, |client| {
            self.change_with(client, change, || self.check(store))
        })
    }
    fn selected(
        &self,
        client: &Linear,
        team: bool,
        id: Uuid,
        other: Option<Uuid>,
    ) -> io::Result<Value> {
        if id.is_nil() || other.is_some_and(|v| v.is_nil() || id == v) {
            return Err(invalid("Select distinct Linear IDs"));
        }
        let (operation, vars) = match other {
            Some(target) => ("ApprovedPair", json!({"id":id,"other":target})),
            None => (
                if team {
                    "ApprovedTeam"
                } else {
                    "ApprovedIssue"
                },
                json!({"id":id}),
            ),
        };
        let data = client.request(TARGETS, operation, vars)?;
        self.organization(&data)?;
        let key = if team { "team" } else { "issue" };
        if data[key]["id"] != id.to_string()
            || other.is_some_and(|v| data["other"]["id"] != v.to_string())
        {
            return Err(denied());
        }
        Ok(data)
    }

    fn change_with(
        &self,
        client: &Linear,
        change: Change<'_>,
        current: impl Fn() -> io::Result<()>,
    ) -> io::Result<Value> {
        let mut unchanged = false;
        let object = match change {
            Change::Issue { team, id, fields } => {
                let id = draft(id)?;
                validate_fields(fields)?;
                if fields.title.is_none() {
                    return Err(invalid("Choose an issue title"));
                }
                self.selected(client, true, team, None)?;
                current()?;
                client.create_issue(&team.to_string(), fields, Some(&id))?;
                id
            }
            Change::Project {
                team,
                id,
                name,
                description,
            } => {
                let id = draft(id)?;
                self.selected(client, true, team, None)?;
                current()?;
                client.create_project(name, &[team.to_string()], description, Some(&id))?;
                id
            }
            Change::Link {
                issue,
                id,
                title,
                url,
            } => {
                let id = draft(id)?;
                Linear::validate_link(title, url)?;
                let current_issue = self.selected(client, false, issue, None)?;
                current()?;
                client.attach_selected(&current_issue["issue"], title, url, &id)?;
                id
            }
            Change::Relate {
                issue,
                other,
                id,
                kind,
            } => {
                let id = draft(id)?;
                let pair = self.selected(client, false, issue, Some(other))?;
                current()?;
                client.relate_selected(&pair["issue"], &pair["other"], kind, &id)?;
                id
            }
            Change::Edit {
                issue,
                updated_at,
                fields,
            } => {
                let input = validate_fields(fields)?;
                if updated_at.is_empty() || updated_at.len() > 80 {
                    return Err(invalid("Choose a reviewed update timestamp"));
                }
                let before = self.selected(client, false, issue, None)?;
                if fields.matches(&before["issue"]) {
                    unchanged = true;
                } else {
                    if before["issue"]["updatedAt"] != updated_at {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "The selected Linear issue changed",
                        ));
                    }
                    current()?;
                    let result = client.query(
                        "UpdateIssue",
                        json!({"id":issue,"input":input}),
                        "issueUpdate",
                    );
                    if !result.is_ok_and(|v| {
                        v["success"] == true
                            && v["issue"]["id"] == issue.to_string()
                            && fields.matches(&v["issue"])
                    }) {
                        current()?;
                        let after = self.selected(client, false, issue, None)?;
                        if !fields.matches(&after["issue"]) {
                            return Err(io::Error::other("The issue edit is unconfirmed"));
                        }
                    }
                }
                issue.to_string()
            }
        };
        current()?;
        Ok(json!({"id":object,"workspaceId":self.workspace,"unchanged":unchanged}))
    }
}

#[cfg(test)]
mod tests;
