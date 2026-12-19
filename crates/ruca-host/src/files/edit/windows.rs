//! Keep the original locked through ordinary rename or ReplaceFileW.
//! The replacement must not have a data handle open during that call. Keep
//! an attribute-only identity pin and a private backup for partial failures.
//! [ReplaceFileW](https://learn.microsoft.com/windows/win32/api/winbase/nf-winbase-replacefilew)
use super::{DENIED, Dir, Fault, Handle, UNREADABLE, valid_edit_name};
use crate::files::{create, dir_id, read_baseline, single_regular};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{File, OpenOptions, OpenOptionsExt};
use std::{
    ffi::OsString,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::AsRawHandle,
    },
    path::PathBuf,
    ptr,
};
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileDispositionInfo, FileDispositionInfoEx, GetFinalPathNameByHandleW, ReplaceFileW,
    SetFileInformationByHandle,
};

const BACKUP: &str = "original";
const NEW: &str = "replacement";
const REVIEW: Fault = (
    "file_save_unverified",
    "Inspect this file and its retained .orca-create-stage directory before retrying",
);

fn path(dir: &Dir) -> Result<PathBuf, Fault> {
    let mut buf = vec![0u16; 32768];
    // SAFETY: dir owns a live directory handle and buf is writable for
    // exactly the announced number of UTF-16 units.
    let n = unsafe {
        GetFinalPathNameByHandleW(dir.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
    } as usize;
    if n == 0 || n >= buf.len() {
        return Err(UNREADABLE);
    }
    let path = PathBuf::from(OsString::from_wide(&buf[..n]));
    if !path.is_absolute() || Handle::from_path(&path).map_err(|_| DENIED)? != dir_id(dir)? {
        return Err(DENIED);
    }
    Ok(path)
}
fn wide(base: &std::path::Path, leaf: &str) -> Vec<u16> {
    base.join(leaf)
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect()
}
fn matches(dir: &Dir, name: &str, id: &Handle) -> bool {
    single_regular(dir, name, false)
        .and_then(|f| Handle::from_file(f.into_std()).map_err(|_| UNREADABLE))
        .is_ok_and(|named| &named == id)
}

/// Remove the verified handle, even if its former name now belongs to
/// another local save. Never remove a replacement by following the name.
fn remove_owned(dir: &Dir, name: &str, expected: &Handle) -> Result<(), Fault> {
    let mut opts = OpenOptions::new();
    opts.access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .follow(FollowSymlinks::No);
    let file = dir.open_with(name, &opts).map_err(|_| REVIEW)?;
    let handle = Handle::from_file(file.into_std()).map_err(|_| REVIEW)?;
    if &handle != expected {
        return Err(REVIEW);
    }
    // Reads and resumable upload receipts can still pin the old file.
    // Unlink its backup on closing this verified handle, while retaining
    // access through those pins. Never override read-only attributes.
    let unlink = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    };
    // SAFETY: the verified handle has DELETE access, and unlink is live
    // and correctly sized for FileDispositionInfoEx.
    if unsafe {
        SetFileInformationByHandle(
            handle.as_file().as_raw_handle(),
            FileDispositionInfoEx,
            (&raw const unlink).cast(),
            std::mem::size_of_val(&unlink) as u32,
        )
    } != 0
    {
        return Ok(());
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the verified handle has DELETE access. Windows receives a
    // live FILE_DISPOSITION_INFO of the exact size for this call.
    let ok = unsafe {
        SetFileInformationByHandle(
            handle.as_file().as_raw_handle(),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            std::mem::size_of_val(&disposition) as u32,
        )
    };
    if ok == 0 {
        return Err(REVIEW);
    }
    Ok(())
}

pub(super) struct Stage<'a> {
    parent: &'a Dir,
    name: String,
    dir: Option<Dir>,
    file: Option<File>,
    identity: Option<Handle>,
    retain: bool,
}
impl<'a> Stage<'a> {
    pub(super) fn new(parent: &'a Dir) -> Result<Self, Fault> {
        let name = format!("{}{}", create::STAGE_PREFIX, uuid::Uuid::new_v4());
        parent.create_dir(&name).map_err(|_| UNREADABLE)?;
        let dir = parent.open_dir_nofollow(&name).map_err(|_| DENIED)?;
        create::reject_reparse(&dir)?;
        let mut stage = Self {
            parent,
            name,
            dir: Some(dir),
            file: None,
            identity: None,
            retain: false,
        };
        let mut opts = OpenOptions::new();
        opts.read(true)
            .write(true)
            .create_new(true)
            .follow(FollowSymlinks::No)
            .share_mode(FILE_SHARE_READ);
        let f = stage.dir().open_with(NEW, &opts).map_err(|_| UNREADABLE)?;
        stage.identity = Some(read_baseline::pin(stage.dir(), NEW, &f)?);
        stage.file = Some(f);
        Ok(stage)
    }
    fn dir(&self) -> &Dir {
        self.dir.as_ref().expect("open staging directory")
    }
    fn current(&self) -> bool {
        self.parent
            .open_dir_nofollow(&self.name)
            .ok()
            .and_then(|d| dir_id(&d).ok())
            .zip(dir_id(self.dir()).ok())
            .is_some_and(|(a, b)| a == b)
    }
    pub(super) fn as_file(&self) -> &File {
        self.file.as_ref().expect("open staging file")
    }
    pub(super) fn as_file_mut(&mut self) -> &mut File {
        self.file.as_mut().expect("open staging file")
    }
    pub(super) fn replace(
        mut self,
        name: &str,
        original: Handle,
        recheck: impl Fn() -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        if !valid_edit_name(name) || !self.current() {
            return Err(DENIED);
        }
        let expected = self.identity.as_ref().ok_or(DENIED)?;
        let digest = super::bytes::digest(
            &self
                .as_file()
                .try_clone()
                .map_err(|_| UNREADABLE)?
                .into_std(),
        )?;
        drop(self.file.take());
        let check_stage = || {
            recheck()?;
            if !self.current()
                || !matches(self.dir(), NEW, expected)
                || !matches(self.parent, name, &original)
                || !matches!(self.dir().symlink_metadata(BACKUP),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            {
                return Err(DENIED);
            }
            Ok::<(), Fault>(())
        };
        let published = || {
            self.current()
                && recheck().is_ok()
                && matches(self.parent, name, expected)
                && single_regular(self.parent, name, false)
                    .and_then(|file| super::bytes::digest(&file.into_std()))
                    == Ok(digest)
        };
        check_stage()?;
        // Keep normal same-volume rename where the filesystem permits a
        // locked destination. A sharing violation or other I/O error is final.
        match self.dir().rename(NEW, self.parent, name) {
            Ok(()) => return if published() { Ok(()) } else { Err(REVIEW) },
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {}
            Err(_) => return Err(UNREADABLE),
        }
        // Some Windows-compatible filesystems reject replacing an open
        // destination by rename even with FILE_SHARE_DELETE. Recheck both
        // names before using the backup-preserving alternative.
        let parent = path(self.parent)?;
        let directory = path(self.dir())?;
        if directory.parent() != Some(&parent) {
            return Err(DENIED);
        }
        let dest = wide(&parent, name);
        let source = wide(&directory, NEW);
        let backup = wide(&directory, BACKUP);
        check_stage()?;
        if path(self.parent)? != parent
            || path(self.dir())? != directory
            || single_regular(self.dir(), NEW, false)
                .and_then(|file| super::bytes::digest(&file.into_std()))
                != Ok(digest)
        {
            return Err(DENIED);
        }
        // SAFETY: all three buffers are NUL-terminated absolute paths to
        // validated leaves beneath pinned directories. No ACL or merge
        // errors are ignored. The original data lock is held throughout.
        let ok = unsafe {
            ReplaceFileW(
                dest.as_ptr(),
                source.as_ptr(),
                backup.as_ptr(),
                0,
                ptr::null(),
                ptr::null(),
            )
        };
        if ok == 0
            && matches(self.parent, name, &original)
            && matches!(self.dir().symlink_metadata(BACKUP),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        {
            return Err(UNREADABLE);
        }
        let verified = ok != 0 && published() && matches(self.dir(), BACKUP, &original);
        self.retain = true;
        if !verified {
            eprintln!("Inspect the Windows save backup in {}", self.name);
            return Err(REVIEW);
        }
        // An original handle may defer deletion until its last close.
        remove_owned(self.dir(), BACKUP, &original)?;
        read_baseline::retire(&original);
        drop(original);
        self.retain = false;
        Ok(())
    }
}
impl Drop for Stage<'_> {
    fn drop(&mut self) {
        if self.retain || !self.current() {
            return;
        }
        self.file.take();
        if let Some(id) = self.identity.take()
            && matches(self.dir(), NEW, &id)
        {
            let _ = remove_owned(self.dir(), NEW, &id);
        }
        if self.current() {
            let _ = self
                .dir
                .take()
                .expect("open staging directory")
                .remove_open_dir();
        }
    }
}
