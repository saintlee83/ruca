//! Project-qualified to-dos and job traces. Retrying a job is a separate,
//! exact job and pipeline grant with a durable claim before the POST.
use super::{DENIED, Fault, INVALID, Path, PathBuf, ProjectRef, Projects, Store, Value, local};
use anyhow::{Result, ensure};
use ruca_sessions::gitlab_issues::Attempt;
use ruca_workspace::gitlab::{Page, selected_item::Binding};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

const MAX: u64 = 9_007_199_254_740_991;
const UNAVAILABLE: Fault = (
    "gitlab_unavailable",
    "Could not confirm GitLab data for the selected project",
);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Todos {
    repo: String,
    #[serde(default)]
    done: bool,
    page: Option<u32>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Trace {
    repo: String,
    job_id: u64,
    project_ref: Option<ProjectRef>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    log_excerpt: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Retry {
    repo: String,
    job_id: u64,
    pipeline_id: u64,
    project_ref: Option<ProjectRef>,
}

impl Projects {
    fn read_checked(
        &self,
        store: &Store,
        p: &Value,
        reference: Option<&ProjectRef>,
        read: impl FnOnce(&Binding, u64) -> io::Result<Value>,
    ) -> Result<Value, Fault> {
        let g = self.projects.select(store, p)?;
        let (bound, id, slots) = self.bindings.get(&g.project.path).ok_or(DENIED)?;
        if reference.is_some_and(|r| !bound.matches(&r.host, &r.path))
            || !bound.same(&local(g, store)?)
        {
            return Err(DENIED);
        }
        let _permit = slots
            .try_acquire()
            .map_err(|_| ("gitlab_busy", "This project's GitLab reads are busy"))?;
        let result = read(bound, *id);
        if !bound.same(&local(g, store)?) {
            return Err(DENIED);
        }
        result.map_err(|_| UNAVAILABLE)
    }
    pub(crate) fn todos(&self, store: &Store, p: &Value) -> Result<Value, Fault> {
        let q: Todos = serde_json::from_value(p.clone()).map_err(|_| INVALID)?;
        let page = Page {
            page: q.page.unwrap_or(1),
            limit: q.limit.unwrap_or(30),
        };
        if q.repo.is_empty() || page.page == 0 || !(1..=100).contains(&page.limit) {
            return Err(INVALID);
        }
        self.read_checked(store, p, None, |bound, id| {
            bound.project_todos(id, q.done, page)
        })
    }
    pub(crate) fn trace(&self, store: &Store, p: &Value) -> Result<Value, Fault> {
        let q: Trace = serde_json::from_value(p.clone()).map_err(|_| INVALID)?;
        if q.repo.is_empty()
            || !(1..=MAX).contains(&q.job_id)
            || q.offset > 8 * 1024 * 1024
            || q.log_excerpt && q.offset != 0
        {
            return Err(INVALID);
        }
        self.read_checked(store, p, q.project_ref.as_ref(), |bound, id| {
            bound.trace_page(id, q.job_id, q.offset, q.log_excerpt)
        })
    }
}

pub(crate) struct Retries {
    projects: Projects,
    jobs: BTreeMap<(PathBuf, u64), u64>,
}
impl Retries {
    pub(crate) async fn open(
        store: &Store,
        raw: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(raw.len() <= 3 * 128, "Select at most 128 GitLab jobs");
        let mut jobs = BTreeMap::new();
        let mut paths = BTreeSet::new();
        for spec in raw.chunks_exact(3) {
            let project = ruca_workspace::canonical_path(Path::new(&spec[0]))?;
            let job = spec[1].parse::<u64>()?;
            let pipeline = spec[2].parse::<u64>()?;
            ensure!(
                (1..=MAX).contains(&job) && (1..=MAX).contains(&pipeline),
                "Choose positive GitLab job and pipeline IDs"
            );
            paths.insert(project.clone());
            ensure!(
                jobs.insert((project, job), pipeline).is_none(),
                "Select each GitLab job once"
            );
        }
        let projects =
            Projects::for_creation(store, &paths.into_iter().collect::<Vec<_>>(), credentials)
                .await?;
        Ok(Self { projects, jobs })
    }
    pub(crate) fn enabled(&self) -> bool {
        !self.jobs.is_empty()
    }
    pub(crate) fn retry(&self, store: &Store, p: &Value) -> Result<Value, Fault> {
        let q: Retry = serde_json::from_value(p.clone()).map_err(|_| INVALID)?;
        if q.repo.is_empty() {
            return Err(INVALID);
        }
        let grant = self.projects.projects.select(store, p)?;
        if self.jobs.get(&(grant.project.path.clone(), q.job_id)) != Some(&q.pipeline_id) {
            return Err(DENIED);
        }
        let actor = *self
            .projects
            .creators
            .get(&grant.project.path)
            .ok_or(DENIED)?;
        self.projects.write(
            grant, store, q.project_ref.as_ref(),
            |bound, project, guard| {
                bound.check_project_actor(project, actor, guard)?;
                let job = bound.retry_candidate(project, q.job_id, q.pipeline_id)?;
                if !job.retryable() {
                    return Ok(json!({"ok":false,"error":"Choose a failed or canceled job."}));
                }
                let (sha, name) = job.fingerprint_fields();
                let scope = serde_json::to_string(&(
                    bound.issue_creation_scope(), project, q.pipeline_id, q.job_id,
                ))?;
                guard()?;
                let attempt = Attempt::reserve_retry(store.profile_dir(), &scope, sha, name)?;
                let next = match attempt {
                    Attempt::Unknown => {
                        let error = "A previous request has no confirmed replacement. Check the pipeline before taking further action.";
                        return Ok(json!({"ok":false,"error":error}));
                    }
                    Attempt::Confirmed { id, iid } if iid == q.pipeline_id => id,
                    Attempt::Confirmed { .. } => return Err(io::ErrorKind::InvalidData.into()),
                    Attempt::New(claim) => {
                        bound.check_project_actor(project, actor, guard)?;
                        let id = bound.submit_retry(&job)?;
                        claim.confirm(id, q.pipeline_id)?;
                        id
                    }
                };
                guard()?;
                bound.confirm_retry(&job, next)
            },
            "Could not confirm the GitLab job retry. Inspect the selected pipeline before trying again.",
        )
    }
}
