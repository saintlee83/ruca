//! A bounded catalog mutation names a physical Git checkout and its current registration.
use super::{Metadata, Patch};
use crate::{
    Catalog, Project, ProjectKind, Store, Workspace, invalid, lineage::Checkout, workspaces,
};
use std::{
    io,
    path::{Path, PathBuf},
};
pub struct Target {
    pub(crate) project: PathBuf,
    pub(crate) path: PathBuf,
    physical: Checkout,
    registration: String,
}
impl Target {
    pub fn capture(store: &Store, project: &Project, path: &Path) -> io::Result<Self> {
        if project.kind != ProjectKind::Git
            || !store
                .workspaces(project, false)?
                .iter()
                .any(|w| w.path == path)
        {
            return Err(invalid("Choose an active registered Git worktree"));
        }
        Ok(Self {
            project: project.path.clone(),
            path: path.into(),
            physical: Checkout::read(&project.path, path)?,
            registration: store.grant_repo_settings(project)?,
        })
    }
    pub(crate) fn active(&self, c: &Catalog) -> bool {
        c.projects
            .iter()
            .any(|p| p.kind == ProjectKind::Git && p.path == self.project)
            && c.repo_settings
                .get(&self.project)
                .and_then(|p| p.sharing_registration.as_ref())
                == Some(&self.registration)
            && !c
                .archived
                .get(&self.project)
                .is_some_and(|v| v.contains(&self.project) || v.contains(&self.path))
            && Checkout::read(&self.project, &self.path).is_ok_and(|v| v == self.physical)
    }
}

impl Target {
    pub fn update(
        &self,
        store: &Store,
        patch: Patch,
    ) -> io::Result<Option<(Project, Workspace, Metadata)>> {
        patch.validate()?;
        store.change_catalog_if(|catalog| {
            if !self.active(catalog) {
                return Ok((None, false));
            }
            let project = catalog
                .projects
                .iter()
                .find(|p| p.path == self.project && p.kind == ProjectKind::Git)
                .cloned()
                .ok_or_else(|| invalid("Project registration changed"))?;
            let row = workspaces(&project)?
                .into_iter()
                .find(|w| w.path == self.path);
            let Some(row) = row else {
                return Ok((None, false));
            };
            let before = catalog
                .metadata
                .get(&self.project)
                .and_then(|entries| entries.get(&self.path))
                .cloned()
                .unwrap_or_default();
            let mut after = before.clone();
            patch.apply(&mut after);
            if !self.active(catalog) {
                return Ok((None, false));
            }
            let changed = before != after;
            if changed {
                catalog
                    .metadata
                    .entry(self.project.clone())
                    .or_default()
                    .insert(self.path.clone(), after.clone());
            }
            // The checkout's own display state is visible to this grant. Keep unrelated lineage private.
            after.parent = None;
            if let Some(registry) = catalog.worktree_lineage.get(&self.project) {
                after.instance_id = registry
                    .current_ids(&self.project, std::iter::once(&self.path))
                    .remove(&self.path);
            }
            Ok((Some((project, row, after)), changed))
        })
    }
}
