use crate::shares::{DENIED, Fault, INVALID};
use anyhow::Result;
use ruca_workspace::{
    Store,
    folders::{
        Create, CreationGrant, Delete, FolderRegistration, RelinkGrant, RemovalGrant, Selector,
        Update,
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub(super) struct Grants {
    readable: BTreeMap<String, FolderRegistration>,
    writable: BTreeMap<String, FolderRegistration>,
    removals: BTreeMap<String, RemovalGrant>,
    creates: Vec<CreationGrant>,
    relinks: Vec<RelinkGrant>,
}

impl Grants {
    pub fn open(
        store: &Store,
        reads: Vec<PathBuf>,
        writes: Vec<PathBuf>,
        removes: Vec<PathBuf>,
        creates: Vec<String>,
        relocations: Vec<String>,
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        let mut grants = Self {
            readable: BTreeMap::new(),
            writable: BTreeMap::new(),
            removals: BTreeMap::new(),
            creates: Vec::new(),
            relinks: Vec::new(),
        };
        for pair in relocations.chunks_exact(2) {
            grants.relinks.push(RelinkGrant::open(
                store,
                &pair[0],
                Path::new(&pair[1]),
                credentials,
            )?);
        }
        for pair in creates.chunks_exact(2) {
            grants.creates.push(CreationGrant::open(
                store,
                &pair[0],
                Some(std::path::Path::new(&pair[1])),
            )?);
        }
        for path in removes {
            let pin = store.pin_folder_removal(&path)?;
            grants.removals.insert(pin.folder_workspace_id.clone(), pin);
        }
        if reads.is_empty() && writes.is_empty() {
            return Ok(grants);
        }
        for (path, write) in reads
            .into_iter()
            .map(|p| (p, false))
            .chain(writes.into_iter().map(|p| (p, true)))
        {
            let pin = store.folder_registration(&path)?;
            if write {
                grants
                    .writable
                    .insert(pin.folder_workspace_id.clone(), pin.clone());
            }
            grants.readable.insert(pin.folder_workspace_id.clone(), pin);
        }
        Ok(grants)
    }

    pub fn can_read(&self) -> bool {
        !self.readable.is_empty()
    }

    pub fn can_create(&self) -> bool {
        !self.creates.is_empty()
    }

    pub fn can_remove(&self) -> bool {
        !self.removals.is_empty()
    }

    pub fn can_edit(&self) -> bool {
        !self.writable.is_empty()
    }

    pub fn can_relink(&self) -> bool {
        !self.relinks.is_empty()
    }

    pub fn query(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        if method == "folderWorkspace.create" {
            if !self.can_create() {
                return Err(DENIED);
            }
            let request: Create = serde_json::from_value(params).map_err(|_| INVALID)?;
            let grant = self
                .creates
                .iter()
                .find(|g| g.matches(&request))
                .ok_or(DENIED)?;
            let folder = grant.create(store, request).map_err(|e| match e.kind() {
                std::io::ErrorKind::PermissionDenied => DENIED,
                std::io::ErrorKind::InvalidInput => INVALID,
                std::io::ErrorKind::AlreadyExists => (
                    "folder_conflict",
                    "Folder registration conflicts with this request",
                ),
                std::io::ErrorKind::Unsupported => (
                    "unsupported_create_options",
                    "Only existing local folders with setup hooks skipped are supported",
                ),
                _ => ("internal_error", "Could not commit folder registration"),
            })?;
            return Ok(json!({"folderWorkspace":folder}));
        }
        if method == "folderWorkspace.delete" {
            if !self.can_remove() {
                return Err(DENIED);
            }
            let request: Delete = serde_json::from_value(params).map_err(|_| INVALID)?;
            let pin = self
                .removals
                .get(&request.folder_workspace_id)
                .ok_or(DENIED)?;
            let deleted = pin.delete(store, &request).map_err(|e| match e.kind() {
                std::io::ErrorKind::PermissionDenied => DENIED,
                std::io::ErrorKind::InvalidInput => INVALID,
                std::io::ErrorKind::Unsupported => (
                    "unsupported_hooks",
                    "Folder removal does not run or override archive hooks",
                ),
                _ => ("internal_error", "Could not commit folder removal"),
            })?;
            return Ok(json!({"deleted":deleted}));
        }
        if method == "folderWorkspace.update" {
            if !self.can_edit() && !self.can_relink() {
                return Err(DENIED);
            }
            let patch: Update = serde_json::from_value(params).map_err(|_| INVALID)?;
            if let Some(to) = patch.relink_path().map_err(|_| INVALID)? {
                let grant = self
                    .relinks
                    .iter()
                    .find(|g| g.matches(&patch.folder_workspace_id, to))
                    .ok_or(DENIED)?;
                let folder = grant.apply(store, &patch).map_err(|e| match e.kind() {
                    std::io::ErrorKind::PermissionDenied => DENIED,
                    std::io::ErrorKind::AlreadyExists => (
                        "folder_conflict",
                        "Original path or destination conflicts with the folder registration",
                    ),
                    std::io::ErrorKind::InvalidInput => INVALID,
                    _ => ("internal_error", "Could not reconnect folder registration"),
                })?;
                return Ok(json!({"folderWorkspace":folder}));
            }
            let grant = self
                .writable
                .get(&patch.folder_workspace_id)
                .ok_or(DENIED)?;
            let folder =
                store
                    .update_folder_with_grant(patch, grant)
                    .map_err(|e| match e.kind() {
                        std::io::ErrorKind::PermissionDenied => DENIED,
                        std::io::ErrorKind::InvalidInput => INVALID,
                        _ => ("internal_error", "Could not update folder catalog"),
                    })?;
            return Ok(json!({"folderWorkspace":folder}));
        }
        if self.readable.is_empty() {
            return Err(DENIED);
        }
        let mut folders = store
            .folders()
            .map_err(|_| ("internal_error", "Could not read folder catalog"))?;
        folders.restrict_to_registrations(&self.readable);
        if method == "folderWorkspace.list" {
            if !params.as_object().is_some_and(|p| p.is_empty()) {
                return Err(INVALID);
            }
            return Ok(json!({"folderWorkspaces":folders.rows}));
        }
        if method == "folderWorkspace.show" {
            let folder_workspace_id = params
                .as_object()
                .filter(|fields| fields.len() == 1)
                .and_then(|fields| fields.get("folderWorkspaceId"))
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .ok_or(INVALID)?;
            // Match list visibility after checking the current registration.
            // A missing directory can still have a useful saved catalog row.
            let folder = folders
                .rows
                .into_iter()
                .find(|row| row.id == folder_workspace_id)
                .ok_or(DENIED)?;
            return Ok(json!({"folderWorkspace":folder}));
        }
        if method != "folderWorkspace.getPathStatus" {
            return Err(INVALID);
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
