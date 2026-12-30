//! What other users of a Windows computer may change, by its access lists.
use crate::file_metadata::security_descriptor;
use std::{
    ffi::c_void,
    fs::OpenOptions,
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{addr_of, null_mut},
};
use windows_sys::Win32::{
    Foundation::{GENERIC_ALL, GENERIC_WRITE},
    Security::{
        ACCESS_ALLOWED_ACE, GetAce, GetLengthSid, GetSecurityDescriptorDacl,
        GetSecurityDescriptorOwner, GetTokenInformation, INHERIT_ONLY_ACE, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    },
    Storage::FileSystem::{
        DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_DATA, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
    },
    System::{
        SystemServices::{
            ACCESS_ALLOWED_ACE_TYPE, ACCESS_ALLOWED_CALLBACK_ACE_TYPE, ACCESS_DENIED_ACE_TYPE,
            ACCESS_DENIED_CALLBACK_ACE_TYPE, ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE,
            ACCESS_DENIED_OBJECT_ACE_TYPE,
        },
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

/// To put something else in the place of a file or folder, or of what is in it.
const REPLACE: u32 = GENERIC_ALL | DELETE | FILE_DELETE_CHILD | WRITE_DAC | WRITE_OWNER;
/// To write into a file, or to add something to a folder, such as a library beside a program.
const WRITE: u32 = GENERIC_WRITE | FILE_WRITE_DATA | FILE_APPEND_DATA;

/// Whether only this user, the administrators and Windows itself can put something else in the
/// place of `path`, change it or add something beside it. It need not exist, but has no links on
/// the way. What cannot be read counts as open.
pub(crate) fn guarded(path: &Path) -> bool {
    let Ok(user) = user() else {
        return false;
    };
    path.ancestors().enumerate().all(|(above, at)| {
        // Further up others may add folders, as they may on the system's drive.
        let rights = if above < 2 { REPLACE | WRITE } else { REPLACE };
        match access(at) {
            Err(e) if above == 0 && e.kind() == io::ErrorKind::NotFound => true,
            list => list.is_ok_and(|list| only_for(&list, &user, rights).unwrap_or(false)),
        }
    })
}

/// Check the handle already opened by the snapshot worker, not a second
/// object that might have replaced it. Private files must not expose data.
pub(crate) fn protected(file: &std::fs::File, private: bool) -> io::Result<bool> {
    use windows_sys::Win32::{Foundation::GENERIC_READ, Storage::FileSystem::FILE_READ_DATA};
    let read = if private {
        GENERIC_READ | FILE_READ_DATA
    } else {
        0
    };
    only_for(
        &security_descriptor(file)?,
        &user()?,
        REPLACE | WRITE | read,
    )
}

/// The owner and access list of a file, a folder or a link itself.
fn access(path: &Path) -> io::Result<Vec<u32>> {
    let file = OpenOptions::new()
        .access_mode(READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    security_descriptor(&file)
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// An account as Windows stores it, by its authority and numbers.
fn account(authority: u8, numbers: &[u32]) -> Vec<u8> {
    let mut sid = vec![1, numbers.len() as u8, 0, 0, 0, 0, 0, authority];
    sid.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
    sid
}

fn trusted(sid: &[u8], user: &[u8]) -> bool {
    const INSTALLER: [u32; 6] = [
        80, 956008885, 3418522649, 1831038044, 1853292631, 2271478464,
    ];
    // SYSTEM, the administrators, Windows' own installer, and whoever is the owner.
    let known = [
        account(5, &[18]),
        account(5, &[32, 544]),
        account(5, &INSTALLER),
        account(3, &[4]),
    ];
    sid == user || known.iter().any(|known| known == sid)
}

/// # Safety
/// `sid` points to a valid SID that lives as long as the answer.
unsafe fn bytes<'a>(sid: *mut c_void) -> &'a [u8] {
    unsafe { std::slice::from_raw_parts(sid.cast(), GetLengthSid(sid) as usize) }
}

fn user() -> io::Result<Vec<u8>> {
    // SAFETY: the token is owned here, and Windows says how large the buffer has to be.
    unsafe {
        let mut token = null_mut();
        check(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        let _token = OwnedHandle::from_raw_handle(token);
        let mut size = 0;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut size);
        let mut found = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        let to = found.as_mut_ptr().cast();
        check(GetTokenInformation(token, TokenUser, to, size, &mut size))?;
        Ok(bytes((*found.as_ptr().cast::<TOKEN_USER>()).User.Sid).to_vec())
    }
}

/// Whether nobody else owns what `list` is of, or has one of these rights.
fn only_for(list: &[u32], user: &[u8], rights: u32) -> io::Result<bool> {
    // SAFETY: Windows wrote the descriptor, and all pointers lead into it.
    unsafe {
        let list = list.as_ptr().cast_mut().cast();
        let (mut owner, mut acl) = (null_mut(), null_mut());
        let (mut present, mut defaulted) = (0, 0);
        check(GetSecurityDescriptorOwner(list, &mut owner, &mut defaulted))?;
        check(GetSecurityDescriptorDacl(
            list,
            &mut present,
            &mut acl,
            &mut defaulted,
        ))?;
        // Without a list everybody may do everything.
        if owner.is_null() || present == 0 || acl.is_null() || !trusted(bytes(owner), user) {
            return Ok(false);
        }
        for index in 0..u32::from((*acl).AceCount) {
            let mut entry = null_mut();
            check(GetAce(acl, index, &mut entry))?;
            let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
            let header = (*entry).Header;
            let denies = matches!(
                u32::from(header.AceType),
                ACCESS_DENIED_ACE_TYPE
                    | ACCESS_DENIED_OBJECT_ACE_TYPE
                    | ACCESS_DENIED_CALLBACK_ACE_TYPE
                    | ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE
            );
            if denies
                || u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0
                || (*entry).Mask & rights == 0
            {
                continue;
            }
            let allows = matches!(
                u32::from(header.AceType),
                ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE
            );
            let sid = addr_of!((*entry).SidStart).cast_mut().cast();
            if !allows || !trusted(bytes(sid), user) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::super::gh_login::trusted;
    use crate::canonical_path;
    use std::{fs, io, path::Path, process::Command};

    #[test]
    fn a_program_that_others_can_change_or_replace_is_not_run_unasked() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let top = canonical_path(temp.path())?.join("tools");
        let bin = top.join("bin");
        fs::create_dir_all(&bin)?;
        let gh = bin.join("gh.exe");
        fs::write(&gh, "")?;
        assert!(trusted(&gh, &[]));
        let icacls = |path: &Path, args: &[&str]| {
            let done = Command::new("icacls")
                .arg(path)
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        // Everyone, by the number, as the name depends on the language.
        for (path, right, kept) in [
            (&gh, "RX", true),
            (&gh, "WD", false),
            (&gh, "DE", false),
            (&gh, "WDAC", false),
            (&bin, "RX", true),
            (&bin, "WD", false),
            (&bin, "AD", false),
            (&bin, "DC", false),
            (&top, "AD", true),
            (&top, "DC", false),
            (&top, "WO", false),
        ] {
            icacls(path, &["/grant", &format!("*S-1-1-0:({right})")]);
            assert_eq!(trusted(&gh, &[]), kept, "{} {right}", path.display());
            icacls(path, &["/remove", "*S-1-1-0"]);
            assert!(trusted(&gh, &[]));
        }
        // A folder that hands its rights down to what comes into it.
        icacls(&bin, &["/grant", "*S-1-5-32-545:(OI)(CI)(M)"]);
        assert!(!trusted(&gh, &[]));
        Ok(())
    }
}
