use super::*;
use ruca_terminal::PtySession;
use rusqlite::Transaction;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

pub(super) fn run(mut session: Session, boot: &Bootstrap) -> io::Result<()> {
    let owner = fs::File::options()
        .read(true)
        .write(true)
        .open(session.directory.join("owner.lock"))?;
    owner.try_lock().map_err(io::Error::other)?;
    let info = session.info()?;
    if info.state != State::Starting || info.cwd != Path::new(&boot.cwd) {
        return Err(invalid("session is already owned or cwd changed"));
    }
    let result = host(&mut session, boot);
    if !boot.interactive_workspace {
        // A stopped chat can lose its provider process before its temporary image guard drops.
        let _ = chat::images::cleanup(&session.directory);
    }
    if let Err(e) = &result {
        session
            .db
            .execute("UPDATE session SET state='failed',error=?", [e.to_string()])
            .map_err(db_err)?;
    }
    result
}

fn host(session: &mut Session, boot: &Bootstrap) -> io::Result<()> {
    #[cfg(windows)]
    bind_process_tree()?;
    let journal = connect(&session.directory.join("session.sqlite3"), false)?;
    journal.execute_batch("CREATE TABLE IF NOT EXISTS journal_cursor(id INTEGER PRIMARY KEY CHECK(id=1), completed INTEGER NOT NULL); INSERT OR IGNORE INTO journal_cursor VALUES(1,0)").map_err(db_err)?;
    let dirty = Arc::new(AtomicBool::new(true));
    let notify = dirty.clone();
    let position = Arc::new(AtomicU64::new(0));
    let logged = position.clone();
    let agent =
        ruca_terminal::agents::program(&boot.argv).and_then(ruca_terminal::agents::agent_id);
    session.bind_activity(boot.interactive_workspace, agent)?;
    if boot.interactive_workspace {
        session.bind_control_workspace(Path::new(&boot.profile))?;
    }
    if let Some(approval) = &boot.approval {
        let program = boot
            .argv
            .first()
            .map(Path::new)
            .ok_or_else(|| invalid("Missing approved executable"))?;
        // "." is the directory the worker actually entered, including after a pathname swap.
        approval.check(Path::new("."), program)?;
        approval.check_catalog(Path::new(&boot.profile))?;
    }
    let linked = boot.interactive_workspace && session.enable_terminal_chat(&boot.argv)?;
    let mut pty = PtySession::open_recording_with_keyboard(
        Path::new("."),
        &boot.argv,
        boot.interactive_workspace && session.has_keyboard,
        move |bytes| {
            // The program waits at its full pipe meanwhile, as it does for a slow terminal.
            outlast(|| stopping(&journal), || record(&journal, bytes))?;
            logged.fetch_add(bytes.len() as u64, Ordering::Release);
            Ok(())
        },
        move || {
            notify.store(true, Ordering::Release);
        },
    )?;
    let worker_pid = std::process::id();
    let _agent_time = if !boot.interactive_workspace || agent.is_some() {
        match ruca_workspace::activity_stats::agent_started(Path::new(&boot.profile)) {
            Ok(span) => Some(span),
            Err(e) => {
                eprintln!("Could not record provider start: {e}");
                None
            }
        }
    } else {
        None
    };
    if let Some(pid) = pty.process_id()
        && let Some(born) = crate::resources::birth(pid)
        && let Some(worker_born) = crate::resources::birth(worker_pid)
    {
        session
            .db
            .execute_batch("CREATE TABLE resource_root(worker INTEGER NOT NULL,worker_born INTEGER NOT NULL,pid INTEGER NOT NULL,born INTEGER NOT NULL)")
            .map_err(db_err)?;
        session
            .db
            .execute(
                "INSERT INTO resource_root VALUES(?,?,?,?)",
                params![worker_pid, worker_born, pid, born],
            )
            .map_err(db_err)?;
    }
    // Only a compatible interactive owner opts in. The column remains NULL for
    // background chats and when an older worker starts against the new schema.
    let (start, control) = if session.has_mode_reset && boot.interactive_workspace {
        (
            "UPDATE session SET state='running',reset_pending=0 WHERE state='starting' AND stop=0",
            "SELECT stop,reset_pending FROM session",
        )
    } else {
        (
            "UPDATE session SET state='running' WHERE state='starting' AND stop=0",
            "SELECT stop,0 FROM session",
        )
    };
    let db = &session.db;
    if db.execute(start, []).map_err(db_err)? != 1 {
        return Err(io::Error::other("session startup cancelled"));
    }
    let mut exit = None;
    let mut size = (24, 80);
    // Only a verified chat worker owns the extra column. Plain sessions
    // and older databases keep their existing input format.
    let input_sql = if linked {
        "SELECT i.id,i.data,c.request IS NOT NULL,c.rows,c.cols,i.chat_enter,i.chat_body FROM input i
         LEFT JOIN control_pending c ON c.input_id=i.id ORDER BY i.id LIMIT 1"
    } else if boot.interactive_workspace {
        "SELECT i.id,i.data,c.request IS NOT NULL,c.rows,c.cols,0,0 FROM input i
         LEFT JOIN control_pending c ON c.input_id=i.id ORDER BY i.id LIMIT 1"
    } else {
        "SELECT id,data,0,NULL,NULL,0,0 FROM input ORDER BY id LIMIT 1"
    };
    let mut enter_due = None;
    let mut line = terminal_chat::InputLine::default();
    let (state, code) = loop {
        let (stop, reset): (bool, bool) = db
            .query_row(control, [], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?;
        if stop {
            let until = Instant::now() + Duration::from_secs(3);
            while Instant::now() < until && ends_itself(db)? && pty.status()?.is_none() {
                thread::sleep(Duration::from_millis(20));
            }
            break ("stopped", None);
        }
        if reset {
            // Claim before capture so a click racing the snapshot stays pending.
            let claim = || db.execute("UPDATE session SET reset_pending=0", []);
            outlast(|| stopping(db), claim)?;
            snapshot(db, &pty, &position, true)?;
        }
        if let Some(error) = pty.take_io_error() {
            return Err(io::Error::other(error));
        }
        if let Some((rows, cols)) = db
            .query_row(
                "SELECT rows,cols FROM size WHERE (rows,cols)<>(?,?)",
                params![size.0, size.1],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?
        {
            pty.resize(rows, cols)?;
            size = (rows, cols);
            dirty.store(true, Ordering::Release);
        }
        for _ in 0..16 {
            // Both remote input and resize use the same FIFO as local keystrokes.
            let input = db
                .query_row(input_sql, [], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, bool>(2)?,
                        r.get::<_, Option<u16>>(3)?.zip(r.get::<_, Option<u16>>(4)?),
                        r.get::<_, bool>(5)?,
                        r.get::<_, bool>(6)?,
                    ))
                })
                .optional()
                .map_err(db_err)?;
            let Some((id, bytes, remote, new_size, chat_enter, chat_body)) = input else {
                break;
            };
            if chat_enter {
                // Orca's native chat submit gap. Some agent TUIs swallow
                // Enter if the PTY delivers it with the pasted body. Leave
                // it at the head of the queue without blocking stop/output.
                let due =
                    enter_due.get_or_insert_with(|| Instant::now() + Duration::from_millis(500));
                if Instant::now() < *due || exit.is_some() {
                    break;
                }
            }
            if let Some((rows, cols)) = new_size {
                pty.resize(rows, cols)?;
                size = (rows, cols);
                dirty.store(true, Ordering::Release);
            } else {
                match pty.send(&bytes) {
                    Ok(()) => (),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e),
                }
            }
            enter_due = None;
            let pending = if linked && !chat_enter && !chat_body && new_size.is_none() {
                line.feed(&bytes)
            } else {
                None
            };
            if remote || pending.is_some() {
                let taken = || {
                    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
                    if let Some((rows, cols)) = new_size {
                        tx.execute(
                            "INSERT OR REPLACE INTO size(id,rows,cols) VALUES(1,?,?)",
                            params![rows, cols],
                        )?;
                    }
                    if let Some(pending) = pending {
                        tx.execute("UPDATE terminal_chat SET line_pending=?", [pending])?;
                    }
                    tx.execute("DELETE FROM input WHERE id=?", [id])?;
                    tx.execute("DELETE FROM control_pending WHERE input_id=?", [id])?;
                    tx.commit()
                };
                outlast(|| stopping(db), taken)?;
            } else {
                let taken = || db.execute("DELETE FROM input WHERE id=?", [id]);
                outlast(|| stopping(db), taken)?;
            }
        }
        if exit.is_none()
            && let Some(status) = pty.status()?
        {
            exit = Some((status.exit_code(), Instant::now()));
        }
        if let Some((code, when)) = exit
            && (pty.output_finished() || when.elapsed() > Duration::from_secs(2))
        {
            break ("exited", Some(code));
        }
        if dirty.swap(false, Ordering::AcqRel) {
            snapshot(db, &pty, &position, false)?;
        }
        thread::sleep(Duration::from_millis(35));
    };
    snapshot(db, &pty, &position, false)?;
    drop(pty);
    let end = || {
        let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM input", [])?;
        tx.execute("UPDATE session SET state=?,code=?", params![state, code])?;
        tx.commit()
    };
    outlast(|| stopping(db), end)
}

