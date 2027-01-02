use super::*;
use ruca_terminal::{Change, PtySession, Screen};
use rusqlite::Transaction;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

/// The bytes of output that could not be saved since the last ones that were, and why.
type Unsaved = Mutex<Option<(u64, String)>>;

/// How long to wait after a write that failed, as on a full disk.
const RETRY: Duration = Duration::from_secs(1);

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
    // Nobody waits for it any more, and it can have been started anew.
    let late = now().abs_diff(info.created_ms) > LATEST_START.as_millis() as u64;
    let result = if late {
        Err(io::Error::other(
            "Ruca's background program started too late, so nothing was run. Try again.",
        ))
    } else {
        host(&mut session, boot)
    };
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
    let unsaved = Arc::new(Unsaved::default());
    let missing = unsaved.clone();
    let agent =
        ruca_terminal::agents::program(&boot.argv).and_then(ruca_terminal::agents::agent_id);
    session.bind_activity(boot.interactive_workspace, agent)?;
    if boot.interactive_workspace {
        session.bind_control_workspace(Path::new(&boot.profile), boot.private_names.is_empty())?;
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
        let (watch, printed) = agent_run::Watch::start(Path::new(&boot.profile), boot.id, agent)?;
        (Some(watch), Some(printed))
    } else {
        (None, None)
    };
    // The window that shows the session writes here. An earlier version of Ruca does not.
    let viewed =
        boot.interactive_workspace && session.db.table_exists(None, "view").map_err(db_err)?;
    let mut shown = if viewed { shown_as(&session.db)? } else { None };
    if session.stop_requested()? {
        return Err(io::Error::other("session startup cancelled"));
    }
    let mut pty = PtySession::open_masked(
        Path::new("."),
        &boot.argv,
        boot.interactive_workspace && session.has_keyboard,
        view(shown.as_deref()),
        &boot.private_names,
        move |bytes| {
            // The program goes on when its output cannot be saved. The next snapshot that can
            // be written names what is missing, and only then are the bytes after it saved.
            let mut gap = missing.lock().unwrap();
            if let Some((count, _)) = &mut *gap {
                *count += bytes.len() as u64;
            } else if let Err(e) = record(&journal, bytes) {
                *gap = Some((bytes.len() as u64, e.to_string()));
            } else {
                logged.fetch_add(bytes.len() as u64, Ordering::Release);
            }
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
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let mut tree = match pty.process_id() {
        Some(pid) if !boot.interactive_workspace => {
            crate::resources::turn_tree::TurnTree::below(pid).ok()
        }
        _ => None,
    };
    // Only a compatible interactive owner opts in. The columns remain NULL for
    // background chats and when an older worker starts against the new schema.
    let clears = session.has_clear && boot.interactive_workspace;
    if viewed && session.has_pictures {
        note_cell(&session.db, shown.as_deref())?;
    }
    let (start, control) = if clears {
        (
            "UPDATE session SET state='running',reset_pending=0,clear_requests=0 WHERE state='starting' AND stop=0",
            "SELECT stop,reset_pending FROM session",
        )
    } else if session.has_mode_reset && boot.interactive_workspace {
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
    let has_pictures = session.has_pictures;
    let mut marks = Marks {
        resize_epoch: (session.has_resize_epoch && boot.interactive_workspace).then_some(0),
        ..Marks::default()
    };
    let db = &mut session.db;
    if db.execute(start, []).map_err(db_err)? != 1 {
        return Err(io::Error::other("session startup cancelled"));
    }
    let mut exit = None;
    let mut size = (24, 80);
    // Only a worker that follows the typed line or an automation owns the extra columns.
    // Background turns and older databases keep their existing input format.
    let input_sql = if linked || followed {
        "SELECT i.id,i.data,c.request IS NOT NULL,c.rows,c.cols,i.chat_enter,i.chat_body,NULL FROM input i
         LEFT JOIN control_pending c ON c.input_id=i.id WHERE i.id>? ORDER BY i.id LIMIT 1"
    } else if tracked {
        "SELECT i.id,i.data,c.request IS NOT NULL,c.rows,c.cols,i.chat_enter,i.chat_body,i.reader FROM input i
         LEFT JOIN control_pending c ON c.input_id=i.id WHERE i.id>? ORDER BY i.id LIMIT 1"
    } else if boot.interactive_workspace {
        "SELECT i.id,i.data,c.request IS NOT NULL,c.rows,c.cols,0,0,NULL FROM input i
         LEFT JOIN control_pending c ON c.input_id=i.id WHERE i.id>? ORDER BY i.id LIMIT 1"
    } else {
        "SELECT id,data,0,NULL,NULL,0,0,NULL FROM input WHERE id>? ORDER BY id LIMIT 1"
    };
    let publish = if linked {
        "UPDATE terminal_chat SET line_pending=?"
    } else {
        "UPDATE typed_line SET pending=?"
    };
    let mut enter_due = None;
    let mut line = terminal_chat::InputLine::default();
    let mut noted = false;
    // What the user typed next, until that is noted.
    let mut typed = None;
    // The text of a message was held back, so that its Enter is too.
    let mut refused = false;
    let mut taken = Vec::new();
    // No write before this, once one has failed.
    let mut hold = Instant::now();
    let mut published = hold;
    let (state, code) = loop {
        let (stop, reset): (bool, bool) = db
            .query_row(control, [], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?;
        if stop {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if let Some(tree) = &mut tree {
                tree.look();
            }
            let until = Instant::now() + Duration::from_secs(3);
            while Instant::now() < until && ends_itself(db)? && pty.status()?.is_none() {
                thread::sleep(Duration::from_millis(20));
            }
            break ("stopped", None);
        }
        if reset && Instant::now() >= hold {
            // Claim before capture so a click racing the snapshot stays pending.
            let done = db
                .execute("UPDATE session SET reset_pending=0", [])
                .map_err(db_err)
                .and_then(|_| {
                    let reset = Some(Change::ResetInputModes);
                    snapshot(db, &pty, &position, &unsaved, reset, &mut marks)
                });
            if done.is_err() {
                dirty.store(true, Ordering::Release);
                hold = Instant::now() + RETRY;
            }
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(tree) = &mut tree {
            tree.follow();
        }
        if let Some(error) = pty.take_io_error() {
            return Err(io::Error::other(error));
        }
        remove(db, publish, &mut taken, &mut hold);
        // A size that came with the input is not in the table before that input is removed.
        if taken.iter().all(|input: &Taken| input.size.is_none())
            && let Some((rows, cols)) = db
                .query_row(
                    "SELECT rows,cols FROM size WHERE (rows,cols)<>(?,?)",
                    params![size.0, size.1],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(db_err)?
        {
            pty.resize(rows, cols)?;
            marks.resized(&mut size, (rows, cols));
            dirty.store(true, Ordering::Release);
        }
        if viewed {
            // Before the keys that were typed since.
            let now = shown_as(db)?;
            if now != shown && pty.set_view(view(now.as_deref())).is_ok() {
                shown = now;
                if has_pictures {
                    // Without it a window gives pictures the cells they had before.
                    let _ = note_cell(db, shown.as_deref());
                }
            }
        }
        for _ in 0..16 {
            // Both remote input and resize use the same FIFO as local keystrokes.
            let input = db
                .query_row(input_sql, [taken.last().map_or(0, |t| t.id)], |r| {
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
            // Only now, so that what was sent after a request reaches the program after it: its
            // answer to Control+L is not cleared away. It waits for a full-screen program.
            if clears && Instant::now() >= hold {
                marks.requested = db
                    .query_row("SELECT clear_requests FROM session", [], |r| r.get(0))
                    .map_err(db_err)?;
                if marks.requested != marks.cleared
                    && !pty.with_screen(Screen::alternate_screen)
                    && snapshot(
                        db,
                        &pty,
                        &position,
                        &unsaved,
                        Some(Change::Clear),
                        &mut marks,
                    )
                    .is_err()
                {
                    dirty.store(true, Ordering::Release);
                    hold = Instant::now() + RETRY;
                }
            }
            let Some((id, bytes, remote, new_size, chat_enter, chat_body, reader)) = input else {
                break;
            };
            if chat_enter && !refused {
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
                && (refused
                    || !pty.reads(reader)
                    || agent_report::takes_no_message(&session.directory))
            {
                enter_due = None;
                // Without its Enter, a message that is typed already still stands there.
                let pending = (chat_enter && !refused).then(|| line.feed(b" ")).flatten();
                refused = !chat_enter;
                taken.push(Taken {
                    id,
                    remote,
                    size: None,
                    pending,
                    typed: None,
                    refused: true,
                });
                remove(db, publish, &mut taken, &mut hold);
                continue;
            }
            if followed && new_size.is_none() && !noted {
                // Before it is sent: what the agent says next can be its answer.
                if chat_enter {
                    // Without its time on record nothing the agent says would count for the run,
                    // so this key waits until that can be saved.
                    if Instant::now() < hold {
                        break;
                    }
                    if agent_run::entering(db).is_err() {
                        hold = Instant::now() + RETRY;
                        break;
                    }
                } else if !chat_body {
                    typed = agent_run::typed(&mut line, &bytes);
                    // Otherwise with its removal, in order. Until then the queue holds it, so
                    // that no prompt is sent after it.
                    if taken.is_empty()
                        && Instant::now() >= hold
                        && let Some(keys) = typed
                    {
                        match keys.note(db) {
                            Ok(()) => typed = None,
                            Err(_) => hold = Instant::now() + RETRY,
                        }
                    }
                }
                noted = true;
            }
            if let Some((rows, cols)) = new_size {
                pty.resize(rows, cols)?;
                marks.resized(&mut size, (rows, cols));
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
            taken.push(Taken {
                id,
                remote,
                size: new_size,
                pending,
                typed: typed.take(),
                refused: false,
            });
            remove(db, publish, &mut taken, &mut hold);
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
        if Instant::now() >= hold
            && (dirty.swap(false, Ordering::AcqRel)
                || published.elapsed() > RETRY && unsaved.lock().unwrap().is_some())
        {
            published = Instant::now();
            if snapshot(db, &pty, &position, &unsaved, None, &mut marks).is_err() {
                dirty.store(true, Ordering::Release);
                hold = Instant::now() + RETRY;
            }
        }
        thread::sleep(Duration::from_millis(35));
    };
    let last = snapshot(db, &pty, &position, &unsaved, None, &mut marks);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let Some(tree) = &mut tree {
        // Once the agent is gone its children no longer say whose they are.
        tree.look();
    }
    drop(pty);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    match tree {
        Some(tree) if code == Some(0) => tree.leave(),
        tree => drop(tree),
    }
    if let Some(watch) = watch {
        watch.finish();
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_err)?;
    if tracked {
        // The chat still has the message whose Enter was not sent.
        tx.execute(
            "UPDATE typed_line SET refused=1 WHERE EXISTS(SELECT 1 FROM input WHERE reader IS NOT NULL)",
            [],
        )
        .map_err(db_err)?;
    }
    tx.execute("DELETE FROM input", []).map_err(db_err)?;
    tx.execute(
        "UPDATE session SET state=?,code=?,error=coalesce(?,error)",
        params![state, code, last.err().map(|e| e.to_string())],
    )
    .map_err(db_err)?;
    tx.commit().map_err(db_err)
}

/// How the window shows the session, in its own words.
fn shown_as(db: &Connection) -> io::Result<Option<String>> {
    db.query_row("SELECT shown FROM view", [], |r| r.get(0))
        .optional()
        .map_err(db_err)
}

/// Says which cells pictures get from now on, so that a window gives them the same.
fn note_cell(db: &Connection, shown: Option<&str>) -> io::Result<()> {
    let cell = view(shown).cell.map(|cell| serde_json::to_string(&cell));
    db.execute(
        "UPDATE session SET picture_cell=?1 WHERE picture_cell IS NOT ?1",
        [cell.transpose()?],
    )
    .map_err(db_err)?;
    Ok(())
}

fn view(shown: Option<&str>) -> ruca_terminal::View {
    // What another version says in another way is not known here.
    shown
        .and_then(|shown| serde_json::from_str(shown).ok())
        .unwrap_or_default()
}

/// Input that is dealt with, while it waits to be removed from the queue.
struct Taken {
    id: i64,
    remote: bool,
    size: Option<(u16, u16)>,
    pending: Option<bool>,
    /// What an automation's agent was sent, when that is not noted yet.
    typed: Option<agent_run::Typed>,
    /// The program did not get it after all.
    refused: bool,
}

/// Removes what is dealt with. What cannot be removed yet is not sent again.
fn remove(db: &Connection, publish: &str, taken: &mut Vec<Taken>, hold: &mut Instant) {
    if taken.is_empty() || Instant::now() < *hold {
        return;
    }
    let removed = (|| -> rusqlite::Result<()> {
        let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
        for input in taken.iter() {
            if let Some((rows, cols)) = input.size {
                tx.execute(
                    "INSERT OR REPLACE INTO size(id,rows,cols) VALUES(1,?,?)",
                    params![rows, cols],
                )?;
            }
            if let Some(pending) = input.pending {
                tx.execute(publish, [pending])?;
            }
            if let Some(typed) = input.typed {
                typed.note(&tx)?;
            }
            if input.refused {
                tx.execute("UPDATE typed_line SET refused=1", [])?;
            }
            tx.execute("DELETE FROM input WHERE id=?", [input.id])?;
            if input.remote {
                tx.execute("DELETE FROM control_pending WHERE input_id=?", [input.id])?;
            }
        }
        tx.commit()
    })();
    match removed {
        Ok(()) => taken.clear(),
        Err(_) => *hold = Instant::now() + RETRY,
    }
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

fn record(journal: &Connection, bytes: &[u8]) -> io::Result<()> {
    let tx = Transaction::new_unchecked(journal, TransactionBehavior::Immediate).map_err(db_err)?;
    let lines = bytes.iter().filter(|&&b| b == b'\n').count();
    if lines != 0 {
        tx.execute("UPDATE journal_cursor SET completed=completed+?", [lines])
            .map_err(db_err)?;
    }
    tx.execute(
        "INSERT INTO output(end,data) SELECT coalesce(max(end),0)+length(?1),?1 FROM output",
        [bytes],
    )
    .map_err(db_err)?;
    tx.execute(
        "DELETE FROM output WHERE end <= (SELECT max(end) FROM output)-?",
        [JOURNAL_LIMIT],
    )
    .map_err(db_err)?;
    tx.execute("UPDATE workspace_activity SET last_output_at = ?", [now()])
        .map_err(db_err)?;
    tx.commit().map_err(db_err)
}

/// Names the output that is missing in the journal and draws the screen after it, so that
/// every reader goes on in step. Returns what to tell while that is not possible.
fn name_gap(
    journal: &Connection,
    unsaved: &Unsaved,
    position: &AtomicU64,
    rows: u16,
    screen: &[u8],
) -> Option<String> {
    let mut gap = unsaved.lock().unwrap();
    let (count, why) = gap.as_ref()?;
    let text = format!("Ruca could not save {count} bytes of output: {why}");
    // The output may have stopped inside a sequence. The notice leaves the screen upwards, so
    // that a window keeps it above what is drawn next.
    let mut bytes =
        format!("\x1b\\\x1b[0m\x1b[r\x1b[{rows}H\r\n[{text}]\r\n\x1b[{rows}S").into_bytes();
    bytes.extend_from_slice(screen);
    if record(journal, &bytes).is_err() {
        return Some(text);
    }
    position.fetch_add(bytes.len() as u64, Ordering::Release);
    *gap = None;
    None
}

/// What was done to the screen on request.
#[derive(Default)]
struct Marks {
    /// Count actual resizes, including a resize back before publication.
    /// Older journals and non-interactive workers do not track these.
    resize_epoch: Option<u64>,
    /// Where the input modes were reset and the output was cleared, until that is saved.
    reset_at: Option<u64>,
    cleared_at: Option<u64>,
    /// The number of requests to clear, and at the last clear.
    requested: i64,
    cleared: i64,
}

impl Marks {
    fn resized(&mut self, size: &mut (u16, u16), new: (u16, u16)) {
        if *size != new {
            *size = new;
            if let Some(epoch) = &mut self.resize_epoch {
                *epoch += 1;
            }
        }
    }
}

#[test]
fn resize_epoch_counts_only_changes_even_when_the_grid_returns_before_publication() {
    let mut marks = Marks {
        resize_epoch: Some(0),
        ..Marks::default()
    };
    let mut size = (24, 80);
    for next in [(24, 80), (10, 20), (10, 20), (24, 80)] {
        marks.resized(&mut size, next);
    }
    assert_eq!(marks.resize_epoch, Some(2));
    assert_eq!(size, (24, 80));
    let mut old = Marks::default();
    old.resized(&mut size, (30, 100));
    assert_eq!(size, (30, 100));
    assert_eq!(old.resize_epoch, None);
}

fn snapshot(
    db: &Connection,
    pty: &PtySession,
    position: &AtomicU64,
    unsaved: &Unsaved,
    change: Option<Change>,
    marks: &mut Marks,
) -> io::Result<()> {
    let (rows, cols, bytes, position, error, flags) = pty.with_screen_state(change, |s, flags| {
        if change == Some(Change::Clear) && !s.alternate_screen() {
            marks.cleared_at = Some(position.load(Ordering::Acquire));
            marks.cleared = marks.requested;
        }
        let (rows, cols) = s.size();
        let bytes = s.state_formatted().into_bytes();
        // No output comes in between, as this holds the screen.
        let error = name_gap(db, unsaved, position, rows.get(), &bytes);
        (
            rows.get(),
            cols.get(),
            bytes,
            position.load(Ordering::Acquire),
            error,
            flags,
        )
    });
    if change == Some(Change::ResetInputModes) {
        marks.reset_at = Some(position);
    }
    let mut sql =
        "UPDATE session SET rows=?,cols=?,screen=?,position=?,error=?,revision=revision+1"
            .to_owned();
    let mut values: Vec<&dyn rusqlite::ToSql> = vec![&rows, &cols, &bytes, &position, &error];
    if marks.resize_epoch.is_some() {
        sql += ",resize_epoch=?";
        values.push(&marks.resize_epoch);
    }
    // New attachments need the live keyboard state even after the negotiation
    // bytes have fallen out of the journal. Keep it atomic with the grid.
    if flags.is_some() {
        sql += ",keyboard_flags=?";
        values.push(&flags);
    }
    if marks.reset_at.is_some() {
        sql += ",reset_at=?";
        values.push(&marks.reset_at);
    }
    if marks.cleared_at.is_some() {
        sql += ",cleared_at=?";
        values.push(&marks.cleared_at);
    }
    db.execute(&sql, &values[..]).map_err(db_err)?;
    marks.reset_at = None;
    marks.cleared_at = None;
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
