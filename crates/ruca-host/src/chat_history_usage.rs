//! Aggregate length of the host's shared chat SQLite database and its WAL.
//! The total includes bot, run and imported records. Per-chat usage and
//! reclaimable space cannot be inferred from these file lengths.
use crate::shares::{DENIED, Fault, INVALID};
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::fs::{Dir, Metadata};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

const DB: &str = "chats.sqlite3";
const WAL: &str = "chats.sqlite3-wal";
const BUSY: Fault = (
    "chat_history_usage_unavailable",
    "The chat database is unavailable or changing",
);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity {
    device: u64,
    file: u64,
    created: Option<SystemTime>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Length {
    id: Identity,
    bytes: u64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Snapshot {
    database: Option<Length>,
    wal: Option<Length>,
}

fn missing<T>(result: io::Result<T>) -> Result<Option<T>, Fault> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(DENIED),
    }
}

fn reparse(meta: &Metadata) -> bool {
    #[cfg(unix)]
    {
        meta.is_symlink()
    }
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
}

fn profile(path: &Path) -> Result<Option<Dir>, Fault> {
    let Some(meta) = missing(path.symlink_metadata())? else {
        return Ok(None);
    };
    if !meta.is_dir() {
        return Err(DENIED);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(DENIED);
        }
    }
    let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority()).map_err(|_| DENIED)?;
    Ok(Some(dir))
}

fn sessions(path: &Path, root: &Dir) -> Result<Option<Dir>, Fault> {
    let Some(meta) = missing(root.symlink_metadata("sessions"))? else {
        return Ok(None);
    };
    if !meta.is_dir() || reparse(&meta) {
        return Err(DENIED);
    }
    #[cfg(unix)]
    ruca_sessions::existing_owner_directory(&path.join("sessions")).map_err(|_| DENIED)?;
    #[cfg(windows)]
    let _ = path;
    let dir = root.open_dir_nofollow("sessions").map_err(|_| DENIED)?;
    if reparse(&dir.dir_metadata().map_err(|_| DENIED)?) {
        return Err(DENIED);
    }
    Ok(Some(dir))
}

fn directory_id(dir: &Dir) -> Result<Handle, Fault> {
    Handle::from_file(dir.try_clone().map_err(|_| DENIED)?.into_std_file()).map_err(|_| DENIED)
}

fn length(dir: &Dir, name: &str) -> Result<Option<Length>, Fault> {
    // Closing an extra database descriptor on Unix can release another
    // connection's POSIX locks. Use a non-following stat on one fixed leaf.
    let Some(meta) = missing(dir.symlink_metadata(name))? else {
        return Ok(None);
    };
    if !meta.is_file() || reparse(&meta) {
        return Err(DENIED);
    }
    #[cfg(windows)]
    let meta = {
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        use cap_std::fs::{OpenOptions, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
        let mut opts = OpenOptions::new();
        opts.access_mode(FILE_READ_ATTRIBUTES)
            .follow(FollowSymlinks::No);
        dir.open_with(name, &opts)
            .and_then(|f| f.metadata())
            .map_err(|_| DENIED)?
    };
    let parent = dir.dir_metadata().map_err(|_| DENIED)?;
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt as Unix;
        let mode = Unix::mode(&meta);
        if Unix::uid(&meta) != Unix::uid(&parent) || mode & 0o400 == 0 || mode & 0o022 != 0 {
            return Err(DENIED);
        }
    }
    if !meta.is_file()
        || reparse(&meta)
        || meta.nlink() != 1
        || meta.dev() != parent.dev()
        || meta.ino() == 0
    {
        return Err(DENIED);
    }
    Ok(Some(Length {
        id: Identity {
            device: meta.dev(),
            file: meta.ino(),
            created: meta.created().ok().map(|t| t.into_std()),
        },
        bytes: meta.len(),
    }))
}

#[derive(Default)]
struct Access {
    wal: Option<Identity>,
    revoked: bool,
}

struct Selection {
    path: PathBuf,
    profile: Option<Dir>,
    sessions: Option<Dir>,
    original: Option<Identity>,
    access: Mutex<Access>,
}

