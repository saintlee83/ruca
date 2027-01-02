//! Exercise the control journal without a child process. The trigger stands
//! in for the worker's acknowledged resize and records every queued byte.
use super::*;

fn fixture(root: &Path, directory: &File) -> io::Result<Session> {
    let db = Connection::open_in_memory().map_err(db_err)?;
    db.execute_batch("CREATE TABLE session(id INTEGER PRIMARY KEY, cwd BLOB, title TEXT,
        created INTEGER, state TEXT, code INTEGER, error TEXT, stop INTEGER, rows INTEGER, cols INTEGER);
        CREATE TABLE size(id INTEGER PRIMARY KEY, rows INTEGER, cols INTEGER);
        CREATE TABLE input(id INTEGER PRIMARY KEY, data BLOB);
        CREATE TABLE applied(rows INTEGER, cols INTEGER, bytes INTEGER);").map_err(db_err)?;
    db.execute(
        "INSERT INTO session VALUES(1,?,'',1,'running',NULL,NULL,0,24,80)",
        [serde_json::to_vec(root.as_os_str())?],
    )
    .map_err(db_err)?;
    let session = Session::from_db(Uuid::new_v4(), root.to_owned(), db)?;
    session.bind_control_workspace(root, false)?;
    session
        .db
        .execute(
            "INSERT INTO control_workspace VALUES(?)",
            [file_id(directory)?.as_slice()],
        )
        .map_err(db_err)?;
    Ok(session)
}

fn acknowledge(session: &Session) -> io::Result<()> {
    session
        .db
        .execute_batch(
            "CREATE TRIGGER consume AFTER INSERT ON control_pending BEGIN
        INSERT INTO applied SELECT c.rows,c.cols,length(i.data) FROM control_pending c
            JOIN input i ON i.id=c.input_id ORDER BY i.id;
        UPDATE size SET rows=NEW.rows,cols=NEW.cols WHERE id=1;
        DELETE FROM input WHERE id IN (SELECT input_id FROM control_pending);
        DELETE FROM control_pending;
    END;",
        )
        .map_err(db_err)
}

#[test]
fn guarded_fit_keeps_the_baseline_and_replays_without_stealing_a_newer_fit() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let directory = open_directory(temp.path())?;
    let owner = File::create_new(temp.path().join("owner.lock"))?;
    owner.lock()?;
    let mut session = fixture(temp.path(), &directory)?;
    acknowledge(&session)?;
    let first = Fit {
        owner: Uuid::new_v4(),
        generation: Uuid::new_v4(),
    };
    let second = Fit {
        generation: Uuid::new_v4(),
        ..first
    };
    let third = Fit {
        owner: Uuid::new_v4(),
        generation: Uuid::new_v4(),
    };
    let claim = |session: &mut Session, fit: Fit, rows: u16| {
        session.guarded_fit(
            &directory,
            &fit.generation.to_string(),
            fit,
            Some((rows, 90)),
        )
    };
    session.control(
        &directory,
        "stream",
        Control::Fit {
            client: "mux-fixture",
            rows: 30,
            cols: 90,
        },
    )?;
    assert!(matches!(
        claim(&mut session, first, 31)?,
        Accepted::Size {
            previous: Some((24, 80)),
            ..
        }
    ));
    assert!(matches!(
        claim(&mut session, second, 32)?,
        Accepted::Size {
            previous: Some((24, 80)),
            ..
        }
    ));
    for client in [
        "mux-fixture",
        "ruca-remote",
        &first.owner.to_string(),
        &second.key()?,
    ] {
        assert!(
            session
                .control(&directory, "legacy", Control::Restore { client })
                .is_err()
        );
    }
    assert!(
        session
            .control(
                &directory,
                "adjust",
                Control::Adjust {
                    client: "mux-fixture",
                    rows: 55,
                    cols: 110
                }
            )
            .is_err()
    );
    let wrong_owner = Fit {
        owner: third.owner,
        ..second
    };
    for (id, fit) in [("old", first), ("wrong", wrong_owner)] {
        assert!(matches!(
            session.guarded_fit(&directory, id, fit, None)?,
            Accepted::NotRestored
        ));
        assert!(session.owns_fit(second)?);
    }
    let restored = |session: &mut Session| session.guarded_fit(&directory, "restore", second, None);
    assert!(matches!(
        restored(&mut session)?,
        Accepted::Size {
            rows: 24,
            cols: 80,
            previous: None
        }
    ));
    claim(&mut session, third, 33)?;
    assert!(matches!(
        restored(&mut session)?,
        Accepted::Size {
            rows: 24,
            cols: 80,
            previous: None
        }
    ));
    assert!(matches!(
        claim(&mut session, first, 31)?,
        Accepted::Size { rows: 31, .. }
    ));
    assert!(
        matches!(claim(&mut session,first,36), Err(e) if e.kind()==io::ErrorKind::AlreadyExists)
    );
    assert!(
        matches!(session.guarded_fit(&directory,"restore",third,None), Err(e) if e.kind()==io::ErrorKind::AlreadyExists)
    );
    assert!(session.owns_fit(third)?);
    let applied: (u32, u32, u32) = session
        .db
        .query_row(
            "SELECT count(*),sum(bytes),(SELECT rows FROM size) FROM applied",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(db_err)?;
    assert_eq!(applied, (5, 0, 33));
    Ok(())
}

