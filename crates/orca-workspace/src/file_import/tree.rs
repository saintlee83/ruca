use super::{
    Bounds, CopyResult, Id, Problem, changed, child_dir, id, name_ok, redirected, stage::Stage,
};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};
const MAX_ENTRIES: usize = 4096;
const MAX_BYTES: u64 = 512 * 1024 * 1024;
#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    pub id: Id,
    pub directory: bool,
    pub(super) modified: SystemTime,
    pub(super) size: u64,
    #[cfg(unix)]
    owner_executable: bool,
    pub(super) bytes: [u8; 32],
}
pub(super) type Tree = BTreeMap<PathBuf, Stamp>;
pub(super) fn scan(
    parent: &Dir,
    name: &OsStr,
    bounds: &Bounds,
    stage: Option<&mut Stage<'_>>,
) -> CopyResult<Tree> {
    scan_for(parent, name, bounds, stage, None, None)
}

pub(super) fn scan_for(
    parent: &Dir,
    name: &OsStr,
    bounds: &Bounds,
    stage: Option<&mut Stage<'_>>,
    shared: Option<fn(&str) -> bool>,
    expected: Option<&Tree>,
) -> CopyResult<Tree> {
    let mut walk = Walk {
        shared,
        expected,
        bounds,
        stage,
        tree: Tree::new(),
        bytes: 0,
    };
    walk.entry(parent, name, Path::new(""), 0)?;
    Ok(walk.tree)
}
struct Walk<'a, 'b> {
    shared: Option<fn(&str) -> bool>,
    bounds: &'a Bounds,
    expected: Option<&'a Tree>,
    stage: Option<&'a mut Stage<'b>>,
    tree: Tree,
    bytes: u64,
}
impl Walk<'_, '_> {
    fn check_identity(&self, path: &Path, id: Id, directory: bool) -> CopyResult<()> {
        if self.expected.is_some_and(|tree| {
            tree.get(path)
                .is_none_or(|stamp| stamp.id != id || stamp.directory != directory)
        }) {
            return Err(changed());
        }
        Ok(())
    }

    fn entry(&mut self, parent: &Dir, name: &OsStr, path: &Path, depth: usize) -> CopyResult<()> {
        let max_entries = if self.bounds.upload { 120 } else { MAX_ENTRIES };
        if self.bounds.upload && (depth > 30 || name.to_str().is_none_or(|s| s.starts_with('.'))) {
            return Err(Problem::Skip("unsupported"));
        }
        if depth > 64
            || path.as_os_str().as_encoded_bytes().len() > 4096
            || self.tree.len() >= max_entries
        {
            return Err(io::Error::other("Import exceeds the item, path or depth limit").into());
        }
        let original = parent.symlink_metadata(name)?;
        if redirected(&original) {
            return Err(Problem::Skip("symlink"));
        }
        if !name_ok(name)
            || self
                .shared
                .is_some_and(|accept| !name.to_str().is_some_and(accept))
        {
            return Err(Problem::Skip("unsupported"));
        }
        if original.is_dir() {
            let dir = child_dir(parent, name)?;
            self.bounds.dir(&dir)?;
            let m = dir.dir_metadata()?;
            let key = id(&m);
            self.check_identity(path, key, true)?;
            if self.tree.values().any(|n| n.directory && n.id == key) {
                return Err(Problem::Skip("unsupported"));
            }
            self.tree.insert(
                path.to_owned(),
                Stamp {
                    id: key,
                    directory: true,
                    modified: m.modified()?.into_std(),
                    #[cfg(unix)]
                    owner_executable: false,
                    bytes: [0; 32],
                    size: 0,
                },
            );
            if let Some(out) = self.stage.as_deref_mut() {
                let folder = out.folder(path)?;
                #[cfg(unix)]
                if self.shared.is_some() {
                    use cap_std::fs::{Permissions, PermissionsExt};
                    folder.set_permissions(".", Permissions::from_mode(0o700))?;
                }
                #[cfg(not(unix))]
                drop(folder);
            }
            let mut children = Vec::new();
            for e in dir.entries()? {
                if children.len() >= max_entries - self.tree.len() {
                    return Err(io::Error::other("Directory exceeds the import entry limit").into());
                }
                children.push(e?.file_name());
            }
            children.sort_unstable();
            for n in children {
                self.entry(&dir, &n, &path.join(&n), depth + 1)?;
            }
            if id(&child_dir(parent, name)?.dir_metadata()?) != key
                || dir.dir_metadata()?.modified()? != m.modified()?
            {
                return Err(changed());
            }
        } else if original.is_file() {
            let mut opts = OpenOptions::new();
            opts.read(true).follow(FollowSymlinks::No);
            #[cfg(unix)]
            {
                use cap_fs_ext::OpenOptionsSyncExt;
                opts.nonblock(true);
            }
            let mut file = parent.open_with(name, &opts)?;
            let m = file.metadata()?;
            if redirected(&m) || !m.is_file() || m.nlink() != 1 {
                return Err(Problem::Skip("unsupported"));
            }
            self.check_identity(path, id(&m), false)?;
            if self.bounds.ids.contains(&id(&m)) {
                return Err(Problem::Skip("permission-denied"));
            }
            if self.bounds.upload && m.len() > 50 * 1024 * 1024 {
                return Err(io::Error::other("One upload file exceeds 50 MiB").into());
            }
            if m.len() > MAX_BYTES - self.bytes {
                return Err(io::Error::other("An import source exceeds 512 MiB").into());
            }
            self.bytes += m.len();
            let mut dest = self
                .stage
                .as_deref_mut()
                .map(|s| s.file(path))
                .transpose()?;
            let mut hash = Sha256::new();
            let mut buffer = [0; 32 * 1024];
            let mut remaining = m.len();
            while remaining > 0 {
                let n = remaining.min(buffer.len() as u64) as usize;
                file.read_exact(&mut buffer[..n])?;
                hash.update(&buffer[..n]);
                if let Some(f) = &mut dest {
                    f.write_all(&buffer[..n])?;
                }
                remaining -= n as u64;
            }
            if let Some(f) = dest {
                #[cfg(unix)]
                if self.shared.is_some() {
                    use cap_std::fs::{Permissions, PermissionsExt};
                    let mode = m.permissions().mode();
                    f.set_permissions(Permissions::from_mode(0o600 | (mode & 0o100)))?;
                }
                f.sync_all()?;
            }
            let after = file.metadata()?;
            if after.len() != m.len() || after.modified()? != m.modified()? || after.nlink() != 1 {
                return Err(changed());
            }
            self.tree.insert(
                path.to_owned(),
                Stamp {
                    id: id(&m),
                    directory: false,
                    modified: m.modified()?.into_std(),
                    #[cfg(unix)]
                    owner_executable: {
                        use cap_std::fs::PermissionsExt;
                        self.shared.is_some() && m.permissions().mode() & 0o100 != 0
                    },
                    bytes: hash.finalize().into(),
                    size: m.len(),
                },
            );
        } else {
            return Err(Problem::Skip("unsupported"));
        }
        Ok(())
    }
}
