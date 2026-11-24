//! Metadata-only accounting for Codex rollouts in an operator-selected home.
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::fs::{Dir, Metadata, ReadDir};
use serde::Serialize;
use std::{
    collections::HashSet,
    ffi::OsStr,
    io,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Usage {
    pub bytes: u64,
    pub rollouts: u64,
    pub complete: bool,
}

type Id = (u64, u64);

fn id(meta: &Metadata) -> Id {
    (meta.dev(), meta.ino())
}

fn link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        return meta.file_attributes() & 0x400 != 0;
    }
    #[cfg(unix)]
    meta.is_symlink()
}

fn history_folder(name: &OsStr) -> bool {
    matches!(
        name.to_str(),
        Some("sessions" | "archived_sessions" | ".orca-set-aside-rollouts")
    ) || name.as_encoded_bytes().ends_with(b".orca-profile-merge")
}

fn rollout(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    let Some(rest) = name.strip_prefix("rollout-") else {
        return false;
    };
    if rest.contains(['\r', '\n', '\u{2028}', '\u{2029}']) {
        return false;
    }
    rest.ends_with(".jsonl")
        || rest.ends_with(".jsonl.zst")
        || rest
            .rsplit_once(".jsonl.orca-legacy-copy.")
            .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(unix)]
fn file_size(meta: Metadata, _: &Dir, _: &OsStr) -> io::Result<Option<(Id, u64)>> {
    use cap_std::fs::MetadataExt as UnixMetadata;
    Ok(Some((
        id(&meta),
        UnixMetadata::blocks(&meta).saturating_mul(512),
    )))
}

