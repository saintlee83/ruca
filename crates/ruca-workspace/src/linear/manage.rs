//! Workspace-selected Linear issue, project, view, relationship, comment and link operations.
//! Creation supplies a UUID. If a reply is inconclusive, one read can verify the exact record.
use super::{Linear, Value, invalid, io, issue_id, json, team_filter, uuid};

fn valid_id(id: &str) -> io::Result<&str> {
    if uuid(id) {
        Ok(id)
    } else {
        Err(invalid("Expected a Linear UUID"))
    }
}
fn write_id(id: Option<&str>) -> io::Result<String> {
    id.map(valid_id).transpose().map(|id| {
        id.map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
    })
}
fn title(s: &str) -> io::Result<()> {
    if s.trim().is_empty() || s.len() > 1024 || s.chars().any(char::is_control) {
        Err(invalid("Expected a single-line title of 1 to 1024 bytes"))
    } else {
        Ok(())
    }
}
fn description(s: &str) -> io::Result<()> {
    if s.len() > 65_536 || s.contains('\0') {
        Err(invalid("Description exceeds 64 KiB or contains NUL"))
    } else {
        Ok(())
    }
}
fn unknown(id: &str, e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!(
        "Linear write for {id} is unverified ({e}). Inspect that ID before retrying."
    ))
}
/// Linear reports a deleted record as a GraphQL error, not as null.
fn missing(e: io::Error) -> io::Error {
    if e.to_string().starts_with("Linear: Entity not found") {
        io::Error::new(io::ErrorKind::NotFound, e)
    } else {
        e
    }
}
#[derive(Default)]
pub struct IssueFields {
    pub title: Option<String>,
    pub description: Option<String>,
    pub priority: Option<u8>,
    pub estimate: Option<Option<i32>>,
    pub due_date: Option<Option<String>>,
    /// None retains the current assignee. Some(None) clears it.
    pub assignee: Option<Option<String>>,
    pub project: Option<Option<String>>,
    /// Labels to add or remove. The issue's other labels stay.
    pub added_labels: Vec<String>,
    pub removed_labels: Vec<String>,
}
impl IssueFields {
    pub(super) fn input(&self) -> io::Result<Value> {
        let mut v = json!({});
        if let Some(s) = &self.title {
            title(s)?;
            v["title"] = s.as_str().into();
        }
        if let Some(s) = &self.description {
            description(s)?;
            v["description"] = s.as_str().into();
        }
        if let Some(n) = self.priority {
            if n > 4 {
                return Err(invalid("Linear priority must be 0 to 4"));
            }
            v["priority"] = n.into();
        }
        if let Some(n) = self.estimate {
            if n.is_some_and(|v| v < 0) {
                return Err(invalid("Linear estimate must be a nonnegative integer"));
            }
            v["estimate"] = n.into();
        }
        if let Some(date) = &self.due_date {
            if let Some(s) = date
                && (s.len() != 10
                    || !s
                        .parse::<jiff::civil::Date>()
                        .is_ok_and(|d| d.to_string() == *s))
            {
                return Err(invalid(
                    "Linear due date must be a calendar date in YYYY-MM-DD format",
                ));
            }
            v["dueDate"] = json!(date);
        }
        for (key, selected) in [("assigneeId", &self.assignee), ("projectId", &self.project)] {
            if let Some(id) = selected {
                v[key] = id.as_deref().map(valid_id).transpose()?.into();
            }
        }
        for (key, ids) in [
            ("addedLabelIds", &self.added_labels),
            ("removedLabelIds", &self.removed_labels),
        ] {
            if !ids.is_empty() {
                v[key] = ids
                    .iter()
                    .map(|id| valid_id(id))
                    .collect::<io::Result<Vec<_>>>()?
                    .into();
            }
        }
        if v.as_object().unwrap().is_empty() {
            return Err(invalid("Supply at least one issue field"));
        }
        Ok(v)
    }
    pub(super) fn matches(&self, v: &Value) -> bool {
        self.title.as_ref().is_none_or(|s| v["title"] == s.as_str())
            && self.description.as_ref().is_none_or(|s| {
                v["description"] == s.as_str()
                    || s.is_empty() && v.get("description") == Some(&Value::Null)
            })
            && self.priority.is_none_or(|n| v["priority"] == n)
            && self.estimate.is_none_or(|expected| match expected {
                Some(n) => v["estimate"].as_f64() == Some(f64::from(n)),
                None => v.get("estimate") == Some(&Value::Null),
            })
            && self
                .due_date
                .as_ref()
                .is_none_or(|date| v.get("dueDate") == Some(&json!(date)))
            && [("project", &self.project), ("assignee", &self.assignee)]
                .into_iter()
                .all(|(field, expected)| match expected {
                    None => true,
                    Some(None) => v.get(field) == Some(&Value::Null),
                    Some(Some(id)) => v[field]["id"] == id.as_str(),
                })
            && [(&self.added_labels, true), (&self.removed_labels, false)]
                .into_iter()
                .all(|(ids, present)| {
                    ids.is_empty()
                        || v["labelIds"].as_array().is_some_and(|now| {
                            ids.iter()
                                .all(|id| now.iter().any(|v| v == id.as_str()) == present)
                        })
                })
    }
}

