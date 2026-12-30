//! Use only the signed system executables in the actual system directory.
//! Windows may sign an inbox binary through its catalog instead of a file
//! signature. Trust verification never contacts a network service.
use super::registration::{REFUSED, wide};
use anyhow::{Result, ensure};
use std::{
    ffi::OsString,
    fs::File,
    mem::size_of,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Security::{Cryptography::Catalog::*, WinTrust::*},
    Storage::FileSystem::FILE_SHARE_READ,
    System::SystemInformation::GetSystemDirectoryW,
};

pub(super) fn system() -> Result<PathBuf> {
    let mut path = vec![0u16; 32768];
    // SAFETY: the length is exactly the allocated number of UTF-16 units.
    let n = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    ensure!(n > 0 && n < path.len(), REFUSED);
    let dir = PathBuf::from(OsString::from_wide(&path[..n]));
    ensure!(
        dir.is_absolute() && ruca_workspace::canonical_path(&dir)? == dir,
        REFUSED
    );
    Ok(dir)
}

pub(super) fn signed(path: &Path) -> Result<File> {
    ensure!(
        path.symlink_metadata()?.is_file() && ruca_workspace::canonical_path(path)? == path,
        REFUSED
    );
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)?;
    let name = wide(path.as_os_str());
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: name.as_ptr(),
        hFile: file.as_raw_handle(),
        ..Default::default()
    };
    let embedded = WINTRUST_DATA_0 { pFile: &mut info };
    ensure!(
        verify(WTD_CHOICE_FILE, embedded) || catalog(&file, &name),
        REFUSED
    );
    Ok(file)
}

fn verify(which: u32, source: WINTRUST_DATA_0) -> bool {
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: which,
        Anonymous: source,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    // SAFETY: the callers keep all pointers in the specified union arm live
    // until both calls finish, including the matching state cleanup.
    unsafe {
        let status = WinVerifyTrust(null_mut(), &mut action, (&raw mut data).cast());
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(null_mut(), &mut action, (&raw mut data).cast());
        status == 0
    }
}

struct Catalog {
    admin: isize,
    catalog: isize,
}
impl Drop for Catalog {
    fn drop(&mut self) {
        // SAFETY: release successful acquisitions once, before their owner.
        unsafe {
            if self.catalog != 0 {
                CryptCATAdminReleaseCatalogContext(self.admin, self.catalog, 0);
            }
            CryptCATAdminReleaseContext(self.admin, 0);
        }
    }
}

fn catalog(file: &File, name: &[u16]) -> bool {
    let mut admin = 0;
    let mut hash = [0u8; 32];
    let mut len = hash.len() as u32;
    let mut info = CATALOG_INFO {
        cbStruct: size_of::<CATALOG_INFO>() as u32,
        ..Default::default()
    };
    // SAFETY: all strings have terminators, the output length is limited
    // to the hash buffer, and each successful native handle is owned.
    unsafe {
        if CryptCATAdminAcquireContext2(&mut admin, null(), windows_sys::w!("SHA256"), null(), 0)
            == 0
        {
            return false;
        }
        let mut owner = Catalog { admin, catalog: 0 };
        if CryptCATAdminCalcHashFromFileHandle2(
            admin,
            file.as_raw_handle(),
            &mut len,
            hash.as_mut_ptr(),
            0,
        ) == 0
            || len as usize != hash.len()
        {
            return false;
        }
        owner.catalog = CryptCATAdminEnumCatalogFromHash(admin, hash.as_ptr(), len, 0, null_mut());
        if owner.catalog == 0 || CryptCATCatalogInfoFromContext(owner.catalog, &mut info, 0) == 0 {
            return false;
        }
        let tag = wide(hex::encode_upper(hash).as_ref());
        let mut item = WINTRUST_CATALOG_INFO {
            cbStruct: size_of::<WINTRUST_CATALOG_INFO>() as u32,
            pcwszCatalogFilePath: info.wszCatalogFile.as_ptr(),
            pcwszMemberFilePath: name.as_ptr(),
            pcwszMemberTag: tag.as_ptr(),
            hMemberFile: file.as_raw_handle(),
            pbCalculatedFileHash: hash.as_mut_ptr(),
            cbCalculatedFileHash: len,
            hCatAdmin: admin,
            ..Default::default()
        };
        verify(
            WTD_CHOICE_CATALOG,
            WINTRUST_DATA_0 {
                pCatalog: &mut item,
            },
        )
    }
}
