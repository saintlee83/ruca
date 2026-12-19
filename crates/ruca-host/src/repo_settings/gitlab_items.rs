use super::{DENIED, Fault, Grant, Grants, INVALID, Root, State};
use anyhow::{Result, ensure};
use ruca_workspace::{
    Store,
    gitlab::{
        Resource,
        selected_item::{Binding, Options, ProjectOptions},
    },
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

mod fork_merges;
mod jobs;
pub(crate) use jobs::Retries;

const COMMENT_UNCONFIRMED: &str =
    "The GitLab comment could not be confirmed. Refresh the discussion before retrying.";

pub(crate) struct Projects {
    projects: Grants,
    creators: BTreeMap<PathBuf, u64>,
    forks: fork_merges::Sources,
    bindings: BTreeMap<PathBuf, (Binding, u64, tokio::sync::Semaphore)>,
}
fn local(g: &Grant, s: &Store) -> Result<Binding, Fault> {
    let (State::Ready(Some(repo)), Root::Git(pin)) = (g.active(s)?, &g.root) else {
        return Err(DENIED);
    };
    let url = crate::git_inspection::source_links::direct_origin(&repo, &pin.admin_dir()?)?
        .ok_or(DENIED)?;
    Binding::local(s, &g.project, &url).map_err(|_| DENIED)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Comment {
    repo: String,
    number: Option<u64>,
    iid: Option<u64>,
    body: String,
    #[serde(rename = "projectRef")]
    project_ref: Option<ProjectRef>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inline {
    repo: String,
    iid: u64,
    #[serde(rename = "projectRef")]
    project_ref: Option<ProjectRef>,
    input: InlineInput,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct InlineInput {
    body: String,
    path: String,
    old_path: Option<String>,
    line: u32,
    base_sha: String,
    start_sha: String,
    head_sha: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByPath {
    repo: String,
    host: String,
    path: String,
    iid: u64,
    #[serde(rename = "type")]
    kind: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectRef {
    host: String,
    path: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MergeMr {
    repo: String,
    iid: u64,
    #[serde(default)]
    method: ruca_workspace::gitlab::selected_item::MergeMethod,
    expected_head_sha: Option<String>,
    project_ref: Option<ProjectRef>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MrEdit {
    repo: String,
    iid: u64,
    updates: ruca_workspace::gitlab::selected_item::MrUpdate,
    project_ref: Option<ProjectRef>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct IssueEdit {
    repo: String,
    number: u64,
    updates: ruca_workspace::gitlab::selected_item::IssueUpdate,
    project_ref: Option<ProjectRef>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MrStateChange {
    repo: String,
    iid: u64,
    state: ruca_workspace::gitlab::selected_item::MrState,
    project_ref: Option<ProjectRef>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Reviewers {
    repo: String,
    iid: u64,
    reviewer_ids: Vec<u64>,
    project_ref: Option<ProjectRef>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Resolution {
    repo: String,
    iid: u64,
    discussion_id: String,
    resolved: bool,
    project_ref: Option<ProjectRef>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Detail {
    repo: String,
    iid: u64,
    #[serde(rename = "type")]
    kind: String,
    project_ref: Option<ProjectRef>,
    include_review_details: Option<bool>,
    mark_viewer_comments: Option<bool>,
}
impl Projects {
    pub async fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
        concurrency: usize,
    ) -> Result<Self> {
        ensure!(
            paths.len() <= 128,
            "Share at most 128 GitLab work-item repositories"
        );
        let projects = Grants::open(store, paths, credentials)?;
        let mut bindings = BTreeMap::new();
        for g in &projects.0 {
            let mut scope = local(g, store).map_err(|_| {
                anyhow::anyhow!(
                    "Select an authenticated GitLab account and its registered primary Git checkout"
                )
            })?;
            let (scope, id) =
                tokio::task::spawn_blocking(move || scope.pin().map(|id| (scope, id))).await??;
            bindings.insert(
                g.project.path.clone(),
                (scope, id, tokio::sync::Semaphore::new(concurrency)),
            );
        }
        Ok(Self {
            projects,
            bindings,
            creators: BTreeMap::new(),
            forks: BTreeMap::new(),
        })
    }
    pub async fn for_creation(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        let mut grants = Self::open(store, paths, credentials, 1).await?;
        if !paths.is_empty() {
            grants = tokio::task::spawn_blocking(move || -> Result<Self> {
                for (path, (bound, _, _)) in &grants.bindings {
                    grants.creators.insert(path.clone(), bound.create_actor()?);
                }
                Ok(grants)
            })
            .await??;
        }
        Ok(grants)
    }
    pub fn create_issue(
        &self,
        store: &Store,
        params: &Value,
        frame_id: &str,
    ) -> Result<Value, Fault> {
        use ruca_sessions::gitlab_issues::Attempt;
        use ruca_workspace::gitlab::selected_item::NewIssue;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        struct Create {
            repo: String,
            title: String,
            body: String,
        }
        let grant = self.projects.select(store, params)?;
        let actor = *self.creators.get(&grant.project.path).ok_or(DENIED)?;
        let q: Create = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        let issue = NewIssue {
            title: q.title.trim(),
            body: &q.body,
        };
        if q.repo.is_empty() || frame_id.is_empty() || frame_id.len() > 256 {
            return Err(INVALID);
        }
        let failure = "Could not confirm the issue creation for this project and request ID. Check existing issues before starting a new request.";
        self.write(grant, store, None, |bound, project, guard| {
            if issue.title.is_empty() {
                return Ok(serde_json::json!({"ok":false,"error":"Title is required","errorCode":"titleRequired"}));
            }
            issue.validate()?;
            let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
            let check = || {
                guard()?;
                if std::time::Instant::now() >= until {
                    return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "GitLab issue creation preflight expired"));
                }
                Ok(())
            };
            bound.check_project_actor(project, actor, &check)?;
            let scope = serde_json::to_string(&(&grant.registration, bound.issue_creation_scope(), project, actor))?;
            let attempt = Attempt::reserve(store.profile_dir(), &scope, frame_id, issue.title, issue.body)?;
            let (id, iid) = match attempt {
                Attempt::Unknown => {
                    let error = "A previous creation attempt has no confirmed receipt. Check the project's issue list before starting a new request.";
                    return Ok(serde_json::json!({"ok":false,"error":error}));
                }
                Attempt::Confirmed {id, iid} => (id, iid),
                Attempt::New(claim) => {
                    check()?;
                    let (id, iid) = match bound.submit_issue(project, actor, &issue) {
                        Ok(ids) => ids,
                        Err(e) => return Ok(ruca_workspace::gitlab::selected_item::creation_failure(e)),
                    };
                    claim.confirm(id, iid)?;
                    (id, iid)
                }
            };
            bound.check_project_actor(project, actor, guard)?;
            let receipt = bound.creation_receipt(project, actor, id, iid)?;
            guard()?;
            Ok(receipt)
        }, failure)
    }
    pub fn enabled(&self) -> bool {
        self.projects.is_enabled()
    }
    pub fn list(
        &self,
        store: &Store,
        params: &Value,
        kind: ruca_workspace::gitlab::selected_item::ListKind,
    ) -> Result<Value, Fault> {
        let g = self.projects.select(store, params)?;
        let q = kind.query(params).map_err(|_| INVALID)?;
        let (bound, id, slots) = self.bindings.get(&g.project.path).ok_or(DENIED)?;
        if !bound.same(&local(g, store)?) {
            return Err(DENIED);
        }
        let _slot = slots
            .try_acquire()
            .map_err(|_| ("gitlab_busy", "This project's GitLab reads are busy"))?;
        let result = bound.list_items(*id, &g.project.runtime_id(), &q);
        if !bound.same(&local(g, store)?) {
            return Err(DENIED);
        }
        result.map_err(|_| {
            (
                "gitlab_unavailable",
                "Could not verify the selected GitLab project",
            )
        })
    }
    pub fn options(
        &self,
        store: &Store,
        params: &Value,
        options: ProjectOptions,
    ) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        if params
            .as_object()
            .is_none_or(|o| o.len() != 1 || !o.get("repo").is_some_and(Value::is_string))
        {
            return Err(INVALID);
        }
        let g = self.projects.select(store, params)?;
        let (bound, id, slots) = self.bindings.get(&g.project.path).ok_or(DENIED)?;
        if !bound.same(&local(g, store)?) {
            return Err(DENIED);
        }
        let _slot = slots
            .try_acquire()
            .map_err(|_| ("gitlab_busy", "This project's GitLab reads are busy"))?;
        let result = bound.project_options(*id, options);
        if !bound.same(&local(g, store)?) {
            return Err(DENIED);
        }
        // Both original pickers return [] on an inaccessible or incomplete provider result.
        Ok(result.unwrap_or_else(|_| Value::Array(vec![])))
    }
    pub fn comment(&self, store: &Store, params: &Value, r: Resource) -> Result<Value, Fault> {
        let grant = self.projects.select(store, params)?;
        let q: Comment = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        let iid = match (r, q.number, q.iid) {
            (Resource::Issue, Some(n), None) if params.get("iid").is_none() => n,
            (Resource::MergeRequest, None, Some(n)) if params.get("number").is_none() => n,
            _ => return Err(INVALID),
        };
        if q.repo.is_empty()
            || !(1..=9_007_199_254_740_991).contains(&iid)
            || ruca_workspace::gitlab::selected_item::validate_comment(&q.body).is_err()
        {
            return Err(INVALID);
        }
        self.write(
            grant,
            store,
            q.project_ref.as_ref(),
            |bound, id, guard| bound.add_note(id, r, iid, &q.body, guard),
            COMMENT_UNCONFIRMED,
        )
    }
    pub fn inline_comment(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        let grant = self.projects.select(store, params)?;
        let q: Inline = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        if q.repo.is_empty()
            || !(1..=9_007_199_254_740_991).contains(&q.iid)
            || ruca_workspace::gitlab::selected_item::validate_comment(&q.input.body).is_err()
        {
            return Err(INVALID);
        }
        let at = ruca_workspace::gitlab::Position {
            new_path: q.input.path,
            old_path: q.input.old_path,
            new_line: q.input.line,
            base_sha: q.input.base_sha,
            start_sha: q.input.start_sha,
            head_sha: q.input.head_sha,
        };
        self.write(
            grant,
            store,
            q.project_ref.as_ref(),
            |bound, id, guard| bound.add_inline_note(id, q.iid, &q.input.body, at, guard),
            COMMENT_UNCONFIRMED,
        )
    }
    pub fn merge_mr(
        &self,
        store: &Store,
        params: &Value,
        invalidate: impl FnOnce(),
    ) -> Result<Value, Fault> {
        use ruca_workspace::gitlab::selected_item::MergeMethod;
        let grant = self.projects.select(store, params)?;
        let q: MergeMr = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        if q.repo.is_empty()
            || !(1..=9_007_199_254_740_991).contains(&q.iid)
            || q.expected_head_sha
                .as_deref()
                .is_some_and(|s| !ruca_workspace::github::checks::valid_check_head(s))
        {
            return Err(INVALID);
        }
        self.write(
            grant, store, q.project_ref.as_ref(),
            |bound, id, guard| {
                if matches!(q.method, MergeMethod::Rebase) {
                    let message = "Rebase changes the source branch and is unavailable through this grant.";
                    return Ok(serde_json::json!({"ok":false, "error":message}));
                }
                bound.merge_with_fork(id, q.iid, (q.method, q.expected_head_sha.as_deref()),
                    &|source, branch, head| self.check_fork(store, grant, source, branch, head, guard), guard, invalidate)?;
                Ok(serde_json::json!({"ok":true}))
            },
            "Could not confirm the selected GitLab merge at the reviewed revision. Refresh the merge request before retrying.",
        )
    }
    pub fn update_mr(
        &self,
        store: &Store,
        params: &Value,
        invalidate: impl Fn(),
    ) -> Result<Value, Fault> {
        let grant = self.projects.select(store, params)?;
        let q: MrEdit = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        if q.repo.is_empty()
            || !(1..=9_007_199_254_740_991).contains(&q.iid)
            || params["updates"]
                .get("readyForReview")
                .is_some_and(|v| v != true)
        {
            return Err(INVALID);
        }
        self.write(
            grant,
            store,
            q.project_ref.as_ref(),
            |bound, id, guard| bound.update_mr(id, q.iid, q.updates, guard, invalidate),
            "Could not confirm the selected merge request changes. Refresh before retrying.",
        )
    }
    pub fn update_issue(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        let grant = self.projects.select(store, params)?;
        let q: IssueEdit = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        if q.repo.is_empty()
            || !(1..=9_007_199_254_740_991).contains(&q.number)
            || q.updates.validate().is_err()
        {
            return Err(INVALID);
        }
        self.write(grant,store,q.project_ref.as_ref(),|bound,id,guard| {
            bound.update_issue(id,q.number,&q.updates,guard)?;
            Ok(serde_json::json!({"ok":true}))
        }, "Could not confirm the selected GitLab issue changes. Refresh the issue before retrying.")
    }
    pub fn update_state(
        &self,
        store: &Store,
        params: &Value,
        invalidate: impl FnOnce(),
    ) -> Result<Value, Fault> {
        let grant = self.projects.select(store, params)?;
        let q: MrStateChange = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        if q.repo.is_empty() || !(1..=9_007_199_254_740_991).contains(&q.iid) {
            return Err(INVALID);
        }
        self.write(
            grant,
            store,
            q.project_ref.as_ref(),
            |bound, id, guard| {
                bound.update_mr_state(id, q.iid, q.state, guard, invalidate)?;
                Ok(serde_json::json!({"ok":true}))
            },
            "Could not confirm the selected merge request's state. Refresh before retrying.",
        )
    }
    fn write(
        &self,
        grant: &Grant,
        store: &Store,
        reference: Option<&ProjectRef>,
        operation: impl FnOnce(
            &Binding,
            u64,
            &dyn Fn() -> std::io::Result<()>,
        ) -> std::io::Result<Value>,
        failure_message: &str,
    ) -> Result<Value, Fault> {
        let (bound, id, slot) = self.bindings.get(&grant.project.path).ok_or(DENIED)?;
        if reference.is_some_and(|p| !bound.matches(&p.host, &p.path)) {
            return Err(DENIED);
        }
        let guard = || {
            if bound.same(&local(grant, store)?) {
                Ok(())
            } else {
                Err(DENIED)
            }
        };
        guard()?;
        let _permit = slot
            .try_acquire()
            .map_err(|_| ("gitlab_busy", "This project's GitLab write is in progress"))?;
        let result = operation(bound, *id, &|| {
            guard().map_err(|_| std::io::Error::other("GitLab sharing changed"))
        });
        guard()?;
        Ok(result.unwrap_or_else(|_| serde_json::json!({"ok":false,"error":failure_message})))
    }
    pub fn update_reviewers(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let p: Reviewers = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        if p.repo.is_empty()
            || p.iid == 0
            || p.iid > 9_007_199_254_740_991
            || p.reviewer_ids.len() > 100
        {
            return Err(INVALID);
        }
        let g = self.projects.select(store, params)?;
        let (bound, id, slots) = self.bindings.get(&g.project.path).ok_or(DENIED)?;
        if p.project_ref
            .as_ref()
            .is_some_and(|v| !bound.matches(&v.host, &v.path))
        {
            return Err(DENIED);
        }
        let guard = || {
            if bound.same(&local(g, store)?) {
                Ok(())
            } else {
                Err(DENIED)
            }
        };
        guard()?;
        let _slot = slots.try_acquire().map_err(|_| {
            (
                "gitlab_busy",
                "A GitLab reviewer update is in progress for this project",
            )
        })?;
        let result = bound.update_reviewers(*id, p.iid, &p.reviewer_ids, || {
            guard().map_err(|_| std::io::Error::other("GitLab sharing changed"))
        });
        guard()?;
        Ok(match result {
            Ok(users) => serde_json::json!({"ok":true,"reviewers":users}),
            Err(_) => {
                serde_json::json!({"ok":false,"error":"Could not confirm the selected merge request's reviewers. Refresh before retrying."})
            }
        })
    }
    pub fn resolve(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let p: Resolution = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        if p.repo.is_empty()
            || p.iid == 0
            || p.iid > 9_007_199_254_740_991
            || p.discussion_id.len() > 255
        {
            return Err(INVALID);
        }
        let g = self.projects.select(store, params)?;
        let (bound, id, slots) = self.bindings.get(&g.project.path).ok_or(DENIED)?;
        if p.project_ref
            .as_ref()
            .is_some_and(|v| !bound.matches(&v.host, &v.path))
        {
            return Err(DENIED);
        }
        let guard = || {
            if bound.same(&local(g, store)?) {
                Ok(())
            } else {
                Err(DENIED)
            }
        };
        guard()?;
        if p.discussion_id.trim().is_empty() {
            return Ok(
                serde_json::json!({"ok":false,"error":"Discussion id is required","errorCode":"gitlab.discussionIdRequired"}),
            );
        }
        let _slot = slots.try_acquire().map_err(|_| {
            (
                "gitlab_busy",
                "A GitLab discussion update is in progress for this project",
            )
        })?;
        let result = bound.resolve_discussion(*id, p.iid, &p.discussion_id, p.resolved, || {
            guard().map_err(|_| std::io::Error::other("GitLab sharing changed"))
        });
        guard()?;
        Ok(match result {
            Ok(()) => serde_json::json!({"ok":true}),
            Err(e) => serde_json::json!({"ok":false,"error":match e.kind(){
                std::io::ErrorKind::PermissionDenied=>"The selected GitLab account cannot update this discussion.",
                std::io::ErrorKind::NotFound=>"GitLab merge request or discussion was not found.",
                _=>"Could not confirm the GitLab discussion state. Refresh before retrying."
            }}),
        })
    }
    pub fn query(&self, store: &Store, params: &Value, details: bool) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let (repo, iid, kind, project, options) = if details {
            let d: Detail = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
            let include = d.include_review_details.unwrap_or(true);
            let options = Options {
                include_review_details: include,
                mark_viewer_comments: d
                    .mark_viewer_comments
                    .unwrap_or(d.kind == "issue" || include),
            };
            (d.repo, d.iid, d.kind, d.project_ref, Some(options))
        } else {
            let d: ByPath = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
            (
                d.repo,
                d.iid,
                d.kind,
                Some(ProjectRef {
                    host: d.host,
                    path: d.path,
                }),
                None,
            )
        };
        if repo.is_empty()
            || iid == 0
            || iid > 9_007_199_254_740_991
            || project
                .as_ref()
                .is_some_and(|p| p.host.len() > 260 || p.path.len() > 1024)
        {
            return Err(INVALID);
        }
        let r = match kind.as_str() {
            "issue" => Resource::Issue,
            "mr" => Resource::MergeRequest,
            _ => return Err(INVALID),
        };
        let g = self.projects.select(store, params)?;
        let (bound, id, slots) = self.bindings.get(&g.project.path).ok_or(DENIED)?;
        if project
            .as_ref()
            .is_some_and(|p| !bound.matches(&p.host, &p.path))
            || !bound.same(&local(g, store)?)
        {
            return Err(DENIED);
        }
        let _slot = slots
            .try_acquire()
            .map_err(|_| ("gitlab_busy", "This project's GitLab reads are busy"))?;
        let value = match options {
            Some(o) => bound.details(*id, r, iid, o),
            None => bound.query(*id, r, iid),
        };
        if !bound.same(&local(g, store)?) {
            return Err(DENIED);
        }
        let value = value.map_err(|_| {
            (
                "gitlab_unavailable",
                "Could not verify the selected GitLab item",
            )
        })?;
        if !details && !value.is_null() {
            store
                .record_gitlab_project(&value, Some((&g.project, &g.registration)))
                .map_err(|_| DENIED)?;
            if !bound.same(&local(g, store)?) {
                return Err(DENIED);
            }
        }
        Ok(value)
    }
}
