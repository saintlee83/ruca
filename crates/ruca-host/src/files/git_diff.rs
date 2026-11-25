//! A missing path is a valid diff side. Access errors must never be reported as deletions.
use super::{
    DENIED, Fault, INVALID, UNREADABLE, bounded_bytes, check_child, create, dir_id, regular,
    valid_edit_name,
};
use crate::shares::Share;
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use ruca_workspace::Store;
use same_file::Handle;
use std::io::ErrorKind;

pub(crate) fn read_diff_file(
    store: &Store,
    share: &Share,
    path: &str,
    limit: usize,
) -> Result<Option<Vec<u8>>, Fault> {
    let parts: Vec<_> = path.split('/').collect();
    if parts.iter().any(|name| !valid_edit_name(name)) {
        return Err(INVALID);
    }
    let (name, parents) = parts.split_last().ok_or(INVALID)?;
    let parent = || -> Result<Option<Dir>, Fault> {
        create::check_root(share)?;
        let (_, nested) = share.active(store)?;
        let blocked = nested
            .iter()
            .map(Handle::from_path)
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(|_| DENIED)?;
        let mut dir = share.root.try_clone().map_err(|_| UNREADABLE)?;
        if super::private_stage(&dir)? {
            return Err(DENIED);
        }
        for part in parents {
            dir = match dir.open_dir_nofollow(part) {
                Ok(child) => child,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(_) => return Err(UNREADABLE),
            };
            #[cfg(windows)]
            create::reject_reparse(&dir)?;
            check_child(&dir, &blocked, &[])?;
        }
        Ok(Some(dir))
    };
    let Some(dir) = parent()? else {
        return Ok(None);
    };
    match dir.symlink_metadata(name) {
        Ok(meta) if meta.is_file() => {
            #[cfg(windows)]
            {
                use cap_std::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err(DENIED);
                }
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        _ => return Err(UNREADABLE),
    }
    let file = regular(&dir, name, false)?;
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        if file.metadata().map_err(|_| UNREADABLE)?.file_attributes() & 0x400 != 0 {
            return Err(DENIED);
        }
    }
    let bytes = bounded_bytes(file, limit)?;
    if dir_id(&parent()?.ok_or(DENIED)?)? != dir_id(&dir)? {
        return Err(DENIED);
    }
    Ok(Some(bytes))
}
