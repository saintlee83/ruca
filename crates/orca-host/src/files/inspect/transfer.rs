//! Regular-file mutations in one explicitly granted worktree.
use super::{Scope, nested, parts, single_file};
use crate::files::{Fault, INVALID, MAX_EDIT_BYTES, UNREADABLE, create, disk_signature};
use cap_std::fs::{Dir, File};
use orca_workspace::Store;
use ring::digest::{Context, SHA256};
use same_file::Handle;
use serde_json::{Value, json};
use std::io::{self, Read, Seek, Write};

const RENAMED_CHANGED: Fault = (
    "rename_identity_changed",
    "Rename completed, but newRelativePath does not identify the verified source. Inspect newRelativePath and oldRelativePath before retrying.",
);
pub(super) const CHANGED: Fault = ("disk_conflict", "The source file changed");

pub(super) struct Snapshot {
    digest: [u8; 32],
    text_signature: Option<String>,
}

impl Snapshot {
    pub(super) fn matches(&self, expected: &str) -> bool {
        if let Some(hex) = expected.strip_prefix("sha256:") {
            self.digest
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
                == hex
        } else {
            self.text_signature.as_deref() == Some(expected)
        }
    }
    pub(super) fn same_bytes(&self, other: &Self) -> bool {
        self.digest == other.digest
    }
}
fn snapshot(source: &std::fs::File, output: impl Write, text: bool) -> io::Result<Snapshot> {
    snapshot_limit(source, output, text, u64::MAX)
}
pub(super) fn snapshot_limit(
    source: &std::fs::File,
    mut output: impl Write,
    text: bool,
    limit: u64,
) -> io::Result<Snapshot> {
    let mut source = source;
    source.rewind()?;
    let before = source.metadata()?;
    if before.len() > limit {
        return Err(io::Error::other("Selected file exceeds the size limit"));
    }
    let mut hash = Context::new(&SHA256);
    let mut bytes = if text && before.len() <= MAX_EDIT_BYTES as u64 {
        Some(Vec::with_capacity(before.len() as usize))
    } else {
        None
    };
    let mut buffer = [0; 32 * 1024];
    let mut remaining = before.len();
    while remaining > 0 {
        let count = remaining.min(buffer.len() as u64) as usize;
        source.read_exact(&mut buffer[..count])?;
        output.write_all(&buffer[..count])?;
        hash.update(&buffer[..count]);
        if let Some(bytes) = &mut bytes {
            bytes.extend_from_slice(&buffer[..count]);
        }
        remaining -= count as u64;
    }
    let after = source.metadata()?;
    if before.len() != after.len() || before.modified()? != after.modified()? {
        return Err(io::Error::other("Source changed while reading"));
    }
    Ok(Snapshot {
        digest: hash.finish().as_ref().try_into().unwrap(),
        text_signature: bytes.and_then(|b| std::str::from_utf8(&b).ok().map(disk_signature)),
    })
}

