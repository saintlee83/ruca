//! Scoped file inspection for authenticated runtime clients. All project IO descends from the
//! directory opened at grant time; queries recheck the catalog before returning any result.
use super::{
    DENIED, Fault, INVALID, MAX_BYTES, UNREADABLE, check_child, create, dir_id, git_admin,
    private_stage, valid_edit_name, validate_edits,
};
use crate::shares::{Share, Shares};
use base64::{Engine, engine::general_purpose::STANDARD};
use cap_fs_ext::DirExt;
use cap_std::fs::{Dir, File};
use ruca_workspace::Store;
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{ErrorKind, Read, Seek, SeekFrom},
    path::Path,
};
pub(crate) mod copy_directory;
pub(crate) mod delete;
pub(crate) mod delete_directory;
pub(crate) mod format;
pub(crate) mod host_paths;
mod preview;
pub(crate) use preview::is_preview;
mod index;
pub(crate) use index::IndexFiles;
pub(crate) mod resume;
mod search;
pub(crate) mod terminal_links;
mod transfer;
pub(crate) use transfer::{Snapshot, snapshot_limit, source_handle};
pub(crate) mod upload;
mod walk;
pub(crate) mod watch;

pub(crate) fn is_search(method: &str) -> bool {
    matches!(
        method,
        "files.search"
            | "files.searchPaths"
            | "files.list"
            | "files.listAll"
            | "files.pathsExist"
            | "files.listMarkdownDocuments"
    )
}

pub(crate) struct SearchGrants {
    pub allowed: HashSet<String>,
    pub protected: Vec<Handle>,
}

impl SearchGrants {
    pub fn open(
        reads: &Shares,
        edits: &Shares,
        store: &Store,
        credentials: &[Option<&Path>],
    ) -> Self {
        let mut grants = Self {
            allowed: HashSet::new(),
            protected: Vec::new(),
        };
        for share in reads.0.iter().chain(&edits.0) {
            match validate_edits(std::slice::from_ref(share), store, credentials) {
                Ok(dirs) => {
                    grants.allowed.insert(share.id.clone());
                    for dir in dirs {
                        if !grants.protected.contains(&dir) {
                            grants.protected.push(dir);
                        }
                    }
                }
                Err(_) => eprintln!(
                    "Recursive file inspection disabled for {} (protected path or credentials).",
                    share.path.display()
                ),
            }
        }
        grants
    }
}

fn private_directory_stage(_profile: &Path) -> Result<Option<Dir>, Fault> {
    #[cfg(windows)]
    {
        let target = _profile.join("folder-upload-staging");
        let path = ruca_sessions::owner_directory(&target).map_err(|_| DENIED)?;
        let dir = Dir::open_ambient_dir(&path, cap_std::ambient_authority()).map_err(|_| DENIED)?;
        let checked = ruca_sessions::owner_directory(&target).map_err(|_| DENIED)?;
        if path != checked || Handle::from_path(&checked).map_err(|_| DENIED)? != dir_id(&dir)? {
            return Err(DENIED);
        }
        Ok(Some(dir))
    }
    #[cfg(not(windows))]
    Ok(None)
}

struct Scope<'a> {
    share: &'a Share,
    nested: Vec<Handle>,
    protected: &'a [Handle],
}

pub(super) fn nested(share: &Share, store: &Store) -> Result<Vec<Handle>, Fault> {
    let (_, paths) = share.active(store)?;
    paths
        .iter()
        .map(|path| {
            crate::shares::guard_wsl(path)?;
            Handle::from_path(path).map_err(|_| DENIED)
        })
        .collect()
}

/// Match an OS-observed cwd against the same protected directory handles as file inspection.
pub(crate) fn observed_cwd_filter<'a>(
    store: &Store,
    share: &'a Share,
    protected: &'a [Handle],
) -> Result<impl Fn(&Path) -> bool + 'a, Fault> {
    let scope = Scope {
        share,
        nested: nested(share, store)?,
        protected,
    };
    Ok(move |path: &Path| {
        let Ok(suffix) = path.strip_prefix(&share.path) else {
            return false;
        };
        let parts: Option<Vec<_>> = suffix
            .iter()
            .map(|part| part.to_str().filter(|s| valid_edit_name(s)))
            .collect();
        parts.is_some_and(|parts| {
            parts.len() <= 64 && scope.directory(&parts).is_ok_and(|dir| dir.is_some())
        })
    })
}

fn parts(path: &str) -> Result<Vec<&str>, Fault> {
    let parts: Vec<_> = path.split(['/', '\\']).collect();
    if path.len() > 4096 || parts.len() > 64 || parts.iter().any(|s| !valid_edit_name(s)) {
        return Err(INVALID);
    }
    Ok(parts)
}

