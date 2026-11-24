//! Forget a catalog registration without touching the directory or session storage.
use crate::{ProjectKind, Store, invalid, project_index};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Delete {
    pub folder_workspace_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub require_unique_id: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub run_hooks: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_failed_archive_hook: bool,
}

#[derive(Clone)]
pub struct FolderRegistration {
    pub folder_workspace_id: String,
    path: PathBuf,
    generation: Option<String>,
}

impl FolderRegistration {
    pub(super) fn current(
        &self,
        id: &str,
        path: &Path,
        generations: &std::collections::BTreeMap<PathBuf, String>,
    ) -> bool {
        self.folder_workspace_id == id
            && self.path == path
            && generations.get(path) == self.generation.as_ref()
    }
}

pub struct RemovalGrant(FolderRegistration);
impl std::ops::Deref for RemovalGrant {
    type Target = FolderRegistration;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl RemovalGrant {
    pub fn delete(&self, store: &Store, request: &Delete) -> io::Result<bool> {
        store.delete_folder_record(request, Some(self))
    }
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Folder removal is not authorized for this registration",
    )
}

impl Store {
    /// An inspection grant snapshots the catalog revision without requiring a writable profile.
    pub fn folder_registration(&self, path: &Path) -> io::Result<FolderRegistration> {
        let c = self.catalog()?;
        let p = &c.projects[project_index(&c.projects, path)?];
        if p.kind != ProjectKind::Folder {
            return Err(invalid("Choose a registered plain folder"));
        }
        Ok(FolderRegistration {
            folder_workspace_id: c.folder_id(p),
            path: p.path.clone(),
            generation: c.folder_removal_ids.get(&p.path).cloned(),
        })
    }

    /// Allocate a generation on first approval, including for a legacy, archived or missing folder.
    pub fn pin_folder_removal(&self, path: &Path) -> io::Result<RemovalGrant> {
        self.change_catalog_if(|catalog| {
            let project = &catalog.projects[project_index(&catalog.projects, path)?];
            if project.kind != ProjectKind::Folder {
                return Err(invalid("Choose a registered plain folder"));
            }
            let id = catalog.folder_id(project);
            let fresh = !catalog.folder_removal_ids.contains_key(&project.path);
            let generation = catalog
                .folder_removal_ids
                .entry(project.path.clone())
                .or_insert_with(|| uuid::Uuid::new_v4().to_string())
                .clone();
            Ok((
                RemovalGrant(FolderRegistration {
                    folder_workspace_id: id,
                    path: project.path.clone(),
                    generation: Some(generation),
                }),
                fresh,
            ))
        })
    }

    /// Owner operation, using the same transaction as a pinned paired request.
    pub fn delete_folder(&self, request: &Delete) -> io::Result<bool> {
        self.delete_folder_record(request, None)
    }

    fn delete_folder_record(
        &self,
        request: &Delete,
        grant: Option<&RemovalGrant>,
    ) -> io::Result<bool> {
        if request.folder_workspace_id.trim().is_empty()
            || request.folder_workspace_id.len() > 16 * 1024
        {
            return Err(invalid("Expected the exact saved folder workspace ID"));
        }
        if grant.is_some_and(|g| g.folder_workspace_id != request.folder_workspace_id) {
            return Err(denied());
        }
        if request.run_hooks || request.allow_failed_archive_hook {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Folder removal does not run or override archive hooks",
            ));
        }
        self.change_catalog(|catalog| {
            let mut rows = catalog.projects.iter().enumerate().filter(|(_, p)| {
                p.kind == ProjectKind::Folder && catalog.folder_id(p) == request.folder_workspace_id
            });
            let Some((index, project)) = rows.next() else {
                return Ok(false);
            };
            if rows.next().is_some()
                || grant.is_some_and(|g| {
                    g.generation.is_none()
                        || !g.current(
                            &request.folder_workspace_id,
                            &project.path,
                            &catalog.folder_removal_ids,
                        )
                })
            {
                return Err(denied());
            }
            catalog.remove_project(index);
            Ok(true)
        })
    }
}
