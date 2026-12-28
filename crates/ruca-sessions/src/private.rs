use std::{fs, io, path::Path};

/// A file whose lock ends with this.
pub(crate) struct Locked(pub(crate) fs::File);

impl Drop for Locked {
    fn drop(&mut self) {
        // A program that is just being started, by any thread, shares the open file until it runs.
        // Closing ours alone would leave it locked until then.
        let _ = self.0.unlock();
    }
}

/// Acquire a private profile lock without following a link or waiting on another publisher.
pub(crate) fn try_lock(path: &Path, create: bool) -> io::Result<Option<Locked>> {
    let file = ownership_file(path, create)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Locked(file))),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

pub(crate) fn ownership_file(path: &Path, create: bool) -> io::Result<fs::File> {
    let mut options = fs::File::options();
    options.read(true).write(true).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid ownership file",
            ));
        }
    }
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid ownership file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o077 != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Ownership file is not private",
            ));
        }
    }
    Ok(file)
}

#[cfg(unix)]
pub fn directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let result = fs::DirBuilder::new().mode(0o700).create(path);
    if let Err(e) = result
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    existing_directory(path)
}

#[cfg(unix)]
pub fn existing_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = path.symlink_metadata()?;
    let why = if !meta.is_dir() {
        "is not a folder. Move it away"
    } else if meta.uid() != unsafe { libc::geteuid() } {
        "belongs to another user. Give it to yours with chown, or move it away"
    } else if meta.mode() & 0o077 != 0 {
        "is open to other users. Close it to them with chmod 700"
    } else {
        return Ok(());
    };
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} {why}", path.display()),
    ))
}

#[cfg(unix)]
pub fn profile(path: &Path) -> io::Result<std::path::PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    existing_profile(path)
}

#[cfg(unix)]
pub fn existing_profile(path: &Path) -> io::Result<std::path::PathBuf> {
    trusted_ancestors(path, false)
}

#[cfg(unix)]
fn trusted_ancestors(path: &Path, root_owned_leaf: bool) -> io::Result<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let uid = unsafe { libc::geteuid() };
    // A writable ancestor could substitute the session database while a client reconnects.
    let path = path.canonicalize()?;
    for (depth, ancestor) in path.ancestors().enumerate() {
        let m = ancestor.metadata()?;
        let owner_is_trusted = m.uid() == uid || ((depth > 0 || root_owned_leaf) && m.uid() == 0);
        let sticky_ancestor = depth > 0 && m.mode() & 0o1000 != 0;
        if !owner_is_trusted || (m.mode() & 0o022 != 0 && !sticky_ancestor) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} {}",
                    ancestor.display(),
                    if owner_is_trusted {
                        "can be changed by other users. Take that away from them with chmod go-w"
                    } else {
                        "belongs to another user. Give it to yours with chown, or use another folder"
                    }
                ),
            ));
        }
    }
    Ok(path)
}

#[cfg(windows)]
pub fn profile(path: &Path) -> io::Result<std::path::PathBuf> {
    // Persistent control files belong inside the user's profile security boundary.
    let home = dirs::home_dir()
        .ok_or_else(|| io::Error::other("Windows user profile unavailable"))?
        .canonicalize()?;
    if path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session profile path contains '..'",
        ));
    }
    let verify = |p: &Path| -> io::Result<()> {
        if !p.starts_with(&home) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} is outside of your user folder, {}. Ruca keeps its profile only in there",
                    p.display(),
                    home.display()
                ),
            ));
        }
        win::verify_ancestors(p, &home)
    };
    for parent in path.ancestors() {
        if parent.try_exists()? {
            verify(&parent.canonicalize()?)?;
            break;
        }
    }
    fs::create_dir_all(path)?;
    let path = path.canonicalize()?;
    verify(&path)?;
    Ok(path)
}

