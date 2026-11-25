//! The runtime receiving repo.add owns the catalog and checks the exact local directory.
use super::{Grants, Scope, discovery};
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Context, Result, ensure};
use orca_workspace::{ProjectKind, Store, repo_registration::Registration};
use same_file::Handle;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

struct Selected {
    kind: ProjectKind,
    git_directory: Option<Handle>,
    registration: Registration,
}
pub(crate) struct Destinations {
    roots: Grants,
    selected: BTreeMap<PathBuf, Selected>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Add {
    path: String,
    kind: Option<ProjectKind>,
    display_name: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Remote {
    connection_id: String,
    remote_path: String,
    #[serde(rename = "kind")]
    _kind: Option<ProjectKind>,
    #[serde(rename = "displayName")]
    _display_name: Option<String>,
}

fn marker(scope: &Scope, kind: ProjectKind, private: &[Handle]) -> Result<Option<Handle>, Fault> {
    let dir = scope.root.checked_root()?;
    match kind {
        ProjectKind::Git => discovery::primary_marker(&dir, private).map(Some),
        ProjectKind::Folder => match dir.symlink_metadata(".git") {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            _ => Err(DENIED),
        },
    }
}

impl Destinations {
    pub fn open(store: &Store, args: &[String], credentials: &[Option<&Path>]) -> Result<Self> {
        // A first project can initialize an otherwise empty destination profile.
        if !args.is_empty() {
            std::fs::create_dir_all(store.profile_dir())?;
        }
        let paths = args
            .chunks_exact(2)
            .map(|p| PathBuf::from(&p[1]))
            .collect::<Vec<_>>();
        let roots = Grants::open(store, &paths, &[], credentials)?;
        let mut selected = BTreeMap::new();
        for args in args.chunks_exact(2) {
            let kind = match args[0].as_str() {
                "git" => ProjectKind::Git,
                "folder" => ProjectKind::Folder,
                _ => anyhow::bail!("Choose git or folder for --allow-add-repo"),
            };
            let path = orca_workspace::canonical_path(Path::new(&args[1]))?;
            let scope = roots.scopes.get(&path).context("Missing project root")?;
            let git_directory = marker(scope, kind, &roots.private).map_err(|_| {
                anyhow::anyhow!(
                    "Choose a primary Git checkout or a plain folder of the approved kind"
                )
            })?;
            let registration = Registration::capture(store, &path, kind)?;
            ensure!(
                selected
                    .insert(
                        path,
                        Selected {
                            kind,
                            git_directory,
                            registration
                        }
                    )
                    .is_none(),
                "Duplicate project registration permission"
            );
        }
        Ok(Self { roots, selected })
    }
    pub fn enabled(&self) -> bool {
        !self.selected.is_empty()
    }

    pub fn add(&self, store: &Store, params: Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let req: Add = serde_json::from_value(params).map_err(|_| INVALID)?;
        let path = Path::new(&req.path);
        if req.path.len() > 4096
            || !path.is_absolute()
            || req.path.chars().any(char::is_control)
            || req
                .path
                .split(std::path::is_separator)
                .any(|n| matches!(n, "." | ".."))
        {
            return Err(INVALID);
        }
        let selected = self
            .selected
            .get(path)
            .filter(|s| s.kind == req.kind.unwrap_or(ProjectKind::Git))
            .ok_or(DENIED)?;
        let scope = self.roots.scopes.get(path).ok_or(DENIED)?;
        let row = selected
            .registration
            .register(store, req.display_name.as_deref(), || {
                if marker(scope, selected.kind, &self.roots.private)
                    .is_ok_and(|m| m == selected.git_directory)
                {
                    Ok(())
                } else {
                    Err(io::ErrorKind::PermissionDenied.into())
                }
            })
            .map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied => DENIED,
                io::ErrorKind::InvalidInput => INVALID,
                _ => ("internal_error", "Could not commit project registration"),
            })?;
        Ok(json!({"repo":crate::catalog::repository(&row)}))
    }
}

pub(crate) fn unserved(params: Value) -> Result<Value, Fault> {
    let req: Remote = serde_json::from_value(params).map_err(|_| INVALID)?;
    if req.connection_id.trim().is_empty() || req.remote_path.trim().is_empty() {
        return Err(INVALID);
    }
    Err((
        "runtime_error",
        "This ruca server cannot add projects on its SSH hosts. Connect to the SSH target's runtime to register a project there.",
    ))
}
