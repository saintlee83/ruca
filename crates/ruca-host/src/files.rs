//! Workspace file access through directory handles granted by the host owner.
use crate::shares::{DENIED, Fault, INVALID, Shares};
pub(crate) mod browse;
mod create;
mod inspect;
pub(crate) use inspect::host_paths;
pub(crate) use inspect::terminal_links;
pub(crate) use inspect::{
    IndexFiles, SearchGrants, Snapshot, copy_directory, delete, delete_directory, format, inspect,
    is_preview, is_search, observed_cwd_filter, resume, snapshot_limit, source_handle, upload,
    watch,
};
mod edit;
mod git_diff;
mod link_dirs;
mod linked_reads;
pub(crate) mod nested_projects;
pub(crate) use linked_reads::LinkReads;
pub(crate) mod pages;
mod read_baseline;
mod stat;
pub(crate) use create::{check_root, is_create, publish as publish_new};
pub(crate) use edit::{EditPermissions, valid_edit_name, validate_edits, validate_scopes};
use edit::{disk_signature, git_admin, replace};
pub(crate) use git_diff::read_diff_file;
pub(crate) use read_baseline::Reads;

#[cfg(unix)]
use cap_fs_ext::OpenOptionsSyncExt;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, File, OpenOptions};
use ruca_workspace::Store;
use same_file::Handle;
use serde_json::{Value, json};
use std::io::Read;

const UNREADABLE: Fault = (
    "file_unavailable",
    "Path is unavailable inside the shared worktree",
);
const MAX_BYTES: usize = 512 * 1024;
const MAX_EDIT_BYTES: usize = 128 * 1024;
const BINARY: Fault = ("binary_file", "Expected a UTF-8 text file");

