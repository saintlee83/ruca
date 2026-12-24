//! Rules about who may open a file, beside its permission bits. Git keeps none of them, and a
//! file could be read by others without them. So what has some is neither kept nor touched.
use super::*;

/// Whether this file or folder, which is no link, has rules of its own. Also if nobody can say.
#[cfg(target_os = "linux")]
pub(super) fn ruled(path: &Path) -> bool {
    // The second is for what is made in a folder.
    ["system.posix_acl_access", "system.posix_acl_default"]
        .iter()
        .any(|name| some(xattr::get(path, name)))
}

/// Whether a new file got rules from its folder.
#[cfg(target_os = "linux")]
pub(super) fn born_ruled(file: &cap_std::fs::File) -> io::Result<bool> {
    use xattr::FileExt;
    let file = file.try_clone()?.into_std();
    Ok(some(file.get_xattr("system.posix_acl_access")))
}

#[cfg(target_os = "linux")]
fn some(rules: io::Result<Option<Vec<u8>>>) -> bool {
    match rules {
        Ok(rules) => rules.is_some(),
        Err(e) => e.raw_os_error() != Some(libc::ENOTSUP),
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{c_char, c_int, c_uint, c_void};

    // `sys/acl.h`, which the libc crate leaves out.
    const EXTENDED: c_uint = 0x100;
    const FIRST: c_int = 0;
    unsafe extern "C" {
        fn acl_get_link_np(path: *const c_char, kind: c_uint) -> *mut c_void;
        fn acl_get_fd_np(file: c_int, kind: c_uint) -> *mut c_void;
        fn acl_get_entry(rules: *mut c_void, entry: c_int, found: *mut *mut c_void) -> c_int;
        fn acl_free(rules: *mut c_void) -> c_int;
    }

    pub fn of_path(path: &std::ffi::CStr) -> bool {
        // SAFETY: the path ends in a zero and lives through the call.
        some(unsafe { acl_get_link_np(path.as_ptr(), EXTENDED) })
    }

    pub fn of_file(file: c_int) -> bool {
        // SAFETY: takes any number, and says so when it is no open file.
        some(unsafe { acl_get_fd_np(file, EXTENDED) })
    }

    fn some(rules: *mut c_void) -> bool {
        if rules.is_null() {
            let error = std::io::Error::last_os_error().raw_os_error();
            return !matches!(error, Some(libc::ENOENT | libc::ENOTSUP));
        }
        let mut entry = std::ptr::null_mut();
        // SAFETY: the list was just made, and is given back once.
        unsafe {
            let found = acl_get_entry(rules, FIRST, &mut entry) == 0;
            acl_free(rules);
            found
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) fn ruled(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes()).map_or(true, |path| mac::of_path(&path))
}

#[cfg(target_os = "macos")]
pub(super) fn born_ruled(file: &cap_std::fs::File) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    Ok(mac::of_file(file.as_raw_fd()))
}

/// On Windows every file has rules, and nearly always only those of its folder. Those a new file
/// gets again.
#[cfg(windows)]
pub(super) fn ruled(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, READ_CONTROL};
    let mut options = fs::OpenOptions::new();
    options
        .access_mode(READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    options
        .open(path)
        .and_then(|file| crate::file_metadata::has_own_rules(&file))
        .unwrap_or(true)
}

#[cfg(windows)]
pub(super) fn born_ruled(_: &cap_std::fs::File) -> io::Result<bool> {
    Ok(false)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Lets one more account read what is at this path, and what is made in it.
    #[cfg(target_os = "linux")]
    pub fn admit(path: &Path) {
        // Version 2, then tag, permissions and account of each: the owner, an account, the
        // group, the most that both get, and all others.
        let mut rules = 2u32.to_le_bytes().to_vec();
        let all = u32::MAX;
        for (tag, permissions, who) in [
            (1u16, 7u16, all),
            (2, 5, 12345),
            (4, 0, all),
            (16, 5, all),
            (32, 0, all),
        ] {
            rules.extend(tag.to_le_bytes());
            rules.extend(permissions.to_le_bytes());
            rules.extend(who.to_le_bytes());
        }
        xattr::set(path, "system.posix_acl_access", &rules).unwrap();
        if path.is_dir() {
            xattr::set(path, "system.posix_acl_default", &rules).unwrap();
        }
    }

    #[cfg(target_os = "macos")]
    pub fn admit(path: &Path) {
        let rule = "everyone allow read,file_inherit,directory_inherit";
        let mut command = Command::new("/bin/chmod");
        let status = command.args(["+a", rule]).arg(path).status();
        assert!(status.unwrap().success());
    }

    #[cfg(windows)]
    pub fn admit(path: &Path) {
        let mut command = Command::new("icacls");
        // Everyone, in any language.
        let args = ["/grant", "*S-1-1-0:R"];
        let status = command.arg(path).args(args).stdout(Stdio::null()).status();
        assert!(status.unwrap().success());
    }

    #[test]
    fn only_rules_beside_the_usual_ones_count() {
        let root = tempfile::tempdir().unwrap();
        let (file, folder) = (root.path().join("file"), root.path().join("folder"));
        fs::write(&file, "").unwrap();
        fs::create_dir(&folder).unwrap();
        for path in [&file, &folder] {
            assert!(!ruled(path), "{path:?}");
            admit(path);
            assert!(ruled(path), "{path:?}");
        }
        let made = Dir::open_ambient_dir(&folder, cap_std::ambient_authority()).unwrap();
        let made = restore::create(&made, Path::new("made")).unwrap();
        assert_eq!(born_ruled(&made).unwrap(), cfg!(unix));
    }
}
