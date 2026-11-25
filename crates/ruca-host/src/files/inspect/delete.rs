//! One operator-approved, singly linked regular file. A catalog read lock covers the final mutation.
use super::{
    Scope, nested, parts, single_file,
    transfer::{self, CHANGED, Snapshot},
};
use crate::{
    files::{create, validate_edits},
    shares::{DENIED, Fault, INVALID, Share, Shares},
};
use anyhow::{Context, Result, ensure};
use ruca_transport::catalog::UPLOAD_MAX_BYTES;
use ruca_workspace::{Project, Store};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

#[cfg(unix)]
mod quarantine;

struct Entry {
    share: Share,
    project: Project,
    registration: String,
    path: String,
    parent: Handle,
    pinned: Mutex<Option<Handle>>,
    baseline: Snapshot,
    protected: Vec<Handle>,
}
pub(crate) struct Grants(Vec<Entry>);
fn observed(handle: &Handle, text: bool) -> Result<Snapshot, Fault> {
    transfer::snapshot_limit(handle.as_file(), io::sink(), text, UPLOAD_MAX_BYTES)
        .map_err(|_| CHANGED)
}
impl Grants {
    pub(crate) fn open(
        store: &Store,
        values: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            values.len().is_multiple_of(2) && values.len() <= 32,
            "Select at most sixteen exact files"
        );
        let mut entries: Vec<Entry> = Vec::new();
        for pair in values.chunks_exact(2) {
            let mut roots = Shares::open(store, &[PathBuf::from(&pair[0])])?;
            let share = roots.0.pop().unwrap();
            let protected = validate_edits(std::slice::from_ref(&share), store, credentials)?;
            let names =
                parts(&pair[1]).map_err(|_| anyhow::anyhow!("Choose a regular relative file"))?;
            let (leaf, parents) = names.split_last().unwrap();
            let scope = Scope {
                share: &share,
                protected: &protected,
                nested: nested(&share, store).map_err(|_| anyhow::anyhow!("Invalid checkout"))?,
            };
            let dir = scope
                .directory(parents)
                .map_err(|_| anyhow::anyhow!("Unsafe file parent"))?
                .context("Missing file parent")?;
            let pin = Handle::from_file(
                single_file(&dir, leaf)
                    .map_err(|_| anyhow::anyhow!("Select an existing singly linked regular file"))?
                    .into_std(),
            )?;
            let baseline = observed(&pin, true)
                .map_err(|_| anyhow::anyhow!("Select a stable file of at most 50 MiB"))?;
            ensure!(
                !entries
                    .iter()
                    .any(|e| e.share.id == share.id && e.path == pair[1]),
                "Repeated file approval"
            );
            let project = store.get(&share.project)?;
            let registration = store.grant_repo_settings(&project)?;
            entries.push(Entry {
                share,
                project,
                registration,
                path: pair[1].clone(),
                parent: Handle::from_file(dir.into_std_file())?,
                pinned: Mutex::new(Some(pin)),
                baseline,
                protected,
            });
        }
        Ok(Self(entries))
    }
    pub(crate) fn apply(&self, store: &Store, p: &Value) -> Result<Value, Fault> {
        let map = p.as_object().ok_or(INVALID)?;
        if map.keys().any(|k| {
            !matches!(
                k.as_str(),
                "worktree"
                    | "relativePath"
                    | "diskPrecondition"
                    | "recursive"
                    | "expectedExecutionHostId"
                    | "expectedSshTargetId"
                    | "expectedSshConnectionGeneration"
            )
        }) || p.get("recursive").is_some_and(|v| !v.is_boolean())
            || p.get("expectedExecutionHostId")
                .is_some_and(|v| v != "local")
            || p.get("expectedSshTargetId").is_some()
            || p.get("expectedSshConnectionGeneration").is_some()
        {
            return Err(INVALID);
        }
        let worktree = p["worktree"].as_str().ok_or(INVALID)?;
        let path = p["relativePath"].as_str().ok_or(INVALID)?;
        let entry = self
            .0
            .iter()
            .find(|e| e.share.matches(worktree) && e.path == path)
            .ok_or(DENIED)?;
        if let Some(pre) = p.get("diskPrecondition") {
            let expected = pre
                .as_object()
                .filter(|o| o.len() == 1)
                .and_then(|o| o.get("expectedSignature"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 71)
                .ok_or(INVALID)?;
            if !entry.baseline.matches(expected) {
                return Err(CHANGED);
            }
        }
        let mut pin = entry.pinned.lock().map_err(|_| CHANGED)?;
        let _catalog = store
            .hold_repo_settings_grant(&entry.project, &entry.registration)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        let scope = Scope {
            share: &entry.share,
            protected: &entry.protected,
            nested: nested(&entry.share, store)?,
        };
        let names = parts(path)?;
        let (leaf, parents) = names.split_last().ok_or(INVALID)?;
        let dir = scope.directory(parents)?.ok_or(DENIED)?;
        let parent_ok = || {
            create::check_root(&entry.share)?;
            scope.validate_dir(parents, &dir)?;
            if Handle::from_file(dir.try_clone().map_err(|_| CHANGED)?.into_std_file())
                .map_err(|_| CHANGED)?
                != entry.parent
            {
                return Err(CHANGED);
            }
            Ok(())
        };
        parent_ok()?;
        if dir
            .symlink_metadata(leaf)
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            *pin = None;
            return Ok(json!({"ok":true}));
        }
        let expected = pin.as_ref().ok_or(CHANGED)?;
        let source = transfer::source_handle(&dir, leaf, true)?;
        if expected != &source || !entry.baseline.same_bytes(&observed(&source, false)?) {
            return Err(CHANGED);
        }
        parent_ok()?;
        transfer::source_matches(&source, &dir, leaf)?;
        #[cfg(unix)]
        quarantine::remove(
            store.profile_dir(),
            &entry.share.path,
            path,
            &dir,
            leaf,
            || {
                parent_ok()?;
                if !entry.baseline.same_bytes(&observed(&source, false)?) {
                    return Err(CHANGED);
                }
                Ok(&source)
            },
            parent_ok,
        )?;
        #[cfg(windows)]
        remove_handle(&source)?;
        *pin = None;
        Ok(json!({"ok":true}))
    }
}

#[cfg(windows)]
fn remove_handle(file: &Handle) -> Result<(), Fault> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_file().as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    };
    if ok == 0 {
        return Err(CHANGED);
    }
    Ok(())
}
