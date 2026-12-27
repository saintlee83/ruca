use super::{
    CloneProgress, INTERRUPTED, Occupancy, clone_source, occupancy, resolved_target, saved_clone,
};
use crate::{Project, ProjectKind, Store, invalid};
use serde::Serialize;
use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

#[derive(Serialize)]
#[serde(
    tag = "status",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum CloneTargetCheck {
    Free {
        folder_name: String,
    },
    Taken {
        folder_name: String,
        reason: &'static str,
        suggested_folder_name: Option<String>,
    },
}

fn valid_name(name: &str) -> bool {
    let path = Path::new(name);
    path.file_name() == Some(OsStr::new(name))
        && !name.contains(['/', '\\', '<', '>', '"', '|', '?', '*'])
        && crate::index::local_files::components(path).is_ok()
}

/// Shared folder derivation and candidate ordering for clone checks on the owner and destination.
pub struct CloneTargetNames {
    folder_name: String,
    owner: Option<String>,
}
impl CloneTargetNames {
    pub fn new(path: &Path, folder: Option<&str>) -> io::Result<Self> {
        let leaf = path.file_name().and_then(OsStr::to_str).unwrap_or("");
        let name = folder
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| leaf.strip_suffix(".git").unwrap_or(leaf));
        if !valid_name(name) {
            return Err(invalid("Choose a single clone folder name"));
        }
        let owner = path
            .parent()
            .and_then(Path::file_name)
            .and_then(OsStr::to_str)
            .filter(|s| valid_name(s))
            .map(str::to_owned);
        Ok(Self {
            folder_name: name.to_owned(),
            owner,
        })
    }
    pub fn folder_name(&self) -> &str {
        &self.folder_name
    }

    pub fn check<E>(
        self,
        mut reason: impl FnMut(&str) -> Result<Option<&'static str>, E>,
    ) -> Result<CloneTargetCheck, E> {
        let folder_name = self.folder_name;
        let Some(conflict) = reason(&folder_name)? else {
            return Ok(CloneTargetCheck::Free { folder_name });
        };
        let candidates = self
            .owner
            .iter()
            .map(|owner| format!("{folder_name}-{owner}"))
            .chain((2..=21).map(|n| format!("{folder_name}-{n}")));
        let mut suggested_folder_name = None;
        for candidate in candidates {
            if reason(&candidate)?.is_none() {
                suggested_folder_name = Some(candidate);
                break;
            }
        }
        Ok(CloneTargetCheck::Taken {
            folder_name,
            reason: conflict,
            suggested_folder_name,
        })
    }
}

struct Destination {
    path: PathBuf,
    names: CloneTargetNames,
    source: OsString,
}

impl Destination {
    fn new(url: &str, parent: &Path, folder: Option<&str>) -> io::Result<Self> {
        if !parent.is_absolute() {
            return Err(invalid("Choose an absolute clone destination directory"));
        }
        let source = clone_source(url, ProjectKind::Git)?;
        let local = Path::new(&source);
        let path = if local.is_absolute() {
            local
        } else {
            let path = if let Some((_, authority)) = url.split_once("://") {
                authority
                    .split_once('/')
                    .map(|(_, path)| path.split(['?', '#']).next().unwrap_or(""))
            } else {
                url.split_once(':').map(|(_, path)| path)
            }
            .ok_or_else(|| invalid("Expected a repository path in the Git URL"))?;
            Path::new(path)
        };
        let names = CloneTargetNames::new(path, folder)?;
        Ok(Self {
            path: resolved_target(&parent.join(&names.folder_name))?,
            names,
            source,
        })
    }
}

impl Store {
    /// Keep local project membership stable across all candidate probes.
    pub fn with_clone_catalog<T>(
        &self,
        inspect: impl FnOnce(&[Project]) -> io::Result<T>,
    ) -> io::Result<T> {
        let lock = self.catalog_lock()?;
        crate::reach::lock_catalog(&lock, true)?;
        inspect(&self.list()?)
    }
    pub fn clone_under(
        &self,
        url: &str,
        parent: &Path,
        folder: Option<&str>,
    ) -> io::Result<crate::Project> {
        self.clone_until(url, parent, folder, &INTERRUPTED, &mut |_| {})
    }

    /// The same, until `stop` is set, which ends only this one. `progress` hears how far it is.
    pub fn clone_until(
        &self,
        url: &str,
        parent: &Path,
        folder: Option<&str>,
        stop: &AtomicBool,
        progress: &mut dyn FnMut(CloneProgress),
    ) -> io::Result<crate::Project> {
        let destination = Destination::new(url, parent, folder)?;
        self.provision_from(
            &destination.path,
            ProjectKind::Git,
            Some(destination.source),
            stop,
            progress,
        )
    }

    pub fn check_clone_target(
        &self,
        url: &str,
        parent: &Path,
        folder: Option<&str>,
    ) -> io::Result<CloneTargetCheck> {
        let destination = Destination::new(url, parent, folder)?;
        self.with_clone_catalog(|projects| {
            let reason = |target: &Path| -> io::Result<Option<&'static str>> {
                Ok(match occupancy(target, projects)? {
                    Occupancy::Missing => None,
                    Occupancy::Registered(saved)
                        if saved_clone::verify(saved, Some(&destination.source)).is_ok() =>
                    {
                        None
                    }
                    Occupancy::Registered(_) => Some("other-repository"),
                    Occupancy::Exists => Some("destination-exists"),
                })
            };
            destination
                .names
                .check(|leaf| reason(&destination.path.with_file_name(leaf)))
        })
    }
}
