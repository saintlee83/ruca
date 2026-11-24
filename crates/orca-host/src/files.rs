//! Workspace file access through directory handles granted by the host owner.
use crate::shares::{DENIED, Fault, INVALID, Shares};
pub(crate) mod browse;
mod create;
mod inspect;
pub(crate) use inspect::{
    IndexFiles, SearchGrants, inspect, is_preview, is_search, observed_cwd_filter, upload, watch,
};
mod edit;
mod git_diff;
pub(crate) use create::{check_root, is_create};
pub(crate) use edit::validate_edits;
use edit::{disk_signature, git_admin, replace, valid_edit_name};
pub(crate) use git_diff::read_diff_file;

#[cfg(unix)]
use cap_fs_ext::OpenOptionsSyncExt;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, File, OpenOptions};
use icu_collator::{Collator, CollatorPreferences, preferences::CollationNumericOrdering};
use orca_workspace::Store;
use same_file::Handle;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{cmp::Ordering, io::Read, time::UNIX_EPOCH};

const UNREADABLE: Fault = (
    "file_unavailable",
    "Path is unavailable inside the shared worktree",
);
const MAX_BYTES: usize = 512 * 1024;
const MAX_EDIT_BYTES: usize = 128 * 1024;
const BINARY: Fault = ("binary_file", "Expected a UTF-8 text file");
const MAX_ENTRIES: usize = 10_000;

pub(crate) enum Access<'a> {
    Read,
    Edit,
    Create(&'a [Handle]),
}

impl Shares {
    pub fn query(
        &self,
        store: &Store,
        method: &str,
        params: &Value,
        access: Access<'_>,
    ) -> Result<Value, Fault> {
        if self.is_empty() {
            return Err(DENIED);
        }
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        let share = self.0.iter().find(|s| s.matches(selector)).ok_or(DENIED)?;
        let rel = params["relativePath"].as_str().unwrap_or("");
        if params.get("relativePath").is_some_and(|v| !v.is_string())
            || rel.len() > 4096
            || params.get("followSymlinks").is_some_and(|v| v != false)
        {
            return Err(INVALID);
        }
        let parts: Vec<_> = if rel.is_empty() {
            Vec::new()
        } else {
            rel.split(['/', '\\']).collect()
        };
        if parts.iter().any(|s| !safe_component(s)) {
            return Err(INVALID);
        }
        let write = matches!(method, "files.write" | "files.writeIfUnchanged");
        let creating = is_create(method);
        let editable = matches!(access, Access::Edit);
        let protected = match access {
            Access::Create(dirs) => dirs,
            _ => &[],
        };
        if creating != matches!(access, Access::Create(_))
            || write && !editable
            || (write || creating)
                && (parts.is_empty() || parts.iter().any(|s| !valid_edit_name(s)))
        {
            return Err(DENIED);
        }
        let nested = || -> Result<Vec<Handle>, Fault> {
            let (_, paths) = share.active(store)?;
            paths
                .iter()
                .map(Handle::from_path)
                .collect::<std::io::Result<_>>()
                .map_err(|_| DENIED)
        };
        let blocked = nested()?;
        let enter = |parent: &Dir, name: &str, blocked: &[Handle]| -> Result<Dir, Fault> {
            let child = parent.open_dir_nofollow(name).map_err(|_| UNREADABLE)?;
            #[cfg(windows)]
            if creating {
                create::reject_reparse(&child)?;
            }
            check_child(&child, blocked, protected)?;
            Ok(child)
        };
        let (leaf, parents) = parts.split_last().unwrap_or((&"", &[]));
        let parent = |names: &[&str], blocked: &[Handle]| -> Result<Dir, Fault> {
            let mut dir = share.root.try_clone().map_err(|_| UNREADABLE)?;
            if private_stage(&dir)? || git_admin(&dir)? {
                return Err(DENIED);
            }
            for name in names {
                dir = enter(&dir, name, blocked)?;
            }
            Ok(dir)
        };
        if creating {
            return create::create(method, params, &parts, |path| {
                create::check_root(share)?;
                parent(path, &nested()?)
            });
        }
        let mut dir = parent(parents, &blocked)?;
        if write {
            return replace(&dir, leaf, params, || {
                if dir_id(&parent(parents, &nested()?)?)? != dir_id(&dir)? {
                    return Err(DENIED);
                }
                Ok(())
            });
        }
        if method == "files.readDir" {
            if !leaf.is_empty() {
                dir = enter(&dir, leaf, &blocked)?;
            }
            return list(&dir, params);
        }
        let meta = if leaf.is_empty() {
            dir.dir_metadata()
        } else {
            dir.symlink_metadata(leaf)
        }
        .map_err(|_| UNREADABLE)?;
        if !(meta.is_dir() || meta.is_file()) {
            return Err(UNREADABLE);
        }
        if method == "files.stat" {
            let meta = if meta.is_dir() && !leaf.is_empty() {
                enter(&dir, leaf, &blocked)?
                    .dir_metadata()
                    .map_err(|_| UNREADABLE)?
            } else {
                meta
            };
            let modified = meta.modified().map_err(|_| UNREADABLE)?.into_std();
            let mtime = modified
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or_else(|e| -(e.duration().as_millis() as i64));
            return Ok(json!({"size":meta.len(),"isDirectory":meta.is_dir(),"mtime":mtime}));
        }
        if !meta.is_file() || method != "files.read" {
            return Err(INVALID);
        }
        let file = regular(&dir, leaf, false)?;
        let bytes = bounded_bytes(file, MAX_BYTES)?;
        let truncated = bytes.len() > MAX_BYTES;
        let prefix = &bytes[..bytes.len().min(MAX_BYTES)];
        if prefix.contains(&0) || binary_extension(leaf) {
            return Err(BINARY);
        }
        let content = match std::str::from_utf8(prefix) {
            Ok(text) => text,
            Err(e) if truncated && e.error_len().is_none() => {
                std::str::from_utf8(&prefix[..e.valid_up_to()]).map_err(|_| BINARY)?
            }
            Err(_) => return Err(BINARY),
        };
        let mut result = json!({"worktree":share.id,"relativePath":rel,"content":content,"truncated":truncated,"byteLength":bytes.len()});
        if editable && !truncated && bytes.len() <= MAX_EDIT_BYTES {
            result["diskSignature"] = json!(disk_signature(content));
        }
        Ok(result)
    }
}

