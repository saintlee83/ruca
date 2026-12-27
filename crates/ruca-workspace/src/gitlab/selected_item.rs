//! Project-bound GitLab work item cards and details.
mod comments;
pub use comments::validate_comment;
mod details;
mod issue_create;
pub use issue_create::{NewIssue, creation_failure};
mod issue_edit;
mod jobs;
pub use issue_edit::IssueUpdate;
pub use jobs::Job;
mod lists;
pub use lists::{ListKind, ListQuery};
mod merge;
pub use merge::MergeMethod;
mod mr_edit;
pub use mr_edit::MrUpdate;
mod resolution;
mod reviewers;
mod state;
use super::{GitLab, Method, Resource, ReviewStackApi, Value, json};
use crate::{Project, Store, invalid};
pub use details::Options;
pub use state::MrState;
use std::io;

#[derive(Clone, Copy)]
pub enum ProjectOptions {
    Labels,
    AssignableUsers,
}

pub struct Binding(ReviewStackApi);
impl Binding {
    pub fn local(store: &Store, p: &Project, origin: &str) -> io::Result<Self> {
        let api = ReviewStackApi::pinned(store, p, origin)?;
        if !api.authenticated() {
            return Err(invalid("Select an authenticated GitLab account"));
        }
        Ok(Self(api))
    }
    pub fn pin(&mut self) -> io::Result<u64> {
        let id = self.0.api.project_id()?;
        self.0.pin_project(id);
        Ok(id)
    }
    pub fn same(&self, other: &Self) -> bool {
        self.0.same(&other.0)
    }
    pub fn matches(&self, host: &str, path: &str) -> bool {
        self.0.api.matches_item_project(host, path)
    }
    pub fn project_options(&self, id: u64, options: ProjectOptions) -> io::Result<Value> {
        self.0.api.project_options(id, options)
    }
    pub fn details(&self, id: u64, r: Resource, iid: u64, o: Options) -> io::Result<Value> {
        self.0.api.item_details(
            id,
            r,
            iid,
            o,
            std::time::Instant::now() + std::time::Duration::from_secs(85),
        )
    }
    pub fn query(&self, id: u64, r: Resource, iid: u64) -> io::Result<Value> {
        self.0.api.selected_card(id, r, iid)
    }
}
fn string(v: &Value, max: usize) -> io::Result<&str> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control))
        .ok_or_else(|| invalid("Invalid GitLab work-item metadata"))
}
impl GitLab {
    fn checked_mr(
        &self,
        project: u64,
        iid: u64,
        guard: &impl Fn() -> io::Result<()>,
    ) -> io::Result<Value> {
        guard()?;
        if self.project_id()? != project {
            return Err(invalid("Selected GitLab project changed"));
        }
        guard()?;
        let mr = self.object(Method::GET, &["merge_requests", &iid.to_string()], None)?;
        self.card(&mr, project, Resource::MergeRequest, iid)?;
        let sha = mr["sha"]
            .as_str()
            .filter(|v| crate::github::checks::valid_check_head(v))
            .ok_or_else(|| invalid("Cannot verify the GitLab merge request head"))?;
        if !mr["diff_refs"]["head_sha"].is_null() && mr["diff_refs"]["head_sha"] != sha {
            return Err(invalid("GitLab merge request head changed"));
        }
        Ok(mr)
    }
    pub fn matches_item_project(&self, host: &str, path: &str) -> bool {
        crate::api::https_authority(host).is_ok_and(|v| v.origin() == self.instance.origin())
            && path.eq_ignore_ascii_case(&self.project)
    }
    pub fn owner_project_options(&mut self, options: ProjectOptions) -> io::Result<Value> {
        let id = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&id.to_string());
        self.project_options(id, options)
    }
    fn project_options(&self, id: u64, options: ProjectOptions) -> io::Result<Value> {
        if self.project_id()? != id {
            return Err(invalid("Selected GitLab project changed"));
        }
        let path: &[&str] = match options {
            ProjectOptions::Labels => &["labels"],
            ProjectOptions::AssignableUsers => &["members", "all"],
        };
        let rows = self.item_pages(
            path,
            std::time::Instant::now() + std::time::Duration::from_secs(55),
        )?;
        if self.project_id()? != id {
            return Err(invalid("Selected GitLab project changed"));
        }
        let values = rows
            .iter()
            .filter_map(|v| match options {
                ProjectOptions::Labels => v["name"]
                    .as_str()
                    .filter(|n| !n.is_empty())
                    .map(|n| Value::String(n.to_owned())),
                ProjectOptions::AssignableUsers => details::user(v),
            })
            .collect::<Vec<_>>();
        let result = Value::Array(values);
        if serde_json::to_vec(&result)?.len() > 800 * 1024 {
            return Err(invalid("GitLab options exceed the response limit"));
        }
        Ok(result)
    }
    pub fn owner_details(&mut self, r: Resource, iid: u64, o: Options) -> io::Result<Value> {
        let id = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&id.to_string());
        self.item_details(
            id,
            r,
            iid,
            o,
            std::time::Instant::now() + std::time::Duration::from_secs(85),
        )
    }
    pub fn owner_card(
        &mut self,
        host: &str,
        path: &str,
        r: Resource,
        iid: u64,
    ) -> io::Result<Value> {
        if !self.matches_item_project(host, path) {
            return Err(invalid("Choose the selected GitLab project and host"));
        }
        let id = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&id.to_string());
        self.selected_card(id, r, iid)
    }
    fn selected_card(&self, id: u64, r: Resource, iid: u64) -> io::Result<Value> {
        if iid == 0 || iid > 9_007_199_254_740_991 || self.project_id()? != id {
            return Err(invalid("Selected GitLab project or IID changed"));
        }
        let value = match self.object(Method::GET, &[r.segment(), &iid.to_string()], None) {
            Ok(v) => self.card(&v, id, r, iid)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Value::Null,
            Err(e) => return Err(e),
        };
        if self.project_id()? != id {
            return Err(invalid("Selected GitLab project changed"));
        }
        Ok(value)
    }
    fn card(&self, v: &Value, id: u64, r: Resource, iid: u64) -> io::Result<Value> {
        let number = v["id"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("Missing GitLab item identity"))?;
        let project_url = format!(
            "{}/{}/-/",
            self.instance.as_str().trim_end_matches('/'),
            self.project
        );
        let actual_url = v["web_url"].as_str().unwrap_or("").trim_end_matches('/');
        let url = if r == Resource::Issue
            && actual_url.eq_ignore_ascii_case(&format!("{project_url}work_items/{iid}"))
        {
            format!("{project_url}work_items/{iid}")
        } else {
            format!("{project_url}{}/{iid}", r.segment())
        };
        if v["iid"] != iid
            || v["project_id"] != id
            || r == Resource::MergeRequest && v["target_project_id"] != id
            || !actual_url.eq_ignore_ascii_case(&url)
        {
            return Err(invalid("GitLab returned an unrelated work item"));
        }
        let title = string(&v["title"], 8192)?;
        let labels = v["labels"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|l| string(l.get("name").unwrap_or(l), 256))
            .collect::<io::Result<Vec<_>>>()?;
        let mr = r == Resource::MergeRequest;
        let kind = if mr { "mr" } else { "issue" };
        let state = match v["state"].as_str() {
            Some("merged") if mr => "merged",
            Some("locked") if mr => "locked",
            Some("closed" | "locked") => "closed",
            Some("opened")
                if mr
                    && (v["draft"] == true
                        || title.to_ascii_lowercase().starts_with("draft:")
                        || title.to_ascii_lowercase().starts_with("wip:")) =>
            {
                "draft"
            }
            Some("opened") => "opened",
            _ => return Err(invalid("Unknown GitLab work-item state")),
        };
        let authority = self
            .instance
            .as_str()
            .strip_prefix("https://")
            .unwrap_or("")
            .trim_end_matches('/');
        let mut item = json!({"id":format!("gitlab-{kind}-{number}"),"type":kind,"number":iid,"title":title,"state":state,"url":url,"labels":labels,"updatedAt":v["updated_at"].as_str().unwrap_or(""),"author":v["author"]["username"].as_str(),"projectRef":{"host":authority,"path":self.project},"repoId":self.project});
        if mr {
            for (key, out) in [
                ("source_branch", "branchName"),
                ("target_branch", "baseRefName"),
            ] {
                if let Some(s) = v[key].as_str() {
                    item[out] = json!(s);
                }
            }
            item["isCrossRepository"] =
                json!(v["source_project_id"].as_u64().is_some_and(|n| n != id));
            if v.get("has_conflicts").is_some() || v.get("detailed_merge_status").is_some() {
                let diff = v.get("changes_count").is_none_or(|c| !c.is_null());
                item["mergeable"] = json!(if diff
                    && (v["has_conflicts"] == true
                        || matches!(
                            v["detailed_merge_status"].as_str(),
                            Some("broken_status" | "conflict")
                        )) {
                    "CONFLICTING"
                } else if v["detailed_merge_status"] == "mergeable"
                    || v.get("detailed_merge_status").is_none()
                        && v["merge_status"] == "can_be_merged"
                {
                    "MERGEABLE"
                } else {
                    "UNKNOWN"
                });
            }
        }
        Ok(item)
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentProject {
    host: String,
    path: String,
    last_opened_at: String,
}
impl Store {
    pub fn recent_gitlab_projects(&self) -> io::Result<Vec<RecentProject>> {
        Ok(self.catalog()?.gitlab_recent_projects)
    }
    /// This copy only changes visit history, so it does not invalidate account-bound check caches.
    pub fn record_gitlab_project(
        &self,
        card: &Value,
        grant: Option<(&Project, &str)>,
    ) -> io::Result<()> {
        if card.is_null() {
            return Ok(());
        }
        let h = string(&card["projectRef"]["host"], 260)?;
        let p = string(&card["projectRef"]["path"], 1024)?;
        if crate::api::https_authority(h).is_err() || super::instance::project_path(p).is_none() {
            return Err(invalid("Invalid recent GitLab project"));
        }
        let lock = self.catalog_lock()?;
        crate::reach::lock_catalog(&lock, false)?;
        let (previous, mut c) = self.read_catalog()?;
        if let Some((project, registration)) = grant
            && (!c
                .projects
                .iter()
                .any(|v| v.path == project.path && v.kind == project.kind)
                || c.repo_settings
                    .get(&project.path)
                    .and_then(|v| v.sharing_registration.as_deref())
                    != Some(registration))
        {
            return Err(invalid("GitLab project registration changed"));
        }
        c.gitlab_recent_projects
            .retain(|v| v.host != h || v.path != p);
        c.gitlab_recent_projects.insert(
            0,
            RecentProject {
                host: h.to_owned(),
                path: p.to_owned(),
                last_opened_at: jiff::Timestamp::now().to_string(),
            },
        );
        c.gitlab_recent_projects.truncate(10);
        self.persist_catalog(&c, previous.as_deref())
    }
}

#[cfg(test)]
mod recents_tests {
    use super::*;
    #[test]
    fn recent_projects_are_durable_bounded_and_deduplicated_by_host_and_path() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::new(tmp.path().into());
        for i in 0..12 {
            store.record_gitlab_project(
                &json!({"projectRef":{"host":"git.example","path":format!("team/p{i}")}}),
                None,
            )?;
        }
        store.record_gitlab_project(
            &json!({"projectRef":{"host":"git.example","path":"team/p4"}}),
            None,
        )?;
        let recent = Store::new(tmp.path().into()).recent_gitlab_projects()?;
        assert_eq!(recent.len(), 10);
        assert_eq!(recent[0].path, "team/p4");
        assert_eq!(recent[1].path, "team/p11");
        assert!(!recent.iter().any(|p| p.path == "team/p0"));
        assert!(recent[0].last_opened_at.parse::<jiff::Timestamp>().is_ok());
        Ok(())
    }
}