impl Scope<'_> {
    fn child(&self, dir: &Dir, name: &str) -> Result<Option<Dir>, Fault> {
        let child = match dir.open_dir_nofollow(name) {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(UNREADABLE),
        };
        #[cfg(windows)]
        create::reject_reparse(&child)?;
        check_child(&child, &self.nested, self.protected)?;
        Ok(Some(child))
    }
    fn directory(&self, parts: &[&str]) -> Result<Option<Dir>, Fault> {
        let mut dir = self.share.root.try_clone().map_err(|_| UNREADABLE)?;
        if private_stage(&dir)? || git_admin(&dir)? {
            return Err(DENIED);
        }
        for name in parts {
            let Some(child) = self.child(&dir, name)? else {
                return Ok(None);
            };
            dir = child;
        }
        Ok(Some(dir))
    }
    fn validate_dir(&self, path: &[&str], dir: &Dir) -> Result<(), Fault> {
        if dir_id(&self.directory(path)?.ok_or(DENIED)?)? == dir_id(dir)? {
            Ok(())
        } else {
            Err(DENIED)
        }
    }
}

fn single_file(dir: &Dir, name: &str) -> Result<File, Fault> {
    super::single_regular(dir, name, false)
}

fn chunk(scope: &Scope<'_>, params: &Value) -> Result<Value, Fault> {
    let offset = params["offset"].as_u64().ok_or(INVALID)?;
    let length = params["length"]
        .as_u64()
        .filter(|n| (1..=MAX_BYTES as u64).contains(n))
        .ok_or(INVALID)?;
    if offset > (1u64 << 53) - length {
        return Err(INVALID);
    }
    let names = parts(params["relativePath"].as_str().ok_or(INVALID)?)?;
    let (leaf, parents) = names.split_last().ok_or(INVALID)?;
    let parent = scope.directory(parents)?.ok_or(UNREADABLE)?;
    let mut file = single_file(&parent, leaf)?;
    let size = file.metadata().map_err(|_| UNREADABLE)?.len();
    let mut bytes = Vec::new();
    if offset < size {
        file.seek(SeekFrom::Start(offset)).map_err(|_| UNREADABLE)?;
        (&mut file)
            .take(length.min(size - offset))
            .read_to_end(&mut bytes)
            .map_err(|_| UNREADABLE)?;
    }
    scope.validate_dir(parents, &parent)?;
    let identity = Handle::from_file(file.into_std()).map_err(|_| UNREADABLE)?;
    let current =
        Handle::from_file(single_file(&parent, leaf)?.into_std()).map_err(|_| UNREADABLE)?;
    if identity != current {
        return Err(DENIED);
    }
    Ok(
        json!({"contentBase64": STANDARD.encode(&bytes), "bytesRead":bytes.len(), "eof":offset + bytes.len() as u64 >= size}),
    )
}

fn exists(scope: &Scope<'_>, path: &str) -> Result<bool, Fault> {
    let names = parts(path)?;
    entry_exists(scope, &names, false)
}

fn entry_exists(scope: &Scope<'_>, names: &[&str], files_only: bool) -> Result<bool, Fault> {
    let (leaf, parents) = names.split_last().ok_or(INVALID)?;
    let Some(dir) = scope.directory(parents)? else {
        return Ok(false);
    };
    let exists = match dir.symlink_metadata(leaf) {
        Ok(meta) if meta.is_dir() => scope.child(&dir, leaf)?.is_some() && !files_only,
        Ok(meta) if meta.is_file() => {
            single_file(&dir, leaf)?;
            true
        }
        Err(e) if e.kind() == ErrorKind::NotFound => false,
        _ => return Err(UNREADABLE),
    };
    scope.validate_dir(parents, &dir)?;
    Ok(exists)
}

pub(crate) fn inspect(
    store: &Store,
    share: &Share,
    protected: &[Handle],
    method: &str,
    params: &Value,
    request_id: &str,
) -> Result<Value, Fault> {
    if params.get("followSymlinks").is_some_and(|v| v != false) {
        return Err(INVALID);
    }
    create::check_root(share)?;
    let scope = Scope {
        share,
        nested: nested(share, store)?,
        protected,
    };
    let result = match method {
        "files.copy" | "files.rename" => return transfer::apply(&scope, store, method, params),
        "files.readChunk" => chunk(&scope, params)?,
        _ if is_preview(method) => preview::read(&scope, method, params, request_id)?,
        "files.pathsExist" => {
            let paths = params["relativePaths"]
                .as_array()
                .filter(|a| a.len() <= 128)
                .ok_or(INVALID)?;
            let mut results = Vec::new();
            for p in paths {
                let p = p.as_str().ok_or(INVALID)?;
                parts(p)?;
                results.push(match exists(&scope, p) {
                    Ok(exists) => json!({"exists":exists}),
                    Err(_) => json!({"error":"file_unavailable"}),
                });
            }
            json!(results)
        }
        _ if is_search(method) => search::search(&scope, method, params)?,
        _ => return Err(INVALID),
    };
    create::check_root(share)?;
    let now = nested(share, store)?;
    if now.iter().any(|dir| !scope.nested.contains(dir)) {
        return Err(DENIED);
    }
    Ok(result)
}