impl Selection {
    fn check(&self) -> Result<(), Fault> {
        match (&self.profile, profile(&self.path)?) {
            (None, None) => return Ok(()),
            (Some(saved), Some(now)) if directory_id(saved)? == directory_id(&now)? => {
                match (&self.sessions, sessions(&self.path, saved)?) {
                    (None, None) => return Ok(()),
                    (Some(pin), Some(current)) if directory_id(pin)? == directory_id(&current)? => {
                        return Ok(());
                    }
                    _ => (),
                }
            }
            _ => (),
        }
        Err(DENIED)
    }

    fn sample(&self) -> Result<Snapshot, Fault> {
        self.check()?;
        let Some(dir) = &self.sessions else {
            return Ok(Snapshot::default());
        };
        let database = length(dir, DB)?;
        let wal = if database.is_some() {
            length(dir, WAL)?
        } else {
            None
        };
        Ok(Snapshot { database, wal })
    }

    fn measure(&self, access: &mut Access) -> Result<u64, Fault> {
        for _ in 0..3 {
            let a = self.sample()?;
            let b = self.sample()?;
            self.check()?;
            if a.database.map(|v| v.id) != self.original
                || b.database.map(|v| v.id) != self.original
            {
                return Err(DENIED);
            }
            // A real checkpoint can remove the WAL. A direct substitution
            // under an existing name needs a fresh owner approval.
            if let Some(id) = access.wal
                && [a.wal, b.wal].into_iter().flatten().any(|v| v.id != id)
            {
                return Err(DENIED);
            }
            if a != b {
                continue;
            }
            access.wal = a.wal.map(|wal| wal.id);
            return a
                .database
                .map_or(0, |d| d.bytes)
                .checked_add(a.wal.map_or(0, |w| w.bytes))
                .filter(|n| *n <= 9_007_199_254_740_991)
                .ok_or(BUSY);
        }
        Err(BUSY)
    }
}

