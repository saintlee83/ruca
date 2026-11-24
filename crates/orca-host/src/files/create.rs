//! Exclusive creation under a worktree grant. Caller-supplied content is never written.
mod notebook;
use super::{DENIED, Fault, INVALID, UNREADABLE, dir_id, git_admin, regular};
use crate::shares::Share;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
pub(crate) use notebook::publish;
pub(super) use notebook::{CONTENT as STAGE_PAYLOAD, PREFIX as STAGE_PREFIX};
use same_file::Handle;
use serde_json::{Value, json};
use std::io::{self, Write};

const EXISTS: Fault = (
    "already_exists",
    "A file or directory already exists at this path",
);
const NOTEBOOK: &str = r#"{
 "cells": [
  {
   "cell_type": "code",
   "id": "cell-1",
   "metadata": {},
   "execution_count": null,
   "outputs": [],
   "source": []
  }
 ],
 "metadata": {},
 "nbformat": 4,
 "nbformat_minor": 5
}
"#;

pub(crate) fn is_create(method: &str) -> bool {
    matches!(
        method,
        "files.createFile" | "files.createDir" | "files.createDirNoClobber"
    )
}

#[cfg(windows)]
pub(super) fn reject_reparse(dir: &Dir) -> Result<(), Fault> {
    use cap_std::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    if dir.dir_metadata().map_err(|_| DENIED)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(DENIED);
    }
    Ok(())
}

pub(crate) fn check_root(share: &Share) -> Result<(), Fault> {
    crate::shares::guard_wsl(&share.supplied_path)?;
    if share.supplied_path != share.path {
        crate::shares::guard_wsl(&share.path)?;
    }
    if orca_workspace::canonical_path(&share.supplied_path).map_err(|_| DENIED)? != share.path {
        return Err(DENIED);
    }
    // Also reject a grant now reachable through a replacement link or a renamed Git store.
    let volume = share.path.ancestors().last().ok_or(DENIED)?;
    let mut dir =
        Dir::open_ambient_dir(volume, cap_std::ambient_authority()).map_err(|_| DENIED)?;
    for name in share.path.strip_prefix(volume).map_err(|_| DENIED)?.iter() {
        dir = dir.open_dir_nofollow(name).map_err(|_| DENIED)?;
        #[cfg(windows)]
        reject_reparse(&dir)?;
        if git_admin(&dir)? {
            return Err(DENIED);
        }
    }
    if dir_id(&dir)? != dir_id(&share.root)? {
        return Err(DENIED);
    }
    Ok(())
}

pub(super) fn creation_fault(e: io::Error) -> Fault {
    if e.kind() == io::ErrorKind::AlreadyExists {
        EXISTS
    } else {
        UNREADABLE
    }
}

pub(super) fn create(
    method: &str,
    params: &Value,
    parts: &[&str],
    directory: impl Fn(&[&str]) -> Result<Dir, Fault>,
) -> Result<Value, Fault> {
    let (name, parents) = parts.split_last().ok_or(INVALID)?;
    if parts.len() > 32
        || params
            .get("expectedExecutionHostId")
            .is_some_and(|v| v != "local")
        || params.get("expectedSshTargetId").is_some()
        || params.get("expectedSshConnectionGeneration").is_some()
    {
        return Err(INVALID);
    }
    let recheck = |parts: &[&str], dir: &Dir| {
        if dir_id(&directory(parts)?)? == dir_id(dir)? {
            Ok(())
        } else {
            Err(DENIED)
        }
    };
    let file = method == "files.createFile";
    let parent = match directory(parents) {
        Ok(dir) => dir,
        Err(UNREADABLE) if file => {
            // The upstream file operation creates missing parents. Walk one component at a
            // time, verifying the active grant and real parent before each exclusive mkdir.
            for (i, name) in parents.iter().enumerate() {
                let prefix = &parents[..i];
                let dir = directory(prefix)?;
                match dir.symlink_metadata(name) {
                    Ok(_) => (),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        recheck(prefix, &dir)?;
                        match dir.create_dir(name) {
                            Ok(()) => (),
                            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                            Err(_) => return Err(UNREADABLE),
                        }
                    }
                    Err(_) => return Err(UNREADABLE),
                }
            }
            directory(parents)?
        }
        Err(error) => return Err(error),
    };
    recheck(parents, &parent)?;
    match parent.symlink_metadata(name) {
        Ok(_) => return Err(EXISTS),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return Err(UNREADABLE),
    }
    if file {
        let created = if name.to_ascii_lowercase().ends_with(".ipynb") {
            notebook::publish(
                &parent,
                name,
                |mut file| file.write_all(NOTEBOOK.as_bytes()),
                || recheck(parents, &parent),
            )?;
            regular(&parent, name, false)?
        } else {
            let mut options = OpenOptions::new();
            options
                .read(true)
                .write(true)
                .create_new(true)
                .follow(FollowSymlinks::No);
            let created = parent.open_with(name, &options).map_err(creation_fault)?;
            created.sync_all().map_err(|_| UNREADABLE)?;
            created
        };
        let expected = Handle::from_file(created.into_std()).map_err(|_| UNREADABLE)?;
        let parent_now = directory(parents)?;
        let current = regular(&parent_now, name, false)?;
        if dir_id(&parent_now)? != dir_id(&parent)?
            || Handle::from_file(current.into_std()).map_err(|_| UNREADABLE)? != expected
        {
            return Err(DENIED);
        }
    } else {
        parent.create_dir(name).map_err(creation_fault)?;
        recheck(parents, &parent)?;
        directory(parts)?;
    }
    Ok(json!({"ok":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn foreign_execution_hints_and_excessive_depth_are_refused_before_disk_access() {
        for hint in [
            json!({"expectedExecutionHostId":"ssh:x"}),
            json!({"expectedSshTargetId":"x"}),
            json!({"expectedSshConnectionGeneration":0}),
        ] {
            assert_eq!(
                create("files.createFile", &hint, &["new"], |_| unreachable!()),
                Err(INVALID)
            );
        }
        assert_eq!(
            create(
                "files.createFile",
                &json!({}),
                &["x"; 33],
                |_| unreachable!()
            ),
            Err(INVALID)
        );
    }

    #[cfg(unix)]
    #[test]
    fn directory_replaced_before_creation_is_refused() -> anyhow::Result<()> {
        use std::{cell::Cell, fs};
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("parent");
        let moved = tmp.path().join("old");
        fs::create_dir(&path)?;
        let calls = Cell::new(0);
        let replaced = |_parts: &[&str]| {
            if calls.replace(calls.get() + 1) == 1 {
                fs::rename(&path, &moved).map_err(|_| DENIED)?;
                fs::create_dir(&path).map_err(|_| DENIED)?;
            }
            Dir::open_ambient_dir(&path, cap_std::ambient_authority()).map_err(|_| DENIED)
        };
        assert_eq!(
            create("files.createFile", &json!({}), &["parent", "new"], replaced),
            Err(DENIED)
        );
        assert!(!moved.join("new").exists() && !path.join("new").exists());
        Ok(())
    }
}
