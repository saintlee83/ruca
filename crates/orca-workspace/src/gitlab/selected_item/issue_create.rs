//! Create one issue in the already pinned numeric project, verifying the authenticated author.
use super::{Binding, GitLab, Method, Resource, Value, invalid, io, json};
pub fn creation_failure(e: io::Error) -> Value {
    if e.kind() == io::ErrorKind::InvalidData {
        json!({"ok":false,"error":"Unexpected response from GitLab","errorCode":"gitlab.unexpectedResponse"})
    } else {
        json!({"ok":false,"error":"Could not confirm the GitLab creation. Check existing issues before starting a new request."})
    }
}
pub struct NewIssue<'a> {
    pub title: &'a str,
    pub body: &'a str,
}
impl NewIssue<'_> {
    pub fn validate(&self) -> io::Result<()> {
        let title = self.title.trim();
        if title.is_empty()
            || title.chars().count() > 255
            || title.chars().any(char::is_control)
            || self.body.len() > 64 * 1024
        {
            return Err(invalid(
                "Provide a single-line GitLab issue title and up to 64 KiB of description",
            ));
        }
        super::comments::validate_text(self.body, true)?;
        Ok(())
    }
}
impl Binding {
    pub fn create_actor(&self) -> io::Result<u64> {
        self.0.api.creation_actor()
    }
    pub fn issue_creation_scope(&self) -> &str {
        self.0.web()
    }
    pub fn check_project_actor(
        &self,
        project: u64,
        actor: u64,
        guard: &dyn Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let api = &self.0.api;
        guard()?;
        if api.project_id()? != project {
            return Err(invalid("Selected GitLab project changed"));
        }
        guard()?;
        if api.creation_actor()? != actor {
            return Err(invalid("Selected GitLab user changed"));
        }
        guard()
    }
    pub fn submit_issue(
        &self,
        project: u64,
        actor: u64,
        q: &NewIssue<'_>,
    ) -> io::Result<(u64, u64)> {
        self.0.api.submit_verified_issue(project, actor, q)
    }
    pub fn creation_receipt(
        &self,
        project: u64,
        actor: u64,
        id: u64,
        iid: u64,
    ) -> io::Result<Value> {
        let api = &self.0.api;
        let row = api.object(Method::GET, &["issues", &iid.to_string()], None)?;
        api.issue_receipt(&row, project, actor, id, iid)
    }
}
impl GitLab {
    fn creation_actor(&self) -> io::Result<u64> {
        self.test_connection()?["id"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("Cannot identify the selected GitLab creator"))
    }
    fn issue_receipt(
        &self,
        row: &Value,
        project: u64,
        actor: u64,
        id: u64,
        iid: u64,
    ) -> io::Result<Value> {
        let card = self.card(row, project, Resource::Issue, iid)?;
        if row["id"] != id || row["author"]["id"] != actor {
            return Err(invalid("Cannot verify the created issue and author"));
        }
        Ok(json!({"ok":true,"number":iid,"url":card["url"]}))
    }
    fn submit_verified_issue(
        &self,
        project: u64,
        actor: u64,
        q: &NewIssue<'_>,
    ) -> io::Result<(u64, u64)> {
        q.validate()?;
        let response = self.send(
            Method::POST,
            self.url(&["issues"]),
            Some(json!({"title":q.title.trim(),"description":q.body})),
        )?;
        if response.status() != reqwest::StatusCode::CREATED {
            return Err(invalid("GitLab did not return an issue creation receipt"));
        }
        let row: Value = crate::api::read_json(response)?;
        let id = row["id"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
        let iid = row["iid"]
            .as_u64()
            .filter(|n| (1..=9_007_199_254_740_991).contains(n))
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
        self.issue_receipt(&row, project, actor, id, iid)?;
        let description_matches = match row.get("description") {
            Some(Value::String(text)) => text == q.body,
            Some(Value::Null) => q.body.is_empty(),
            _ => false,
        };
        if row["title"] != q.title.trim() || !description_matches {
            return Err(invalid("GitLab returned different issue contents"));
        }
        Ok((id, iid))
    }
    pub fn owner_create_issue_receipt(&mut self, q: &NewIssue<'_>) -> io::Result<Value> {
        q.validate()?;
        let project = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&project.to_string());
        let actor = self.creation_actor()?;
        if self.project_id()? != project {
            return Err(invalid("Selected GitLab project changed"));
        }
        let (id, iid) = self.submit_verified_issue(project, actor, q)?;
        if self.creation_actor()? != actor || self.project_id()? != project {
            return Err(invalid("Selected GitLab creator or project changed"));
        }
        let row = self.object(Method::GET, &["issues", &iid.to_string()], None)?;
        self.issue_receipt(&row, project, actor, id, iid)
    }
}