pub(crate) enum Access<'a> {
    Read,
    Edit(&'a EditPermissions, &'a Reads),
    Create(&'a [Handle]),
    Directory(&'a pages::Connection, &'a str, &'a SearchGrants),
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
        let follow = params
            .get("followSymlinks")
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()?
            .unwrap_or(false);
        if params.get("relativePath").is_some_and(|v| !v.is_string())
            || rel.len() > 4096
            || follow && !matches!(access, Access::Directory(..))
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
        let editable = matches!(access, Access::Edit(..));
        let normalized = rel.replace('\\', "/");
        let prior = match &access {
            Access::Edit(_, reads) if write || method == "files.read" => {
                reads.take(&share.id, &normalized)
            }
            _ => None,
        };
        let protected = match access {
            Access::Create(dirs) => dirs,
            Access::Edit(edit, _) => &edit.protected,
            Access::Directory(.., grants) if follow => &grants.protected,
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
            if creating || editable || matches!(access, Access::Directory(..)) {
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
        if editable {
            create::check_root(share)?;
        }
        let mut dir = parent(parents, &blocked)?;
        if write {
            let Access::Edit(permissions, _) = access else {
                return Err(DENIED);
            };
            let baseline = if method == "files.write" && params.get("diskPrecondition").is_none() {
                permissions.current(store, share, false)?;
                Some(prior.as_ref().ok_or((
                    "disk_precondition_required",
                    "Read this editable file on this connection before saving it",
                ))?)
            } else {
                None
            };
            return replace(
                &dir,
                leaf,
                params,
                baseline,
                || {
                    if baseline.is_some() {
                        permissions.current(store, share, false)?;
                    }
                    create::check_root(share)?;
                    if dir_id(&parent(parents, &nested()?)?)? != dir_id(&dir)? {
                        return Err(DENIED);
                    }
                    Ok(())
                },
                || {
                    if method != "files.writeIfUnchanged" {
                        return Err(DENIED);
                    }
                    permissions.current(store, share, true)
                },
            );
        }
        if let Access::Directory(connection, request_id, grants) = access {
            create::check_root(share)?;
            if !leaf.is_empty() {
                dir = enter(&dir, leaf, &blocked)?;
            }
            let mut links = if follow {
                if !grants.allowed.contains(&share.id) {
                    return Err(DENIED);
                }
                Some(link_dirs::Links::new(
                    share,
                    &parts,
                    &dir,
                    &blocked,
                    &grants.protected,
                )?)
            } else {
                None
            };
            let reply = connection.read(&dir, &share.id, params, request_id, links.as_mut())?;
            create::check_root(share)?;
            let current = nested()?;
            if follow && current.iter().any(|d| !blocked.contains(d))
                || dir_id(&parent(&parts, &current)?)? != dir_id(&dir)?
            {
                return Err(DENIED);
            }
            return Ok(reply);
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
            if meta.is_dir() && !leaf.is_empty() {
                dir = enter(&dir, leaf, &blocked)?;
                let metadata = dir.dir_metadata().map_err(|_| UNREADABLE)?;
                return stat::stat(&dir, "", &metadata);
            }
            return stat::stat(&dir, leaf, &meta);
        }
        if method == "ruca.files.diskSignature" {
            let Access::Edit(permissions, _) = access else {
                return Err(DENIED);
            };
            permissions.current(store, share, false)?;
            if binary_extension(leaf) || parts.iter().any(|n| !valid_edit_name(n)) {
                return Err(BINARY);
            }
            let file = single_regular(&dir, leaf, false)?;
            let pin = read_baseline::pin(&dir, leaf, &file)?;
            let revision = stat::version(pin.as_file())?;
            let signature = edit::staged::signature(&file.into_std())?;
            permissions.current(store, share, false)?;
            create::check_root(share)?;
            if dir_id(&parent(parents, &nested()?)?)? != dir_id(&dir)?
                || Handle::from_file(single_regular(&dir, leaf, false)?.into_std())
                    .map_err(|_| UNREADABLE)?
                    != pin
                || stat::version(pin.as_file())? != revision
            {
                return Err((
                    "file_changed",
                    "The file changed while reading its signature",
                ));
            }
            return Ok(json!({"diskSignature":signature,"byteLength":revision.size}));
        }
        if !meta.is_file() || method != "files.read" {
            return Err(INVALID);
        }
        let file = single_regular(&dir, leaf, false)?;
        let (content, truncated, len) = read_text(&file, leaf)?;
        let mut result = json!({"worktree":share.id,"relativePath":rel,"content":content,"truncated":truncated,"byteLength":len});
        if editable && !truncated && len <= MAX_EDIT_BYTES {
            result["diskSignature"] = json!(disk_signature(&content));
            if let Access::Edit(permissions, reads) = access
                && permissions.current(store, share, false).is_ok()
            {
                create::check_root(share)?;
                if dir_id(&parent(parents, &nested()?)?)? != dir_id(&dir)? {
                    return Err(DENIED);
                }
                reads.record(
                    &share.id,
                    &normalized,
                    &dir,
                    leaf,
                    &file,
                    content.as_bytes(),
                )?;
            }
        }
        Ok(result)
    }
}

fn read_text(file: &File, leaf: &str) -> Result<(String, bool, usize), Fault> {
    if binary_extension(leaf) {
        return Err(BINARY);
    }
    let bytes = bounded_bytes(file, MAX_BYTES)?;
    let truncated = bytes.len() > MAX_BYTES;
    let prefix = &bytes[..bytes.len().min(MAX_BYTES)];
    if prefix.contains(&0) {
        return Err(BINARY);
    }
    let content = match std::str::from_utf8(prefix) {
        Ok(text) => text,
        Err(e) if truncated && e.error_len().is_none() => {
            std::str::from_utf8(&prefix[..e.valid_up_to()]).map_err(|_| BINARY)?
        }
        Err(_) => return Err(BINARY),
    };
    Ok((content.to_owned(), truncated, bytes.len()))
}

pub(crate) fn check_child(
    child: &Dir,
    blocked: &[Handle],
    protected: &[Handle],
) -> Result<(), Fault> {
    let blocked_dir = if blocked.is_empty() && protected.is_empty() {
        false
    } else {
        let id = dir_id(child)?;
        blocked.contains(&id) || protected.contains(&id)
    };
    if blocked_dir {
        return Err(DENIED);
    }
    let nested_checkout = match child.symlink_metadata(".git") {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return Err(DENIED),
    };
    if nested_checkout || private_stage(child)? || git_admin(child)? {
        return Err(DENIED);
    }
    Ok(())
}

fn dir_id(dir: &Dir) -> Result<Handle, Fault> {
    Handle::from_file(dir.try_clone().map_err(|_| UNREADABLE)?.into_std_file())
        .map_err(|_| UNREADABLE)
}

/// A long-lived identity pin preserves the original directory while permitting owner renames.
fn pin_directory(dir: &Dir) -> Result<Handle, Fault> {
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        let mut options = OpenOptions::new();
        options
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .follow(FollowSymlinks::No);
        // A literal dot opens this directory relative to its existing handle.
        let opened = dir.open_with(".", &options).map_err(|_| UNREADABLE)?;
        Handle::from_file(opened.into_std()).map_err(|_| UNREADABLE)
    }
    #[cfg(not(windows))]
    {
        dir_id(dir)
    }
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
/// A content grant must not read through another name for a protected file.
pub(crate) fn single_regular(dir: &Dir, name: &str, writable: bool) -> Result<File, Fault> {
    use cap_fs_ext::MetadataExt;
    let file = regular(dir, name, writable)?;
    let meta = file.metadata().map_err(|_| UNREADABLE)?;
    #[cfg(windows)]
    if cap_std::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
        return Err(DENIED);
    }
    if meta.nlink() != 1 {
        return Err(DENIED);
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
        && !ruca_workspace::spelling::is_git(name.as_ref())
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
