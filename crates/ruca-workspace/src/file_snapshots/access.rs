//! Rules about who may open a file, beside its permission bits. Git keeps none of them, and a
//! file could be read by others without them. So what has some is neither kept nor touched.
use super::*;

/// Opens a file to look at it, with no more access than that takes.
pub(super) fn open(dir: &Dir, name: &Path) -> io::Result<File> {
    use cap_std::fs::OpenOptionsExt;
    let mut options = cap_std::fs::OpenOptions::new();
    options.follow(FollowSymlinks::No);
    #[cfg(unix)]
    // Something else can be in its place by now, and make a plain open wait.
    options.read(true).custom_flags(libc::O_NONBLOCK);
    #[cfg(windows)]
    options.access_mode(windows_sys::Win32::Storage::FileSystem::READ_CONTROL);
    Ok(dir.open_with(name, &options)?.into_std())
}

/// Whether this file or folder has rules of its own. Also if nobody can say.
#[cfg(target_os = "linux")]
pub(super) fn ruled(file: &File) -> bool {
    use xattr::FileExt;
    // The second is for what is made in a folder.
    ["system.posix_acl_access", "system.posix_acl_default"]
        .iter()
        .any(|name| match file.get_xattr(name) {
            Ok(rules) => rules.is_some(),
            Err(e) => e.raw_os_error() != Some(libc::ENOTSUP),
        })
}

#[cfg(target_os = "macos")]
pub(super) fn ruled(file: &File) -> bool {
    use std::ffi::{c_int, c_uint, c_void};
    use std::os::fd::AsRawFd;

    // `sys/acl.h`, which the libc crate leaves out.
    const EXTENDED: c_uint = 0x100;
    const FIRST: c_int = 0;
    unsafe extern "C" {
        fn acl_get_fd_np(file: c_int, kind: c_uint) -> *mut c_void;
        fn acl_get_entry(rules: *mut c_void, entry: c_int, found: *mut *mut c_void) -> c_int;
        fn acl_free(rules: *mut c_void) -> c_int;
    }

    // SAFETY: the file is open through the call.
    let rules = unsafe { acl_get_fd_np(file.as_raw_fd(), EXTENDED) };
    if rules.is_null() {
        let error = io::Error::last_os_error().raw_os_error();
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

/// On Windows every file has rules, and nearly always only those of its folder. Those a new file
/// gets again.
#[cfg(windows)]
pub(super) fn ruled(file: &File) -> bool {
    crate::file_metadata::has_own_rules(file).unwrap_or(true)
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
        let dir = |path| Dir::open_ambient_dir(path, cap_std::ambient_authority()).unwrap();
        let (top, inner) = (dir(root.path()), dir(&folder));
        let state = || {
            let folder = inner.try_clone().unwrap().into_std_file();
            [
                ruled(&open(&top, Path::new("file")).unwrap()),
                ruled(&folder),
            ]
        };
        assert_eq!(state(), [false, false]);
        admit(&file);
        admit(&folder);
        assert_eq!(state(), [true, true]);
        let made = restore::create(&inner, Path::new("made")).unwrap();
        assert_eq!(ruled(&made.into_std()), cfg!(unix));
    }
}
