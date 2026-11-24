//! Apply explicit index changes under Git's per-worktree lock. No checkout or external Git filters.
use super::{Answer, BAD, DENIED, Fault, Grants, INVALID, Pinned, head_id, identity, path};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, File, OpenOptions};
use git2::{
    AttrCheckFlags, AttrValue, ErrorCode, Index, IndexEntry, IndexTime, Oid, Repository, Tree,
};
use orca_workspace::Store;
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

const MAX_INDEX: u64 = 64 * 1024 * 1024;
const MAX_BATCH_BYTES: u64 = 16 * 1024 * 1024;
const BUSY: Fault = (
    "git_index_locked",
    "Git's index is locked by another operation",
);
const UNSUPPORTED: Fault = (
    "git_index_unsupported",
    "This path or index requires the local Git client",
);

impl Grants {
    pub fn edit_index(
        &self,
        store: &Store,
        method: &str,
        params: &Value,
        protected: &[Handle],
    ) -> Answer {
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        let pin = self
            .0
            .iter()
            .find(|g| g.share.matches(selector))
            .ok_or(DENIED)?;
        pin.share.active(store)?;
        let repo = pin.repository()?;
        let stage = matches!(method, "git.stage" | "git.bulkStage");
        let paths = match method {
            "git.stage" | "git.unstage" => vec![params["filePath"].as_str().ok_or(INVALID)?],
            "git.bulkStage" | "git.bulkUnstage" => {
                let values = params["filePaths"].as_array().ok_or(INVALID)?;
                if values.len()
                    > if method == "git.bulkStage" && params.get("scope").is_some() {
                        16_384
                    } else {
                        128
                    }
                {
                    return Err(INVALID);
                }
                values
                    .iter()
                    .map(|v| v.as_str().ok_or(INVALID))
                    .collect::<Result<Vec<_>, _>>()?
            }
            _ => return Err(INVALID),
        };
        let scope = match (method, params.get("scope")) {
            (_, None) => None,
            ("git.bulkStage", Some(v)) => Some(
                v.as_str()
                    .filter(|v| matches!(*v, "all" | "tracked"))
                    .ok_or(INVALID)?,
            ),
            _ => return Err(INVALID),
        };
        // The scope selects the whole checkout. Older clients may also supply the visible path list.
        for name in &paths {
            path(name)?;
        }
        if paths.is_empty() && scope.is_none() {
            return Ok(json!({"ok":true}));
        }
        let files = crate::files::IndexFiles::open(store, &pin.share, protected)?;
        let _activity =
            orca_workspace::index::activity::begin_in(store.profile_dir(), &pin.share.path)
                .map_err(|_| BAD)?;
        with_locked_index(pin, &repo, |index| {
            let head = head_id(&repo)?
                .map(|id| repo.find_commit(id)?.tree())
                .transpose()
                .map_err(|_| BAD)?;
            let disk_index = repo.index().map_err(|_| UNSUPPORTED)?;
            let scoped;
            let selected = if let Some(scope) = scope {
                let mut options = git2::DiffOptions::new();
                options
                    .include_typechange(true)
                    .update_index(false)
                    .include_unreadable(true);
                // A staged-only change is already in the index. Leave unresolved index stages intact.
                let diff = repo
                    .diff_index_to_workdir(Some(&disk_index), Some(&mut options))
                    .map_err(|_| BAD)?;
                let mut changed = std::collections::BTreeSet::new();
                for delta in diff.deltas() {
                    if delta.status() == git2::Delta::Conflicted {
                        continue;
                    }
                    let relative = delta.new_file().path().ok_or(UNSUPPORTED)?;
                    if (1..=3).any(|s| disk_index.get_path(relative, s).is_some()) {
                        continue;
                    }
                    let name = relative.to_str().ok_or(UNSUPPORTED)?;
                    if changed.len() >= 16_384 {
                        return Err((
                            "git_index_scope_limit",
                            "Too many changes for a scoped stage",
                        ));
                    }
                    changed.insert(name.to_owned());
                }
                if scope == "all" {
                    let project = store.get(&pin.share.project).map_err(|_| DENIED)?;
                    let shared = store.shared_link_paths(&project).map_err(|_| UNSUPPORTED)?;
                    changed.extend(files.untracked(&repo, &disk_index, &shared)?);
                }
                if changed.len() > 16_384 {
                    return Err((
                        "git_index_scope_limit",
                        "Too many changes for a scoped stage",
                    ));
                }
                scoped = changed;
                scoped.iter().map(String::as_str).collect()
            } else {
                paths
            };
            let mut remaining = MAX_BATCH_BYTES;
            let mut spellings = std::collections::HashMap::new();
            for name in selected {
                path(name)?;
                if spellings
                    .insert(name.to_ascii_lowercase(), name)
                    .is_some_and(|old| old != name)
                {
                    return Err(INVALID);
                }
                check_entries(&disk_index, name)?;
                let file = files.file(name)?;
                edit_path(
                    &repo,
                    index,
                    head.as_ref(),
                    name,
                    stage,
                    file,
                    &mut remaining,
                )?;
            }
            files.recheck(store)?;
            pin.repository()?;
            Ok(())
        })?;
        Ok(match scope {
            Some(scope) => json!({"ok":true,"stagedScope":scope}),
            None => json!({"ok":true}),
        })
    }
}

