use std::{fs, io, path::Path};

/// Try to replace a live grant root. A Windows capability may prevent the
/// move itself. In that case callers must still test registration revocation.
pub(super) fn try_move_pinned_root(source: &Path, destination: &Path) -> io::Result<bool> {
    #[cfg(windows)]
    let original = same_file::Handle::from_path(source)?;
    match fs::rename(source, destination) {
        Ok(()) => Ok(true),
        #[cfg(windows)]
        Err(error)
            if error.raw_os_error()
                == Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32) =>
        {
            assert!(fs::symlink_metadata(source)?.is_dir());
            assert_eq!(same_file::Handle::from_path(source)?, original);
            assert_eq!(
                fs::symlink_metadata(destination).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
            Ok(false)
        }
        Err(error) => Err(error),
    }
}