/// Whether the session was told to stop, which a write that waits must not outlast.
fn stopping(db: &Connection) -> bool {
    db.query_row("SELECT stop FROM session", [], |r| r.get(0))
        .unwrap_or(true)
}

/// Adds what the program printed to the journal, all of it or nothing.
fn record(journal: &Connection, bytes: &[u8]) -> rusqlite::Result<()> {
    let tx = Transaction::new_unchecked(journal, TransactionBehavior::Immediate)?;
    let lines = bytes.iter().filter(|&&b| b == b'\n').count();
    if lines != 0 {
        tx.execute("UPDATE journal_cursor SET completed=completed+?", [lines])?;
    }
    tx.execute(
        "INSERT INTO output(end,data) SELECT coalesce(max(end),0)+length(?1),?1 FROM output",
        [bytes],
    )?;
    tx.execute(
        "DELETE FROM output WHERE end <= (SELECT max(end) FROM output)-?",
        [JOURNAL_LIMIT],
    )?;
    tx.execute("UPDATE workspace_activity SET last_output_at = ?", [now()])?;
    tx.commit()
}

/// Whether the program asked for time to end what its signal would leave running.
fn ends_itself(db: &Connection) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='ends_itself')",
        [],
        |r| r.get(0),
    )
    .map_err(db_err)
}

