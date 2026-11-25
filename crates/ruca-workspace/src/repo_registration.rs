//! A destination owner's permission to register one existing, separately pinned directory.
use crate::{Catalog, Project, ProjectKind, Store, invalid};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub struct Registration {
    path: PathBuf,
    kind: ProjectKind,
    // The existing sharing marker is removed when the owner forgets a registration.
    generation: Mutex<Option<String>>,
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Project registration changed",
    )
}

fn current(c: &Catalog, path: &Path, kind: ProjectKind) -> io::Result<Option<Project>> {
    let mut matches = c
        .projects
        .iter()
        .filter(|p| p.path.starts_with(path) || path.starts_with(&p.path));
    let Some(existing) = matches.next() else {
        return Ok(None);
    };
    if existing.path != path
        || existing.kind != kind
        || matches.next().is_some()
        || c.archived.get(path).is_some_and(|rows| rows.contains(path))
    {
        return Err(denied());
    }
    Ok(Some(existing.clone()))
}

fn marker(c: &mut Catalog, path: &Path) -> (String, bool) {
    let value = &mut c
        .repo_settings
        .entry(path.to_owned())
        .or_default()
        .sharing_registration;
    let fresh = value.is_none();
    (
        value
            .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
            .clone(),
        fresh,
    )
}

impl Registration {
    pub fn capture(store: &Store, path: &Path, kind: ProjectKind) -> io::Result<Self> {
        let generation = store.change_catalog_if(|c| {
            if current(c, path, kind)?.is_none() {
                return Ok((None, false));
            }
            let (id, changed) = marker(c, path);
            Ok((Some(id), changed))
        })?;
        Ok(Self {
            path: path.to_owned(),
            kind,
            generation: Mutex::new(generation),
        })
    }

    pub fn is_registered(&self) -> io::Result<bool> {
        Ok(self.generation.lock().map_err(|_| denied())?.is_some())
    }

    pub fn register(
        &self,
        store: &Store,
        name: Option<&str>,
        verify_directory: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Project> {
        self.register_with(store, name, |_| verify_directory())
    }

    /// Run the destination action only after confirming the current registration under the catalog lock.
    pub fn register_with(
        &self,
        store: &Store,
        name: Option<&str>,
        verify_or_create: impl FnOnce(bool) -> io::Result<()>,
    ) -> io::Result<Project> {
        let name = name.map(str::trim).filter(|s| !s.is_empty());
        if name.is_some_and(|s| s.chars().count() > 128 || s.chars().any(char::is_control)) {
            return Err(invalid(
                "Expected a display name of at most 128 printable characters",
            ));
        }
        let mut generation = self.generation.lock().map_err(|_| denied())?;
        let (row, id) = store.change_catalog_if(|c| {
            match (current(c, &self.path, self.kind)?, generation.as_ref()) {
                (Some(existing), Some(id))
                    if c.repo_settings
                        .get(&self.path)
                        .and_then(|s| s.sharing_registration.as_ref())
                        == Some(id) =>
                {
                    verify_or_create(true)?;
                    Ok(((existing, id.clone()), false))
                }
                (None, None) => {
                    verify_or_create(false)?;
                    let mut project = Project::local(self.path.clone(), self.kind)?;
                    if let Some(name) = name {
                        project.name = name.to_owned();
                    }
                    let project = c.register(project)?;
                    Ok(((project, marker(c, &self.path).0), true))
                }
                _ => Err(denied()),
            }
        })?;
        *generation = Some(id);
        Ok(row)
    }
}
