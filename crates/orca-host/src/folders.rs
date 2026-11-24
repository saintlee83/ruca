use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Result, ensure};
use orca_workspace::{Store, folders::Selector};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf};

pub(super) struct Grants(BTreeSet<PathBuf>);

impl Grants {
    pub fn open(store: &Store, paths: Vec<PathBuf>) -> Result<Self> {
        let mut allowed = BTreeSet::new();
        if !paths.is_empty() {
            let folders = store.folders()?;
            for path in paths {
                let path = std::path::absolute(path)?;
                let path = if folders.rows.iter().any(|f| f.folder_path == path) {
                    path
                } else {
                    orca_workspace::canonical_path(&path).unwrap_or(path)
                };
                ensure!(
                    folders.rows.iter().any(|f| f.folder_path == path),
                    "Choose the saved path of a registered plain folder: {}",
                    path.display()
                );
                allowed.insert(path);
            }
        }
        Ok(Self(allowed))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn query(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        if self.is_empty() {
            return Err(DENIED);
        }
        let mut folders = store
            .folders()
            .map_err(|_| ("internal_error", "Could not read folder catalog"))?;
        folders.rows.retain(|f| self.0.contains(&f.folder_path));
        if method == "folderWorkspace.list" {
            if !params.as_object().is_some_and(|p| p.is_empty()) {
                return Err(INVALID);
            }
            return Ok(json!({"folderWorkspaces":folders.rows}));
        }
        let request: Selector = serde_json::from_value(params).map_err(|_| INVALID)?;
        if let Selector::ProjectGroup { project_group_id } = &request
            && !folders
                .rows
                .iter()
                .any(|f| f.project_group_id.as_ref() == Some(project_group_id))
        {
            return Err(DENIED);
        }
        let path = folders.path_for(&request).ok_or(DENIED)?;
        // The raw path and group variants must not probe even the parent of a shared directory.
        if !folders.rows.iter().any(|f| f.folder_path == path) {
            return Err(DENIED);
        }
        let status = folders.status(&request).map_err(|_| INVALID)?;
        Ok(json!({"status":status}))
    }
}