pub enum Relation {
    Blocks,
    BlockedBy,
    RelatedTo,
    DuplicateOf,
}
#[derive(Clone, Copy)]
pub enum ViewModel {
    Issue,
    Project,
}
impl ViewModel {
    fn name(self) -> &'static str {
        match self {
            Self::Issue => "Issue",
            Self::Project => "Project",
        }
    }
}

impl Linear {
    /// Verify the path-selected account on the same client that will read
    /// teams or create an item. Keep credentials out of the returned identity.
    pub fn for_creation(path: &std::path::Path) -> io::Result<(Self, Value)> {
        let selection =
            || crate::accounts::selected_with_name(crate::accounts::Service::Linear, path);
        let owner = selection()?;
        let client = Self::for_path(path)?;
        let mut identity = client.test_connection()?;
        if owner != selection()? || client.authorization != Self::for_path(path)?.authorization {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The selected Linear account changed during verification.",
            ));
        }
        identity["accountName"] = owner.map(|(name, _)| name).into();
        Ok((client, identity))
    }

    pub fn test_connection(&self) -> io::Result<Value> {
        let v = self.query("Connection", json!({}), "viewer")?;
        if v["id"].as_str().is_none_or(|s| !uuid(s))
            || v["organization"]["id"].as_str().is_none_or(|s| !uuid(s))
        {
            return Err(invalid("Linear did not identify the viewer and workspace"));
        }
        Ok(
            json!({"authenticated":true,"id":v["id"],"displayName":v["displayName"],"organization":{"id":v["organization"]["id"],"name":v["organization"]["name"],"urlKey":v["organization"]["urlKey"]}}),
        )
    }
    fn selected_issue(&self, selector: &str) -> io::Result<Value> {
        let selector = issue_id(selector)?;
        let value = self.query("SelectedIssue", json!({"id":selector}), "issue")?;
        if value["id"].as_str().is_none_or(|id| !uuid(id))
            || ![value["id"].as_str(), value["identifier"].as_str()]
                .into_iter()
                .flatten()
                .any(|s| s.eq_ignore_ascii_case(selector))
        {
            return Err(invalid("Linear returned a different issue"));
        }
        Ok(value)
    }
    // Reads after an unknown create target only the same chosen UUID. The create is never resent.
    fn create_verified(
        &self,
        write: (&str, &str, &str),
        read: (&str, &str),
        input: Value,
        verify: impl Fn(&Value) -> bool,
    ) -> io::Result<Value> {
        let id = valid_id(input["id"].as_str().unwrap_or(""))?;
        let matches = |record: &Value| record["id"] == id && verify(record);
        let result = self
            .query(write.0, json!({"input":&input}), write.1)
            .and_then(|reply| {
                let mut row = reply[write.2].clone();
                // Linear rewrites Markdown, so the new description can come back spelled
                // differently.
                if input["description"].is_string() && row["description"].is_string() {
                    row["description"] = input["description"].clone();
                }
                if reply["success"] == true && matches(&row) {
                    Ok(reply[write.2].clone())
                } else {
                    Err(invalid("unexpected create response"))
                }
            });
        match result {
            Ok(row) => Ok(row),
            Err(e) => {
                if let Ok(row) = self.query(read.0, json!({"id":id}), read.1)
                    && matches(&row)
                {
                    return Ok(row);
                }
                Err(unknown(id, e))
            }
        }
    }
    pub fn create_issue(
        &self,
        team: &str,
        fields: &IssueFields,
        chosen: Option<&str>,
    ) -> io::Result<Value> {
        if fields.title.is_none() {
            return Err(invalid("Supply an issue title"));
        }
        let mut input = fields.input()?;
        input["teamId"] = valid_id(team)?.into();
        input["id"] = write_id(chosen)?.into();
        self.create_verified(
            ("CreateIssue", "issueCreate", "issue"),
            ("SelectedIssue", "issue"),
            input,
            |v| v["team"]["id"] == team && fields.matches(v),
        )
    }
    pub fn update_issue(&self, selector: &str, fields: &IssueFields) -> io::Result<Value> {
        self.update_checked_issue(selector, fields, |_| Ok(()))
    }
    /// `check` sees the issue as it is right before the write and can refuse it. The write is
    /// sent once. Without a clear answer, one read decides whether it arrived.
    pub fn update_checked_issue(
        &self,
        selector: &str,
        fields: &IssueFields,
        check: impl FnOnce(&Value) -> io::Result<()>,
    ) -> io::Result<Value> {
        let input = fields.input()?;
        let target = self.selected_issue(selector)?;
        check(&target)?;
        let id = target["id"].as_str().unwrap();
        let confirmed = |reply: &Value| {
            let mut row = reply["issue"].clone();
            // Linear rewrites Markdown, so a saved description can come back spelled differently.
            if let Some(sent) = &fields.description
                && row["description"].is_string()
                && row["description"] != target["description"]
            {
                row["description"] = sent.as_str().into();
            }
            reply["success"] == true && row["id"] == id && fields.matches(&row)
        };
        let error = match self.query("UpdateIssue", json!({"id":id,"input":input}), "issueUpdate") {
            Ok(reply) if confirmed(&reply) => return Ok(reply["issue"].clone()),
            Ok(_) => invalid("returned issue differs from requested fields"),
            Err(error) => error,
        };
        self.selected_issue(id)
            .ok()
            .filter(|row| fields.matches(row))
            .ok_or_else(|| unknown(id, error))
    }
    pub fn project(&self, id: &str) -> io::Result<Value> {
        let v = self.query("ProjectById", json!({"id":valid_id(id)?}), "project")?;
        if v["id"] != id {
            return Err(invalid("Linear returned another project"));
        }
        Ok(v)
    }
    pub fn create_project(
        &self,
        name: &str,
        teams: &[String],
        body: Option<&str>,
        chosen: Option<&str>,
    ) -> io::Result<Value> {
        title(name)?;
        let mut expected = std::collections::BTreeSet::new();
        for id in teams {
            if !expected.insert(valid_id(id)?) {
                return Err(invalid("Duplicate project team ID"));
            }
        }
        if expected.is_empty() || expected.len() > 100 {
            return Err(invalid("Select one to 100 project teams"));
        }
        let mut input = json!({"id":write_id(chosen)?,"name":name,"teamIds":teams});
        if let Some(body) = body {
            description(body)?;
            input["description"] = body.into();
        }
        self.create_verified(
            ("CreateProject", "projectCreate", "project"),
            ("ProjectById", "project"),
            input,
            |row| {
                row["name"] == name
                    && body.is_none_or(|s| row["description"] == s)
                    && row["teams"]["pageInfo"]["hasNextPage"] == false
                    && row["teams"]["nodes"].as_array().is_some_and(|nodes| {
                        nodes
                            .iter()
                            .filter_map(|r| r["id"].as_str())
                            .collect::<std::collections::BTreeSet<_>>()
                            == expected
                    })
            },
        )
    }
    /// The page carries the project's `archivedAt`, as an archived project still answers.
    pub fn project_issues(&self, id: &str, limit: u32, cursor: Option<&str>) -> io::Result<Value> {
        let mut row = self
            .query(
                "ProjectIssues",
                json!({"id":valid_id(id)?,"first":limit.clamp(1,100),"after":cursor}),
                "project",
            )
            .map_err(missing)?;
        if row["id"] != id || !row["issues"]["nodes"].is_array() {
            return Err(invalid("Invalid project issue page"));
        }
        row["issues"]["archivedAt"] = row["archivedAt"].take();
        Ok(row["issues"].take())
    }
    /// Without a model, both issue and project views are listed.
    pub fn views(
        &self,
        model: Option<ViewModel>,
        team: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
    ) -> io::Result<Value> {
        let models = model.map_or(vec!["Issue", "Project"], |m| vec![m.name()]);
        let mut filter = json!({"modelName":{"in":models}});
        if let Some(team) = team {
            filter["team"] = team_filter(team);
        }
        self.query(
            "ProjectViews",
            json!({"filter":filter,"first":limit.clamp(1,100),"after":cursor}),
            "customViews",
        )
    }
    pub fn view(&self, id: &str) -> io::Result<Value> {
        let r = self.query("ViewById", json!({"id":valid_id(id)?}), "customView")?;
        if r["id"] != id {
            return Err(invalid("Linear returned another custom view"));
        }
        Ok(r)
    }
    /// The page carries the view's `archivedAt`, as an archived view still answers.
    pub fn view_items(
        &self,
        id: &str,
        model: ViewModel,
        limit: u32,
        cursor: Option<&str>,
    ) -> io::Result<Value> {
        let (operation, field) = match model {
            ViewModel::Issue => ("ViewIssues", "issues"),
            ViewModel::Project => ("ViewProjects", "projects"),
        };
        let mut r = self
            .query(
                operation,
                json!({"id":valid_id(id)?,"first":limit.clamp(1,100),"after":cursor}),
                "customView",
            )
            .map_err(missing)?;
        if r["id"] != id || r["modelName"] != model.name() || !r[field]["nodes"].is_array() {
            return Err(invalid(
                "Selected custom view or item kind differs from the response",
            ));
        }
        r[field]["archivedAt"] = r["archivedAt"].take();
        Ok(r[field].take())
    }
    pub fn add_relation(
        &self,
        source: &str,
        other: &str,
        kind: Relation,
        chosen: Option<&str>,
    ) -> io::Result<Value> {
        let id = write_id(chosen)?;
        let a = self.selected_issue(source)?;
        let b = self.selected_issue(other)?;
        self.relate_selected(&a, &b, kind, &id)
    }
    pub(super) fn relate_selected(
        &self,
        a: &Value,
        b: &Value,
        kind: Relation,
        id: &str,
    ) -> io::Result<Value> {
        let (source, target, kind) = match kind {
            Relation::BlockedBy => (&b["id"], &a["id"], "blocks"),
            Relation::Blocks => (&a["id"], &b["id"], "blocks"),
            Relation::RelatedTo => (&a["id"], &b["id"], "related"),
            Relation::DuplicateOf => (&a["id"], &b["id"], "duplicate"),
        };
        if source == target {
            return Err(invalid("Cannot relate an issue to itself"));
        }
        let input = json!({"id":id,"issueId":source,"relatedIssueId":target,"type":kind});
        self.create_verified(
            ("CreateRelation", "issueRelationCreate", "issueRelation"),
            ("RelationById", "issueRelation"),
            input,
            |r| {
                r["type"] == kind
                    && ((&r["issue"]["id"] == source && &r["relatedIssue"]["id"] == target)
                        || (kind == "related"
                            && &r["issue"]["id"] == target
                            && &r["relatedIssue"]["id"] == source))
            },
        )
    }
    pub fn attach_link(
        &self,
        issue: &str,
        name: &str,
        link: &str,
        chosen: Option<&str>,
    ) -> io::Result<Value> {
        Self::validate_link(name, link)?;
        let id = write_id(chosen)?;
        let issue = self.selected_issue(issue)?;
        self.attach_selected(&issue, name, link, &id)
    }
    pub(super) fn validate_link(name: &str, link: &str) -> io::Result<()> {
        title(name)?;
        let url = reqwest::Url::parse(link).map_err(|_| invalid("Expected an HTTP(S) link"))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || link.len() > 8192
            || link.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(invalid("Expected an HTTP(S) link without credentials"));
        }
        Ok(())
    }
    pub(super) fn attach_selected(
        &self,
        issue: &Value,
        name: &str,
        link: &str,
        id: &str,
    ) -> io::Result<Value> {
        let input = json!({"id":id,"issueId":issue["id"],"title":name,"url":link});
        self.create_verified(
            ("CreateLink", "attachmentCreate", "attachment"),
            ("LinkById", "attachment"),
            input,
            |r| r["issue"]["id"] == issue["id"] && r["title"] == name && r["url"] == link,
        )
    }
    pub fn remove_relation(&self, issue: &str, id: &str) -> io::Result<Value> {
        let id = valid_id(id)?;
        let issue = self.selected_issue(issue)?;
        let r = self.query("RelationById", json!({"id":id}), "issueRelation")?;
        if r["id"] != id
            || r["issue"]["id"] != issue["id"] && r["relatedIssue"]["id"] != issue["id"]
        {
            return Err(invalid("Relation does not belong to the selected issue"));
        }
        self.delete_verified("DeleteRelation", "issueRelationDelete", id)
    }
    pub fn remove_comment(&self, issue: &str, id: &str) -> io::Result<Value> {
        let id = valid_id(id)?;
        let target = self.selected_issue(issue)?;
        let comment = self.comment(id)?;
        if comment["id"] != id || comment["issue"]["id"] != target["id"] {
            return Err(invalid("Comment does not belong to the selected issue"));
        }
        self.delete_verified("DeleteComment", "commentDelete", id)
    }
    pub(super) fn delete_verified(
        &self,
        operation: &str,
        field: &str,
        id: &str,
    ) -> io::Result<Value> {
        let r = self
            .query(operation, json!({"id":id}), field)
            .map_err(|e| unknown(id, e))?;
        if r["success"] != true || r["entityId"] != id {
            return Err(unknown(id, "missing deletion confirmation"));
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests;
