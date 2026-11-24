//! Read reparse data from the link handle. Preserve the Windows relative flag: stripping
//! an NT prefix alone could turn a device or UNC target into an ordinary worktree-relative path.
use super::Dir;
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{OpenOptions, OpenOptionsExt};
use std::{
    os::windows::io::AsRawHandle,
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, MAXIMUM_REPARSE_DATA_BUFFER_SIZE,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::FSCTL_GET_REPARSE_POINT,
        SystemServices::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK},
    },
};

pub(super) fn target(dir: &Dir, name: &str) -> Option<PathBuf> {
    let mut options = OpenOptions::new();
    options
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .follow(FollowSymlinks::No);
    let link = dir.open_with(name, &options).ok()?;
    let mut data = [0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
    let mut length = 0;
    // The synchronous operation writes at most the length of this live buffer and reports its byte count.
    if unsafe {
        DeviceIoControl(
            link.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            data.as_mut_ptr().cast(),
            data.len() as u32,
            &mut length,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return None;
    }
    let data = data.get(..length as usize)?;
    let tag = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    let word = |start: usize| {
        Some(u16::from_le_bytes(data.get(start..start + 2)?.try_into().ok()?) as usize)
    };
    let end = 8 + word(4)?;
    let body = data.get(..end)?;
    let (base, relative) = match tag {
        IO_REPARSE_TAG_SYMLINK => (
            20,
            match u32::from_le_bytes(body.get(16..20)?.try_into().ok()?) {
                0 => false,
                1 => true,
                _ => return None,
            },
        ),
        IO_REPARSE_TAG_MOUNT_POINT => (16, false),
        _ => return None,
    };
    let from = word(8)?;
    let count = word(10)?;
    if !from.is_multiple_of(2) || !count.is_multiple_of(2) {
        return None;
    }
    let bytes = body.get(base + from..base + from + count)?;
    let chars: Vec<_> = bytes
        .chunks_exact(2)
        .map(|v| u16::from_le_bytes([v[0], v[1]]))
        .collect();
    let raw = String::from_utf16(&chars).ok()?;
    if relative {
        let path = Path::new(&raw);
        return (!path.has_root()
            && !matches!(path.components().next(), Some(Component::Prefix(_))))
        .then(|| path.to_owned());
    }
    let dos = raw.strip_prefix(r"\??\")?;
    let path = match dos.strip_prefix(r"UNC\") {
        Some(rest) => PathBuf::from(format!(r"\\{rest}")),
        None => PathBuf::from(dos),
    };
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    (path.is_absolute() && matches!(prefix.kind(), Prefix::Disk(_) | Prefix::UNC(..)))
        .then_some(path)
}