pub(super) fn source_handle(dir: &Dir, name: &str, rename: bool) -> Result<Handle, Fault> {
    let file = single_file(dir, name)?;
    #[cfg(windows)]
    let file = {
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        use cap_std::fs::{OpenOptions, OpenOptionsExt};
        use windows_sys::Win32::{
            Foundation::GENERIC_READ,
            Storage::FileSystem::{DELETE, FILE_SHARE_READ},
        };
        let old = Handle::from_file(file.into_std()).map_err(|_| UNREADABLE)?;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .follow(FollowSymlinks::No)
            .access_mode(GENERIC_READ | if rename { DELETE } else { 0 })
            .share_mode(FILE_SHARE_READ);
        let pinned = dir.open_with(name, &options).map_err(|_| CHANGED)?;
        if Handle::from_file(pinned.try_clone().map_err(|_| UNREADABLE)?.into_std())
            .map_err(|_| UNREADABLE)?
            != old
        {
            return Err(CHANGED);
        }
        pinned
    };
    let handle = Handle::from_file(file.into_std()).map_err(|_| UNREADABLE)?;
    #[cfg(not(windows))]
    {
        let lock = if rename {
            handle.as_file().try_lock()
        } else {
            handle.as_file().try_lock_shared()
        };
        lock.map_err(|_| CHANGED)?;
    }
    Ok(handle)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn move_new(_file: &Handle, from_dir: &Dir, from: &str, to_dir: &Dir, to: &str) -> io::Result<()> {
    Ok(rustix::fs::renameat_with(
        from_dir,
        from,
        to_dir,
        to,
        rustix::fs::RenameFlags::NOREPLACE,
    )?)
}

#[cfg(windows)]
fn move_new(file: &Handle, _from_dir: &Dir, _from: &str, to_dir: &Dir, to: &str) -> io::Result<()> {
    use std::{mem, os::windows::io::AsRawHandle};
    use windows_sys::{
        Wdk::Storage::FileSystem::{
            FILE_RENAME_INFORMATION, FileRenameInformation, NtSetInformationFile,
        },
        Win32::{Foundation::RtlNtStatusToDosError, System::IO::IO_STATUS_BLOCK},
    };
    let name: Vec<u16> = to.encode_utf16().collect();
    let size = mem::size_of::<FILE_RENAME_INFORMATION>() + name.len() * 2;
    // An aligned, zeroed fixed header followed by our single relative UTF-16 leaf.
    let mut buffer = vec![0usize; size.div_ceil(mem::size_of::<usize>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    unsafe {
        (*info).RootDirectory = to_dir.as_raw_handle();
        (*info).FileNameLength = (name.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            (&raw mut (*info).FileName).cast::<u16>(),
            name.len(),
        );
        // This synchronously opened source has DELETE access; both ends are captured handles.
        let mut completion = IO_STATUS_BLOCK::default();
        let status = NtSetInformationFile(
            file.as_file().as_raw_handle(),
            &mut completion,
            info.cast(),
            size as u32,
            FileRenameInformation,
        );
        if status < 0 {
            return Err(io::Error::from_raw_os_error(
                RtlNtStatusToDosError(status) as i32
            ));
        }
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn move_new(_: &Handle, _: &Dir, _: &str, _: &Dir, _: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Exclusive rename unavailable",
    ))
}

pub(super) fn source_matches(file: &Handle, dir: &Dir, name: &str) -> Result<(), Fault> {
    let named = Handle::from_file(single_file(dir, name)?.into_std()).map_err(|_| UNREADABLE)?;
    if &named == file { Ok(()) } else { Err(CHANGED) }
}

fn publish_rename(
    file: &Handle,
    to_dir: &Dir,
    to: &str,
    commit: impl FnOnce() -> io::Result<()>,
) -> Result<(), Fault> {
    commit().map_err(create::creation_fault)?;
    // A local POSIX writer can exchange the source name independently of its advisory lock.
    // After the kernel move, neither name is ours to undo or clean up on an identity conflict.
    source_matches(file, to_dir, to).map_err(|_| RENAMED_CHANGED)
}

pub(super) fn apply(
    scope: &Scope<'_>,
    store: &Store,
    method: &str,
    params: &Value,
) -> Result<Value, Fault> {
    let (src, dst) = match method {
        "files.copy" => ("sourceRelativePath", "destinationRelativePath"),
        "files.rename" => ("oldRelativePath", "newRelativePath"),
        _ => return Err(INVALID),
    };
    if params
        .get("expectedExecutionHostId")
        .is_some_and(|v| v != "local")
        || params.get("expectedSshTargetId").is_some()
        || params.get("expectedSshConnectionGeneration").is_some()
    {
        return Err(INVALID);
    }
    let expected = params
        .get("diskPrecondition")
        .map(|v| {
            v["expectedSignature"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 71)
                .ok_or(INVALID)
        })
        .transpose()?;
    let src = parts(params[src].as_str().ok_or(INVALID)?)?;
    let dst = parts(params[dst].as_str().ok_or(INVALID)?)?;
    let (from, from_parents) = src.split_last().ok_or(INVALID)?;
    let (to, to_parents) = dst.split_last().ok_or(INVALID)?;
    let (from_dir, to_dir) = (
        scope.directory(from_parents)?.ok_or(UNREADABLE)?,
        scope.directory(to_parents)?.ok_or(UNREADABLE)?,
    );
    match to_dir.symlink_metadata(to) {
        Ok(_) => return Err(create::creation_fault(io::ErrorKind::AlreadyExists.into())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return Err(UNREADABLE),
    }
    let rename = method == "files.rename";
    let file = source_handle(&from_dir, from, rename)?;
    let needs_text = expected.is_some_and(|s| !s.starts_with("sha256:"));
    let original = snapshot(file.as_file(), io::sink(), needs_text).map_err(|_| CHANGED)?;
    if expected.is_some_and(|s| !original.matches(s)) {
        return Err(CHANGED);
    }
    let recheck = || {
        if snapshot(file.as_file(), io::sink(), false)
            .map_err(|_| CHANGED)?
            .digest
            != original.digest
        {
            return Err(CHANGED);
        }
        create::check_root(scope.share)?;
        let now = Scope {
            share: scope.share,
            nested: nested(scope.share, store)?,
            protected: scope.protected,
        };
        now.validate_dir(from_parents, &from_dir)?;
        now.validate_dir(to_parents, &to_dir)?;
        source_matches(&file, &from_dir, from)
    };
    if rename {
        recheck()?;
        publish_rename(&file, &to_dir, to, || {
            move_new(&file, &from_dir, from, &to_dir, to)
        })?;
    } else {
        create::publish(
            &to_dir,
            to,
            |mut staged| {
                if snapshot(file.as_file(), &mut staged, false)?.digest != original.digest {
                    return Err(io::Error::other("Source changed during copy"));
                }
                orca_workspace::file_metadata::preserve(
                    file.as_file(),
                    &File::from_std(staged.try_clone()?),
                )
            },
            recheck,
        )?;
    }
    Ok(json!({"ok":true}))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn local_name_change_at_rename_preserves_both_inodes_and_reports_the_completed_move()
    -> anyhow::Result<()> {
        use std::sync::Barrier;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let dir = Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
        fs::write(root.join("source"), "observed original")?;
        let file = source_handle(&dir, "source", true).unwrap();
        let checked = Barrier::new(2);
        let replaced = Barrier::new(2);
        let result = std::thread::scope(|threads| {
            threads.spawn(|| {
                checked.wait();
                fs::rename(root.join("source"), root.join("kept-by-local-editor")).unwrap();
                fs::write(root.join("source"), "new local file").unwrap();
                replaced.wait();
            });
            source_matches(&file, &dir, "source").unwrap();
            publish_rename(&file, &dir, "destination", || {
                checked.wait();
                replaced.wait();
                move_new(&file, &dir, "source", &dir, "destination")
            })
        });
        assert_eq!(result, Err(RENAMED_CHANGED));
        assert_eq!(fs::read(root.join("destination"))?, b"new local file");
        assert_eq!(
            fs::read(root.join("kept-by-local-editor"))?,
            b"observed original"
        );
        assert!(!root.join("source").exists());
        assert_eq!(fs::read_dir(root)?.count(), 2);
        Ok(())
    }

    #[test]
    fn changed_input_never_publishes_partial_bytes_or_accepts_a_replacement_inode()
    -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        let path = tmp.path().join("source");
        fs::write(&path, vec![6; 65536])?;
        let handle = source_handle(&dir, "source", false).unwrap();

        struct ExternalSave<'a> {
            path: &'a Path,
            output: &'a std::fs::File,
        }
        impl Write for ExternalSave<'_> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                fs::OpenOptions::new()
                    .append(true)
                    .open(self.path)?
                    .write_all(b"x")?;
                self.output.write(bytes)
            }
            fn flush(&mut self) -> io::Result<()> {
                self.output.flush()
            }
        }
        let result = create::publish(
            &dir,
            "new",
            |output| {
                snapshot(
                    handle.as_file(),
                    ExternalSave {
                        path: &path,
                        output,
                    },
                    false,
                )
                .map(drop)
            },
            || unreachable!(),
        );
        assert!(result.is_err());
        assert!(!tmp.path().join("new").exists());
        assert_eq!(fs::read_dir(tmp.path())?.count(), 1);
        fs::rename(&path, tmp.path().join("saved"))?;
        fs::write(&path, fs::read(tmp.path().join("saved"))?)?;
        assert_eq!(source_matches(&handle, &dir, "source"), Err(CHANGED));
        Ok(())
    }
}
