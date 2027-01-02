//! Read the grid and journal together. A PTY writes bytes before it
//! publishes its next screen. A recovered viewer must not render those
//! bytes at an earlier size and then rewind its cursor on a resize.
use super::{Pane, Session, State, Store, db_err, denied, io};
use crate::Snapshot;

/// One subscription's last delivered page. A new cursor always needs
/// a screen first. Nothing in it authorizes a read.
#[derive(Clone, Copy, Default)]
pub struct ScreenCursor {
    offset: u64,
    cleared_at: u64,
    rows: u16,
    cols: u16,
    resize_epoch: Option<u64>,
    revision: u64,
}

pub enum ScreenChange {
    Scrollback {
        screen: Snapshot,
        first: u64,
        bytes: Vec<u8>,
        reset: bool,
    },
    Data {
        offset: u64,
        bytes: Vec<u8>,
        end: u64,
        running: bool,
    },
}

impl Pane {
    /// A live pane with no published change returns None, as does one
    /// whose original owner is finishing its final journal commit.
    pub fn screen_page(
        &self,
        store: &Store,
        cursor: &mut ScreenCursor,
        limit: usize,
    ) -> io::Result<Option<ScreenChange>> {
        let mut next = *cursor;
        let Some((_, change)) = self.read(store, |session, state| {
            read(session, state == State::Running, &mut next, limit)
        })?
        else {
            return Ok(None);
        };
        let change = change?;
        *cursor = next;
        Ok(change)
    }
}

