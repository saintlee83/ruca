use super::{DENIED, Fault, Grant, Grants, INVALID, Root, State};
use anyhow::{Result, ensure};
use orca_workspace::{
    Store,
    gitlab::{Resource, selected_item::Binding},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub(crate) struct Projects {
    projects: Grants,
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
struct ByPath {
    repo: String,
    host: String,
    path: String,
    iid: u64,
    #[serde(rename = "type")]
    kind: String,
}
impl Projects {
    pub async fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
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
                (scope, id, tokio::sync::Semaphore::new(4)),
            );
        }
        Ok(Self { projects, bindings })
    }
    pub fn enabled(&self) -> bool {
        self.projects.is_enabled()
    }
    pub fn by_path(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let p: ByPath = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        if p.repo.is_empty()
            || p.host.len() > 260
            || p.path.len() > 1024
            || p.iid == 0
            || p.iid > 9_007_199_254_740_991
        {
            return Err(INVALID);
        }
        let r = match p.kind.as_str() {
            "issue" => Resource::Issue,
            "mr" => Resource::MergeRequest,
            _ => return Err(INVALID),
        };
        let g = self.projects.select(store, params)?;
        let (bound, id, slots) = self.bindings.get(&g.project.path).ok_or(DENIED)?;
        if !bound.matches(&p.host, &p.path) || !bound.same(&local(g, store)?) {
            return Err(DENIED);
        }
        let _slot = slots
            .try_acquire()
            .map_err(|_| ("gitlab_busy", "This project's GitLab reads are busy"))?;
        let value = bound.query(*id, r, p.iid);
        if !bound.same(&local(g, store)?) {
            return Err(DENIED);
        }
        value.map_err(|_| {
            (
                "gitlab_unavailable",
                "Could not verify the selected GitLab item",
            )
        })
    }
}
