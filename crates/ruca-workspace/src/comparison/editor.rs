//! The immutable side of an open editor, independent of the sidebar's
//! comparison ref, the staged patch and the bytes currently on disk.
use super::{command, file::valid_path, history::valid_id, root};
use crate::{
    changes::bounded_bytes,
    index::submodule,
    invalid,
    spelling::{self, AS_NAMED},
};
use std::{
    io,
    path::{Component, Path},
    process::{Command, Stdio},
};

const BLOB_LIMIT: usize = 4 * 1024 * 1024;

pub struct Original {
    /// Unborn branches have an empty baseline.
    pub commit: Option<String>,
    /// The recorded gitlink can differ from the child checkout's HEAD.
    pub submodule: bool,
    /// Missing in that commit, including a newly added file.
    pub bytes: Option<Vec<u8>>,
}

fn git(path: &Path) -> Command {
    let mut git = command(path);
    git.env("GIT_NO_REPLACE_OBJECTS", "1")
        .stderr(Stdio::null())
        .arg("--literal-pathspecs");
    git
}

fn blob(path: &Path, commit: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
    // The disk can spell the name in another way than Git.
    let names = spelling::names(path, &[name])?;
    let mut ls = git(path);
    ls.args(["-c", AS_NAMED, "ls-tree", "-z", commit, "--"]);
    let (record, truncated) = bounded_bytes(ls.args(&names), 64 * 1024)?;
    if record.is_empty() {
        return Ok(None);
    }
    let fields = std::str::from_utf8(&record)
        .ok()
        .and_then(|record| record.split_terminator('\0').next())
        .and_then(|row| row.split_once('\t'))
        .filter(|(_, found)| !truncated && names.iter().any(|name| name == Path::new(found)))
        .map(|(meta, _)| meta.split_whitespace().collect::<Vec<_>>())
        .unwrap_or_default();
    let ["100644" | "100755", "blob", oid] = fields.as_slice() else {
        return Err(invalid("The committed path is not a regular file."));
    };
    if !valid_id(oid) {
        return Err(invalid("Invalid Git object ID."));
    }
    // Never pass a user path to revision parsing, textconv or checkout
    // filters. A missing local object is an error, not an empty file.
    let mut cat = git(path);
    cat.args(["cat-file", "blob", oid]);
    let (bytes, truncated) = bounded_bytes(&mut cat, BLOB_LIMIT)?;
    if truncated {
        return Err(invalid(
            "The committed file exceeds the 4 MiB editor limit.",
        ));
    }
    Ok(Some(bytes))
}

pub fn read(worktree: &Path, file: &Path) -> io::Result<Original> {
    if file.as_os_str().is_empty() || !file.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(invalid("Select a file inside the Git workspace."));
    }
    let name = file
        .to_str()
        .ok_or_else(|| invalid("Expected a UTF-8 path."))?;
    #[cfg(windows)]
    let name: &str = &name.replace('\\', "/");
    if !valid_path(name) {
        return Err(invalid("Invalid workspace file path."));
    }
    let path = root(worktree)?;
    let (repo, commit, relative, submodule) =
        if let Some((sub, id, relative)) = submodule::editor_owner(&path, name)? {
            // The uncommitted side of a moved submodule starts at the recorded
            // parent pointer, even if its working tree itself is clean.
            (sub, Some(id), relative, true)
        } else {
            let commit = super::current_head(&path)?;
            (path, commit, name, false)
        };
    let bytes = match &commit {
        Some(id) => blob(&repo, id, relative)?,
        None => None,
    };
    Ok(Original {
        commit,
        bytes,
        submodule,
    })
}