struct IndexLock<'a> {
    admin: &'a Dir,
    file: File,
    installed: bool,
}

impl<'a> IndexLock<'a> {
    fn acquire(admin: &'a Dir) -> Result<Self, Fault> {
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = admin.open_with("index.lock", &opts).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                BUSY
            } else {
                BAD
            }
        })?;
        Ok(Self {
            admin,
            file,
            installed: false,
        })
    }

    // A local owner can remove a stale Git lock and another writer can acquire the same name.
    fn owns_name(&self) -> io::Result<bool> {
        let current = self.admin.open_with("index.lock", &read_options())?;
        let meta = current.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Ok(false);
        }
        let original = Handle::from_file(self.file.try_clone()?.into_std())?;
        Ok(original == Handle::from_file(current.into_std())?)
    }

    fn publish(&mut self) -> Result<(), Fault> {
        if !self.owns_name().unwrap_or(false) {
            return Err(BUSY);
        }
        self.admin
            .rename("index.lock", self.admin, "index")
            .map_err(|_| BAD)?;
        self.installed = true;
        Ok(())
    }
}

impl Drop for IndexLock<'_> {
    fn drop(&mut self) {
        if !self.installed && self.owns_name().unwrap_or(false) {
            let _ = self.admin.remove_file("index.lock");
        }
    }
}

fn read_options() -> OpenOptions {
    let mut read = OpenOptions::new();
    read.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_fs_ext::OpenOptionsSyncExt;
        read.nonblock(true);
    }
    read
}

