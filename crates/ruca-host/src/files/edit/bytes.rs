//! Guard an explicitly approved binary replacement by the original file identity, version and SHA.
use super::{Comparison, Dir, Fault, UNREADABLE, replace_existing};
use crate::files::read_baseline::Pin;
use cap_fs_ext::MetadataExt;
use ring::digest::{Context, SHA256};
use ruca_transport::catalog::UPLOAD_MAX_BYTES;
use serde_json::Value;
use std::{
    cell::Cell,
    fs::File,
    io::{Read, Seek, Write},
};
pub(in crate::files) type Key = (u64, u64, Option<cap_std::time::SystemTime>);
pub(in crate::files) fn key(file: &File) -> std::io::Result<Key> {
    let m = cap_std::fs::File::from_std(file.try_clone()?).metadata()?;
    Ok((m.dev(), m.ino(), m.created().ok()))
}
pub(super) fn digest(mut file: &File) -> Result<[u8; 32], Fault> {
    file.rewind().map_err(|_| UNREADABLE)?;
    let mut stream = file.take(UPLOAD_MAX_BYTES + 1);
    let mut hash = Context::new(&SHA256);
    let mut buf = [0u8; 32768];
    let mut total = 0;
    loop {
        let n = stream.read(&mut buf).map_err(|_| UNREADABLE)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > UPLOAD_MAX_BYTES {
            return Err(("file_too_large", "Binary comparison exceeds 50 MiB"));
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finish().as_ref().try_into().unwrap())
}
pub(in crate::files) fn replace(
    dir: &Dir,
    name: &str,
    original: &Pin,
    expected: &str,
    staged: super::staged::Input<'_>,
    recheck: impl Fn() -> Result<(), Fault>,
) -> Result<(Value, Option<Key>), Fault> {
    let target: [u8; 32] = digest(staged.file)?;
    if target.as_slice() != staged.hash
        || staged.file.metadata().map_err(|_| UNREADABLE)?.len() != staged.size
    {
        return Err((
            "upload_hash_mismatch",
            "Staged binary no longer matches the accepted bytes",
        ));
    }
    let installed = Cell::new(None);
    let reply = replace_existing(
        dir,
        name,
        recheck,
        |current| {
            if original != current {
                return Ok(Comparison::Conflict("changed"));
            }
            let version = crate::files::stat::version(current.as_file())?;
            let before = digest(current.as_file())?;
            let hex = before
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            if hex != expected || crate::files::stat::version(current.as_file())? != version {
                return Ok(Comparison::Conflict("changed"));
            }
            if before == target {
                installed.set(Some(key(current.as_file()).map_err(|_| UNREADABLE)?));
                return Ok(Comparison::Identical);
            }
            Ok(Comparison::Replace((before, version)))
        },
        |mut to| {
            let mut src = staged.file;
            src.rewind().map_err(|_| UNREADABLE)?;
            let n =
                std::io::copy(&mut src.take(staged.size + 1), &mut to).map_err(|_| UNREADABLE)?;
            if n != staged.size {
                return Err(UNREADABLE);
            }
            to.flush().map_err(|_| UNREADABLE)?;
            installed.set(Some(
                key(&to.try_clone().map_err(|_| UNREADABLE)?.into_std()).map_err(|_| UNREADABLE)?,
            ));
            Ok(())
        },
        |file, (previous, version)| {
            Ok(digest(file)? == previous && crate::files::stat::version(file)? == version)
        },
    )?;
    // ReplaceFileW gives the selected file the previous creation time.
    // Record that final timestamp while retaining the staged file identity.
    #[cfg(windows)]
    if let Some((device, inode, _)) = installed.get()
        && reply["unchanged"] != true
    {
        let file = crate::files::single_regular(dir, name, false)?.into_std();
        let actual = key(&file).map_err(|_| UNREADABLE)?;
        if (actual.0, actual.1) != (device, inode) || digest(&file)? != target {
            return Err((
                "file_save_unverified",
                "Read the installed file before retrying",
            ));
        }
        installed.set(Some(actual));
    }
    Ok((reply, installed.get()))
}
