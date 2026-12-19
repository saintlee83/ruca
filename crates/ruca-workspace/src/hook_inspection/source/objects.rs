//! libgit2 accepts path-based object databases. Expose only files opened under the pinned objects directory.
use super::{refs::subdir, unsafe_storage};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use git2::{ObjectFormat, ObjectType, Odb, Oid, Repository};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};
use tempfile::TempDir;

pub(super) struct Objects {
    pub repo: Repository,
    root: Dir,
    scratch: TempDir,
    packed: bool,
    pub(super) staged: Option<(Dir, std::collections::BTreeSet<Oid>)>,
}
impl Objects {
    pub(super) fn path(&self) -> &Path {
        self.scratch.path()
    }
    pub fn open(root: Dir, format: ObjectFormat, profile: &Path) -> io::Result<Self> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("hook-objects-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let scratch = builder.tempdir_in(profile)?;
        fs::create_dir(scratch.path().join("pack"))?;
        let odb = Odb::new_ext(format).map_err(io::Error::other)?;
        odb.add_disk_alternate(scratch.path().to_str().ok_or_else(unsafe_storage)?)
            .map_err(io::Error::other)?;
        let repo = Repository::from_odb(odb).map_err(io::Error::other)?;
        Ok(Self {
            root,
            repo,
            scratch,
            packed: false,
            staged: None,
        })
    }
    fn regular(dir: &Dir, name: &str, limit: u64) -> io::Result<(fs::File, u64)> {
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = dir.open_with(name, &options)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 || meta.len() > limit {
            return Err(unsafe_storage());
        }
        #[cfg(windows)]
        if cap_std::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
            return Err(unsafe_storage());
        }
        Ok((file.into_std(), meta.len()))
    }
    fn copy(file: fs::File, size: u64, mut out: fs::File) -> io::Result<()> {
        let mut bytes = file.take(size);
        if io::copy(&mut bytes, &mut out)? != size || bytes.into_inner().read(&mut [0])? != 0 {
            return Err(unsafe_storage());
        }
        Ok(())
    }
    /// A successful reflink is an independent snapshot, including if the source file is later rewritten.
    fn snapshot_pack(file: fs::File, size: u64, dest: &Path, copy_left: u64) -> io::Result<u64> {
        #[cfg(target_os = "macos")]
        {
            use rustix::fs::{CloneFlags, fclonefileat};
            let directory = fs::File::open(dest.parent().ok_or_else(unsafe_storage)?)?;
            if fclonefileat(
                &file,
                &directory,
                dest.file_name().ok_or_else(unsafe_storage)?,
                CloneFlags::NOOWNERCOPY,
            )
            .is_ok()
            {
                if fs::metadata(dest)?.len() != size {
                    return Err(unsafe_storage());
                }
                return Ok(0);
            }
        }
        let out = fs::File::create_new(dest)?;
        #[cfg(all(
            target_os = "linux",
            not(any(target_arch = "sparc", target_arch = "sparc64"))
        ))]
        if rustix::fs::ioctl_ficlone(&out, &file).is_ok() {
            if out.metadata()?.len() != size {
                return Err(unsafe_storage());
            }
            return Ok(0);
        }
        if size > copy_left {
            return Err(unsafe_storage());
        }
        Self::copy(file, size, out)?;
        Ok(size)
    }
    fn packs(&mut self) -> io::Result<()> {
        if self.packed {
            return Ok(());
        }
        if let Some(pack) = subdir(&self.root, "pack")? {
            let mut logical_left = 8 * 1024 * 1024 * 1024u64;
            let mut copy_left = 128 * 1024 * 1024u64;
            for (idx, file) in pack.entries()?.enumerate() {
                if idx >= 256 {
                    return Err(unsafe_storage());
                }
                let name = file?.file_name();
                let name = name.to_str().ok_or_else(unsafe_storage)?;
                let Some((stem, ext)) = name.rsplit_once('.') else {
                    continue;
                };
                if !matches!(ext, "pack" | "idx") {
                    continue;
                }
                let hash = stem.strip_prefix("pack-").ok_or_else(unsafe_storage)?;
                if !matches!(hash.len(), 40 | 64) || !hash.bytes().all(|v| v.is_ascii_hexdigit()) {
                    return Err(unsafe_storage());
                }
                let dest = self.scratch.path().join("pack").join(name);
                let (file, size) = Self::regular(&pack, name, logical_left)?;
                logical_left -= size;
                copy_left -= Self::snapshot_pack(file, size, &dest, copy_left)?;
            }
        }
        self.packed = true;
        Ok(())
    }
    pub fn verify(&mut self, id: Oid, kind: ObjectType, limit: usize) -> io::Result<()> {
        self.verified_kind(id, Some(kind), limit).map(|_| ())
    }

    pub fn verified_kind(
        &mut self,
        id: Oid,
        expected: Option<ObjectType>,
        limit: usize,
    ) -> io::Result<ObjectType> {
        let hex = id.to_string();
        let (sub, name) = hex.split_at(2);
        let mut loose = false;
        // Only the named, locally generated objects come from this second
        // directory. Require loose files and the same size, type and hash
        // verification as a repository snapshot. Never follow alternates.
        let staged = self.staged.as_ref().filter(|(_, ids)| ids.contains(&id));
        let source = staged.map_or(&self.root, |(dir, _)| dir);
        if let Some(dir) = subdir(source, sub)? {
            match dir.symlink_metadata(name) {
                Ok(_) => {
                    let fanout = self.scratch.path().join(sub);
                    fs::create_dir_all(&fanout)?;
                    let (file, size) = Self::regular(&dir, name, limit as u64 + 65536)?;
                    Self::copy(file, size, fs::File::create_new(fanout.join(name))?)?;
                    loose = true;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        if !loose {
            if staged.is_some() {
                return Err(unsafe_storage());
            }
            self.packs()?;
        }
        let odb = self.repo.odb().map_err(io::Error::other)?;
        odb.refresh().map_err(io::Error::other)?;
        let (size, actual) = odb.read_header(id).map_err(|e| {
            if expected == Some(ObjectType::Commit) && e.code() == git2::ErrorCode::NotFound {
                super::missing()
            } else {
                unsafe_storage()
            }
        })?;
        if expected.is_some_and(|kind| kind != actual) || size > limit {
            return Err(unsafe_storage());
        }
        let data = odb.read(id).map_err(|_| unsafe_storage())?;
        if data.kind() != actual
            || data.len() != size
            || Oid::hash_object_ext(actual, data.data(), self.repo.object_format())
                .map_err(io::Error::other)?
                != id
        {
            return Err(unsafe_storage());
        }
        Ok(actual)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_pack_keeps_validated_bytes_after_source_changes() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("source");
        fs::write(&source, b"old")?;
        let dest = temp.path().join("private");
        let first = Objects::snapshot_pack(fs::File::open(&source)?, 3, &dest, 0);
        match first {
            Ok(charge) => assert_eq!(charge, 0),
            Err(e) => {
                assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
                assert_eq!(fs::metadata(&dest)?.len(), 0);
                fs::remove_file(&dest)?;
                assert_eq!(
                    Objects::snapshot_pack(fs::File::open(&source)?, 3, &dest, 3)?,
                    3
                );
            }
        }
        fs::write(&source, b"new")?;
        assert_eq!(fs::read(&dest)?, b"old");
        Ok(())
    }
}
