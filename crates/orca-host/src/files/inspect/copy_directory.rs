//! Owner approval for one exact source snapshot, destination and registration generation.
use super::{Scope, create, nested, parts, valid_edit_name, validate_edits};
use crate::{
    files::pin_directory,
    shares::{DENIED, Fault, INVALID, Share, Shares},
};
use anyhow::{Context, Result, ensure};
use cap_std::fs::Dir;
use orca_workspace::{
    Project, Store,
    file_import::directory::{ApprovedDirectory, Publication},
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
    "The approved source tree or a parent directory changed",
);
const PUBLISHED: Fault = (
    "copy_already_published",
    "This approval already published a copy. Inspect the destination before choosing a new approval",
);
const MOVED: Fault = (
    "copy_published_paths_changed",
    "The copy was published but a selected path changed. Inspect both paths",
);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operation {
    Copy,
    Rename,
}

pub(crate) struct Grants(Vec<Entry>, Operation);
struct Entry {
    share: Share,
    project: Project,
    registration: String,
    from: String,
    to: String,
    source: Handle,
    from_parent: Handle,
    to_parent: Handle,
    approved: ApprovedDirectory,
    completed: Mutex<bool>,
    protected: Vec<Handle>,
}

pub(super) fn parent<'a>(scope: &Scope<'_>, path: &'a str) -> Result<(Dir, &'a str), Fault> {
    let names = parts(path)?;
    let (leaf, parents) = names.split_last().ok_or(INVALID)?;
    Ok((scope.directory(parents)?.ok_or(DENIED)?, leaf))
}
fn fault((code, message): Fault) -> anyhow::Error {
    anyhow::anyhow!("{code}: {message}")
}

