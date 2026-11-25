//! Update metadata and readiness on the numeric merge request selected by the owner.
use super::{Binding, GitLab, IssueUpdate, Method, Resource, Value, invalid, io, json};
use std::time::{Duration, Instant};

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct MrUpdate {
    pub title: Option<String>,
    pub body: Option<String>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    pub ready_for_review: Option<bool>,
}
impl MrUpdate {
    fn into_fields(mut self) -> io::Result<(IssueUpdate, bool)> {
        if self.ready_for_review == Some(false) {
            return Err(invalid("Omit readyForReview or select true"));
        }
        self.add_labels.retain(|s| !s.trim().is_empty());
        self.remove_labels.retain(|s| !s.trim().is_empty());
        Ok((
            IssueUpdate {
                title: self.title,
                body: self.body,
                add_labels: self.add_labels,
                remove_labels: self.remove_labels,
                ..IssueUpdate::default()
            },
            self.ready_for_review == Some(true),
        ))
    }
}
fn failure(code: &str, message: &str) -> Value {
    json!({"ok":false,"errorCode":code,"error":message})
}
fn ready_title(title: &str) -> Option<&str> {
    let n = ["draft", "wip"].iter().find_map(|tag| {
        let leading = title.as_bytes();
        for (left, right) in [("[", "]"), ("(", ")")] {
            let prefix = format!("{left}{tag}{right}");
            if leading
                .get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix.as_bytes()))
            {
                return Some(prefix.len());
            }
        }
        if !leading
            .get(..tag.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(tag.as_bytes()))
        {
            return None;
        }
        let rest = &title[tag.len()..];
        let trimmed = rest.trim_start();
        if trimmed.starts_with(':')
            || trimmed.len() != rest.len()
                && trimmed
                    .strip_prefix('-')
                    .is_some_and(|s| s.starts_with(char::is_whitespace))
        {
            return Some(title.len() - trimmed.len() + 1);
        }
        None
    })?;
    Some(title[n..].trim_start())
}
fn elapsed(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "GitLab merge request edit preflight expired",
        ))
    } else {
        Ok(())
    }
}
impl Binding {
    pub fn update_mr(
        &self,
        id: u64,
        iid: u64,
        updates: MrUpdate,
        check: impl Fn() -> io::Result<()>,
        invalidate: impl Fn(),
    ) -> io::Result<Value> {
        self.0
            .api
            .edit_selected_mr(id, iid, updates, check, invalidate)
    }
}
impl GitLab {
    pub fn owner_update_mr(&mut self, selector: &str, updates: MrUpdate) -> io::Result<Value> {
        if self.token.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Select an authenticated GitLab account to edit a merge request",
            ));
        }
        let iid = self.iid(Resource::MergeRequest, selector)?;
        let project = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&project.to_string());
        let result = self.edit_selected_mr(project, iid, updates, || Ok(()), || {})?;
        if result["ok"] != true {
            return Err(io::Error::other(
                result["error"]
                    .as_str()
                    .unwrap_or("GitLab could not confirm the update")
                    .to_owned(),
            ));
        }
        Ok(result)
    }
    // Both the normal /ready command and mergeRequestSetDraft apply GitLab's wip_event=ready.
    // Use a read-only schema probe so a renamed project path cannot retarget the write.
    fn supports_mr_ready(&self) -> io::Result<bool> {
        let r=self.field_graphql_request("query RucaMRReadySchema { __schema { mutationType { fields(includeDeprecated:true) { name } } } }",json!({}))?;
        // A private or unavailable GraphQL endpoint can also answer 404.
        // The title compatibility path requires a successful schema response.
        let unknown = || invalid("Could not verify GitLab merge request readiness support");
        if r.status() != reqwest::StatusCode::OK {
            return Err(unknown());
        }
        let data: Value = crate::api::read_json(r)?;
        if data
            .get("errors")
            .is_some_and(|e| e.as_array().is_none_or(|a| !a.is_empty()))
        {
            return Err(unknown());
        }
        let ty = data["data"]["__schema"]
            .get("mutationType")
            .ok_or_else(unknown)?;
        if ty.is_null() {
            return Ok(false);
        }
        let fields = ty["fields"].as_array().ok_or_else(unknown)?;
        if fields.is_empty()
            || fields
                .iter()
                .any(|v| v["name"].as_str().is_none_or(str::is_empty))
        {
            return Err(unknown());
        }
        Ok(fields.iter().any(|v| v["name"] == "mergeRequestSetDraft"))
    }
    fn edit_selected_mr(
        &self,
        id: u64,
        iid: u64,
        updates: MrUpdate,
        check: impl Fn() -> io::Result<()>,
        invalidate: impl Fn(),
    ) -> io::Result<Value> {
        let (fields, ready) = updates.into_fields()?;
        if ready && fields.title.is_some() {
            return Ok(failure(
                "gitlab.readyTitleConflict",
                "Cannot update the title while marking a merge request ready",
            ));
        }
        if fields.title.as_ref().is_some_and(|s| s.trim().is_empty()) {
            return Ok(failure("titleRequired", "Title is required"));
        }
        fields.validate()?;
        let deadline = Instant::now() + Duration::from_secs(60);
        let guard = || {
            check()?;
            elapsed(deadline)
        };
        let read = || self.checked_mr(id, iid, &check);
        let before = read()?;
        let identity = (before["id"].clone(), before["sha"].clone());
        let same = |m: &Value| m["id"] == identity.0 && m["sha"] == identity.1;
        let fresh = || {
            let m = read()?;
            check()?;
            if !same(&m) {
                return Err(invalid(
                    "The GitLab merge request identity or source commit changed",
                ));
            }
            Ok(m)
        };
        let recheck = |last: &Value| {
            let m = fresh()?;
            if m["updated_at"]
                .as_str()
                .and_then(|s| s.parse::<jiff::Timestamp>().ok())
                .is_none()
                || m["updated_at"] != last["updated_at"]
                || m["draft"] != last["draft"]
                || m["title"] != last["title"]
                || fields.pending(&m)? != fields.pending(last)?
            {
                return Err(invalid(
                    "GitLab changed the selected merge request. Refresh before writing",
                ));
            }
            guard()?;
            Ok(())
        };
        let number = iid.to_string();
        let path = ["merge_requests", number.as_str()];
        let put = |v: Value, wanted: &IssueUpdate| -> io::Result<()> {
            guard()?;
            let result = self.object(Method::PUT, &path, Some(v));
            invalidate();
            match result {
                Ok(row) => {
                    self.card(&row, id, Resource::MergeRequest, iid)?;
                    if !same(&row) || wanted.pending(&row)? != json!({}) {
                        return Err(invalid(
                            "GitLab returned a different merge request or title",
                        ));
                    }
                    Ok(())
                }
                Err(e) if e.get_ref().is_some_and(|v| v.is::<reqwest::Error>()) => Ok(()),
                Err(e) => Err(e),
            }
        };
        let mut after = before;
        let mut marked_ready = false;
        if ready && after["draft"] != false {
            if after["draft"] != true {
                return Err(invalid("Cannot establish GitLab draft state"));
            }
            guard()?;
            let modern = self.supports_mr_ready()?;
            recheck(&after)?;
            if modern {
                let result = self.request(
                    Method::POST,
                    self.url(&["merge_requests", &number, "notes"]),
                    Some(json!({"body":"/ready"})),
                );
                invalidate();
                match result {
                    Ok(r) if r.status() == reqwest::StatusCode::ACCEPTED => {}
                    Err(e) if e.get_ref().is_some_and(|v| v.is::<reqwest::Error>()) => {}
                    _ => {
                        return Err(invalid(
                            "GitLab did not confirm the ready command. Refresh before retrying",
                        ));
                    }
                }
            } else {
                let title = after["title"]
                    .as_str()
                    .and_then(ready_title)
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| {
                        invalid("Cannot confirm a removable GitLab draft title prefix")
                    })?;
                let title = title.trim();
                put(
                    json!({"title":title}),
                    &IssueUpdate {
                        title: Some(title.to_owned()),
                        ..IssueUpdate::default()
                    },
                )?;
            }
            after = fresh()?;
            if after["draft"] != false {
                return Err(invalid("GitLab did not confirm the merge request is ready"));
            }
            marked_ready = true;
        }
        let metadata = || -> io::Result<()> {
            let pending = fields.pending(&after)?;
            if pending != json!({}) {
                recheck(&after)?;
                put(pending, &fields)?;
                let result = fresh()?;
                if fields.pending(&result)? != json!({}) || ready && result["draft"] != false {
                    return Err(invalid(
                        "GitLab did not confirm the requested merge request fields",
                    ));
                }
            }
            check()
        };
        match metadata() {
            Ok(()) => Ok(json!({"ok":true})),
            Err(_) if marked_ready => {
                let mut names = Vec::new();
                if fields.body.is_some() {
                    names.push("description");
                }
                if !fields.add_labels.is_empty() || !fields.remove_labels.is_empty() {
                    names.push("labels");
                }
                let names = names.join(" and ");
                Ok(
                    json!({"ok":false,"error":format!("GitLab marked the merge request ready, but could not confirm the {names} update. Retry only those edits.")}),
                )
            }
            Err(e) => Err(e),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_hidden_graphql_endpoint_never_falls_back_to_a_title_write() {
        use crate::{api, github::service_test::serve};
        let project = json!({"id":47,"path_with_namespace":"group/repo"});
        let mr = json!({"id":671,"iid":7,"project_id":47,"target_project_id":47,"source_project_id":47,"state":"opened","draft":true,
            "web_url":"https://gitlab.com/group/repo/-/merge_requests/7","title":"Draft: kept","sha":"a".repeat(40),"updated_at":"2026-11-25T00:10:20Z"});
        let (answer, requests) = serve(
            vec![
                (200, project.to_string()),
                (200, mr.to_string()),
                (404, "{}".into()),
            ],
            |base| {
                let gitlab = GitLab {
                    project: "group/repo".into(),
                    instance: crate::gitlab::instance_origin("gitlab.com").unwrap(),
                    base: reqwest::Url::parse(&format!("{base}/api/v4/projects/47")).unwrap(),
                    client: api::client().unwrap(),
                    token: Some(reqwest::header::HeaderValue::from_static("fixture")),
                };
                gitlab.edit_selected_mr(
                    47,
                    7,
                    MrUpdate {
                        ready_for_review: Some(true),
                        ..Default::default()
                    },
                    || Ok(()),
                    || panic!("unexpected write"),
                )
            },
        );
        assert!(answer.is_err());
        assert_eq!(requests[2].target, "/api/graphql");
        assert!(
            requests[2].payload["query"]
                .as_str()
                .unwrap()
                .starts_with("query ")
        );
    }
    #[test]
    fn legacy_draft_prefix_preserves_the_rest_of_the_title() {
        for prefix in ["Draft: ", "wip  : ", "Draft - ", "(WIP)  ", "[Draft]"] {
            assert_eq!(
                ready_title(&format!("{prefix}배포 하기")),
                Some("배포 하기")
            );
        }
        for text in ["drafting", "Draft-release", "WIP-x", "not a draft"] {
            assert_eq!(ready_title(text), None);
        }
    }
}