// Index::write locks only the write itself. Take the standard Git lock before reading the old
// index so an unrelated add by a local Git process cannot be lost to a stale read-modify-write.
fn with_locked_index(
    pin: &Pinned,
    repo: &Repository,
    edit: impl FnOnce(&mut Index) -> Result<(), Fault>,
) -> Result<(), Fault> {
    let admin =
        Dir::open_ambient_dir(repo.path(), cap_std::ambient_authority()).map_err(|_| DENIED)?;
    if Handle::from_file(admin.try_clone().map_err(|_| DENIED)?.into_std_file())
        .map_err(|_| DENIED)?
        != pin.admin
    {
        return Err(DENIED);
    }
    let mut lock = IndexLock::acquire(&admin)?;
    #[cfg(unix)]
    let tmp = {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
    };
    #[cfg(not(unix))]
    let tmp = tempfile::tempdir();
    let tmp = tmp.map_err(|_| BAD)?;
    let shadow = tmp.path().join("index");
    match admin.open_with("index", &read_options()) {
        Ok(file) => {
            let meta = file.metadata().map_err(|_| BAD)?;
            if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_INDEX {
                return Err(UNSUPPORTED);
            }
            let mut to = fs::File::create(&shadow).map_err(|_| BAD)?;
            if io::copy(&mut file.take(MAX_INDEX + 1), &mut to).map_err(|_| BAD)? > MAX_INDEX {
                return Err(UNSUPPORTED);
            }
            lock.file
                .set_permissions(meta.permissions())
                .map_err(|_| BAD)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return Err(DENIED),
    }
    let mut index = Index::open_ext(&shadow, repo.object_format()).map_err(|_| UNSUPPORTED)?;
    edit(&mut index)?;
    index.write().map_err(|_| BAD)?;
    io::copy(
        &mut fs::File::open(shadow).map_err(|_| BAD)?,
        &mut lock.file,
    )
    .map_err(|_| BAD)?;
    lock.file.sync_all().map_err(|_| BAD)?;
    if identity(repo.path())? != pin.admin {
        return Err(DENIED);
    }
    lock.publish()
}

fn check_entries(index: &Index, name: &str) -> Result<(), Fault> {
    let relative = Path::new(name);
    // Updating a file over a directory (or vice versa) can implicitly remove OTHER index entries.
    if relative
        .ancestors()
        .skip(1)
        .filter(|parent| !parent.as_os_str().is_empty())
        .any(|p| (0..=3).any(|s| index.get_path(p, s).is_some()))
        || match index.find_prefix(format!("{name}/")) {
            Ok(_) => true,
            Err(e) if e.code() == ErrorCode::NotFound => false,
            Err(_) => return Err(BAD),
        }
    {
        return Err(UNSUPPORTED);
    }
    if (0..=3)
        .filter_map(|s| index.get_path(relative, s))
        .any(|e| {
            e.path != name.as_bytes()
                || !matches!(e.mode, 0o100644 | 0o100755)
                || git2::IndexEntryFlag::from_bits_retain(e.flags).is_valid()
                || git2::IndexEntryExtendedFlag::from_bits_retain(e.flags_extended)
                    .is_skip_worktree()
        })
    {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

fn edit_path(
    repo: &Repository,
    index: &mut Index,
    head: Option<&Tree<'_>>,
    name: &str,
    stage: bool,
    file: Option<File>,
    remaining: &mut u64,
) -> Result<(), Fault> {
    let relative = Path::new(name);
    check_entries(index, name)?;
    let entry = index.get_path(relative, 0);
    let tracked = entry.is_some() || (1..=3).any(|s| index.get_path(relative, s).is_some());
    let value = if stage {
        match file {
            Some(file) => {
                if !tracked && repo.status_should_ignore(relative).map_err(|_| BAD)? {
                    return Err(UNSUPPORTED);
                }
                Some(stage_blob(repo, relative, file, entry.as_ref(), remaining)?)
            }
            None if tracked => None,
            None => return Err(INVALID),
        }
    } else {
        match head.map(|tree| tree.get_path(relative)).transpose() {
            Ok(Some(item)) if matches!(item.filemode(), 0o100644 | 0o100755) => {
                Some((item.id(), item.filemode() as u32))
            }
            Ok(Some(_)) => return Err(UNSUPPORTED),
            Ok(None) => None,
            Err(e) if e.code() == ErrorCode::NotFound => None,
            Err(_) => return Err(BAD),
        }
    };
    if tracked {
        index.remove_path(relative).map_err(|_| BAD)?;
    }
    if let Some((id, mode)) = value {
        index
            .add(&IndexEntry {
                ctime: IndexTime::new(0, 0),
                mtime: IndexTime::new(0, 0),
                dev: 0,
                ino: 0,
                mode,
                uid: 0,
                gid: 0,
                file_size: 0,
                id,
                flags: 0,
                flags_extended: 0,
                path: name.as_bytes().to_vec(),
            })
            .map_err(|_| BAD)?;
    }
    Ok(())
}

fn stage_blob(
    repo: &Repository,
    path: &Path,
    file: File,
    previous: Option<&IndexEntry>,
    remaining: &mut u64,
) -> Result<(Oid, u32), Fault> {
    for attr in ["filter", "working-tree-encoding"] {
        let value = repo
            .get_attr_bytes(path, attr, AttrCheckFlags::empty())
            .map_err(|_| BAD)?;
        if !matches!(
            AttrValue::from_bytes(value),
            AttrValue::False | AttrValue::Unspecified
        ) {
            return Err(UNSUPPORTED);
        }
    }
    let meta = file.metadata().map_err(|_| BAD)?;
    let mode = previous.map(|entry| entry.mode).unwrap_or(0o100644);
    #[cfg(unix)]
    let mode = {
        use cap_std::fs::PermissionsExt;
        if repo
            .config()
            .map_err(|_| BAD)?
            .get_bool("core.filemode")
            .unwrap_or(true)
        {
            if meta.permissions().mode() & 0o100 != 0 {
                0o100755
            } else {
                0o100644
            }
        } else {
            mode
        }
    };
    let limit = (*remaining).min(4 * 1024 * 1024);
    if meta.len() > limit {
        return Err(UNSUPPORTED);
    }
    let mut writer = repo.blob_writer(Some(path)).map_err(|_| BAD)?;
    let n = io::copy(&mut file.take(limit + 1), &mut writer).map_err(|_| BAD)?;
    if n > limit {
        return Err(UNSUPPORTED);
    }
    *remaining -= n;
    let oid = writer.commit().map_err(|_| BAD)?;
    Ok((oid, mode))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_replaced_git_lock_is_neither_published_nor_removed() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        dir.write("index", b"before")?;
        let mut lock = IndexLock::acquire(&dir).unwrap();
        lock.file.write_all(b"our update")?;
        dir.rename("index.lock", &dir, "recovered-lock")?;
        dir.write("index.lock", b"new writer")?;
        assert_eq!(lock.publish(), Err(BUSY));
        drop(lock);
        assert_eq!(dir.read("index")?, b"before");
        assert_eq!(dir.read("index.lock")?, b"new writer");
        assert_eq!(dir.read("recovered-lock")?, b"our update");
        Ok(())
    }
}
