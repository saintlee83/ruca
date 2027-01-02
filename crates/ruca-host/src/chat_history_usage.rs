//! Aggregate length of the host's shared chat SQLite database and its WAL.
//! The total includes bot, run and imported records. Per-chat usage and
//! reclaimable space cannot be inferred from these file lengths.
use crate::shares::{DENIED, Fault, INVALID};
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, Metadata, OpenOptions};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

const DB: &str = "chats.sqlite3";
const WAL: &str = "chats.sqlite3-wal";
const SHM: &str = "chats.sqlite3-shm";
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
    index: Option<Length>,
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
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
        let mut opts = OpenOptions::new();
        opts.access_mode(FILE_READ_ATTRIBUTES)
            .follow(FollowSymlinks::No);
        dir.open_with(name, &opts)
            .and_then(|f| f.metadata())
            .map_err(|_| DENIED)?
    };
    checked_length(dir, &meta).map(Some)
}

fn checked_length(dir: &Dir, meta: &Metadata) -> Result<Length, Fault> {
    let parent = dir.dir_metadata().map_err(|_| DENIED)?;
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt as Unix;
        let mode = Unix::mode(meta);
        if Unix::uid(meta) != Unix::uid(&parent) || mode & 0o400 == 0 || mode & 0o022 != 0 {
            return Err(DENIED);
        }
    }
    if !meta.is_file()
        || reparse(meta)
        || meta.nlink() != 1
        || meta.dev() != parent.dev()
        || meta.ino() == 0
    {
        return Err(DENIED);
    }
    Ok(Length {
        id: Identity {
            device: meta.dev(),
            file: meta.ino(),
            created: meta.created().ok().map(|t| t.into_std()),
        },
        bytes: meta.len(),
    })
}

// The last SQLite connection removes both sidecars. Require a new shared
// index as well as a new WAL so replacing only the journal cannot renew
// access. Never open the database or shared index to perform this check:
// closing either descriptor could drop this process's SQLite locks.
fn rotated_wal(dir: &Dir, previous: Option<Identity>, snapshot: Snapshot) -> Result<(), Fault> {
    let wal = snapshot.wal.ok_or(BUSY)?;
    let Some(index) = snapshot.index else {
        return Err(if previous.is_none() { DENIED } else { BUSY });
    };
    if Some(index.id) == previous {
        return Err(DENIED);
    }
    if index.bytes == 0 {
        return Err(BUSY);
    }
    if !index.bytes.is_multiple_of(32 * 1024) {
        return Err(DENIED);
    }
    if wal.bytes == 0 {
        return Ok(());
    }
    if wal.bytes < 56 {
        return Err(BUSY);
    }
    // Check only the WAL and first frame headers, never any page contents.
    // A short or partially appended frame may still have a writer.
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use cap_std::fs::OpenOptionsExt;
        opts.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let mut file = missing(dir.open_with(WAL, &opts))?.ok_or(BUSY)?;
    if checked_length(dir, &file.metadata().map_err(|_| BUSY)?)? != wal {
        return Err(BUSY);
    }
    let mut header = [0_u8; 56];
    file.read_exact(&mut header).map_err(|_| BUSY)?;
    let word = |i: usize| u32::from_be_bytes(header[i..i + 4].try_into().unwrap());
    let page = word(8);
    if !matches!(word(0), 0x377f0682 | 0x377f0683)
        || word(4) != 3_007_000
        || !(512..=65_536).contains(&page)
        || !page.is_power_of_two()
        || word(32) == 0
        || header[16..24] != header[40..48]
    {
        return Err(DENIED);
    }
    if !(wal.bytes - 32).is_multiple_of(u64::from(page) + 24) {
        return Err(BUSY);
    }
    Ok(())
}

#[derive(Default)]
struct Access {
    wal: Option<Identity>,
    index: Option<Identity>,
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
        let index = if wal.is_some() {
            length(dir, SHM)?
        } else {
            None
        };
        Ok(Snapshot {
            database,
            wal,
            index,
        })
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
            if a != b {
                continue;
            }
            let bytes = a
                .database
                .map_or(0, |d| d.bytes)
                .checked_add(a.wal.map_or(0, |w| w.bytes))
                .filter(|n| *n <= 9_007_199_254_740_991)
                .ok_or(BUSY)?;
            if let (Some(old), Some(wal)) = (access.wal, a.wal)
                && old != wal.id
            {
                let result = rotated_wal(self.sessions.as_ref().ok_or(DENIED)?, access.index, a);
                if self.sample()? != a || result == Err(BUSY) {
                    continue;
                }
                result?;
                // SQLite opens a zero-length WAL before its first write.
                // Check the headers once that generation contains data.
                if wal.bytes == 0 {
                    return Ok(bytes);
                }
            }
            // Keep the last generation through a gap as well. A query in
            // that gap must not turn a later substitution into a first WAL.
            if let Some(wal) = a.wal {
                access.wal = Some(wal.id);
                if let Some(index) = a.index {
                    access.index = Some(index.id);
                }
            }
            return Ok(bytes);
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
            let access = selection.access.get_mut().map_err(|_| BUSY)?;
            access.wal = initial.wal.map(|v| v.id);
            access.index = initial.index.map(|v| v.id);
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

/// Independent opt-in. Reuse the profile, database and WAL pins, never
/// the authority to return actual disk usage. Do not queue concurrent scans.
pub(super) struct OldChats {
    grant: Grant,
    scanning: Mutex<()>,
}

impl OldChats {
    pub(super) fn open(path: &Path, enabled: bool) -> anyhow::Result<Self> {
        Ok(Self {
            grant: Grant::open(path, enabled)?,
            scanning: Mutex::new(()),
        })
    }

