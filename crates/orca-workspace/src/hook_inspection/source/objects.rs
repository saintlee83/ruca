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
}
impl Objects {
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
        })
    }
    fn expose(dir: &Dir, name: &str, dest: &Path, limit: u64) -> io::Result<u64> {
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
        // A private bounded snapshot also prevents an in-place change between validation and decoding.
        let mut out = fs::File::create_new(dest)?;
        let copied = io::copy(&mut file.take(meta.len() + 1), &mut out)?;
        if copied != meta.len() {
            return Err(unsafe_storage());
        }
        Ok(meta.len())
    }
    fn packs(&mut self) -> io::Result<()> {
        if self.packed {
            return Ok(());
        }
        if let Some(pack) = subdir(&self.root, "pack")? {
            let mut remaining = 128 * 1024 * 1024u64;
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
                remaining -= Self::expose(&pack, name, &dest, remaining)?;
            }
        }
        self.packed = true;
        Ok(())
    }
    pub fn verify(&mut self, id: Oid, kind: ObjectType, limit: usize) -> io::Result<()> {
        let hex = id.to_string();
        let (sub, name) = hex.split_at(2);
        let mut loose = false;
        if let Some(dir) = subdir(&self.root, sub)? {
            match dir.symlink_metadata(name) {
                Ok(_) => {
                    let fanout = self.scratch.path().join(sub);
                    fs::create_dir_all(&fanout)?;
                    Self::expose(&dir, name, &fanout.join(name), limit as u64 + 65536)?;
                    loose = true;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        if !loose {
            self.packs()?;
        }
        let odb = self.repo.odb().map_err(io::Error::other)?;
        odb.refresh().map_err(io::Error::other)?;
        let (size, actual) = odb.read_header(id).map_err(|e| {
            if kind == ObjectType::Commit && e.code() == git2::ErrorCode::NotFound {
                super::missing()
            } else {
                unsafe_storage()
            }
        })?;
        if kind != actual || size > limit {
            return Err(unsafe_storage());
        }
        let data = odb.read(id).map_err(|_| unsafe_storage())?;
        if data.kind() != kind
            || data.len() != size
            || Oid::hash_object_ext(kind, data.data(), self.repo.object_format())
                .map_err(io::Error::other)?
                != id
        {
            return Err(unsafe_storage());
        }
        Ok(())
    }
}
