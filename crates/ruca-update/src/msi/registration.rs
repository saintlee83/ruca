use super::{DESKTOP, UPGRADE, expected};
use crate::Version;
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS},
    System::ApplicationInstallationAndServicing::*,
    UI::Shell::{CSIDL_LOCAL_APPDATA, SHGFP_TYPE_CURRENT, SHGetFolderPathW},
};

pub(super) const REFUSED: &str =
    "Windows could not verify this Ruca installation. Save the installer and review it manually.";

pub(super) fn wide(path: &OsStr) -> Vec<u16> {
    path.encode_wide().chain(Some(0)).collect()
}

/// Ask Windows itself, never an environment setting supplied by a project.
pub(super) fn local() -> Result<PathBuf> {
    let mut data = [0u16; 260];
    // SAFETY: SHGetFolderPathW expects a MAX_PATH buffer, supplied here.
    let result = unsafe {
        SHGetFolderPathW(
            null_mut(),
            CSIDL_LOCAL_APPDATA as i32,
            null_mut(),
            SHGFP_TYPE_CURRENT as u32,
            data.as_mut_ptr(),
        )
    };
    ensure!(result == 0, REFUSED);
    let len = data.iter().position(|&n| n == 0).context(REFUSED)?;
    let path = PathBuf::from(OsString::from_wide(&data[..len]));
    ensure!(
        path.is_absolute() && ruca_workspace::canonical_path(&path)? == path,
        REFUSED
    );
    Ok(path)
}

/// There must be exactly one related installation. Its desktop component
/// must be installed locally for the current user, at the running path.
pub(super) fn installed(program: &Path) -> Result<String> {
    let expected = local()?.join("Programs/ruca/ruca-desktop.exe");
    ensure!(
        ruca_workspace::simplified_path(program) == expected
            && ruca_workspace::canonical_path(program)? == expected,
        REFUSED
    );
    ruca_sessions::approved_installation(program)?;
    let upgrade = wide(OsStr::new(UPGRADE));
    let component = wide(OsStr::new(DESKTOP));
    let mut id = [0u16; 39];
    let mut other = [0u16; 39];
    let mut path = vec![0u16; 32768];
    let mut n = path.len() as u32;
    let mut version = [0u16; 96];
    let mut len = version.len() as u32;
    // SAFETY: all identifiers are terminated, all output lengths match the
    // buffers, and a null SID with USERUNMANAGED selects the current user.
    unsafe {
        ensure!(
            MsiEnumRelatedProductsW(upgrade.as_ptr(), 0, 0, id.as_mut_ptr()) == ERROR_SUCCESS
                && MsiEnumRelatedProductsW(upgrade.as_ptr(), 0, 1, other.as_mut_ptr())
                    == ERROR_NO_MORE_ITEMS
                && MsiGetComponentPathExW(
                    id.as_ptr(),
                    component.as_ptr(),
                    null(),
                    MSIINSTALLCONTEXT_USERUNMANAGED,
                    path.as_mut_ptr(),
                    &mut n
                ) == INSTALLSTATE_LOCAL
                && MsiGetProductInfoExW(
                    id.as_ptr(),
                    null(),
                    MSIINSTALLCONTEXT_USERUNMANAGED,
                    INSTALLPROPERTY_VERSIONSTRING,
                    version.as_mut_ptr(),
                    &mut len
                ) == ERROR_SUCCESS,
            REFUSED
        );
    }
    ensure!(n < path.len() as u32 && len < version.len() as u32, REFUSED);
    let registered = PathBuf::from(OsString::from_wide(&path[..n as usize]));
    ensure!(
        registered == expected
            && String::from_utf16(&version[..len as usize])? == env!("CARGO_PKG_VERSION"),
        REFUSED
    );
    Ok(String::from_utf16(&id[..38])?)
}

struct Handle(MSIHANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: successful operations returned this unique MSI handle.
        unsafe {
            MsiCloseHandle(self.0);
        }
    }
}

fn field(record: &Handle, column: u32) -> Result<String> {
    let mut output = [0u16; 512];
    let mut length = output.len() as u32;
    // SAFETY: record is live and the length is the buffer capacity in UTF-16.
    let result = unsafe { MsiRecordGetStringW(record.0, column, output.as_mut_ptr(), &mut length) };
    ensure!(
        result == ERROR_SUCCESS && length < output.len() as u32,
        REFUSED
    );
    Ok(String::from_utf16(&output[..length as usize])?)
}

/// A read-only SQL view of the package metadata. Do not start the
/// installer or load its actions while examining the file.
pub(super) fn offered(path: &Path, version: &Version) -> Result<String> {
    let name = wide(path.as_os_str());
    let sql = windows_sys::w!("SELECT \x60Property\x60,\x60Value\x60 FROM \x60Property\x60");
    let mut fields = BTreeMap::new();
    let mut raw = 0;
    // SAFETY: all C strings are terminated. Handles are closed on this
    // thread in reverse lifetime order, including on error.
    unsafe {
        ensure!(
            MsiOpenDatabaseW(name.as_ptr(), MSIDBOPEN_READONLY, &mut raw) == ERROR_SUCCESS,
            REFUSED
        );
        let db = Handle(raw);
        ensure!(
            MsiDatabaseOpenViewW(db.0, sql, &mut raw) == ERROR_SUCCESS,
            REFUSED
        );
        let view = Handle(raw);
        ensure!(MsiViewExecute(view.0, 0) == ERROR_SUCCESS, REFUSED);
        loop {
            let status = MsiViewFetch(view.0, &mut raw);
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            ensure!(status == ERROR_SUCCESS, REFUSED);
            let record = Handle(raw);
            ensure!(fields.len() < 1024, REFUSED);
            fields.insert(field(&record, 1)?, field(&record, 2)?);
        }
    }
    expected(|k| fields.get(k).cloned(), version).context(REFUSED)
}
