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
    file_import::directory::{DirectoryCopy, Publication},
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

pub(crate) struct Grants(Vec<Entry>);
struct Entry {
    share: Share,
    project: Project,
    registration: String,
    from: String,
    to: String,
    source: Handle,
    from_parent: Handle,
    to_parent: Handle,
    approved: DirectoryCopy,
    completed: Mutex<bool>,
    protected: Vec<Handle>,
}

fn parent<'a>(scope: &Scope<'_>, path: &'a str) -> Result<(Dir, &'a str), Fault> {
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
    pub fn open(store: &Store, args: &[String], credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            args.len().is_multiple_of(3) && args.len() <= 12,
            "Approve at most four exact directory copies"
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
                "Duplicate directory copy destination"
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
            let approved = DirectoryCopy::approve(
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
        Ok(Self(entries))
    }

    pub fn apply(&self, store: &Store, p: &Value) -> Result<Value, Fault> {
        let map = p.as_object().ok_or(INVALID)?;
        if map.len() != 3 {
            return Err(INVALID);
        }
        let selector = p["worktree"].as_str().ok_or(INVALID)?;
        let from = p["sourceRelativePath"].as_str().ok_or(INVALID)?;
        let to = p["destinationRelativePath"].as_str().ok_or(INVALID)?;
        let entry = self
            .0
            .iter()
            .find(|e| e.share.matches(selector) && e.from == from && e.to == to)
            .ok_or(DENIED)?;
        let mut done = entry
            .completed
            .try_lock()
            .map_err(|_| ("busy", "This directory copy is already running"))?;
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
            return Err(PUBLISHED);
        }
        let (source, leaf) = parent(&scope, from)?;
        let (dest, name) = parent(&scope, to)?;
        let recheck = || -> Result<(), Fault> {
            create::check_root(&entry.share)?;
            let (s, _) = parent(&scope, from)?;
            let (d, _) = parent(&scope, to)?;
            let root = scope.child(&s, leaf)?.ok_or(CHANGED)?;
            if pin_directory(&s)? != entry.from_parent
                || pin_directory(&d)? != entry.to_parent
                || pin_directory(&root)? != entry.source
            {
                return Err(CHANGED);
            }
            Ok(())
        };
        recheck()?;
        let private = super::private_directory_stage(store.profile_dir())?;
        match entry.approved.publish(
            &source,
            (&dest, name),
            scope
                .nested
                .iter()
                .chain(scope.protected)
                .map(Handle::as_file),
            private.as_ref(),
            || recheck().map_err(|(_, msg)| io::Error::new(io::ErrorKind::PermissionDenied, msg)),
        ) {
            Ok(Publication::Verified) => {
                *done = true;
                Ok(json!({"ok":true}))
            }
            Ok(Publication::PathsChanged) => {
                *done = true;
                Err(MOVED)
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
                "The private stage and selected destination must share a volume",
            )),
            Err(_) => Err((
                "copy_failed",
                "Could not stage, verify or publish the copy on the selected filesystem",
            )),
        }
    }
}
