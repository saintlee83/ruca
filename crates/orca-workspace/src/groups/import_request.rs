//! The SSH receiver interprets paths using its own OS and freshly scans before registration.
use super::{label, scan_nested};
use crate::{Project, Store, invalid};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Component, PathBuf},
};

pub const MAX_IMPORT_REQUEST: usize = 256 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportMode {
    Group,
    Separate,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ImportRequest {
    pub parent_path: PathBuf,
    #[serde(default)]
    pub group_name: String,
    pub project_paths: Vec<PathBuf>,
    pub mode: ImportMode,
}
impl ImportRequest {
    pub fn validate(&self) -> io::Result<()> {
        if !(1..=100).contains(&self.project_paths.len()) {
            return Err(invalid("Select between 1 and 100 scanned repositories"));
        }
        for path in std::iter::once(&self.parent_path).chain(&self.project_paths) {
            if !path
                .to_str()
                .is_some_and(|p| !p.is_empty() && p.len() <= 8192 && !p.contains('\0'))
            {
                return Err(invalid(
                    "Import paths must be nonempty UTF-8 of at most 8192 bytes",
                ));
            }
        }
        if !self.group_name.trim().is_empty() {
            label(&self.group_name)?;
        }
        Ok(())
    }
    pub fn import(&self, store: &Store) -> io::Result<Vec<Project>> {
        self.validate()?;
        if !self.parent_path.is_absolute() {
            return Err(invalid("Choose an absolute root path on the remote host"));
        }
        let scan = scan_nested(&self.parent_path)?;
        let mut selected = Vec::with_capacity(self.project_paths.len());
        for path in &self.project_paths {
            let rel = if path.is_absolute() {
                path.strip_prefix(&scan.root)
                    .or_else(|_| path.strip_prefix(&self.parent_path))
                    .map_err(|_| invalid("Selected paths must be under the requested root"))?
            } else {
                path
            };
            if rel.as_os_str().is_empty()
                || rel
                    .components()
                    .any(|c| !matches!(c, Component::CurDir | Component::Normal(_)))
            {
                return Err(invalid(
                    "Choose a path from the remote scan below the requested root",
                ));
            }
            let checked = scan.root.join(rel);
            if !scan.repositories.contains(&checked) {
                return Err(invalid(
                    "Selected repository was not found in the current remote scan",
                ));
            }
            selected.push(checked);
        }
        let name = match self.mode {
            ImportMode::Separate => None,
            ImportMode::Group if self.group_name.trim().is_empty() => Some(
                self.parent_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| invalid("Choose a group name for a filesystem root"))?,
            ),
            ImportMode::Group => Some(self.group_name.as_str()),
        };
        store.import_scanned(scan, &selected, name)
    }
}