pub(super) struct Grant(Option<Selection>);
impl Grant {
    pub(super) fn enabled(&self) -> bool {
        self.0
            .as_ref()
            .is_some_and(|selection| selection.access.lock().is_ok_and(|access| !access.revoked))
    }
    pub(super) fn open(path: &Path, enabled: bool) -> anyhow::Result<Self> {
        if !enabled {
            return Ok(Self(None));
        }
        anyhow::ensure!(path.is_absolute(), "Select a local host profile");
        let capture = || -> Result<Selection, Fault> {
            let profile = profile(path)?;
            let sessions = profile
                .as_ref()
                .map(|root| sessions(path, root))
                .transpose()?
                .flatten();
            let mut selection = Selection {
                path: path.to_owned(),
                profile,
                sessions,
                original: None,
                access: Mutex::default(),
            };
            let initial = selection.sample()?;
            selection.original = initial.database.map(|v| v.id);
            selection.access.get_mut().map_err(|_| BUSY)?.wal = initial.wal.map(|v| v.id);
            selection.check()?;
            Ok(selection)
        };
        Ok(Self(Some(capture().map_err(|_| {
            anyhow::anyhow!(
                "Select an unchanged host profile with an ordinary private chat database and WAL"
            )
        })?)))
    }
    pub(super) fn query(&self, p: &Value) -> Result<Value, Fault> {
        let selection = self.0.as_ref().ok_or(DENIED)?;
        if !p.is_null() && p.as_object().is_none_or(|v| !v.is_empty()) {
            return Err(INVALID);
        }
        let mut access = selection.access.lock().map_err(|_| DENIED)?;
        if access.revoked {
            return Err(DENIED);
        }
        match selection.measure(&mut access) {
            Ok(bytes) => Ok(json!({"bytes":bytes})),
            Err(fault) => {
                if fault == DENIED {
                    access.revoked = true
                }
                Err(fault)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn missing_profile_or_database_is_zero_without_creating_anything() -> anyhow::Result<()> {
        let tmp = tempdir()?;
        let path = tmp.path().join("absent");
        let off = Grant::open(&path, false)?;
        assert!(!off.enabled());
        assert_eq!(off.query(&json!({})), Err(DENIED));
        let usage = Grant::open(&path, true)?;
        assert_eq!(usage.query(&Value::Null), Ok(json!({"bytes":0})));
        assert!(!path.exists());
        fs::create_dir(&path)?;
        let usage = Grant::open(&path, true)?;
        assert_eq!(usage.query(&json!({})), Ok(json!({"bytes":0})));
        assert!(fs::read_dir(&path)?.next().is_none());
        ruca_sessions::Store::at(&path)?;
        let usage = Grant::open(&path, true)?;
        assert_eq!(usage.query(&json!({})), Ok(json!({"bytes":0})));
        let root = path.join("sessions");
        assert!(fs::read_dir(&root)?.next().is_none());
        fs::write(root.join(DB), b"new database")?;
        assert_eq!(usage.query(&json!({})), Err(DENIED));
        Ok(())
    }

    #[test]
    fn observes_logical_lengths_and_checkpoint_without_opening_sqlite() -> anyhow::Result<()> {
        let tmp = tempdir()?;
        ruca_sessions::Store::at(tmp.path())?;
        let root = tmp.path().join("sessions");
        // Inert byte fixtures also prove that inspection does not initialize
        // a schema or require the host to be a SQLite reader.
        fs::write(root.join(DB), b"abcde")?;
        fs::write(root.join("chats.sqlite3-shm"), [1; 100])?;
        fs::write(root.join("unrelated.sqlite3"), [2; 100])?;
        let usage = Grant::open(tmp.path(), true)?;
        let get = || usage.query(&json!({}));
        assert_eq!(get(), Ok(json!({"bytes":5})));
        fs::write(root.join(WAL), b"1234567")?;
        assert_eq!(get(), Ok(json!({"bytes":12})));
        fs::write(root.join(WAL), b"1")?;
        assert_eq!(get(), Ok(json!({"bytes":6})));
        fs::remove_file(root.join(WAL))?;
        assert_eq!(get(), Ok(json!({"bytes":5})));
        assert_eq!(fs::read(root.join(DB))?, b"abcde");
        assert_eq!(fs::read_dir(root)?.count(), 3);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn replaced_or_linked_database_and_wal_revoke_the_original_grant() -> anyhow::Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        for leaf in [DB, WAL] {
            let tmp = tempdir()?;
            ruca_sessions::Store::at(tmp.path())?;
            let root = tmp.path().join("sessions");
            fs::write(root.join(DB), b"abc")?;
            fs::write(root.join(WAL), b"log")?;
            let saved = root.join("original");
            let file = root.join(leaf);
            let usage = Grant::open(tmp.path(), true)?;
            fs::rename(&file, &saved)?;
            fs::copy(&saved, &file)?;
            assert_eq!(usage.query(&json!({})), Err(DENIED));
            assert!(!usage.enabled());
            fs::remove_file(&file)?;
            fs::rename(&saved, &file)?;
            assert_eq!(usage.query(&json!({})), Err(DENIED));
            let usage = Grant::open(tmp.path(), true)?;
            fs::rename(&file, &saved)?;
            symlink(&saved, &file)?;
            assert_eq!(usage.query(&json!({})), Err(DENIED));
            assert!(Grant::open(tmp.path(), true).is_err());
            fs::remove_file(&file)?;
            fs::hard_link(&saved, &file)?;
            assert!(Grant::open(tmp.path(), true).is_err());
            fs::remove_file(&saved)?;
            let usage = Grant::open(tmp.path(), true)?;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o000))?;
            assert_eq!(usage.query(&json!({})), Err(DENIED));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn scope_follows_neither_a_substituted_directory_nor_a_profile_link() -> anyhow::Result<()> {
        use std::os::unix::fs::symlink;
        let tmp = tempdir()?;
        let path = tmp.path().join("profile");
        let other = tmp.path().join("other");
        ruca_sessions::Store::at(&path)?;
        ruca_sessions::Store::at(&other)?;
        fs::write(path.join("sessions").join(DB), b"test")?;
        fs::write(other.join("sessions").join(DB), b"other")?;
        let usage = Grant::open(&path, true)?;
        fs::rename(path.join("sessions"), tmp.path().join("saved"))?;
        symlink(other.join("sessions"), path.join("sessions"))?;
        assert_eq!(usage.query(&Value::Null), Err(DENIED));
        assert!(Grant::open(&path, true).is_err());
        let alias = tmp.path().join("alias");
        symlink(&other, &alias)?;
        assert!(Grant::open(&alias, true).is_err());
        let usage = Grant::open(&other, true)?;
        fs::rename(&other, tmp.path().join("previous"))?;
        ruca_sessions::Store::at(&other)?;
        assert_eq!(usage.query(&Value::Null), Err(DENIED));
        Ok(())
    }
}