fn read(
    session: &Session,
    running: bool,
    cursor: &mut ScreenCursor,
    limit: usize,
) -> io::Result<Option<ScreenChange>> {
    if !(1..=32 * 1024).contains(&limit) {
        return Err(denied());
    }
    let tx = session.db.unchecked_transaction().map_err(db_err)?;
    // A revision changes for ordinary output too. Avoid loading the
    // serialized screen unless the client really needs a replacement.
    let resize_epoch = if session.has_resize_epoch {
        tx.query_row("SELECT resize_epoch FROM session WHERE id=1", [], |r| {
            r.get(0)
        })
        .map_err(db_err)?
    } else {
        None
    };
    let (rows, cols, position, revision, first, end): (u16, u16, u64, u64, u64, u64) = tx
        .query_row(
            "SELECT rows,cols,position,revision,
          coalesce((SELECT end-length(data) FROM output ORDER BY end LIMIT 1),0),
          coalesce((SELECT max(end) FROM output),0) FROM session WHERE id=1",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .map_err(db_err)?;
    let cleared = session.cleared_at()?;
    let old = *cursor;
    if rows == 0
        || cols == 0
        || first > end
        || position > end
        || cleared > position
        || old.offset > end
        || (running && old.offset > position)
        || old.cleared_at > cleared
        || old.revision > revision
        || old.resize_epoch > resize_epoch
    {
        return Err(denied());
    }
    let next = ScreenCursor {
        offset: position,
        cleared_at: cleared,
        rows,
        cols,
        resize_epoch,
        revision,
    };
    let range = |start: u64, through: u64| {
        let (at, data) = session.output_between(start, through)?;
        if at != start || start.checked_add(data.len() as u64) != Some(through) {
            return Err(denied());
        }
        Ok(data)
    };
    // Older workers have no resize counter. A revision at the same
    // position or a skipped publication may hide a round-trip resize.
    let same_grid = old.rows == rows
        && old.cols == cols
        && old.resize_epoch == resize_epoch
        && (resize_epoch.is_some()
            || revision == old.revision
            || (revision - old.revision == 1 && position != old.offset));
    if same_grid && old.cleared_at == cleared && old.offset >= first.max(cleared) {
        // A lost worker may have written a final tail without another
        // screen. After exit, drain all retained bytes before sending end.
        let end = if running { position } else { end };
        if running && old.offset == end {
            return Ok(None);
        }
        let through = end.min(old.offset.saturating_add(limit as u64));
        let bytes = range(old.offset, through)?;
        *cursor = ScreenCursor {
            offset: through,
            ..next
        };
        return Ok(Some(ScreenChange::Data {
            offset: old.offset,
            bytes,
            end,
            running,
        }));
    }

    if running && position < first {
        // The journal rolled past the last published screen. Wait for
        // another commit instead of repeatedly sending an unusable screen.
        return Ok(None);
    }
    let mut screen = session.screen()?;
    if position < first {
        // No further screen will arrive. Only the retained tail is usable.
        screen.position = end;
        screen.revision = 0;
        screen.bytes.clear();
    }
    if screen.position < old.offset {
        return Err(denied());
    }
    let first = first
        .max(cleared)
        .max(screen.position.saturating_sub(limit as u64));
    let bytes = range(first, screen.position)?;
    let reset = old.rows != 0 && (old.offset < first || old.cleared_at != cleared);
    *cursor = ScreenCursor {
        offset: screen.position,
        ..next
    };
    Ok(Some(ScreenChange::Scrollback {
        screen,
        first,
        bytes,
        reset,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Uuid;

    fn fixture(epoch: bool) -> io::Result<Session> {
        let db = rusqlite::Connection::open_in_memory().map_err(db_err)?;
        db.execute_batch(
            "CREATE TABLE session(id INTEGER PRIMARY KEY, revision INTEGER,
            rows INTEGER,cols INTEGER,screen BLOB,position INTEGER,reset_at INTEGER,
            keyboard_flags INTEGER,cleared_at INTEGER);
            CREATE TABLE output(end INTEGER PRIMARY KEY,data BLOB);
            INSERT INTO session VALUES(1,1,24,80,X'616263',3,NULL,NULL,NULL);
            INSERT INTO output VALUES(6,X'616263646566');",
        )
        .map_err(db_err)?;
        if epoch {
            db.execute_batch("ALTER TABLE session ADD COLUMN resize_epoch INTEGER DEFAULT 0")
                .map_err(db_err)?;
        }
        Session::from_db(Uuid::new_v4(), Default::default(), db)
    }

    #[test]
    fn ordinary_output_waits_for_publication_without_loading_the_screen() -> io::Result<()> {
        for epoch in [true, false] {
            let s = fixture(epoch)?;
            let mut cursor = ScreenCursor::default();
            let Some(ScreenChange::Scrollback { screen, bytes, .. }) =
                read(&s, true, &mut cursor, 32)?
            else {
                panic!()
            };
            assert_eq!(screen.position, 3);
            assert_eq!(bytes, b"abc");
            // SQLite TEXT deliberately cannot be decoded as a screen BLOB.
            s.db.execute_batch("UPDATE session SET screen='should not read'")
                .map_err(db_err)?;
            assert!(read(&s, true, &mut cursor, 32)?.is_none());
            s.db.execute_batch("UPDATE session SET position=6,revision=2")
                .map_err(db_err)?;
            for (start, expected) in [(3, &b"de"[..]), (5, &b"f"[..])] {
                let Some(ScreenChange::Data { offset, bytes, .. }) =
                    read(&s, true, &mut cursor, 2)?
                else {
                    panic!()
                };
                assert_eq!(offset, start);
                assert_eq!(bytes, expected);
            }
            assert!(read(&s, true, &mut cursor, 32)?.is_none());
            assert_eq!(cursor.offset, 6);
        }
        Ok(())
    }

    #[test]
    fn a_round_trip_resize_replaces_the_screen_once_and_clear_drops_the_old_tail() -> io::Result<()>
    {
        for epoch in [true, false] {
            let s = fixture(epoch)?;
            let mut cursor = ScreenCursor::default();
            assert!(read(&s, true, &mut cursor, 32)?.is_some());
            // A current worker can record even two resizes between reads
            // with intervening output. Older journals only expose revision.
            if epoch {
                s.db.execute_batch("UPDATE session SET resize_epoch=2,position=6")
                    .map_err(db_err)?;
            }
            s.db.execute_batch("UPDATE session SET revision=3,screen=X'78'")
                .map_err(db_err)?;
            let Some(ScreenChange::Scrollback { screen, .. }) = read(&s, true, &mut cursor, 32)?
            else {
                panic!()
            };
            assert_eq!(screen.bytes, b"x");
            assert_eq!(screen.position, if epoch { 6 } else { 3 });
            assert!(read(&s, true, &mut cursor, 32)?.is_none());

            s.db.execute_batch("UPDATE session SET revision=4,screen=X'',cleared_at=position")
                .map_err(db_err)?;
            let Some(ScreenChange::Scrollback {
                first,
                bytes,
                reset,
                ..
            }) = read(&s, true, &mut cursor, 32)?
            else {
                panic!()
            };
            assert_eq!(first, cursor.offset);
            assert!(bytes.is_empty() && reset);
            assert!(read(&s, true, &mut cursor, 32)?.is_none());
            s.db.execute_batch(
                "UPDATE session SET revision=5,rows=30,cols=100,screen=X'66',position=6",
            )
            .map_err(db_err)?;
            let Some(ScreenChange::Scrollback {
                screen,
                first,
                bytes,
                ..
            }) = read(&s, true, &mut cursor, 32)?
            else {
                panic!()
            };
            assert_eq!((screen.rows, screen.cols), (30, 100));
            assert_eq!(first, if epoch { 6 } else { 3 });
            assert_eq!(bytes, if epoch { &b""[..] } else { &b"def"[..] });
        }
        Ok(())
    }

    #[test]
    fn only_a_legacy_journal_needs_a_screen_when_intermediate_revisions_are_missing()
    -> io::Result<()> {
        for epoch in [true, false] {
            let s = fixture(epoch)?;
            let mut cursor = ScreenCursor::default();
            assert!(read(&s, true, &mut cursor, 32)?.is_some());
            s.db.execute_batch("UPDATE session SET position=6,revision=3,screen=X'66'")
                .map_err(db_err)?;
            let next = read(&s, true, &mut cursor, 32)?.unwrap();
            if epoch {
                assert!(matches!(next, ScreenChange::Data { offset: 3, .. }));
            } else {
                assert!(matches!(next, ScreenChange::Scrollback { .. }));
            }
            assert_eq!(cursor.offset, 6);
            assert!(read(&s, true, &mut cursor, 32)?.is_none());
        }
        Ok(())
    }

    #[test]
    fn retention_waits_for_a_new_screen_and_preserves_a_lost_workers_tail() -> io::Result<()> {
        for running in [true, false] {
            let s = fixture(true)?;
            let mut cursor = ScreenCursor::default();
            assert!(read(&s, true, &mut cursor, 32)?.is_some());
            s.db.execute_batch(
                "DELETE FROM output;
                INSERT INTO output VALUES(20,X'75767778797a');",
            )
            .map_err(db_err)?;
            assert!(read(&s, true, &mut cursor, 32)?.is_none());
            assert_eq!(cursor.offset, 3);
            if running {
                s.db.execute_batch("UPDATE session SET revision=2,position=20,screen=X'7a'")
                    .map_err(db_err)?;
            }
            let Some(ScreenChange::Scrollback {
                screen,
                first,
                bytes,
                reset,
            }) = read(&s, running, &mut cursor, 4)?
            else {
                panic!()
            };
            assert_eq!(first, 16);
            assert_eq!(bytes, b"wxyz");
            assert_eq!(screen.position, 20);
            assert_eq!(screen.bytes.is_empty(), !running);
            assert!(reset);
            if running {
                assert!(read(&s, true, &mut cursor, 32)?.is_none());
            } else {
                assert!(matches!(
                    read(&s, false, &mut cursor, 32)?,
                    Some(ScreenChange::Data {
                        offset: 20,
                        end: 20,
                        running: false,
                        ..
                    })
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn a_lost_worker_can_leave_bytes_after_the_last_screen() -> io::Result<()> {
        let s = fixture(true)?;
        let mut cursor = ScreenCursor::default();
        assert!(read(&s, true, &mut cursor, 32)?.is_some());
        let Some(ScreenChange::Data {
            offset,
            bytes,
            end,
            running,
        }) = read(&s, false, &mut cursor, 32)?
        else {
            panic!()
        };
        assert_eq!(offset, 3);
        assert_eq!(bytes, b"def");
        assert_eq!(end, 6);
        assert!(!running);
        Ok(())
    }
}
