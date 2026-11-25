//! Change only the requested fields on a verified issue in the selected numeric project.
mod assignees;
use super::{Binding, GitLab, Method, Resource, Value, invalid, io, json};
use assignees::Assignments;
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct IssueUpdate {
    pub state: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    pub add_assignees: Vec<String>,
    pub remove_assignees: Vec<String>,
}

impl IssueUpdate {
    pub fn validate(&self) -> io::Result<()> {
        if self.title.as_ref().is_some_and(|s| {
            (!s.is_empty() && s.trim().is_empty())
                || s.chars().count() > 255
                || s.chars().any(char::is_control)
        }) {
            return Err(invalid(
                "Use a nonempty single-line issue title of up to 255 characters",
            ));
        }
        if let Some(text) = &self.body {
            super::comments::validate_text(text, true)?;
        }
        if self
            .state
            .as_deref()
            .is_some_and(|s| !matches!(s, "opened" | "closed"))
        {
            return Err(invalid("Choose opened or closed for the issue"));
        }
        let add = super::super::manage::labels(&self.add_labels)?;
        let remove = super::super::manage::labels(&self.remove_labels)?;
        if !add.is_disjoint(&remove) {
            return Err(invalid("Cannot add and remove the same issue label"));
        }
        Assignments::validate(self)
    }
    pub(super) fn pending(&self, row: &Value) -> io::Result<Value> {
        let mut payload = json!({});
        if let Some(title) = &self.title
            && !title.is_empty()
            && row["title"] != title.trim()
        {
            payload["title"] = title.trim().into();
        }
        if let Some(text) = &self.body {
            let actual = match row.get("description") {
                Some(Value::String(current)) => current.as_str(),
                Some(Value::Null) => "",
                _ => {
                    return Err(invalid(
                        "Cannot verify the current GitLab issue description",
                    ));
                }
            };
            if actual != text {
                payload["description"] = json!(text);
            }
        }
        if let Some(state) = &self.state {
            if !matches!(row["state"].as_str(), Some("opened" | "closed")) {
                return Err(invalid("Cannot change this issue's current state"));
            }
            if row["state"] != *state {
                payload["state_event"] = if state == "closed" { "close" } else { "reopen" }.into();
            }
        }
        if !self.add_labels.is_empty() || !self.remove_labels.is_empty() {
            let labels = row["labels"]
                .as_array()
                .and_then(|v| v.iter().map(Value::as_str).collect::<Option<BTreeSet<_>>>())
                .ok_or_else(|| invalid("Cannot verify the current GitLab labels"))?;
            for (key, wanted, already_present) in [
                ("add_labels", &self.add_labels, false),
                ("remove_labels", &self.remove_labels, true),
            ] {
                let delta: Vec<_> = wanted
                    .iter()
                    .map(String::as_str)
                    .filter(|s| labels.contains(s) == already_present)
                    .collect();
                if !delta.is_empty() {
                    payload[key] = delta.join(",").into();
                }
            }
        }
        Ok(payload)
    }
}