/// Verify an existing executable and its ancestors without creating files.
pub fn approved_installation(path: &Path) -> io::Result<()> {
    let canonical = path.canonicalize()?;
    if !canonical.is_file() {
        return Err(io::Error::other("Choose an existing executable"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = canonical.metadata()?;
        if m.mode() & 0o111 == 0 || m.mode() & 0o6000 != 0 || m.nlink() != 1 {
            return Err(io::Error::other("Choose a singly linked executable"));
        }
        let parent = canonical
            .parent()
            .ok_or_else(|| io::Error::other("Missing installation directory"))?;
        if parent.metadata()?.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Installation helper directory is writable by another account",
            ));
        }
        trusted_ancestors(&canonical, true)?;
    }
    #[cfg(windows)]
    {
        let home = dirs::home_dir()
            .ok_or_else(|| io::Error::other("Windows user profile unavailable"))?
            .canonicalize()?;
        if !canonical.starts_with(&home)
            || !canonical
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            return Err(io::Error::other(
                "Choose an installed user-profile executable",
            ));
        }
        win::verify_ancestors(&canonical, &home)?;
        if file_link_count(&fs::File::open(&canonical)?)? != 1 {
            return Err(io::Error::other("Choose a singly linked executable"));
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn file_link_count(f: &fs::File) -> io::Result<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.nNumberOfLinks)
}
// Both entries are allow ACEs with the same rights, so their order is immaterial.
#[cfg(any(windows, test))]
fn matches_private_aces(actual: &[&[u8]], desired: &[&[u8]]) -> bool {
    match (actual, desired) {
        ([first, second], [owner, system]) => {
            (first == owner && second == system) || (first == system && second == owner)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::matches_private_aces;

    #[test]
    fn private_acl_requires_the_exact_two_expected_aces_in_either_order() {
        let owner: &[u8] = &[0, 3, 0xff, 1];
        let system: &[u8] = &[0, 3, 0xff, 2];
        let expected = [owner, system];
        assert!(matches_private_aces(&expected, &expected));
        assert!(matches_private_aces(&[system, owner], &expected));
        assert!(matches_private_aces(&[system, system], &[system, system]));
        for invalid in [
            &[][..],
            &[owner],
            &[owner, system, owner],
            &[owner, owner],
            &[system, system],
            &[owner, &[0, 3, 0xff, 9]],
            &[&[0, 0, 0xff, 1], system],
            &[owner, &[0, 3, 0x01, 2]],
            &[&[1, 3, 0xff, 1], system],
        ] {
            assert!(!matches_private_aces(invalid, &expected));
        }
    }
}

#[cfg(windows)]
pub use win::{directory, existing_directory};

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::{
        ffi::OsStrExt,
        fs::MetadataExt,
        io::{FromRawHandle, OwnedHandle},
    };
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{Authorization::*, *},
        Storage::FileSystem::{CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    struct Local(*mut c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            unsafe {
                LocalFree(self.0);
            }
        }
    }

    fn check(result: i32) -> io::Result<()> {
        if result == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    fn sid_string(sid: PSID) -> io::Result<String> {
        let mut p = null_mut();
        unsafe {
            check(ConvertSidToStringSidW(sid, &mut p))?;
        }
        let _allocation = Local(p.cast());
        let mut n = 0;
        unsafe {
            while *p.add(n) != 0 {
                n += 1;
            }
            Ok(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)))
        }
    }
    fn current_sid() -> io::Result<String> {
        unsafe {
            let mut token = null_mut();
            check(OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY,
                &mut token,
            ))?;
            let _token = OwnedHandle::from_raw_handle(token);
            let mut bytes = 0;
            GetTokenInformation(token, TokenUser, null_mut(), 0, &mut bytes);
            let mut buf = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
            check(GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                bytes,
                &mut bytes,
            ))?;
            sid_string((*(buf.as_ptr().cast::<TOKEN_USER>())).User.Sid)
        }
    }

    /// Even a protected child can be renamed by a user with DELETE_CHILD on its parent.
    pub(super) fn verify_ancestors(path: &Path, home: &Path) -> io::Result<()> {
        use windows_sys::Win32::{
            Foundation::{GENERIC_ALL, GENERIC_WRITE},
            Storage::FileSystem::{
                DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES,
                FILE_WRITE_DATA, FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
            },
            System::SystemServices::{
                ACCESS_ALLOWED_ACE_TYPE, ACCESS_ALLOWED_CALLBACK_ACE_TYPE, ACCESS_DENIED_ACE_TYPE,
                ACCESS_DENIED_CALLBACK_ACE_TYPE, ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE,
                ACCESS_DENIED_OBJECT_ACE_TYPE,
            },
        };
        let user = current_sid()?;
        let trusted =
            |sid: &str| sid == user || matches!(sid, "S-1-5-18" | "S-1-5-32-544" | "S-1-3-4");
        let denied = |p: &Path| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} can be changed by other users. Take that away from them in its security \
                     settings",
                    p.display()
                ),
            )
        };
        let write = GENERIC_ALL
            | GENERIC_WRITE
            | DELETE
            | FILE_APPEND_DATA
            | FILE_DELETE_CHILD
            | FILE_WRITE_DATA
            | FILE_WRITE_ATTRIBUTES
            | FILE_WRITE_EA
            | WRITE_DAC
            | WRITE_OWNER;
        for p in path.ancestors().take_while(|p| p.starts_with(home)) {
            let name: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
            unsafe {
                let (mut owner, mut acl, mut sd) = (null_mut(), null_mut(), null_mut());
                let rc = GetNamedSecurityInfoW(
                    name.as_ptr(),
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                    &mut owner,
                    null_mut(),
                    &mut acl,
                    null_mut(),
                    &mut sd,
                );
                if rc != 0 {
                    return Err(io::Error::from_raw_os_error(rc as i32));
                }
                let _sd = Local(sd);
                if acl.is_null() || !trusted(&sid_string(owner)?) {
                    return Err(denied(p));
                }
                for index in 0..u32::from((*acl).AceCount) {
                    let mut raw = null_mut();
                    check(GetAce(acl, index, &mut raw))?;
                    let ace = &*raw.cast::<ACCESS_ALLOWED_ACE>();
                    let kind = u32::from(ace.Header.AceType);
                    if u32::from(ace.Header.AceFlags) & INHERIT_ONLY_ACE != 0
                        || ace.Mask & write == 0
                        || matches!(
                            kind,
                            ACCESS_DENIED_ACE_TYPE
                                | ACCESS_DENIED_OBJECT_ACE_TYPE
                                | ACCESS_DENIED_CALLBACK_ACE_TYPE
                                | ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE
                        )
                    {
                        continue;
                    }
                    if !matches!(
                        kind,
                        ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE
                    ) {
                        return Err(denied(p));
                    }
                    let sid = std::ptr::addr_of!(ace.SidStart).cast_mut().cast();
                    if !trusted(&sid_string(sid)?) {
                        return Err(denied(p));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn directory(path: &Path) -> io::Result<()> {
        verify_private_directory(path, true)
    }
    pub fn existing_directory(path: &Path) -> io::Result<()> {
        verify_private_directory(path, false)
    }
    fn verify_private_directory(path: &Path, create: bool) -> io::Result<()> {
        let sid = current_sid()?;
        let sddl: Vec<u16> = format!("O:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)\0")
            .encode_utf16()
            .collect();
        let wide = path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        unsafe {
            let mut descriptor = null_mut();
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ))?;
            let _desired = Local(descriptor);
            let attrs = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            if create && CreateDirectoryW(wide.as_ptr(), &attrs) == 0 {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::AlreadyExists {
                    return Err(err);
                }
            }
            let meta = path.symlink_metadata()?;
            if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(io::Error::other(format!(
                    "{} is not a folder. Move it away",
                    path.display()
                )));
            }
            let open = || {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "{} has another owner or other permissions than Ruca gave it. Give full \
                         control of it to you and SYSTEM, and to nobody else",
                        path.display()
                    ),
                )
            };
            let (mut owner, mut actual_acl, mut actual_sd) = (null_mut(), null_mut(), null_mut());
            let code = GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut actual_acl,
                null_mut(),
                &mut actual_sd,
            );
            if code != 0 {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            let _actual = Local(actual_sd);
            let (mut present, mut desired_acl, mut defaulted) = (0, null_mut(), 0);
            check(GetSecurityDescriptorDacl(
                descriptor,
                &mut present,
                &mut desired_acl,
                &mut defaulted,
            ))?;
            if sid_string(owner)? != sid
                || actual_acl.is_null()
                || desired_acl.is_null()
                || (*desired_acl).AceCount != 2
                || (*actual_acl).AceCount != (*desired_acl).AceCount
            {
                return Err(open());
            }
            let entries = |acl: *mut ACL| -> io::Result<[&[u8]; 2]> {
                let mut result: [&[u8]; 2] = [&[]; 2];
                for (index, entry) in result.iter_mut().enumerate() {
                    let mut ace = null_mut();
                    check(GetAce(acl, index as u32, &mut ace))?;
                    *entry = std::slice::from_raw_parts(
                        ace.cast::<u8>(),
                        usize::from((*ace.cast::<ACE_HEADER>()).AceSize),
                    );
                }
                Ok(result)
            };
            if !matches_private_aces(&entries(actual_acl)?, &entries(desired_acl)?) {
                return Err(open());
            }
        }
        Ok(())
    }
}
