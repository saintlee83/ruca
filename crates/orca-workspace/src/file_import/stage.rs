//! Keep unpublished data in an owner-private reserved sibling. Cleanup touches only entries we created.
use super::{Id, PAYLOAD, PREFIX, child_dir, id, invalid, publish, redirected};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, File, OpenOptions};
use std::{
    io,
    path::{Path, PathBuf},
};
struct Created {
    path: PathBuf,
    id: Id,
    dir: bool,
}
pub(super) struct Stage<'a> {
    parent: &'a Dir,
    name: String,
    dir: Option<Dir>,
    created: Vec<Created>,
}
impl<'a> Stage<'a> {
    pub fn new(parent: &'a Dir) -> io::Result<Self> {
        let name = format!("{PREFIX}{}", uuid::Uuid::new_v4());
        #[cfg(unix)]
        let builder = {
            use cap_std::fs::DirBuilderExt;
            let mut b = DirBuilder::new();
            b.mode(0o700);
            b
        };
        #[cfg(not(unix))]
        let builder = DirBuilder::new();
        parent.create_dir_with(&name, &builder)?;
        let dir = child_dir(parent, name.as_ref())?;
        #[cfg(unix)]
        {
            use cap_std::fs::MetadataExt;
            let meta = dir.dir_metadata()?;
            if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
                return Err(invalid("Import staging directory is not private"));
            }
        }
        Ok(Self {
            parent,
            name,
            dir: Some(dir),
            created: Vec::new(),
        })
    }
    fn directory(&self) -> &Dir {
        self.dir.as_ref().expect("stage is open until cleanup")
    }
    fn inside(&self, path: &Path) -> io::Result<Dir> {
        let mut d = self.directory().try_clone()?;
        for part in path {
            d = child_dir(&d, part)?;
        }
        Ok(d)
    }
    fn stored(path: &Path) -> PathBuf {
        if path.as_os_str().is_empty() {
            PathBuf::from(PAYLOAD)
        } else {
            Path::new(PAYLOAD).join(path)
        }
    }
    pub fn folder(&mut self, path: &Path) -> io::Result<Dir> {
        let path = Self::stored(path);
        let parent = self.inside(path.parent().unwrap())?;
        let name = path.file_name().unwrap();
        parent.create_dir(name)?;
        let folder = child_dir(&parent, name)?;
        let key = id(&folder.dir_metadata()?);
        self.created.push(Created {
            path,
            id: key,
            dir: true,
        });
        Ok(folder)
    }
    pub fn file(&mut self, path: &Path) -> io::Result<File> {
        let path = Self::stored(path);
        let parent = self.inside(path.parent().unwrap())?;
        let mut options = OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .follow(FollowSymlinks::No);
        let f = parent.open_with(path.file_name().unwrap(), &options)?;
        self.created.push(Created {
            path,
            id: id(&f.metadata()?),
            dir: false,
        });
        Ok(f)
    }
    fn is_ours(&self) -> io::Result<bool> {
        Ok(id(&self.directory().dir_metadata()?)
            == id(&child_dir(self.parent, self.name.as_ref())?.dir_metadata()?))
    }
    pub fn publish_source(&self) -> io::Result<std::fs::File> {
        let source = self
            .created
            .first()
            .ok_or_else(|| invalid("Missing import payload"))?;
        let pin = rename_source(self.directory(), PAYLOAD, source.id)?;
        if !self.is_ours()? {
            return Err(invalid("Import staging directory changed"));
        }
        Ok(pin)
    }
    pub fn commit(&mut self, source: &std::fs::File, dest: &Dir, name: &str) -> io::Result<()> {
        publish::move_new(source, self.directory(), PAYLOAD, dest, name)?;
        self.created.clear();
        Ok(())
    }
}
impl Drop for Stage<'_> {
    fn drop(&mut self) {
        if !self.is_ours().unwrap_or(false) {
            return;
        }
        for entry in self.created.iter().rev() {
            let Ok(parent) = self.inside(entry.path.parent().unwrap()) else {
                continue;
            };
            let name = entry.path.file_name().unwrap();
            if entry.dir {
                if child_dir(&parent, name)
                    .and_then(|d| d.dir_metadata())
                    .is_ok_and(|m| id(&m) == entry.id)
                {
                    let _ = parent.remove_dir(name);
                }
            } else {
                let mut opts = OpenOptions::new();
                opts.read(true).follow(FollowSymlinks::No);
                #[cfg(unix)]
                {
                    use cap_fs_ext::OpenOptionsSyncExt;
                    opts.nonblock(true);
                }
                if parent
                    .open_with(name, &opts)
                    .and_then(|f| f.metadata())
                    .is_ok_and(|m| m.is_file() && !redirected(&m) && id(&m) == entry.id)
                {
                    let _ = parent.remove_file(name);
                }
            }
        }
        if self.is_ours().unwrap_or(false) {
            #[cfg(not(windows))]
            if let Some(dir) = self.dir.take() {
                let _ = dir.remove_open_dir();
            }
            #[cfg(windows)]
            {
                // cap-std traversal handles deny deletion. Keep an independent identity pin
                // across releasing that handle, then delete only the same still-named empty directory.
                let witness = self
                    .directory()
                    .dir_metadata()
                    .and_then(|m| published(self.parent, &self.name, true, id(&m)));
                if let Ok(witness) = witness {
                    drop(self.dir.take());
                    let _ = remove_empty_if_same(self.parent, &self.name, &witness);
                }
            }
        }
    }
}

