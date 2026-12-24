use std::{fs::File, io};

/// Image types identifiable from the short headers accepted for inline chat images.
pub fn inline_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

pub fn preserve(source: &File, destination: &cap_std::fs::File) -> io::Result<()> {
    let destination = destination.try_clone()?.into_std();
    let source_meta = source.metadata()?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::MetadataExt;
        let dest_meta = destination.metadata()?;
        if source_meta.nlink() != 1 || source_meta.mode() & 0o6000 != 0 {
            return Err(io::Error::other(
                "An atomic save cannot preserve this file's special permissions or hard links.",
            ));
        }
        if (source_meta.uid() != dest_meta.uid() || source_meta.gid() != dest_meta.gid())
            && unsafe {
                libc::fchown(
                    destination.as_raw_fd(),
                    source_meta.uid(),
                    source_meta.gid(),
                )
            } != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    destination.set_permissions(source_meta.permissions())?;
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // Both descriptors stay open throughout this metadata-only copy.
        if unsafe {
            libc::fcopyfile(
                source.as_raw_fd(),
                destination.as_raw_fd(),
                std::ptr::null_mut(),
                libc::COPYFILE_ACL | libc::COPYFILE_XATTR,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(target_os = "linux")]
    {
        use xattr::FileExt;
        let names = match source.list_xattr() {
            Ok(names) => names,
            Err(err) if err.raw_os_error() == Some(libc::ENOTSUP) => return Ok(()),
            Err(err) => return Err(err),
        };
        for name in names {
            if name == "security.capability" {
                return Err(io::Error::other(
                    "Cannot save a file with elevated capabilities.",
                ));
            }
            let value = source
                .get_xattr(&name)?
                .ok_or_else(|| io::Error::other("File attributes changed during save."))?;
            if destination.get_xattr(&name)?.as_deref() != Some(&value) {
                destination.set_xattr(&name, &value)?;
            }
        }
        for name in destination.list_xattr()? {
            if source.get_xattr(&name)?.is_none() {
                destination.remove_xattr(name)?;
            }
        }
    }
    #[cfg(windows)]
    windows::verify(source, &destination)?;
    Ok(())
}

#[cfg(windows)]
pub(crate) use windows::has_own_rules;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{
        ERROR_HANDLE_EOF, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED,
    };
    use windows_sys::Win32::Security::{
        ACE_HEADER, DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetAce,
        GetKernelObjectSecurity, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
        INHERITED_ACE, OWNER_SECURITY_INFORMATION, SE_DACL_PROTECTED,
    };
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_NORMAL, FileStreamInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx,
    };
    use windows_sys::Win32::System::SystemServices::FILE_NAMED_STREAMS;

    fn security_descriptor(file: &File) -> io::Result<Vec<u32>> {
        let flags =
            DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION;
        let mut length = 0;
        // First ask Windows for the required self-relative descriptor length.
        unsafe {
            GetKernelObjectSecurity(
                file.as_raw_handle(),
                flags,
                std::ptr::null_mut(),
                0,
                &mut length,
            )
        };
        if io::Error::last_os_error().raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
            || length == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut bytes = vec![0u32; length.div_ceil(4) as usize];
        if unsafe {
            GetKernelObjectSecurity(
                file.as_raw_handle(),
                flags,
                bytes.as_mut_ptr().cast(),
                length,
                &mut length,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(bytes)
    }

    /// Whether the access rules of this file or folder are more, or fewer, than those that its
    /// folder gives to all that is in it.
    pub fn has_own_rules(file: &File) -> io::Result<bool> {
        let mut descriptor = security_descriptor(file)?;
        let descriptor = descriptor.as_mut_ptr().cast();
        let (mut control, mut revision) = (0, 0);
        let (mut present, mut defaulted) = (0, 0);
        let mut rules = std::ptr::null_mut();
        // The descriptor lives until the end, and what is read from it points into it.
        unsafe {
            if GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) == 0
                || GetSecurityDescriptorDacl(descriptor, &mut present, &mut rules, &mut defaulted)
                    == 0
            {
                return Err(io::Error::last_os_error());
            }
            if control & SE_DACL_PROTECTED != 0 {
                return Ok(true);
            }
            if present == 0 || rules.is_null() {
                return Ok(false);
            }
            for at in 0..(*rules).AceCount {
                let mut rule = std::ptr::null_mut();
                if GetAce(rules, at.into(), &mut rule) == 0 {
                    return Err(io::Error::last_os_error());
                }
                if u32::from((*rule.cast::<ACE_HEADER>()).AceFlags) & INHERITED_ACE == 0 {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub fn verify(source: &File, destination: &File) -> io::Result<()> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(source.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.nNumberOfLinks != 1
            || info.dwFileAttributes & !(FILE_ATTRIBUTE_ARCHIVE | FILE_ATTRIBUTE_NORMAL) != 0
            || security_descriptor(source)? != security_descriptor(destination)?
        {
            return Err(io::Error::other(
                "An atomic save cannot preserve this file's access rules, attributes or hard links.",
            ));
        }
        // A single default stream fits in this buffer. A nonzero next offset denotes another stream.
        let mut streams = [0u64; 64];
        if unsafe {
            GetFileInformationByHandleEx(
                source.as_raw_handle(),
                FileStreamInfo,
                streams.as_mut_ptr().cast(),
                std::mem::size_of_val(&streams) as u32,
            )
        } == 0
        {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ERROR_HANDLE_EOF as i32) {
                // Filesystems without named streams may reject FileStreamInfo. Require the
                // volume hosting this exact handle to confirm that there are no streams to lose.
                let mut flags = 0;
                let unsupported = err.raw_os_error().is_some_and(|code| {
                    matches!(code as u32, ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED)
                });
                if !unsupported
                    || unsafe {
                        GetVolumeInformationByHandleW(
                            source.as_raw_handle(),
                            std::ptr::null_mut(),
                            0,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            &mut flags,
                            std::ptr::null_mut(),
                            0,
                        )
                    } == 0
                    || flags & FILE_NAMED_STREAMS != 0
                {
                    return Err(err);
                }
            }
        } else if streams[0] as u32 != 0 {
            return Err(io::Error::other(
                "Cannot replace a file with additional data streams.",
            ));
        }
        Ok(())
    }
}
