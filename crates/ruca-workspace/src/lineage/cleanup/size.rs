//! How much disk space deleting a worktree gives back.
use super::*;
use std::collections::HashMap;

/// At most this: blocks that copy-on-write copies share cannot be told apart, and stay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub bytes: u64,
    /// Something in it could not be read, so more may go.
    pub partial: bool,
}

struct OnDisk {
    bytes: u64,
    links: u64,
    /// Its volume, and its number there.
    id: (u64, u64),
}

#[cfg(unix)]
fn on_disk(_: &Path, meta: &fs::Metadata) -> io::Result<OnDisk> {
    use std::os::unix::fs::MetadataExt;
    Ok(OnDisk {
        bytes: meta.blocks().saturating_mul(512),
        links: if meta.is_dir() { 1 } else { meta.nlink() },
        id: (meta.dev(), meta.ino()),
    })
}

/// Another volume is mounted through a junction here, which counts as a link and is not followed.
#[cfg(windows)]
fn on_disk(path: &Path, meta: &fs::Metadata) -> io::Result<OnDisk> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_STANDARD_INFO, FileStandardInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    };
    if !meta.is_file() {
        return Ok(OnDisk {
            bytes: 0,
            links: 1,
            id: (0, 0),
        });
    }
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut standard = FILE_STANDARD_INFO::default();
    // The handle outlives both calls, and each gets the size of what it fills.
    let read = unsafe {
        GetFileInformationByHandle(file.as_raw_handle(), &mut info) != 0
            && GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileStandardInfo,
                (&raw mut standard).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            ) != 0
    };
    if !read {
        return Err(io::Error::last_os_error());
    }
    Ok(OnDisk {
        bytes: standard.AllocationSize.max(0) as u64,
        links: info.nNumberOfLinks.into(),
        id: (
            0,
            u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        ),
    })
}

struct Tally {
    size: Size,
    volume: u64,
    /// How many names were found of each file that has several.
    names: HashMap<(u64, u64), u64>,
}

impl Tally {
    /// Counts one entry, and says whether it is on the volume that is measured.
    fn add(&mut self, disk: &OnDisk) -> bool {
        if disk.id.0 != self.volume {
            return false;
        }
        // Its other names keep a file, so it counts once all of them were found in here.
        // shortcut: a file two worktrees share counts for neither, compare across them if that shows.
        let whole = disk.links <= 1 || {
            let found = self.names.entry(disk.id).or_default();
            *found += 1;
            *found == disk.links
        };
        if whole {
            self.size.bytes = self.size.bytes.saturating_add(disk.bytes);
        }
        true
    }
}

/// Adds up the folder at `root` without following links or entering another volume. Setting
/// `stop` ends it.
pub fn size(root: &Path, stop: &AtomicBool) -> io::Result<Size> {
    let meta = fs::symlink_metadata(root)?;
    if !meta.is_dir() {
        return Err(invalid("it is not a folder"));
    }
    let top = on_disk(root, &meta)?;
    let mut tally = Tally {
        size: Size {
            bytes: top.bytes,
            partial: false,
        },
        volume: top.id.0,
        names: HashMap::new(),
    };
    let mut pending = vec![root.to_owned()];
    while let Some(folder) = pending.pop() {
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if folder == root => return Err(e),
            Err(e) => {
                tally.size.partial |= e.kind() != io::ErrorKind::NotFound;
                continue;
            }
        };
        for entry in entries {
            if stop.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "it was stopped"));
            }
            let read = entry.and_then(|entry| {
                let (path, meta) = (entry.path(), entry.metadata()?);
                Ok((on_disk(&path, &meta)?, meta.is_dir().then_some(path)))
            });
            let (disk, folder) = match read {
                Ok(read) => read,
                Err(e) => {
                    // Gone meanwhile is not unread.
                    tally.size.partial |= e.kind() != io::ErrorKind::NotFound;
                    continue;
                }
            };
            if tally.add(&disk) {
                pending.extend(folder);
            }
        }
    }
    Ok(tally.size)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KB: u64 = 1024;

    fn measured(path: &Path) -> io::Result<Size> {
        size(path, &AtomicBool::new(false))
    }

    /// Bytes no file system stores in less room.
    fn noise(kb: u64) -> Vec<u8> {
        let mut state = 1u32;
        let next = |_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        (0..kb * KB).map(next).collect()
    }

    #[test]
    fn it_counts_what_goes_with_the_folder_and_nothing_else() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (root, outside) = (dir.path().join("work"), dir.path().join("outside"));
        fs::create_dir_all(root.join("deep/er"))?;
        fs::create_dir(&outside)?;
        fs::write(root.join("deep/er/file"), noise(256))?;
        fs::write(outside.join("big"), noise(4096))?;
        let near = |kb: u64| {
            let size = measured(&root).unwrap();
            assert!(!size.partial);
            assert!((kb * KB..(kb + 128) * KB).contains(&size.bytes), "{size:?}");
        };
        near(256);
        // Two names of one file in it are one file.
        fs::hard_link(root.join("deep/er/file"), root.join("again"))?;
        near(256);
        // A name elsewhere keeps the file, so its room does not come back.
        fs::hard_link(outside.join("big"), root.join("shared"))?;
        near(256);
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&outside, root.join("linked"))?;
            symlink("..", root.join("deep/up"))?;
            near(256);
            // A hole takes no room.
            let sparse = fs::File::create(outside.join("sparse"))?;
            sparse.set_len(64 * KB * KB)?;
            let taken = on_disk(&outside, &sparse.metadata()?)?.bytes;
            fs::rename(outside.join("sparse"), root.join("sparse"))?;
            assert_eq!(taken / KB / KB, 0);
            near(256);
            assert!(measured(&root.join("linked")).is_err());
        }
        assert!(measured(&root.join("again")).is_err() && measured(&root.join("no")).is_err());
        let stopped = size(&root, &AtomicBool::new(true)).unwrap_err();
        assert_eq!(stopped.kind(), io::ErrorKind::Interrupted);
        Ok(())
    }

    #[test]
    fn another_volume_is_neither_counted_nor_entered() {
        let mut tally = Tally {
            size: Size {
                bytes: 0,
                partial: false,
            },
            volume: 1,
            names: HashMap::new(),
        };
        let on = |volume| OnDisk {
            bytes: 10,
            links: 1,
            id: (volume, 7),
        };
        assert!(tally.add(&on(1)) && !tally.add(&on(2)));
        assert_eq!(tally.size.bytes, 10);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_read_makes_it_a_lower_bound() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let held = dir.path().join("held");
        fs::create_dir(&held)?;
        fs::write(dir.path().join("file"), noise(64))?;
        let mode = |mode| fs::set_permissions(&held, fs::Permissions::from_mode(mode));
        mode(0o000)?;
        // Root is not held back by the mode.
        let closed = fs::read_dir(&held).is_err();
        let size = measured(dir.path());
        mode(0o700)?;
        let size = size?;
        assert_eq!(size.partial, closed);
        assert!(size.bytes >= 64 * KB);
        Ok(())
    }
}
