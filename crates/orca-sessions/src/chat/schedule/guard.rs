//! A live scheduler keeps its OS lock from its first admitted automatic turn until orderly exit.
//! SQLite owns the registration and pause. Slot lock files are reusable. A clean-exit token can outlive a busy SQLite writer.
use crate::{chat::Chats, db_err, invalid, now, private};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::Path,
    sync::OnceLock,
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    Operator,
    UncleanHostDeath,
    Pressure,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Pause {
    pub reason: PauseReason,
    pub since: u64,
}

pub(crate) struct Lease {
    slot: u32,
    pub(super) token: Uuid,
    pub(crate) monitor: super::pressure::Monitor,
    lock: File,
}

fn os_boot() -> Option<Uuid> {
    #[cfg(target_os = "linux")]
    {
        Uuid::parse_str(
            fs::read_to_string("/proc/sys/kernel/random/boot_id")
                .ok()?
                .trim(),
        )
        .ok()
    }
    #[cfg(target_os = "macos")]
    {
        let mut bytes = [0_u8; 64];
        let mut len = bytes.len();
        // kern.bootsessionuuid returns a NUL-terminated UUID for the current kernel boot.
        let result = unsafe {
            libc::sysctlbyname(
                c"kern.bootsessionuuid".as_ptr(),
                bytes.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if result != 0 {
            return None;
        }
        let text = std::ffi::CStr::from_bytes_until_nul(bytes.get(..len)?).ok()?;
        Uuid::parse_str(text.to_str().ok()?).ok()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}
fn current_boot() -> Option<Uuid> {
    static BOOT: OnceLock<Option<Uuid>> = OnceLock::new();
    *BOOT.get_or_init(os_boot)
}

fn lock_slot(root: &Path, slot: u32, create: bool) -> io::Result<Option<File>> {
    let dir = root.join("scheduler-leases");
    if create {
        private::directory(&dir)?;
    } else {
        private::existing_directory(&dir)?;
    }
    let mut options = File::options();
    options.read(true).write(true).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(dir.join(format!("{slot}.lock")))?;
    let metadata = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid("Invalid scheduler ownership file"));
        }
    }
    if !metadata.is_file() {
        return Err(invalid("Invalid scheduler ownership file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o077 != 0
        {
            return Err(invalid("Scheduler ownership file is not private"));
        }
    }
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

// Caller holds the profile SQLite writer lock. A live competitor can never be retired.
fn recover(db: &Connection, root: &Path, boot: Option<Uuid>) -> io::Result<()> {
    let mut statement = db
        .prepare("SELECT slot,boot,token FROM scheduler_runs ORDER BY slot")
        .map_err(db_err)?;
    let markers = statement
        .query_map([], |r| {
            Ok((
                r.get::<_, u32>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(db_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_err)?;
    drop(statement);
    for (slot, recorded, token) in markers {
        let lock = match lock_slot(root, slot, false) {
            Ok(None) => continue,
            Ok(lock) => lock,
            // A missing ownership file cannot prove the run died.
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if let Some(mut file) = lock
            && boot.is_some_and(|b| Uuid::parse_str(&recorded).ok() == Some(b))
            && !has_clean_token(&mut file, &token)?
        {
            db.execute("INSERT INTO scheduler_pause(id,since_ms,reason) VALUES(1,?,'unclean_host_death') ON CONFLICT(id) DO NOTHING",[now()]).map_err(db_err)?;
        }
        db.execute("DELETE FROM scheduler_runs WHERE slot=?", [slot])
            .map_err(db_err)?;
    }
    Ok(())
}

fn has_clean_token(file: &mut File, token: &str) -> io::Result<bool> {
    let mut bytes = [0; 16];
    if file.metadata()?.len() != bytes.len() as u64 {
        return Ok(false);
    }
    file.read_exact(&mut bytes)?;
    Ok(Uuid::parse_str(token).ok() == Some(Uuid::from_bytes(bytes)))
}

fn read(db: &Connection) -> io::Result<Option<Pause>> {
    let raw = db
        .query_row(
            "SELECT since_ms,reason FROM (SELECT since_ms,reason,0 AS priority FROM scheduler_pause WHERE id=1
            UNION ALL SELECT since_ms,'pressure',1 FROM scheduler_pressure WHERE since_ms IS NOT NULL)
            ORDER BY priority,since_ms LIMIT 1",
            [],
            |r| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(db_err)?;
    raw.map(|(since, reason)| {
        Ok(Pause {
            since,
            reason: match reason.as_str() {
                "operator" => PauseReason::Operator,
                "unclean_host_death" => PauseReason::UncleanHostDeath,
                "pressure" => PauseReason::Pressure,
                _ => return Err(invalid("Unrecognized scheduler pause reason")),
            },
        })
    })
    .transpose()
}

impl Chats {
    fn scheduler_tx(&self) -> io::Result<Transaction<'_>> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        recover(&tx, &self.store.root, current_boot())?;
        Ok(tx)
    }

    pub fn scheduler_status(&self) -> io::Result<Option<Pause>> {
        Ok(self.scheduler_snapshot(false)?.0)
    }

    /// The pause being reported (or cleared) and live critical admission in one SQLite snapshot.
    pub fn scheduler_snapshot(&self, resume: bool) -> io::Result<(Option<Pause>, bool)> {
        let tx = self.scheduler_tx()?;
        let state = read(&tx)?;
        if resume {
            tx.execute(
                "UPDATE scheduler_pressure SET since_ms=NULL WHERE since_ms IS NOT NULL",
                [],
            )
            .map_err(db_err)?;
            tx.execute("DELETE FROM scheduler_pause WHERE id=1", [])
                .map_err(db_err)?;
        }
        let critical = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM scheduler_pressure WHERE critical)",
                [],
                |row| row.get(0),
            )
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok((state, critical))
    }
    pub fn pause_scheduler(&self) -> io::Result<Pause> {
        let tx = self.scheduler_tx()?;
        tx.execute("INSERT INTO scheduler_pause(id,since_ms,reason) VALUES(1,?,'operator')
            ON CONFLICT(id) DO UPDATE SET since_ms=excluded.since_ms,reason=excluded.reason WHERE reason!='operator'",[now()]).map_err(db_err)?;
        let pause = read(&tx)?.ok_or_else(|| invalid("Scheduler pause missing"))?;
        tx.commit().map_err(db_err)?;
        Ok(pause)
    }
    pub fn resume_scheduler_state(&self) -> io::Result<Option<Pause>> {
        Ok(self.scheduler_snapshot(true)?.0)
    }

    // The first automatic turn and its ownership record commit together before the fork.
    pub(crate) fn prepare_scheduler_lease(
        &self,
        tx: &Transaction<'_>,
    ) -> io::Result<Option<Lease>> {
        if self.scheduler_run.borrow().is_some() {
            return Ok(None);
        }
        // Unknown boot identity still permits live pressure tracking. It cannot prove a same-boot crash.
        let boot = current_boot().map(|id| id.to_string()).unwrap_or_default();
        let mut slot = 0u32;
        loop {
            let occupied: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM scheduler_runs WHERE slot=?)",
                    [slot],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            if !occupied && let Some(lock) = lock_slot(&self.store.root, slot, true)? {
                let token = Uuid::new_v4();
                tx.execute(
                    "INSERT INTO scheduler_runs(slot,token,boot) VALUES(?,?,?)",
                    params![slot, token.to_string(), boot],
                )
                .map_err(db_err)?;
                return Ok(Some(Lease {
                    slot,
                    token,
                    lock,
                    monitor: Default::default(),
                }));
            }
            slot = slot
                .checked_add(1)
                .ok_or_else(|| invalid("No scheduler ownership slot available"))?;
        }
    }
}
impl Drop for Chats {
    fn drop(&mut self) {
        if !std::thread::panicking()
            && let Some(lease) = self.scheduler_run.get_mut().as_mut()
            && self
                .db
                .execute(
                    "DELETE FROM scheduler_runs WHERE slot=? AND token=?",
                    params![lease.slot, lease.token.to_string()],
                )
                .is_err()
        {
            // A different writer may outlast the SQLite busy timeout during orderly shutdown.
            // Still holding the OS lock, sign off this exact incarnation before releasing it.
            let token = lease.token.as_bytes();
            let _ = lease
                .lock
                .rewind()
                .and_then(|()| lease.lock.write_all(token))
                .and_then(|()| lease.lock.set_len(token.len() as u64))
                .and_then(|()| lease.lock.sync_data());
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    use super::*;
    use crate::Store;

    fn profile() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        let store = Store::at(&dir.path().join("profile")).unwrap();
        (dir, store)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn arm(chats: &Chats) -> Lease {
        let tx = Transaction::new_unchecked(&chats.db, TransactionBehavior::Immediate).unwrap();
        let lease = chats.prepare_scheduler_lease(&tx).unwrap().unwrap();
        tx.commit().unwrap();
        lease
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn automatic_run_recovery_skips_live_writers_and_preserves_operator_pause() {
        let (_dir, store) = profile();
        let first = store.chats().unwrap();
        let second = store.chats().unwrap();
        let control = store.chats().unwrap();
        let a = arm(&first);
        let b = arm(&second);
        assert_ne!(a.slot, b.slot);
        *first.scheduler_run.borrow_mut() = Some(a);
        assert_eq!(control.scheduler_status().unwrap(), None);
        drop(first);
        assert_eq!(control.scheduler_status().unwrap(), None);
        let manual = control.pause_scheduler().unwrap();
        // This lock owner exits without erasing its registration.
        drop(b);
        assert_eq!(control.scheduler_status().unwrap(), Some(manual));
        assert_eq!(control.resume_scheduler_state().unwrap(), Some(manual));
        assert_eq!(control.resume_scheduler_state().unwrap(), None);
        let lost = arm(&second);
        drop(lost);
        let pause = control.scheduler_status().unwrap().unwrap();
        assert_eq!(pause.reason, PauseReason::UncleanHostDeath);
        drop(control);
        let control = store.chats().unwrap();
        assert_eq!(control.scheduler_status().unwrap(), Some(pause));
        let operator = control.pause_scheduler().unwrap();
        assert_eq!(operator.reason, PauseReason::Operator);
        assert_eq!(control.pause_scheduler().unwrap(), operator);
        assert_eq!(control.resume_scheduler_state().unwrap(), Some(operator));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn automatic_run_recovery_requires_positive_same_boot_evidence() {
        let (_dir, store) = profile();
        let holder = store.chats().unwrap();
        for boot in [None, Some(Uuid::new_v4())] {
            let owned = arm(&holder);
            drop(owned);
            let tx =
                Transaction::new_unchecked(&holder.db, TransactionBehavior::Immediate).unwrap();
            recover(&tx, &store.root, boot).unwrap();
            assert_eq!(read(&tx).unwrap(), None);
            assert_eq!(
                tx.query_row("SELECT count(*) FROM scheduler_runs", [], |r| r
                    .get::<_, u32>(0))
                    .unwrap(),
                0
            );
            tx.commit().unwrap();
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn automatic_run_clean_exit_under_writer_contention_cannot_mask_a_later_death() {
        let (_dir, store) = profile();
        let first = store.chats().unwrap();
        let observer = store.chats().unwrap();
        let lease = arm(&first);
        let slot = lease.slot;
        *first.scheduler_run.borrow_mut() = Some(lease);
        first.db.busy_timeout(std::time::Duration::ZERO).unwrap();
        let writer =
            Transaction::new_unchecked(&observer.db, TransactionBehavior::Immediate).unwrap();
        drop(first);
        assert_eq!(
            writer
                .query_row("SELECT count(*) FROM scheduler_runs", [], |r| r
                    .get::<_, u32>(0))
                .unwrap(),
            1
        );
        writer.commit().unwrap();
        assert_eq!(observer.scheduler_status().unwrap(), None);
        let other = store.chats().unwrap();
        let next = arm(&other);
        assert_eq!(next.slot, slot);
        drop(next);
        assert_eq!(
            observer.scheduler_status().unwrap().unwrap().reason,
            PauseReason::UncleanHostDeath
        );
    }

    #[test]
    fn automatic_run_upgrade_keeps_an_older_manual_pause() {
        let (_dir, store) = profile();
        let chats = store.chats().unwrap();
        let manual = chats.pause_scheduler().unwrap();
        chats.db.execute_batch("ALTER TABLE scheduler_pause DROP COLUMN reason; DROP TABLE scheduler_runs; PRAGMA user_version=2").unwrap();
        drop(chats);
        let migrated = store.chats().unwrap();
        assert_eq!(migrated.scheduler_status().unwrap(), Some(manual));
        assert_eq!(migrated.resume_scheduler_state().unwrap(), Some(manual));
    }
}
