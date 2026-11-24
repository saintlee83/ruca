use crate::{
    files,
    shares::{DENIED, Fault, INVALID, Share, Shares},
};
use anyhow::{Result, ensure};
use orca_workspace::{Project, ProjectKind, Store, lineage::Checkout};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

pub(super) struct Grants(Vec<(Share, Checkout, Project, String)>);
impl Grants {
    pub fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&std::path::Path>],
    ) -> Result<Self> {
        ensure!(paths.len() <= 32, "Choose at most 32 lineage checkouts");
        let shares = Shares::open(store, paths)?.0;
        files::validate_edits(&shares, store, credentials)?;
        let mut grants = Vec::new();
        for share in shares {
            let project = store.get(&share.project)?;
            ensure!(
                project.kind == ProjectKind::Git,
                "Choose active Git checkouts for lineage"
            );
            let checkout = Checkout::read(&project.path, &share.path)?;
            let registration = store.grant_repo_settings(&project)?;
            grants.push((share, checkout, project, registration));
        }
        if !grants.is_empty() {
            store.lineage_store_id()?;
        }
        Ok(Self(grants))
    }
    pub fn open_caller(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&std::path::Path>],
    ) -> Result<Self> {
        let grant = Self::open(store, paths, credentials)?;
        for (share, checkout, project, _) in &grant.0 {
            store.publish_caller_parent(project, &share.path, checkout)?;
        }
        Ok(grant)
    }
    pub fn caller_parent(
        &self,
        store: &Store,
        terminals: &Shares,
        params: Value,
    ) -> Result<Value, Fault> {
        let visible = self.active(store)?;
        let context: orca_remote::CallerContext =
            serde_json::from_value(params).map_err(|_| INVALID)?;
        if !context.valid() {
            return Err(INVALID);
        }
        let mut selected: Vec<_> = self
            .0
            .iter()
            .filter(|(s, _, _, _)| {
                visible
                    .get(&s.project)
                    .is_some_and(|rows| rows.contains(&s.path))
            })
            .map(|(s, _, _, _)| (s.id.clone(), s.path.clone()))
            .collect();
        selected.sort();
        selected.dedup();
        let terminal = context
            .caller_terminal_handle
            .as_deref()
            .and_then(|handle| {
                orca_sessions::control::caller_terminal_parent(
                    store,
                    handle,
                    terminals
                        .0
                        .iter()
                        .filter(|s| {
                            visible
                                .get(&s.project)
                                .is_some_and(|rows| rows.contains(&s.path))
                                && files::check_root(s).is_ok()
                                && s.active(store).is_ok()
                        })
                        .map(|s| s.path.as_path()),
                )
            });
        let result = context
            .resolve(store, &selected, terminal)
            .map_err(|_| DENIED)?;
        if visible != self.active(store)? {
            return Err(DENIED);
        }
        Ok(result)
    }
    fn active(&self, store: &Store) -> Result<BTreeMap<PathBuf, BTreeSet<PathBuf>>, Fault> {
        let mut selected: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for (share, checkout, p, id) in &self.0 {
            if !store
                .repo_settings_grant_active(p, id)
                .map_err(|_| DENIED)?
            {
                continue;
            }
            crate::shares::guard_wsl(&p.path)?;
            if files::check_root(share).is_ok()
                && share.active(store).is_ok()
                && Checkout::read(&p.path, &share.path).is_ok_and(|current| &current == checkout)
            {
                selected
                    .entry(p.path.clone())
                    .or_default()
                    .insert(share.path.clone());
            }
        }
        if selected.is_empty() {
            return Err(DENIED);
        }
        Ok(selected)
    }
    pub fn list(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if !params.as_object().is_some_and(|p| p.is_empty()) {
            return Err(INVALID);
        }
        let visible = self.active(store)?;
        let result = store.lineage_list(&visible).map_err(|_| {
            (
                "lineage_unavailable",
                "Could not inspect the selected checkouts",
            )
        })?;
        if visible != self.active(store)? {
            return Err(DENIED);
        }
        if serde_json::to_vec(&result).map_or(true, |b| b.len() > 4 * 1024 * 1024) {
            return Err(("result_too_large", "Read this lineage using the owner CLI"));
        }
        Ok(result)
    }
}
