//! Explicit, registration-scoped catalog changes. Visibility never removes a checkout.
use crate::{
    catalog, files,
    shares::{DENIED, Fault, INVALID, Share, Shares},
};
use anyhow::{Result, ensure};
use ruca_workspace::{Store, repo_settings::CatalogTarget};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
pub(super) struct CatalogOptions {
    /// Permit runtime clients to hide, show and reorder this registered project root.
    #[arg(long, value_name = "PROJECT")]
    edit_project_list: Vec<PathBuf>,
    /// Permit selecting this exact active workspace as the profile's CLI default.
    #[arg(long, value_name = "WORKTREE")]
    allow_activate_worktree: Vec<PathBuf>,
    /// Permit forgetting this registration and its catalog metadata while keeping files on disk.
    #[arg(long, value_name = "PROJECT")]
    allow_unregister_project: Vec<PathBuf>,
}

struct Entry {
    share: Share,
    target: CatalogTarget,
}
type Entries = BTreeMap<String, Entry>;
pub(super) struct Grants {
    edit: Entries,
    select: Entries,
    remove: Entries,
}

fn failure(e: io::Error) -> Fault {
    match e.kind() {
        io::ErrorKind::InvalidInput => INVALID,
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => DENIED,
        _ => ("catalog_write_failed", "Could not save the project catalog"),
    }
}
impl Grants {
    pub(super) fn open(
        store: &Store,
        o: CatalogOptions,
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        let capture = |paths: &[PathBuf], primary: bool| -> Result<Entries> {
            ensure!(
                paths.len() <= 256,
                "Select at most 256 catalog entries per grant"
            );
            let shares = Shares::open(store, paths)?;
            files::validate_edits(&shares.0, store, credentials)?;
            let mut entries = Entries::new();
            for share in shares.0 {
                ensure!(
                    !primary || share.project == share.path,
                    "Choose the primary project directory"
                );
                let project = store.get(&share.project)?;
                let key = if primary {
                    project.runtime_id()
                } else {
                    share.id.clone()
                };
                let target = CatalogTarget::capture(store, &project, &share.path)?;
                entries.insert(key, Entry { share, target });
            }
            Ok(entries)
        };
        Ok(Self {
            edit: capture(&o.edit_project_list, true)?,
            select: capture(&o.allow_activate_worktree, false)?,
            remove: capture(&o.allow_unregister_project, true)?,
        })
    }

    pub(super) fn capabilities(&self) -> Vec<Value> {
        let mut caps = Vec::new();
        if !self.edit.is_empty() {
            caps.push(json!("ruca.repo.presentation.v1"))
        }
        if !self.select.is_empty() {
            caps.push(json!("ruca.worktree.select.v1"))
        }
        if !self.remove.is_empty() {
            caps.push(json!("ruca.repo.unregister.v1"))
        }
        caps
    }

    pub(super) fn query(
        &self,
        store: &Store,
        method: &str,
        params: &Value,
    ) -> Result<Value, Fault> {
        let p = params.as_object().ok_or(INVALID)?;
        fn project<'a>(
            store: &Store,
            params: &Value,
            entries: &'a Entries,
        ) -> Result<&'a CatalogTarget, Fault> {
            let id = params["repo"].as_str().ok_or(INVALID)?;
            let entry = entries
                .get(id.strip_prefix("id:").unwrap_or(id))
                .ok_or(DENIED)?;
            entry.share.active(store)?;
            Ok(&entry.target)
        }
        match method {
            "repo.setHidden" => {
                if p.keys()
                    .any(|k| !matches!(k.as_str(), "repo" | "repoHostId" | "hidden"))
                    || p.get("repoHostId").is_some_and(|h| h != "local")
                {
                    return Err(INVALID);
                }
                let hidden = params["hidden"].as_bool().ok_or(INVALID)?;
                let (project, time) = project(store, params, &self.edit)?
                    .set_hidden(store, hidden)
                    .map_err(failure)?;
                let mut row = catalog::repository(&project);
                if let Some(time) = time {
                    row["hiddenAt"] = json!(time)
                }
                Ok(json!({"repo":row,"hostId":"local","hidden":hidden}))
            }
            "repo.reorder" => {
                let ids = params["orderedIds"]
                    .as_array()
                    .filter(|a| p.len() == 1 && (1..=256).contains(&a.len()))
                    .ok_or(INVALID)?;
                let mut targets = Vec::new();
                for id in ids {
                    let entry = self.edit.get(id.as_str().ok_or(INVALID)?).ok_or(DENIED)?;
                    entry.share.active(store)?;
                    targets.push(&entry.target);
                }
                store.reorder_shared_projects(&targets).map_err(failure)?;
                Ok(json!({"orderedIds":ids}))
            }
            "worktree.activate" => {
                if p.keys()
                    .any(|k| !matches!(k.as_str(), "worktree" | "notifyClients"))
                    || p.get("notifyClients").is_some_and(|v| v != false)
                {
                    return Err(INVALID);
                }
                let key = params["worktree"].as_str().ok_or(INVALID)?;
                let selected = self
                    .select
                    .values()
                    .find(|e| e.share.matches(key))
                    .ok_or(DENIED)?;
                selected.share.active(store)?;
                selected.target.activate(store).map_err(failure)?;
                Ok(json!({"worktreeId":selected.share.id,"activated":true,"notified":false}))
            }
            "repo.rm" if p.len() == 1 => {
                let removed = project(store, params, &self.remove)?
                    .unregister(store)
                    .map_err(failure)?;
                Ok(json!({"removed":true,"repoId":removed.runtime_id()}))
            }
            _ => Err(INVALID),
        }
    }
}