#[test]
fn guarded_fit_respects_pending_restore_and_local_grid_changes_once() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let directory = open_directory(temp.path())?;
    let owner = File::create_new(temp.path().join("owner.lock"))?;
    owner.lock()?;
    let mut session = fixture(temp.path(), &directory)?;
    session.resize(30, 100)?;
    // The previous fit has been released, but its restore has yet to
    // reach the PTY. The new fit must remember 24x80, not 30x100.
    Session::queue_grid(&session.db, "previous-restore", 24, 80)?;
    acknowledge(&session)?;
    let fit = Fit {
        owner: Uuid::new_v4(),
        generation: Uuid::new_v4(),
    };
    let actual = session.guarded_fit(
        &directory,
        &fit.generation.to_string(),
        fit,
        Some((31, 101)),
    )?;
    assert!(matches!(
        actual,
        Accepted::Size {
            previous: Some((24, 80)),
            ..
        }
    ));
    session.resize(31, 101)?;
    assert!(session.owns_fit(fit)?);
    session.resize(42, 106)?;
    assert!(!session.owns_fit(fit)?);
    assert!(matches!(
        session.guarded_fit(&directory, "late", fit, None)?,
        Accepted::NotRestored
    ));
    let grid: (u16, u16, u32) = session
        .db
        .query_row(
            "SELECT rows,cols,(SELECT count(*) FROM applied) FROM size",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(db_err)?;
    assert_eq!(grid, (42, 106, 2));

    session
        .db
        .execute_batch("DROP TRIGGER consume")
        .map_err(db_err)?;
    let next = Fit {
        generation: Uuid::new_v4(),
        ..fit
    };
    session
        .db
        .execute("INSERT INTO control_fit VALUES(1,?,42,106)", [next.key()?])
        .map_err(db_err)?;
    Session::queue_grid(&session.db, &next.generation.to_string(), 32, 102)?;
    session.resize(32, 102)?;
    assert!(session.owns_fit(next)?);
    session.resize(43, 107)?;
    session.resize(43, 107)?;
    assert!(!session.owns_fit(next)?);
    assert_eq!(Session::pending_grid(&session.db)?, Some((43, 107)));
    let counts: (u32, u32, u32) = session
        .db
        .query_row(
            "SELECT count(*),sum(length(data)),(SELECT count(*) FROM control_pending) FROM input",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(db_err)?;
    assert_eq!(counts, (2, 0, 2));
    Ok(())
}
