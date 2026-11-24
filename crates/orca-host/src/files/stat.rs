use super::{Dir, Fault, UNREADABLE};
use cap_std::fs::Metadata;
use serde_json::{Value, json};
use std::time::UNIX_EPOCH;

pub(super) fn millis(ns: i128) -> f64 {
    ns.div_euclid(1_000_000_000) as f64 * 1000.0 + ns.rem_euclid(1_000_000_000) as f64 / 1_000_000.0
}

#[cfg(windows)]
pub(super) fn windows_times(file: &std::fs::File) -> Result<(i128, i128), Fault> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };
    let mut basic = FILE_BASIC_INFO::default();
    // Query change time on the opened object. Windows creation time is a different timestamp.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(UNREADABLE);
    }
    let ns = |ticks: i64| (i128::from(ticks) - 116_444_736_000_000_000) * 100;
    Ok((ns(basic.LastWriteTime), ns(basic.ChangeTime)))
}

#[derive(Eq, PartialEq)]
pub(super) struct Version {
    pub(super) size: u64,
    pub(super) mtime_ns: i128,
    pub(super) ctime_ns: i128,
}

pub(super) fn version(file: &std::fs::File) -> Result<Version, Fault> {
    let metadata = file.metadata().map_err(|_| UNREADABLE)?;
    #[cfg(unix)]
    let (mtime_ns, ctime_ns) = {
        use std::os::unix::fs::MetadataExt;
        let ns = |s: i64, n: i64| i128::from(s) * 1_000_000_000 + i128::from(n);
        (
            ns(metadata.mtime(), metadata.mtime_nsec()),
            ns(metadata.ctime(), metadata.ctime_nsec()),
        )
    };
    #[cfg(windows)]
    let (mtime_ns, ctime_ns) = windows_times(file)?;
    Ok(Version {
        size: metadata.len(),
        mtime_ns,
        ctime_ns,
    })
}

pub(super) fn stat(dir: &Dir, leaf: &str, meta: &Metadata) -> Result<Value, Fault> {
    let modified = meta.modified().map_err(|_| UNREADABLE)?.into_std();
    let mtime = modified
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_else(|e| -(e.duration().as_millis() as i64));
    let mut stat = json!({"size":meta.len(),"isDirectory":meta.is_dir(),"mtime":mtime});
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        let _ = (dir, leaf);
        let ns = i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec());
        stat["ctime"] = json!(millis(ns));
    }
    #[cfg(windows)]
    {
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        use cap_std::fs::{MetadataExt, OpenOptions, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        };
        let handle = if meta.is_dir() {
            dir.try_clone().map(Dir::into_std_file)
        } else {
            let mut options = OpenOptions::new();
            options
                .access_mode(FILE_READ_ATTRIBUTES)
                .follow(FollowSymlinks::No);
            dir.open_with(leaf, &options)
                .map(cap_std::fs::File::into_std)
        };
        // A directory listing can grant basic stat data even when the file ACL denies attributes.
        if let Ok(file) = handle {
            let opened = Metadata::from_file(&file).map_err(|_| UNREADABLE)?;
            if opened.is_dir() != meta.is_dir()
                || opened.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            {
                return Err(UNREADABLE);
            }
            if let Ok((mt, ct)) = windows_times(&file) {
                stat["size"] = json!(opened.len());
                stat["mtime"] = json!((mt / 1_000_000) as i64);
                stat["ctime"] = json!(millis(ct));
            }
        }
    }
    Ok(stat)
}