fn snapshot(
    db: &Connection,
    pty: &PtySession,
    position: &AtomicU64,
    reset: bool,
) -> io::Result<()> {
    let (rows, cols, bytes, position, flags) = pty.with_screen_state(reset, |s, flags| {
        let (rows, cols) = s.size();
        (
            rows.get(),
            cols.get(),
            s.state_formatted().into_bytes(),
            position.load(Ordering::Acquire),
            flags,
        )
    });
    // New attachments need the live keyboard state even after the negotiation
    // bytes have fallen out of the journal. Keep it atomic with the grid.
    let sql = match (reset, flags.is_some()) {
        (true, true) => {
            "UPDATE session SET rows=?1,cols=?2,screen=?3,position=?4,
            revision=revision+1,reset_at=?4,keyboard_flags=?5"
        }
        (false, true) => {
            "UPDATE session SET rows=?1,cols=?2,screen=?3,position=?4,
            revision=revision+1,keyboard_flags=?5"
        }
        (true, false) => {
            "UPDATE session SET rows=?1,cols=?2,screen=?3,position=?4,
            revision=revision+1,reset_at=?4"
        }
        (false, false) => {
            "UPDATE session SET rows=?,cols=?,screen=?,position=?,revision=revision+1"
        }
    };
    let values = params![rows, cols, bytes, position, flags];
    let values = &values[..if flags.is_some() { 5 } else { 4 }];
    outlast(|| stopping(db), || db.execute(sql, values)).map(drop)
}

/// A per-session job keeps a stopped or crashed Windows owner from orphaning its provider.
#[cfg(windows)]
pub fn bind_process_tree() -> io::Result<()> {
    use std::os::windows::io::IntoRawHandle;
    // SAFETY: the pseudo handle of this process needs no closing.
    let job = process_tree(unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() })?;
    // The handle is not inheritable. Keep it until the detached worker's OS process exits,
    // after publishing final state and closing its journal. Closing it earlier would kill us.
    let _ = job.into_raw_handle();
    Ok(())
}

/// Puts a process in a job of its own, which ends it and all it starts when the job closes.
#[cfg(windows)]
pub(crate) fn process_tree(
    process: std::os::windows::io::RawHandle,
) -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    unsafe {
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(job.as_raw_handle(), process) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_waits_for_space_on_a_full_disk_until_the_session_is_stopped() -> io::Result<()> {
        for stop in [false, true] {
            let temp = tempfile::tempdir()?;
            let path = temp.path().canonicalize()?.join("session.sqlite3");
            let journal = connect(&path, true)?;
            journal
                .execute_batch(
                    "PRAGMA journal_mode=WAL;
                    CREATE TABLE session(stop INTEGER); INSERT INTO session VALUES(0);
                    CREATE TABLE journal_cursor(completed INTEGER); INSERT INTO journal_cursor VALUES(0);
                    CREATE TABLE output(end INTEGER PRIMARY KEY,data BLOB NOT NULL);
                    CREATE TABLE workspace_activity(last_output_at INTEGER);
                    CREATE TABLE others(data BLOB); INSERT INTO others VALUES(zeroblob(1000000));",
                )
                .map_err(db_err)?;
            let pages: i64 = journal
                .query_row("PRAGMA page_count", [], |r| r.get(0))
                .map_err(db_err)?;
            // SQLite answers a file at this limit as it does a full disk.
            journal
                .query_row(&format!("PRAGMA max_page_count={pages}"), [], |_| Ok(()))
                .map_err(db_err)?;
            let full = record(&journal, &[b'x'; 65536]).unwrap_err();
            assert_eq!(
                full.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DiskFull)
            );
            let other = connect(&path, false)?;
            let printing = thread::spawn(move || {
                outlast(|| stopping(&journal), || record(&journal, &[b'\n'; 65536]))
            });
            thread::sleep(Duration::from_millis(400));
            assert!(!printing.is_finished());
            let change = if stop {
                "UPDATE session SET stop=1"
            } else {
                "DELETE FROM others"
            };
            other.execute(change, []).map_err(db_err)?;
            assert_eq!(printing.join().unwrap().is_err(), stop);
            let kept: (i64, i64) = other
                .query_row(
                    "SELECT coalesce(max(end),0),(SELECT completed FROM journal_cursor) FROM output",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(db_err)?;
            assert_eq!(kept, if stop { (0, 0) } else { (65536, 65536) });
        }
        Ok(())
    }
}
