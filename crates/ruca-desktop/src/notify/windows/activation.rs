//! Windows runs the protocol handler with the shell's environment. A private
//! per-user index gives a ticket its profile. That profile must independently
//! confirm the ticket, so an obsolete index cannot select a replacement folder.
use super::super::routes::{LIMIT, WEEK, now};
use crate::{links::Link, open_files::Open};
use ruca_sessions::{Uuid, owner_directory};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const INDEX: &str = "ruca-notification-links";
const RECEIPTS: &str = "notification-links";
const MAX_BYTES: u64 = 128 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    ticket: Uuid,
    at: u64,
    profile: PathBuf,
}

fn entry(dir: &Path, ticket: Uuid) -> PathBuf {
    dir.join(format!("{ticket}.toast"))
}

// Bound both the individual profile and the shared index. This runs only
// on the notifier thread. Leave unrelated files and other temp writes alone.
fn trim(dir: &Path, limit: usize) -> io::Result<()> {
    let mut kept = Vec::new();
    for item in fs::read_dir(dir)?.flatten() {
        let path = item.path();
        if path.extension().is_none_or(|e| e != "toast")
            || path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_none_or(|s| s.len() != 36 || Uuid::parse_str(s).is_err())
            || !item.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        if let Ok(date) = item.metadata().and_then(|m| m.modified()) {
            if date.elapsed().is_ok_and(|age| age.as_secs() >= WEEK) {
                let _ = fs::remove_file(path);
            } else {
                kept.push((date, path));
            }
        }
    }
    // Reserve room for the next ticket.
    if kept.len() >= limit {
        kept.sort_unstable();
        for (_, path) in kept.iter().take(kept.len() + 1 - limit) {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

fn write(dir: &Path, ticket: Uuid, bytes: &[u8]) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.persist_noclobber(entry(dir, ticket))?;
    Ok(())
}

pub(super) fn publish(local: &Path, profile: &Path, ticket: Uuid) -> io::Result<()> {
    let profile = ruca_workspace::canonical_path(profile)?;
    let index = owner_directory(&local.join(INDEX))?;
    let receipts = owner_directory(&profile.join(RECEIPTS))?;
    let bytes = serde_json::to_vec(&Binding {
        ticket,
        at: now(),
        profile,
    })?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    trim(&receipts, LIMIT)?;
    trim(&index, LIMIT * 16)?;
    write(&receipts, ticket, &bytes)?;
    write(&index, ticket, &bytes)
}

fn existing(path: &Path) -> io::Result<PathBuf> {
    // A URL cannot create an index, a profile or a receipt directory.
    if !path.is_dir() {
        return Err(io::ErrorKind::NotFound.into());
    }
    owner_directory(path)
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes)
}

/// None leaves an ordinary launch untouched. An unrecognized notification
/// must stop before the ordinary profile or its desktop lock is opened.
pub(super) fn destination(
    open: Option<&Open>,
    local: impl FnOnce() -> Option<PathBuf>,
) -> io::Result<Option<PathBuf>> {
    let Some(Open::Link(Link::Notification(ticket))) = open else {
        return Ok(None);
    };
    let local = local().ok_or(io::ErrorKind::NotFound)?;
    let file = entry(&existing(&local.join(INDEX))?, *ticket);
    let bytes = read(&file)?;
    let binding: Binding = serde_json::from_slice(&bytes)?;
    let profile = binding.profile;
    if binding.ticket != *ticket
        || now().checked_sub(binding.at).is_none_or(|age| age >= WEEK)
        || !profile.is_absolute()
        || ruca_workspace::canonical_path(&profile)? != profile
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let receipt = entry(&existing(&profile.join(RECEIPTS))?, *ticket);
    if read(&receipt)? != bytes {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // Only one activation may claim this binding, even with two simultaneous launches.
    fs::remove_file(receipt)?;
    let _ = fs::remove_file(file);
    Ok(Some(profile))
}

#[cfg(test)]
mod tests;
