//! Windows checks for the same private Git store as Unix. Keep the root
//! open without delete sharing. Never follow a junction or restore a file
//! with an altered security descriptor, extra data streams or hard links.
use super::*;
use crate::{
    accounts::others,
    file_metadata::{security_descriptor, verify_windows},
};
use std::os::windows::{
    fs::{MetadataExt as _, OpenOptionsExt as _},
    io::AsRawHandle,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
};

pub(super) fn local(path: &[u8]) -> &Path {
    // The byte strings were checked at both Git boundaries.
    Path::new(std::str::from_utf8(path).expect("checked Windows path"))
}

pub(super) fn metadata_handle(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)?;
    regular(&file)?;
    Ok(file)
}

fn regular(file: &File) -> io::Result<()> {
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid("A rewind cannot follow a link or a junction."));
    }
    Ok(())
}

fn no_links(path: &Path) -> io::Result<()> {
    for part in path.ancestors() {
        if part.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid("A rewind cannot follow a link or a junction."));
        }
    }
    Ok(())
}

pub(super) fn directory(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    no_links(path)?;
    if !others::protected(&metadata_handle(path)?, true)? {
        return Err(invalid(RULED));
    }
    Ok(())
}

pub(super) fn pin(folder: &Path) -> io::Result<Dir> {
    no_links(folder)?;
    if !others::guarded(folder) {
        return Err(invalid(RULED));
    }
    let file = metadata_handle(folder)?;
    if !file.metadata()?.is_dir() {
        return Err(invalid("The workspace moved."));
    }
    Ok(Dir::from_std_file(file))
}

pub(super) fn folder_in(dir: &Dir, name: &Path) -> io::Result<Dir> {
    use cap_std::fs::MetadataExt as _;
    let meta = dir.symlink_metadata(name)?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let child = dir.open_dir(name)?;
    let file = child.try_clone()?.into_std_file();
    regular(&file)?;
    if !others::protected(&file, false)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(child)
}

pub(super) fn open(dir: &Dir, name: &Path) -> io::Result<File> {
    let mut options = cap_std::fs::OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let file = dir.open_with(name, &options)?.into_std();
    if regular(&file).is_err()
        || !file.metadata()?.is_file()
        || verify_windows(&file, &file).is_err()
        || !others::protected(&file, false)?
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

pub(super) fn open_to_others(file: &File, _: Instant) -> bool {
    !others::protected(file, false).unwrap_or(false)
}

pub(super) fn stays(path: &Path, _: Option<&Path>, _: Instant) -> bool {
    no_links(path).is_ok() && others::guarded(path)
}

pub(super) fn private(path: &Path, _: Instant) -> io::Result<bool> {
    Ok(others::guarded(path) && others::protected(&metadata_handle(path)?, true)?)
}

pub(super) fn passes(path: &Path, folder: &Path) -> io::Result<bool> {
    let profile = crate::canonical_path(path)?;
    let folder = crate::simplified_path(folder)
        .to_string_lossy()
        .to_lowercase();
    let profile = crate::simplified_path(&profile)
        .to_string_lossy()
        .to_lowercase();
    Ok(Path::new(&profile).starts_with(&folder))
}

fn identity(dir: &Dir) -> io::Result<(u32, u64)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the directory owns its open handle until after the call.
    if unsafe { GetFileInformationByHandle(dir.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let id = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    Ok((info.dwVolumeSerialNumber, id))
}

pub(super) fn git_in(dir: &Dir, folder: &Path) -> io::Result<Command> {
    let current = Dir::from_std_file(metadata_handle(folder)?);
    if identity(&current)? != identity(dir)? {
        return Err(invalid("The workspace moved."));
    }
    Ok(comparison::quiet(git::git(folder)))
}

pub(super) fn store(dir: &Dir, folder: &Path) -> io::Result<String> {
    let (drive, id) = identity(dir)?;
    Ok(activity::hashed(&folder.join(format!("win-{drive}-{id}"))))
}

pub(super) fn touched(dir: &Dir, path: &[u8]) -> Option<[u64; 2]> {
    let meta = open(dir, local(path)).ok()?.metadata().ok()?;
    let millis = |t: SystemTime| {
        t.duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    };
    Some([millis(meta.modified().ok()?), millis(meta.created().ok()?)])
}

#[derive(Clone, Copy)]
pub(super) struct Rights {
    pub mode: u32,
    descriptor: [u8; 32],
}

impl Rights {
    pub const USUAL: Self = Self {
        mode: 0o755,
        descriptor: [0; 32],
    };
    pub fn of(file: &File) -> io::Result<Self> {
        use sha2::{Digest, Sha256};
        let words = security_descriptor(file)?;
        let mut hash = Sha256::new();
        for word in words {
            hash.update(word.to_le_bytes());
        }
        Ok(Self {
            mode: if file.metadata()?.is_dir() {
                0o755
            } else {
                0o644
            },
            descriptor: hash.finalize().into(),
        })
    }

    pub fn plain(self, _: u32) -> bool {
        false
    }
    pub fn fingerprint(self) -> String {
        hex(&self.descriptor)
    }
}

pub(super) fn note_rights(modes: &mut Vec<u8>, path: &[u8], rights: Rights) {
    modes.extend(rights.fingerprint().bytes());
    modes.push(b' ');
    modes.extend(path);
    modes.push(0);
}

pub(super) fn descriptors(bytes: &[u8]) -> BTreeMap<Vec<u8>, String> {
    paths(bytes)
        .filter_map(|row| {
            if row.get(64) != Some(&b' ') {
                return None;
            }
            Some((
                row[65..].to_owned(),
                std::str::from_utf8(&row[..64]).ok()?.to_owned(),
            ))
        })
        .collect()
}
