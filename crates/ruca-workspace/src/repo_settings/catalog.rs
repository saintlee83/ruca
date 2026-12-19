//! Catalog operations on selected registrations, including plain folders.
use super::{Project, ProjectKind, Store, invalid, project_index};
use crate::{Catalog, lineage::Checkout};
use cap_fs_ext::MetadataExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Captured at host startup. The registration and on-disk identity are both
/// checked under the catalog writer lock before publishing a change.
pub struct CatalogTarget {
    project: Project,
    path: PathBuf,
    registration: String,
    directory: (u64, u64),
    checkout: Option<Checkout>,
}
fn directory(path: &Path) -> io::Result<(u64, u64)> {
    let m = crate::index::scoped::root(path)?.dir_metadata()?;
    Ok((m.dev(), m.ino()))
}
fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

impl CatalogTarget {
    pub fn capture(store: &Store, project: &Project, path: &Path) -> io::Result<Self> {
        if !store
            .workspaces(project, false)?
            .iter()
            .any(|w| w.path == path)
        {
            return Err(denied());
        }
        let directory = directory(path)?;
        let checkout = (project.kind == ProjectKind::Git)
            .then(|| Checkout::read(&project.path, path))
            .transpose()?;
        Ok(Self {
            project: project.clone(),
            path: path.to_owned(),
            registration: store.grant_repo_settings(project)?,
            directory,
            checkout,
        })
    }
    fn index(&self, c: &Catalog, primary: bool) -> io::Result<usize> {
        let root = &self.project.path;
        if primary && self.path != *root
            || c.archived
                .get(root)
                .is_some_and(|rows| rows.contains(root) || rows.contains(&self.path))
            || c.repo_settings
                .get(root)
                .and_then(|s| s.sharing_registration.as_ref())
                != Some(&self.registration)
            || directory(&self.path).ok() != Some(self.directory)
            || self.checkout.as_ref().is_some_and(|expected| {
                Checkout::read(root, &self.path).as_ref().ok() != Some(expected)
            })
        {
            return Err(denied());
        }
        c.projects
            .iter()
            .position(|p| p.path == *root && p.kind == self.project.kind)
            .ok_or_else(denied)
    }
    pub fn set_hidden(&self, store: &Store, hidden: bool) -> io::Result<(Project, Option<u64>)> {
        store.change_catalog_if(|c| {
            let index = self.index(c, true)?;
            visibility(c, index, Some(hidden))
        })
    }
    pub fn activate(&self, store: &Store) -> io::Result<()> {
        store.change_catalog_if(|c| {
            let i = self.index(c, false)?;
            if !crate::workspaces(&c.projects[i])?
                .iter()
                .any(|w| w.path == self.path)
            {
                return Err(denied());
            }
            let selection = Some((self.project.path.clone(), self.path.clone()));
            let changed = c.selected != selection;
            c.selected = selection;
            Ok(((), changed))
        })
    }
    pub fn unregister(&self, store: &Store) -> io::Result<Project> {
        store.change_catalog(|c| {
            let index = self.index(c, true)?;
            Ok(c.remove_project(index))
        })
    }
}

fn visibility(
    c: &mut Catalog,
    index: usize,
    update: Option<bool>,
) -> io::Result<((Project, Option<u64>), bool)> {
    let project = c.projects[index].clone();
    let old = c.repo_settings.get(&project.path).and_then(|s| s.hidden_at);
    let next = match update {
        Some(true) if old.is_none() => Some(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_millis() as u64,
        ),
        Some(false) => None,
        _ => old,
    };
    if next != old {
        c.repo_settings
            .entry(project.path.clone())
            .or_default()
            .hidden_at = next;
    }
    Ok(((project, next), old != next))
}

impl Store {
    /// The map contains hidden registrations only. Both views come from one snapshot.
    pub fn project_visibility(&self) -> io::Result<(Vec<Project>, BTreeMap<PathBuf, u64>)> {
        let c = self.catalog()?;
        let hidden = c
            .repo_settings
            .into_iter()
            .filter_map(|(p, s)| s.hidden_at.map(|time| (p, time)))
            .collect();
        Ok((c.projects, hidden))
    }
    pub fn project_hidden(
        &self,
        path: &Path,
        update: Option<bool>,
    ) -> io::Result<(Project, Option<u64>)> {
        self.change_catalog_if(|c| {
            let i = project_index(&c.projects, path)?;
            visibility(c, i, update)
        })
    }
    /// Only the slots occupied by the requested projects can move.
    pub fn reorder_shared_projects(&self, targets: &[&CatalogTarget]) -> io::Result<()> {
        if targets.is_empty() || targets.len() > 256 {
            return Err(invalid("Choose 1 to 256 projects"));
        }
        self.change_catalog_if(|c| {
            let indices = targets
                .iter()
                .map(|t| t.index(c, true))
                .collect::<io::Result<Vec<_>>>()?;
            let slots = indices.iter().copied().collect::<BTreeSet<_>>();
            if slots.len() != indices.len() {
                return Err(invalid("Duplicate project in the list"));
            }
            if slots.iter().eq(indices.iter()) {
                return Ok(((), false));
            }
            let ordered = indices
                .iter()
                .map(|&i| c.projects[i].clone())
                .collect::<Vec<_>>();
            for (index, project) in slots.into_iter().zip(ordered) {
                c.projects[index] = project;
            }
            Ok(((), true))
        })
    }
}