#[cfg(windows)]
fn file_size(_: Metadata, dir: &Dir, name: &OsStr) -> io::Result<Option<(Id, u64)>> {
    use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
    use cap_std::fs::{OpenOptions, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
    let mut opts = OpenOptions::new();
    opts.access_mode(FILE_READ_ATTRIBUTES)
        .follow(FollowSymlinks::No);
    let meta = dir.open_with(name, &opts)?.metadata()?;
    Ok((meta.is_file() && !link(&meta)).then(|| (id(&meta), meta.len())))
}

struct Folder {
    dir: Dir,
    path: PathBuf,
    identity: Id,
    entries: ReadDir,
    found: Vec<(Id, u64)>,
}

impl Folder {
    fn new(dir: Dir, path: PathBuf) -> io::Result<Self> {
        let meta = dir.dir_metadata()?;
        if !meta.is_dir() || link(&meta) {
            return Err(io::Error::other("History directory changed"));
        }
        Ok(Self {
            identity: id(&meta),
            entries: dir.entries()?,
            dir,
            path,
            found: Vec::new(),
        })
    }

    fn current(&self, home: &Dir) -> io::Result<bool> {
        let mut dir = home.try_clone()?;
        for name in &self.path {
            dir = dir.open_dir_nofollow(name)?;
            if link(&dir.dir_metadata()?) {
                return Ok(false);
            }
        }
        Ok(id(&dir.dir_metadata()?) == self.identity)
    }
}

fn measure_with(home: &Dir, cancelled: &AtomicBool, budget: usize, deadline: Instant) -> Usage {
    let mut result = Usage {
        bytes: 0,
        rollouts: 0,
        complete: true,
    };
    let mut folders = HashSet::new();
    let mut files = HashSet::new();
    let Ok(root) = home
        .try_clone()
        .and_then(|dir| Folder::new(dir, PathBuf::new()))
    else {
        result.complete = false;
        return result;
    };
    folders.insert(root.identity);
    let mut stack = vec![root];
    let mut scanned = 0;
    while let Some(folder) = stack.last_mut() {
        if cancelled.load(Ordering::Relaxed) {
            result.complete = false;
            return result;
        }
        let stopped = scanned >= budget || Instant::now() >= deadline;
        if stopped {
            result.complete = false;
        }
        let entry = if stopped { None } else { folder.entries.next() };
        let Some(entry) = entry else {
            let finished = stack.pop().unwrap();
            if !finished.current(home).unwrap_or(false) {
                result.complete = false;
                continue;
            }
            for (key, bytes) in finished.found {
                if key.1 == 0 || files.insert(key) {
                    result.rollouts += 1;
                    result.bytes = result.bytes.saturating_add(bytes);
                }
            }
            continue;
        };
        scanned += 1;
        let child = entry.and_then(|item| {
            let name = item.file_name();
            let at_home = folder.path.as_os_str().is_empty();
            if at_home && !history_folder(&name) {
                return Ok(None);
            }
            let meta = folder.dir.symlink_metadata(&name)?;
            if link(&meta) {
                if at_home {
                    result.complete = false;
                }
                return Ok(None);
            }
            if meta.is_dir() {
                let child =
                    Folder::new(folder.dir.open_dir_nofollow(&name)?, folder.path.join(name))?;
                if child.identity.1 != 0 && !folders.insert(child.identity) {
                    return Ok(None);
                }
                return Ok(Some(child));
            }
            if !at_home
                && meta.is_file()
                && rollout(&name)
                && let Some(row) = file_size(meta, &folder.dir, &name)?
            {
                folder.found.push(row);
            }
            Ok(None)
        });
        match child {
            Ok(Some(next)) => stack.push(next),
            Ok(None) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => result.complete = false,
        }
    }
    result
}

pub fn measure(home: &Dir, cancelled: &AtomicBool) -> Usage {
    measure_with(
        home,
        cancelled,
        4_000_000,
        Instant::now() + Duration::from_secs(60),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn measures_rollouts_once_and_preserves_partial_results() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        for name in [
            "sessions",
            "archived_sessions",
            ".orca-set-aside-rollouts",
            "sessions.123.orca-profile-merge",
            "unrelated",
        ] {
            fs::create_dir(path.join(name))?;
        }
        let file = path.join("sessions/rollout-with-data.jsonl");
        fs::write(&file, b"one")?;
        fs::hard_link(
            &file,
            path.join("archived_sessions/rollout-alias.jsonl.zst"),
        )?;
        for name in [
            ".orca-set-aside-rollouts/rollout-two.jsonl.orca-legacy-copy.2",
            "sessions.123.orca-profile-merge/rollout-three.jsonl.zst",
        ] {
            fs::write(path.join(name), b"x")?;
        }
        for name in [
            "sessions/test.jsonl",
            "sessions/rollout-other.jsonl.tmp",
            "sessions/rollout-other.jsonl.orca-legacy-copy.x",
            "unrelated/rollout-ignored.jsonl",
        ] {
            fs::write(path.join(name), b"excluded")?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(path.join("unrelated"), path.join("sessions/linked"))?;
        let home = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
        let cancelled = AtomicBool::new(false);
        let usage = measure(&home, &cancelled);
        assert!(usage.complete);
        assert_eq!(usage.rollouts, 3);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let expected = [
                file,
                path.join(".orca-set-aside-rollouts/rollout-two.jsonl.orca-legacy-copy.2"),
                path.join("sessions.123.orca-profile-merge/rollout-three.jsonl.zst"),
            ]
            .iter()
            .map(|p| Ok(fs::metadata(p)?.blocks() * 512))
            .sum::<io::Result<u64>>()?;
            assert_eq!(usage.bytes, expected);
        }
        #[cfg(windows)]
        assert_eq!(usage.bytes, 5);
        assert!(
            !measure_with(
                &home,
                &cancelled,
                1,
                Instant::now() + Duration::from_secs(1)
            )
            .complete
        );
        cancelled.store(true, Ordering::Relaxed);
        let stopped = measure(&home, &cancelled);
        assert!(!stopped.complete && stopped.rollouts == 0);
        Ok(())
    }
}
