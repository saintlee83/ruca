//! Permanent removal of a single approved tree using a private same-volume recovery journal.
use super::{Scope, copy_directory::parent, create, nested, valid_edit_name, validate_edits};
use crate::{
    files::pin_directory,
    shares::{DENIED, Fault, INVALID, Share, Shares},
};
use anyhow::{Context, Result, ensure};
use cap_std::fs::Dir;
use orca_workspace::{
    Project, Store,
    file_import::directory::{ApprovedDirectory, Removal},
};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

const CHANGED: Fault = (
    "disk_conflict",
    "The selected directory, its contents or parent changed",
);
const RECOVER: Fault = (
    "delete_recovery_required",
    "Inspect the retained tree and manifest under the owner's directory-delete-recovery before granting another deletion",
);
const PRIVATE: Fault = (
    "delete_stage_unavailable",
    "A private recovery directory on the source volume is required",
);
pub(crate) struct Grants(Vec<Entry>);
struct Entry {
    share: Share,
    project: Project,
    generation: String,
    path: String,
    parent: Handle,
    protected: Vec<Handle>,
    recovery: Handle,
    ticket: String,
    approved: ApprovedDirectory,
    state: Mutex<State>,
}
enum State {
    Ready(Option<Handle>),
    Deleted,
    Recover,
}
fn error((code, msg): Fault) -> anyhow::Error {
    anyhow::anyhow!("{code}: {msg}")
}
fn recovery(profile: &Path) -> io::Result<Dir> {
    use cap_fs_ext::DirExt;
    let target = profile.join("directory-delete-recovery");
    let path = orca_sessions::owner_directory(&target)?;
    let parent = Dir::open_ambient_dir(
        path.parent()
            .ok_or_else(|| io::Error::other("Missing profile"))?,
        cap_std::ambient_authority(),
    )?;
    let selected = parent.open_dir_nofollow("directory-delete-recovery")?;
    let checked = orca_sessions::owner_directory(&target)?;
    if path != checked
        || Handle::from_path(checked)? != Handle::from_file(selected.try_clone()?.into_std_file())?
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Recovery directory changed",
        ));
    }
    Ok(selected)
}
impl Grants {
    pub fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn open(store: &Store, args: &[String], credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            args.len().is_multiple_of(2) && args.len() <= 8,
            "Approve at most four exact directory deletions"
        );
        let mut entries: Vec<Entry> = vec![];
        for pair in args.chunks_exact(2) {
            let share = Shares::open(store, &[PathBuf::from(&pair[0])])?
                .0
                .pop()
                .unwrap();
            ensure!(
                !entries
                    .iter()
                    .any(|e| e.share.id == share.id && e.path == pair[1]),
                "Duplicate directory deletion"
            );
            let project = store.get(&share.project)?;
            let generation = store.grant_repo_settings(&project)?;
            let _lease = store
                .hold_repo_settings_grant(&project, &generation)?
                .context("Worktree registration changed")?;
            let protected = validate_edits(std::slice::from_ref(&share), store, credentials)?;
            let scope = Scope {
                share: &share,
                protected: &protected,
                nested: nested(&share, store).map_err(error)?,
            };
            let (dir, leaf) = parent(&scope, &pair[1]).map_err(error)?;
            let source = pin_directory(
                &scope
                    .child(&dir, leaf)
                    .map_err(error)?
                    .context("Select an existing ordinary directory")?,
            )
            .map_err(error)?;
            let private = recovery(store.profile_dir())?;
            let ticket = uuid::Uuid::new_v4().to_string();
            let approved = ApprovedDirectory::approve(
                (&dir, leaf),
                (&private, &ticket),
                scope
                    .nested
                    .iter()
                    .chain(scope.protected)
                    .map(Handle::as_file),
                valid_edit_name,
            )?;
            entries.push(Entry {
                share,
                project,
                generation,
                path: pair[1].clone(),
                parent: pin_directory(&dir).map_err(error)?,
                recovery: pin_directory(&private).map_err(error)?,
                protected,
                ticket,
                approved,
                state: Mutex::new(State::Ready(Some(source))),
            });
        }
        Ok(Self(entries))
    }
    fn selection(&self, p: &Value) -> Option<&Entry> {
        let selector = p["worktree"].as_str()?;
        let path = p["relativePath"].as_str()?;
        self.0
            .iter()
            .find(|e| e.share.matches(selector) && e.path == path)
    }
    pub fn matches(&self, p: &Value) -> bool {
        self.selection(p).is_some()
    }
    pub fn apply(&self, store: &Store, p: &Value) -> Result<Value, Fault> {
        let map = p.as_object().ok_or(INVALID)?;
        if map.keys().any(|k| {
            !matches!(
                k.as_str(),
                "worktree" | "relativePath" | "recursive" | "expectedExecutionHostId"
            )
        }) || p["recursive"] != true
            || map
                .get("expectedExecutionHostId")
                .is_some_and(|v| v != "local")
        {
            return Err(INVALID);
        }
        let e = self.selection(p).ok_or(DENIED)?;
        let mut state = e
            .state
            .try_lock()
            .map_err(|_| ("busy", "This directory deletion is already running"))?;
        let _lease = store
            .hold_repo_settings_grant(&e.project, &e.generation)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        let scope = Scope {
            share: &e.share,
            protected: &e.protected,
            nested: nested(&e.share, store)?,
        };
        let (dir, leaf) = parent(&scope, &e.path)?;
        let check = || -> Result<(), Fault> {
            create::check_root(&e.share)?;
            let (live, _) = parent(&scope, &e.path)?;
            if pin_directory(&live)? != e.parent
                || pin_directory(&recovery(store.profile_dir()).map_err(|_| PRIVATE)?)?
                    != e.recovery
            {
                return Err(CHANGED);
            }
            Ok(())
        };
        check()?;
        if matches!(*state, State::Recover) {
            return Err(RECOVER);
        }
        if dir
            .symlink_metadata(leaf)
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            *state = State::Deleted;
            return Ok(json!({"ok":true}));
        }
        let State::Ready(pin) = &mut *state else {
            return Err(CHANGED);
        };
        if pin.as_ref() != Some(&pin_directory(&scope.child(&dir, leaf)?.ok_or(CHANGED)?)?) {
            return Err(CHANGED);
        }
        let private = recovery(store.profile_dir()).map_err(|_| PRIVATE)?;
        if pin_directory(&private)? != e.recovery {
            return Err(CHANGED);
        }
        let result = e.approved.remove(
            (&dir, &private),
            (&e.share.path, &e.path),
            scope
                .nested
                .iter()
                .chain(scope.protected)
                .map(Handle::as_file),
            || check().map_err(|(_, m)| io::Error::new(io::ErrorKind::PermissionDenied, m)),
            || drop(pin.take()),
        );
        match result {
            Ok(Removal::Deleted) => {
                *state = State::Deleted;
                Ok(json!({"ok":true}))
            }
            Ok(Removal::RecoveryRequired) => {
                *state = State::Recover;
                eprintln!(
                    "Directory delete preserved a journal for ticket {} under directory-delete-recovery.",
                    e.ticket
                );
                Err(RECOVER)
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(DENIED),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::InvalidData
                        | io::ErrorKind::InvalidInput
                        | io::ErrorKind::NotFound
                        | io::ErrorKind::UnexpectedEof
                ) =>
            {
                Err(CHANGED)
            }
            Err(_) => Err(PRIVATE),
        }
    }
}