    pub(super) fn enabled(&self) -> bool {
        self.grant.enabled()
    }

    pub(super) fn query(&self, params: &Value) -> Result<Value, Fault> {
        let _scan = self.scanning.try_lock().map_err(|_| BUSY)?;
        let selection = self.grant.0.as_ref().ok_or(DENIED)?;
        self.grant.query(params)?;
        let store = ruca_workspace::Store::new(selection.path.clone());
        let result = ruca_sessions::activity::old_chats::inventory(&store);
        self.grant.query(params)?;
        let counts = result.map_err(|_| BUSY)?.counts;
        Ok(json!({
            "unregistered": counts.unregistered,
            "protected": counts.protected,
            "unknown": counts.unknown,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn old_chat_inventory_cannot_follow_a_replaced_database_or_renew_itself() -> anyhow::Result<()>
    {
        let tmp = tempdir()?;
        let home = tmp.path().join("profile");
        let store = ruca_sessions::Store::at(&home)?;
        drop(store.chats()?);
        let selected = OldChats::open(&home, true)?;
        let database = home.join("sessions").join(DB);
        let saved = database.with_extension("original");
        fs::rename(&database, &saved)?;
        fs::copy(&saved, &database)?;
        assert_eq!(selected.query(&Value::Null), Err(DENIED));
        fs::remove_file(&database)?;
        fs::rename(saved, database)?;
        assert!(!selected.enabled());
        assert_eq!(selected.query(&Value::Null), Err(DENIED));
        Ok(())
    }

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
    fn copying_a_real_wal_without_rotating_its_index_is_not_a_checkpoint() -> anyhow::Result<()> {
        for query_in_gap in [false, true] {
            let tmp = tempdir()?;
            let root = tmp.path().join("sessions");
            let chats = ruca_sessions::Store::at(tmp.path())?.chats()?;
            let first = chats.create(tmp.path(), ruca_sessions::chat::Provider::Claude)?;
            let usage = Grant::open(tmp.path(), true)?;
            let saved = root.join("parked");
            let wal = root.join(WAL);
            fs::rename(&wal, &saved)?;
            if query_in_gap {
                let bytes = fs::metadata(root.join(DB))?.len();
                assert_eq!(usage.query(&Value::Null), Ok(json!({"bytes":bytes})));
            }
            fs::copy(&saved, &wal)?;
            let result = usage.query(&Value::Null);
            fs::rename(&saved, &wal)?;
            assert_eq!(result, Err(DENIED));
            assert!(!usage.enabled());
            assert_eq!(usage.query(&Value::Null), Err(DENIED));
            assert_eq!(chats.info(first)?.id, first);
        }
        Ok(())
    }

    #[test]
    fn a_partial_rotation_can_retry_but_a_malformed_replacement_revokes_access()
    -> anyhow::Result<()> {
        let tmp = tempdir()?;
        ruca_sessions::Store::at(tmp.path())?;
        let dir = tmp.path().join("sessions");
        fs::write(dir.join(DB), b"unchanged")?;
        fs::write(dir.join(WAL), b"original")?;
        fs::write(dir.join(SHM), [0; 32768])?;
        let grant = Grant::open(tmp.path(), true)?;
        fs::rename(dir.join(WAL), dir.join("previous-wal"))?;
        fs::rename(dir.join(SHM), dir.join("previous-shm"))?;
        fs::write(dir.join(WAL), [])?;
        assert_eq!(grant.query(&Value::Null), Err(BUSY));
        assert!(grant.enabled());
        fs::write(dir.join(SHM), [0; 32768])?;
        assert_eq!(grant.query(&Value::Null), Ok(json!({"bytes":9})));
        // The right length alone is not a valid 4096-byte SQLite frame.
        fs::write(dir.join(WAL), [0; 32 + 24 + 4096])?;
        assert_eq!(grant.query(&Value::Null), Err(DENIED));
        assert!(!grant.enabled());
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