impl Grants {
    pub fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn open(
        store: &Store,
        args: &[String],
        credentials: &[Option<&Path>],
        operation: Operation,
    ) -> Result<Self> {
        ensure!(
            args.len().is_multiple_of(3) && args.len() <= 12,
            "Approve at most four exact directory transfers per operation"
        );
        let mut entries: Vec<Entry> = vec![];
        for item in args.chunks_exact(3) {
            let share = Shares::open(store, &[PathBuf::from(&item[0])])?
                .0
                .pop()
                .unwrap();
            ensure!(
                !entries
                    .iter()
                    .any(|e| e.share.id == share.id && e.to == item[2]),
                "Duplicate directory transfer destination"
            );
            let protected = validate_edits(std::slice::from_ref(&share), store, credentials)?;
            let project = store.get(&share.project)?;
            let registration = store.grant_repo_settings(&project)?;
            let _lease = store
                .hold_repo_settings_grant(&project, &registration)?
                .context("Worktree registration changed")?;
            let scope = Scope {
                share: &share,
                protected: &protected,
                nested: nested(&share, store).map_err(fault)?,
            };
            let (from_dir, from) = parent(&scope, &item[1]).map_err(fault)?;
            let (to_dir, to) = parent(&scope, &item[2]).map_err(fault)?;
            let source = pin_directory(
                &scope
                    .child(&from_dir, from)
                    .map_err(fault)?
                    .context("Select an existing ordinary directory")?,
            )
            .map_err(fault)?;
            let from_parent = pin_directory(&from_dir).map_err(fault)?;
            let to_parent = pin_directory(&to_dir).map_err(fault)?;
            let approved = ApprovedDirectory::approve(
                (&from_dir, from),
                (&to_dir, to),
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
                registration,
                from: item[1].clone(),
                to: item[2].clone(),
                source,
                from_parent,
                to_parent,
                approved,
                completed: Mutex::new(false),
                protected,
            });
        }
        Ok(Self(entries, operation))
    }

    fn selection(&self, p: &Value) -> Option<&Entry> {
        let (from, to) = match self.1 {
            Operation::Copy => ("sourceRelativePath", "destinationRelativePath"),
            Operation::Rename => ("oldRelativePath", "newRelativePath"),
        };
        let selector = p["worktree"].as_str()?;
        let from = p[from].as_str()?;
        let to = p[to].as_str()?;
        self.0
            .iter()
            .find(|e| e.share.matches(selector) && e.from == from && e.to == to)
    }

    pub fn matches(&self, params: &Value) -> bool {
        self.selection(params).is_some()
    }

    pub fn apply(&self, store: &Store, p: &Value) -> Result<Value, Fault> {
        let map = p.as_object().ok_or(INVALID)?;
        let host_expectation =
            self.1 == Operation::Rename && map.contains_key("expectedExecutionHostId");
        if map.len() != 3 + usize::from(host_expectation)
            || host_expectation && p["expectedExecutionHostId"] != "local"
        {
            return Err(INVALID);
        }
        let entry = self.selection(p).ok_or(DENIED)?;
        let (from, to) = (&entry.from, &entry.to);
        let mut done = entry
            .completed
            .try_lock()
            .map_err(|_| ("busy", "This directory transfer is already running"))?;
        let _lease = store
            .hold_repo_settings_grant(&entry.project, &entry.registration)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        let scope = Scope {
            share: &entry.share,
            protected: &entry.protected,
            nested: nested(&entry.share, store)?,
        };
        if *done {
            return Err(match self.1 {
                Operation::Copy => PUBLISHED,
                Operation::Rename => (
                    "rename_already_applied",
                    "This approval already moved an entry. Inspect both paths",
                ),
            });
        }
        let (source, leaf) = parent(&scope, from)?;
        let (dest, name) = parent(&scope, to)?;
        let check_parents = || -> Result<(), Fault> {
            create::check_root(&entry.share)?;
            let (s, _) = parent(&scope, from)?;
            let (d, _) = parent(&scope, to)?;
            if pin_directory(&s)? != entry.from_parent || pin_directory(&d)? != entry.to_parent {
                return Err(CHANGED);
            }
            Ok(())
        };
        let check_source = || -> Result<(), Fault> {
            check_parents()?;
            let root = scope.child(&source, leaf)?.ok_or(CHANGED)?;
            if pin_directory(&root)? != entry.source {
                return Err(CHANGED);
            }
            Ok(())
        };
        check_source()?;
        let protected = scope
            .nested
            .iter()
            .chain(scope.protected)
            .map(Handle::as_file);
        let error = |(_, msg): Fault| io::Error::new(io::ErrorKind::PermissionDenied, msg);
        let result = match self.1 {
            Operation::Copy => {
                let private = super::private_directory_stage(store.profile_dir())?;
                entry
                    .approved
                    .publish(&source, (&dest, name), protected, private.as_ref(), || {
                        check_source().map_err(error)
                    })
            }
            Operation::Rename => entry
                .approved
                .rename(&source, &dest, protected, || check_parents().map_err(error)),
        };
        match result {
            Ok(Publication::Verified) => {
                *done = true;
                Ok(json!({"ok":true}))
            }
            Ok(Publication::PathsChanged) => {
                *done = true;
                Err(match self.1 {
                    Operation::Copy => MOVED,
                    Operation::Rename => (
                        "rename_identity_changed",
                        "An entry moved, but a selected path or its contents changed. Inspect both paths",
                    ),
                })
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                Err(("already_exists", "The destination already exists"))
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(DENIED),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::InvalidData
                        | io::ErrorKind::UnexpectedEof
                ) =>
            {
                Err(CHANGED)
            }
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => Err((
                "cross_device",
                "Both sides of the transfer must be on the same volume",
            )),
            Err(_) if self.1 == Operation::Rename => Err((
                "rename_failed",
                "Could not move the selected directory on this filesystem",
            )),
            Err(_) => Err((
                "copy_failed",
                "Could not stage, verify or publish the copy on the selected filesystem",
            )),
        }
    }
}