fn check_child(child: &Dir, blocked: &[Handle], protected: &[Handle]) -> Result<(), Fault> {
    let nested_checkout = match child.symlink_metadata(".git") {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return Err(DENIED),
    };
    let blocked_dir = if blocked.is_empty() && protected.is_empty() {
        false
    } else {
        let id = dir_id(child)?;
        blocked.contains(&id) || protected.contains(&id)
    };
    if nested_checkout || private_stage(child)? || git_admin(child)? || blocked_dir {
        return Err(DENIED);
    }
    Ok(())
}

fn dir_id(dir: &Dir) -> Result<Handle, Fault> {
    Handle::from_file(dir.try_clone().map_err(|_| UNREADABLE)?.into_std_file())
        .map_err(|_| UNREADABLE)
}

fn regular(dir: &Dir, name: &str, writable: bool) -> Result<File, Fault> {
    if !dir
        .symlink_metadata(name)
        .map_err(|_| UNREADABLE)?
        .is_file()
    {
        return Err(UNREADABLE);
    }
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(writable)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    options.nonblock(true);
    let file = dir.open_with(name, &options).map_err(|_| UNREADABLE)?;
    let meta = file.metadata().map_err(|_| UNREADABLE)?;
    if !meta.is_file() || (writable && meta.permissions().readonly()) {
        return Err(UNREADABLE);
    }
    Ok(file)
}
fn bounded_bytes(file: impl Read, max: usize) -> Result<Vec<u8>, Fault> {
    let mut bytes = Vec::new();
    file.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    Ok(bytes)
}

// Recognize the holding directory by its reserved payload too, so DOS short names
// and other filesystem aliases cannot expose a staging file to a remote reader.
fn private_stage(dir: &Dir) -> Result<bool, Fault> {
    match dir.symlink_metadata(create::STAGE_PAYLOAD) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(DENIED),
    }
}

fn safe_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.eq_ignore_ascii_case(".git")
        && !name
            .get(..create::STAGE_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(create::STAGE_PREFIX))
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '\0'])
}
pub(crate) fn binary_extension(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && matches!(
                ext.to_ascii_lowercase().as_str(),
                "avif"
                    | "bmp"
                    | "gif"
                    | "heic"
                    | "ico"
                    | "jpeg"
                    | "jpg"
                    | "mov"
                    | "mp3"
                    | "mp4"
                    | "pdf"
                    | "png"
                    | "webp"
                    | "zip"
            )
    })
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: String,
    is_directory: bool,
    #[serde(default)]
    is_symlink: bool,
}

fn list(dir: &Dir, params: &Value) -> Result<Value, Fault> {
    let limit = params
        .get("limit")
        .map(|v| v.as_u64().filter(|n| (1..=5000).contains(n)).ok_or(INVALID))
        .transpose()?;
    let after: Option<Entry> = params
        .get("after")
        .map(|v| serde_json::from_value(v.clone()).map_err(|_| INVALID))
        .transpose()?;
    if after
        .as_ref()
        .is_some_and(|e| e.name.len() > 4096 || !safe_component(&e.name))
    {
        return Err(INVALID);
    }
    let mut entries = Vec::new();
    for (i, item) in dir.entries().map_err(|_| UNREADABLE)?.enumerate() {
        if i >= MAX_ENTRIES {
            return Err((
                "result_too_large",
                "Directory exceeds the shared listing limit",
            ));
        }
        let item = item.map_err(|_| UNREADABLE)?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if !safe_component(&name) {
            continue;
        }
        let typ = item.file_type().map_err(|_| UNREADABLE)?;
        entries.push(Entry {
            name,
            is_directory: typ.is_dir(),
            is_symlink: typ.is_symlink(),
        });
    }
    let mut prefs = CollatorPreferences::from(icu_locale_core::locale!("en"));
    prefs.numeric_ordering = Some(CollationNumericOrdering::True);
    let col = Collator::try_new(prefs, Default::default())
        .map_err(|_| ("internal_error", "File collation unavailable"))?;
    let compare = |a: &Entry, b: &Entry| {
        b.is_directory
            .cmp(&a.is_directory)
            .then_with(|| col.compare(&a.name, &b.name))
            .then_with(|| a.name.encode_utf16().cmp(b.name.encode_utf16()))
    };
    entries.sort_unstable_by(compare);
    if limit.is_none() && after.is_none() {
        if entries.len() > 5000 {
            return Err(("result_too_large", "Request a directory page with a limit"));
        }
        return Ok(json!(entries));
    }
    let total = entries.len();
    let start = after.map_or(0, |cursor| {
        entries.partition_point(|e| compare(e, &cursor) != Ordering::Greater)
    });
    let end = (start + limit.unwrap_or(5000) as usize).min(total);
    Ok(json!({"entries":entries[start..end],"total":total,"hasMore":end<total}))
}
