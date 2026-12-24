//! What other accounts may do, beyond a file's own permission bits. Git keeps no access rules, so
//! a file could be read by others without them. And in a folder that another account can change,
//! it can put something else in a file's place between two looks. So what is open like that is
//! neither kept nor touched.
use super::*;

/// A file's or folder's permission bits, and the group that the middle three are for.
#[derive(Clone, Copy)]
pub(super) struct Rights {
    pub mode: u32,
    pub group: u32,
}

impl Rights {
    /// The usual ones of a folder or program. All that Git's own modes don't say is noted.
    pub const USUAL: Self = Self {
        mode: 0o755,
        group: 0,
    };

    pub fn of(meta: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            mode: meta.mode() & 0o777,
            group: meta.gid(),
        }
    }

    /// The bits that are the same for the people of this group. In another group than its own,
    /// that is only what its group and all the others had alike.
    pub fn mode_in(self, group: u32) -> u32 {
        let both = self.mode >> 3 & self.mode & 0o7;
        if group == self.group {
            self.mode
        } else {
            self.mode & !0o077 | both << 3 | both
        }
    }

    /// Gives them to a new file or folder. Its group stays where it makes no difference, and
    /// where the user may not give it to the other one.
    pub fn give(self, file: &File) -> io::Result<()> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};
        let mut group = file.metadata()?.gid();
        if self.mode_in(group) != self.mode && fchown(file, None, Some(self.group)).is_ok() {
            group = self.group;
        }
        file.set_permissions(fs::Permissions::from_mode(self.mode_in(group)))
    }
}

/// Opens a file to look at it, with no more access than that takes.
pub(super) fn open(dir: &Dir, name: &Path) -> io::Result<File> {
    use cap_std::fs::OpenOptionsExt;
    let mut options = cap_std::fs::OpenOptions::new();
    options.follow(FollowSymlinks::No);
    // Something else can be in its place by now, and make a plain open wait.
    options.read(true).custom_flags(libc::O_NONBLOCK);
    Ok(dir.open_with(name, &options)?.into_std())
}

/// Whether another account could put something in the place of what is in a folder with this
/// owner, group and mode.
fn shared(owner: u32, group: u32, mode: u32, me: u32) -> bool {
    // Most Linux systems give each account a group of its own, with the same number.
    let own_group = cfg!(target_os = "linux") && group == me;
    let others = if own_group { 0o002 } else { 0o022 };
    (owner != me && owner != 0) || mode & others != 0
}

/// Whether this file or folder has access rules, or is a folder that another account can change.
/// Also if nobody can say.
pub(super) fn open_to_others(file: &File) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = file.metadata() else {
        return true;
    };
    // SAFETY: only asks for a number.
    let me = unsafe { libc::geteuid() };
    meta.is_dir() && shared(meta.uid(), meta.gid(), meta.mode(), me) || ruled(file)
}

/// Whether this file or folder has rules of its own. Also if nobody can say.
#[cfg(target_os = "linux")]
fn ruled(file: &File) -> bool {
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
fn ruled(file: &File) -> bool {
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

    #[test]
    fn a_folder_that_only_its_owner_and_root_can_change_is_not_shared() {
        let mine = |mode| shared(501, 20, mode, 501);
        assert_eq!([0o700, 0o755, 0o500].map(mine), [false; 3]);
        // Also with the bit that keeps others from deleting there.
        assert_eq!([0o775, 0o757, 0o777, 0o1777].map(mine), [true; 4]);
        assert!(!shared(0, 0, 0o755, 501));
        assert!(shared(502, 20, 0o755, 501));
        assert_eq!(
            shared(1000, 1000, 0o775, 1000),
            !cfg!(target_os = "linux"),
            "an account's own group"
        );
        assert!(shared(1000, 1000, 0o777, 1000));
    }

    #[test]
    fn only_rules_beside_the_usual_ones_count() {
        let root = tempfile::tempdir().unwrap();
        let (file, folder) = (root.path().join("file"), root.path().join("folder"));
        fs::write(&file, "").unwrap();
        fs::create_dir(&folder).unwrap();
        let top = pin(&root.path().canonicalize().unwrap()).unwrap();
        let inner = folder_in(&top, Path::new("folder")).unwrap();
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
        assert!(ruled(&made));
    }
}
