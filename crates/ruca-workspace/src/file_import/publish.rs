//! An exclusive, handle-relative rename. The caller owns and verifies the source entry.
use cap_std::fs::Dir;
use std::io;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn move_new(
    _file: &std::fs::File,
    from_dir: &Dir,
    from: &str,
    to_dir: &Dir,
    to: &str,
) -> io::Result<()> {
    Ok(rustix::fs::renameat_with(
        from_dir,
        from,
        to_dir,
        to,
        rustix::fs::RenameFlags::NOREPLACE,
    )?)
}

#[cfg(windows)]
pub fn move_new(
    file: &std::fs::File,
    _from_dir: &Dir,
    _from: &str,
    to_dir: &Dir,
    to: &str,
) -> io::Result<()> {
    use std::{mem, os::windows::io::AsRawHandle};
    use windows_sys::{
        Wdk::Storage::FileSystem::{
            FILE_RENAME_INFORMATION, FileRenameInformation, NtSetInformationFile,
        },
        Win32::{Foundation::RtlNtStatusToDosError, System::IO::IO_STATUS_BLOCK},
    };
    let name: Vec<u16> = to.encode_utf16().collect();
    let size = mem::size_of::<FILE_RENAME_INFORMATION>() + name.len() * 2;
    // An aligned, zeroed fixed header followed by our single relative UTF-16 leaf.
    let mut buffer = vec![0usize; size.div_ceil(mem::size_of::<usize>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    unsafe {
        (*info).RootDirectory = to_dir.as_raw_handle();
        (*info).FileNameLength = (name.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            (&raw mut (*info).FileName).cast::<u16>(),
            name.len(),
        );
        // This synchronously opened source has DELETE access; both ends are captured handles.
        let mut completion = IO_STATUS_BLOCK::default();
        let status = NtSetInformationFile(
            file.as_raw_handle(),
            &mut completion,
            info.cast(),
            size as u32,
            FileRenameInformation,
        );
        if status < 0 {
            return Err(io::Error::from_raw_os_error(
                RtlNtStatusToDosError(status) as i32
            ));
        }
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn move_new(_: &std::fs::File, _: &Dir, _: &str, _: &Dir, _: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Exclusive rename unavailable",
    ))
}
