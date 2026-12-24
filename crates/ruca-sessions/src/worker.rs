use super::*;
use ruca_terminal::PtySession;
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
    let mut journal = connect(&session.directory.join("session.sqlite3"), false)?;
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
    // Another version of Ruca can have made the record.
    let tracked = boot.interactive_workspace
        && !linked
        && !session
            .db
            .column_exists(None, "input", "chat_enter")
            .map_err(db_err)?;
    if tracked {
        session.follow_typed_line()?;
    }
    let (watch, printed) = if boot.automation {
        let (watch, printed) = agent_run::Watch::start(Path::new(&boot.profile), boot.id)?;
        (Some(watch), Some(printed))
    } else {
        (None, None)
    };
    let mut pty = PtySession::open_recording_with_keyboard(
        Path::new("."),
        &boot.argv,
        boot.interactive_workspace && session.has_keyboard,
        move |bytes| {
            let tx = journal
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            let lines = bytes.iter().filter(|&&b| b == b'\n').count();
            if lines != 0 {
                tx.execute("UPDATE journal_cursor SET completed=completed+?", [lines])
                    .map_err(db_err)?;
            }
            tx.execute("INSERT INTO output(end,data) SELECT coalesce(max(end),0)+length(?1),?1 FROM output",[bytes]).map_err(db_err)?;
            tx.execute(
                "DELETE FROM output WHERE end <= (SELECT max(end) FROM output)-?",
                [JOURNAL_LIMIT],
            )
            .map_err(db_err)?;
            tx.execute("UPDATE workspace_activity SET last_output_at = ?", [now()])
                .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            logged.fetch_add(bytes.len() as u64, Ordering::Release);
            if let Some(printed) = &printed {
                // Nobody listens any more once the run is over.
                let _ = printed.send(bytes.to_vec());
            }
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
    let followed = watch.is_some() && session.follows_agent()?;
    let db = &mut session.db;
    if db.execute(start, []).map_err(db_err)? != 1 {
        return Err(io::Error::other("session startup cancelled"));
    }
    let mut exit = None;
    let mut size = (24, 80);
    // Only a worker that follows the typed line owns the extra columns. Background
    // turns and older databases keep their existing input format.
    let input_sql = if linked || followed {
        "SELECT i.id,i.data,c.request IS NOT NULL,c.rows,c.cols,i.chat_enter,i.chat_body,NULL FROM input i
         LEFT JOIN control_pending c ON c.input_id=i.id ORDER BY i.id LIMIT 1"
    } else if tracked {
        "SELECT i.id,i.data,c.request IS NOT NULL,c.rows,c.cols,i.chat_enter,i.chat_body,i.reader FROM input i
         LEFT JOIN control_pending c ON c.input_id=i.id ORDER BY i.id LIMIT 1"
    } else if boot.interactive_workspace {
        "SELECT i.id,i.data,c.request IS NOT NULL,c.rows,c.cols,0,0,NULL FROM input i
         LEFT JOIN control_pending c ON c.input_id=i.id ORDER BY i.id LIMIT 1"
    } else {
        "SELECT id,data,0,NULL,NULL,0,0,NULL FROM input ORDER BY id LIMIT 1"
    };
    let mut enter_due = None;
    let mut line = terminal_chat::InputLine::default();
    let mut noted = false;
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
            db.execute("UPDATE session SET reset_pending=0", [])
                .map_err(db_err)?;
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
                        r.get::<_, Option<u32>>(7)?,
                    ))
                })
                .optional()
                .map_err(db_err)?;
            let Some((id, bytes, remote, new_size, chat_enter, chat_body, reader)) = input else {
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
            if let Some(reader) = reader
                && (!pty.reads(reader) || agent_report::asks(&session.directory))
            {
                enter_due = None;
                if chat_enter {
                    // The message itself is typed already and still stands there.
                    line.feed(b" ");
                }
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(db_err)?;
                tx.execute("DELETE FROM input WHERE reader IS NOT NULL", [])
                    .map_err(db_err)?;
                tx.execute(
                    "UPDATE typed_line SET refused=1, pending=pending OR ?",
                    [chat_enter],
                )
                .map_err(db_err)?;
                tx.commit().map_err(db_err)?;
                continue;
            }
            if followed && new_size.is_none() && !noted {
                // Before it is sent: what the agent says next can be its answer.
                if chat_enter {
                    agent_run::entering(db)?;
                } else if !chat_body {
                    agent_run::typed(db, &mut line, &bytes)?;
                }
                noted = true;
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
            noted = false;
            let pending = if (linked || tracked) && !chat_enter && !chat_body && new_size.is_none()
            {
                line.feed(&bytes)
            } else {
                None
            };
            if remote || pending.is_some() {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(db_err)?;
                if let Some((rows, cols)) = new_size {
                    tx.execute(
                        "INSERT OR REPLACE INTO size(id,rows,cols) VALUES(1,?,?)",
                        params![rows, cols],
                    )
                    .map_err(db_err)?;
                }
                if let Some(pending) = pending {
                    let publish = if linked {
                        "UPDATE terminal_chat SET line_pending=?"
                    } else {
                        "UPDATE typed_line SET pending=?"
                    };
                    tx.execute(publish, [pending]).map_err(db_err)?;
                }
                tx.execute("DELETE FROM input WHERE id=?", [id])
                    .map_err(db_err)?;
                tx.execute("DELETE FROM control_pending WHERE input_id=?", [id])
                    .map_err(db_err)?;
                tx.commit().map_err(db_err)?;
            } else {
                db.execute("DELETE FROM input WHERE id=?", [id])
                    .map_err(db_err)?;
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
    if let Some(watch) = watch {
        watch.finish();
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_err)?;
    tx.execute("DELETE FROM input", []).map_err(db_err)?;
    tx.execute("UPDATE session SET state=?,code=?", params![state, code])
        .map_err(db_err)?;
    tx.commit().map_err(db_err)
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
    db.execute(sql, &values[..if flags.is_some() { 5 } else { 4 }])
        .map_err(db_err)?;
    Ok(())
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