impl Binding {
    pub fn update_issue(
        &self,
        project: u64,
        iid: u64,
        fields: &IssueUpdate,
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        self.0
            .api
            .edit_selected_issue(project, iid, fields, check)
            .map(|_| ())
    }
}
impl GitLab {
    pub fn owner_update_issue(
        &mut self,
        selector: &str,
        fields: &IssueUpdate,
    ) -> io::Result<Value> {
        fields.validate()?;
        if self.token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Select an authenticated GitLab account to edit an issue",
            ));
        }
        let iid = self.iid(Resource::Issue, selector)?;
        let project = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&project.to_string());
        self.edit_selected_issue(project, iid, fields, || Ok(()))
    }
    fn edit_selected_issue(
        &self,
        project: u64,
        iid: u64,
        fields: &IssueUpdate,
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<Value> {
        fields.validate()?;
        let deadline = Instant::now() + Duration::from_secs(60);
        let iid_text = iid.to_string();
        let path = ["issues", iid_text.as_str()];
        let read = || {
            check()?;
            if self.project_id()? != project {
                return Err(invalid("The selected GitLab project changed"));
            }
            check()?;
            let row = self.object(Method::GET, &path, None)?;
            self.card(&row, project, Resource::Issue, iid)?;
            if !row["moved_to_id"].is_null() {
                return Err(invalid("The GitLab issue moved"));
            }
            check()?;
            Ok(row)
        };
        let before = read()?;
        let payload = fields.pending(&before)?;
        let guard = || {
            check()?;
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "GitLab issue edit preflight expired",
                ));
            }
            Ok(())
        };
        let assignments = Assignments::prepare(self, &before, fields, &guard)?;
        if payload == json!({}) && assignments.satisfied(&before)? {
            return Ok(before);
        }
        guard()?;
        assignments.check_mode(self, &before)?;
        let now = read()?;
        if now["id"] != before["id"]
            || now["updated_at"]
                .as_str()
                .and_then(|s| s.parse::<jiff::Timestamp>().ok())
                .is_none()
            || now["updated_at"] != before["updated_at"]
            || fields.pending(&now)? != payload
            || !assignments.same_users(&before, &now)?
        {
            return Err(invalid(
                "The selected GitLab issue changed. Refresh before editing",
            ));
        }
        guard()?;
        let unconfirmed = || {
            io::Error::other(
                "Could not confirm the selected GitLab issue changes. Refresh before retrying",
            )
        };
        let verified = || {
            let row = read().map_err(|_| unconfirmed())?;
            if row["id"] != before["id"] || fields.pending(&row)? != json!({}) {
                return Err(unconfirmed());
            }
            Ok(row)
        };
        let after = if payload == json!({}) {
            now
        } else {
            match self.object(Method::PUT, &path, Some(payload)) {
                Ok(receipt) => {
                    self.card(&receipt, project, Resource::Issue, iid)
                        .map_err(|_| unconfirmed())?;
                    if receipt["id"] != before["id"] || fields.pending(&receipt)? != json!({}) {
                        return Err(unconfirmed());
                    }
                }
                Err(e) if e.get_ref().is_some_and(|v| v.is::<reqwest::Error>()) => {}
                Err(e) => return Err(e),
            }
            verified()?
        };
        assignments.apply(self, &iid_text, after, verified, guard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_issue_assignment_requires_the_numeric_target_and_a_verified_command_result() {
        use crate::{api, github::service_test::serve};
        let project = json!({"id":41,"path_with_namespace":"group/repo"}).to_string();
        let initial = json!({"id":99,"iid":4,"project_id":41,"state":"opened","web_url":"https://gitlab.com/group/repo/-/work_items/4","title":"issue","updated_at":"2026-11-25T00:10:20Z","assignees":[{"id":5,"username":"owner"}]});
        let mut after = initial.clone();
        after["assignees"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":7,"username":"kim"}));
        let inputs = IssueUpdate {
            add_assignees: vec!["@Kim".into()],
            ..Default::default()
        };
        let mode=json!({"data":{"workItem":{"id":"gid://gitlab/WorkItem/99","iid":"4","webUrl":"https://gitlab.com/group/repo/-/work_items/4","workItemType":{"widgetDefinitions":[{"__typename":"WorkItemWidgetDefinitionAssignees","allowsMultipleAssignees":true}]}}}}).to_string();
        let (answer, requests) = serve(
            vec![
                (200, project.clone()),
                (200, initial.to_string()),
                (
                    200,
                    json!([{"id":7,"username":"kim","state":"active"}]).to_string(),
                ),
                (200, mode.clone()),
                (200, project.clone()),
                (200, initial.to_string()),
                (200, mode),
                (202, "{}".into()),
                (200, project),
                (200, after.to_string()),
            ],
            |origin| {
                let gitlab = GitLab {
                    instance: crate::gitlab::instance_origin("gitlab.com").unwrap(),
                    client: api::client().unwrap(),
                    project: "group/repo".into(),
                    base: reqwest::Url::parse(&format!("{origin}/api/v4/projects/41")).unwrap(),
                    token: Some(reqwest::header::HeaderValue::from_static("fixture")),
                };
                gitlab.edit_selected_issue(41, 4, &inputs, || Ok(()))
            },
        );
        assert_eq!(answer.unwrap(), after);
        let writes: Vec<_> = requests
            .iter()
            .filter(|r| r.method != "GET" && r.target != "/api/graphql")
            .collect();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].target, "/api/v4/projects/41/issues/4/notes");
        assert_eq!(writes[0].payload, json!({"body":"/assign @kim"}));
    }
    #[test]
    fn issue_edit_sends_only_requested_deltas_and_accepts_a_cleared_description() {
        let row =
            json!({"title":"제목","state":"opened","description":null,"labels":["keep","old"]});
        let fields = IssueUpdate {
            title: Some("제목".into()),
            body: Some(String::new()),
            state: Some("closed".into()),
            add_labels: vec!["keep".into(), "new".into()],
            remove_labels: vec!["missing".into(), "old".into()],
            ..Default::default()
        };
        fields.validate().unwrap();
        let no_title = IssueUpdate {
            title: Some(String::new()),
            ..Default::default()
        };
        no_title.validate().unwrap();
        assert_eq!(no_title.pending(&row).unwrap(), json!({}));
        assert_eq!(
            fields.pending(&row).unwrap(),
            json!({"state_event":"close","add_labels":"new","remove_labels":"old"})
        );
        assert!(
            IssueUpdate {
                body: Some("hello\n  /move other/project".into()),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            IssueUpdate {
                add_labels: vec!["x".into()],
                remove_labels: vec!["x".into()],
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }
}