#[cfg(windows)]
pub(super) fn remove_empty_if_same(
    parent: &Dir,
    name: &str,
    witness: &std::fs::File,
) -> io::Result<()> {
    use cap_std::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo, SetFileInformationByHandle,
    };
    let mut options = OpenOptions::new();
    options
        .read(true)
        .follow(FollowSymlinks::No)
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    let file = parent.open_with(name, &options)?;
    let current = file.metadata()?;
    if redirected(&current)
        || !current.is_dir()
        || id(&current) != id(&cap_std::fs::Metadata::from_file(witness)?)
    {
        return Err(invalid("Import staging directory changed"));
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Create a new directory and return a live identity pin for the exact object published.
/// On Windows the caller supplies an owner-private staging parent on the destination volume.
pub fn publish_new_directory(
    parent: &Dir,
    name: &str,
    private_stage: Option<&Dir>,
    recheck: impl FnOnce() -> io::Result<()>,
) -> io::Result<std::fs::File> {
    if !super::name_ok(name.as_ref()) || cfg!(windows) && private_stage.is_none() {
        return Err(invalid("Invalid directory name or private stage"));
    }
    let mut stage = Stage::new(private_stage.unwrap_or(parent))?;
    stage.folder(Path::new(""))?;
    let rename = stage.publish_source()?;
    let expected = id(&cap_std::fs::Metadata::from_file(&rename)?);
    recheck()?;
    stage.commit(&rename, parent, name)?;
    // Keep the original object live until the final name has yielded an independent pin.
    published(parent, name, true, expected)
}

/// The caller owns the source in a private staging directory. Return a pin for the published object.
pub(crate) fn publish_prepared_directory(
    from: &Dir,
    source: &str,
    dest: &Dir,
    name: &str,
) -> io::Result<std::fs::File> {
    let metadata = from.symlink_metadata(source)?;
    if !metadata.is_dir() || redirected(&metadata) {
        return Err(invalid("Prepared project directory changed"));
    }
    let expected = id(&metadata);
    let pin = rename_source(from, source, expected)?;
    publish::move_new(&pin, from, source, dest, name)?;
    drop(pin);
    published(dest, name, true, expected)
}

pub(super) fn rename_source(parent: &Dir, name: &str, expected: Id) -> io::Result<std::fs::File> {
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_fs_ext::OpenOptionsSyncExt;
        opts.nonblock(true);
    }
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::{
            Foundation::GENERIC_READ,
            Storage::FileSystem::{DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ},
        };
        opts.access_mode(GENERIC_READ | DELETE)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    let f = parent.open_with(name, &opts)?;
    let m = f.metadata()?;
    if redirected(&m) || id(&m) != expected {
        return Err(invalid("Selected entry identity changed"));
    }
    Ok(f.into_std())
}

pub(super) fn published(
    parent: &Dir,
    name: &str,
    directory: bool,
    expected: Id,
) -> io::Result<std::fs::File> {
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_fs_ext::OpenOptionsSyncExt;
        opts.nonblock(true);
    }
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        // The source rename handle with DELETE access is still open.
        opts.access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    let file = parent.open_with(name, &opts)?;
    let m = file.metadata()?;
    if redirected(&m) || m.is_dir() != directory || id(&m) != expected {
        return Err(invalid("Published entry identity changed"));
    }
    Ok(file.into_std())
}

#[cfg(all(test, windows))]
mod cleanup_tests {
    use super::*;
    #[test]
    fn stage_cleanup_pins_the_original_and_preserves_a_replacement_or_nonempty_directory()
    -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let parent = Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority())?;
        parent.create_dir("stage")?;
        let original = child_dir(&parent, "stage".as_ref())?;
        let witness = published(&parent, "stage", true, id(&original.dir_metadata()?))?;
        drop(original);
        parent.rename("stage", &parent, "original")?;
        parent.create_dir("stage")?;
        assert!(remove_empty_if_same(&parent, "stage", &witness).is_err());
        assert!(parent.open_dir("stage").is_ok());
        parent.write("original/keep", b"untouched")?;
        assert!(remove_empty_if_same(&parent, "original", &witness).is_err());
        assert_eq!(parent.read("original/keep")?, b"untouched");
        parent.remove_file("original/keep")?;
        remove_empty_if_same(&parent, "original", &witness)?;
        drop(witness);
        assert!(parent.symlink_metadata("original").is_err());
        assert!(parent.open_dir("stage").is_ok());
        Ok(())
    }
}
