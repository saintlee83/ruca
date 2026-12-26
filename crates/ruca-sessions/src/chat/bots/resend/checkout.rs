//! A linked worktree's marker can be edited in place. Only inspect an
//! administration entry inside a registered primary's .git/worktrees.
use super::{SHA256, digest, unavailable};
use crate::{Store, control};
use ruca_workspace::{
    ProjectKind, git_folder,
    lineage::Checkout,
    repo_hooks::{group_directory, read_single_config},
    simplified_path,
};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

pub(super) fn entry(store: &Store, cwd: &Path) -> io::Result<Option<Vec<u8>>> {
    let cwd = simplified_path(cwd);
    let marker = cwd.join(".git");
    match fs::symlink_metadata(&marker) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        Ok(meta) if meta.is_dir() => {
            // Preserve the binding for ordinary repositories and folders.
            let file = group_directory(&marker)?.into_std_file();
            Ok(Some(control::file_id(&file)?.to_vec()))
        }
        Ok(meta) if meta.is_file() => linked(store, cwd).map(Some),
        _ => Err(unavailable()),
    }
}

// Resolve ordinary absolute Git paths and relative pointers with leading
// ".." components without probing the filesystem at an untrusted location.
// A "component/.." pair might traverse a symlink and is ambiguous.
fn resolve(base: &Path, raw: &str) -> io::Result<PathBuf> {
    let raw = raw.strip_suffix('\n').unwrap_or(raw);
    let path = Path::new(raw.strip_suffix('\r').unwrap_or(raw));
    if path.as_os_str().is_empty() || raw.contains('\0') {
        return Err(unavailable());
    }
    let mut result = if path.is_absolute() {
        PathBuf::new()
    } else {
        base.to_owned()
    };
    let mut descending = false;
    for part in path.components() {
        match part {
            Component::ParentDir if !descending && result.pop() => (),
            Component::CurDir => (),
            Component::Prefix(_) | Component::RootDir if path.is_absolute() => {
                result.push(part.as_os_str());
            }
            Component::Normal(name) => {
                descending = true;
                result.push(name);
            }
            _ => return Err(unavailable()),
        }
    }
    Ok(result)
}

fn marker_id(path: &Path) -> io::Result<Vec<u8>> {
    let mut opts = fs::File::options();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > 8192 {
        return Err(unavailable());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(unavailable());
        }
    }
    Ok(control::file_id(&file)?.to_vec())
}

fn linked(store: &Store, cwd: &Path) -> io::Result<Vec<u8>> {
    let root = group_directory(cwd)?;
    let marker = cwd.join(".git");
    let id = marker_id(&marker)?;
    let read = || read_single_config(&root, ".git", 8192)?.ok_or_else(unavailable);
    let content = read()?;
    let admin = resolve(
        cwd,
        content.strip_prefix("gitdir: ").ok_or_else(unavailable)?,
    )?;
    let profile = store.root.parent().ok_or_else(unavailable)?;
    let catalog = ruca_workspace::Store::new(profile.to_owned());
    let primary = catalog
        .list()?
        .into_iter()
        .find(|p| {
            p.kind == ProjectKind::Git
                && p.path != cwd
                && admin.parent() == Some(git_folder(&p.path).join("worktrees").as_path())
        })
        .ok_or_else(unavailable)?
        .path;

    // Checkout checks the exact root, common directory, admin directory
    // and backpointer. Also check the common pointer Git itself consults.
    let checkout = Checkout::read(&primary, cwd)?;
    let dir = group_directory(&admin)?;
    let back = read_single_config(&dir, "gitdir", 8192)?.ok_or_else(unavailable)?;
    let common = read_single_config(&dir, "commondir", 8192)?.ok_or_else(unavailable)?;
    if resolve(&admin, &back)? != marker
        || resolve(&admin, &common)? != git_folder(&primary)
        || read()? != content
        || marker_id(&marker)? != id
        || Checkout::read(&primary, cwd)? != checkout
    {
        return Err(unavailable());
    }
    // Old linked receipts contain just a file ID (16 or 24 bytes). Never
    // infer a historical checkout from today's pointer to upgrade one.
    let bytes = serde_json::to_vec(&(
        "ruca.bot-retry.linked.v2",
        id,
        content,
        primary.as_os_str(),
        checkout,
        back,
        common,
    ))?;
    Ok(digest(&SHA256, &bytes).as_ref().to_vec())
}
