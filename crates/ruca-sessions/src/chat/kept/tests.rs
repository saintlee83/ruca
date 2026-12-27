use super::*;
use crate::chat::Provider;
use rusqlite::{Connection, ffi, params};
use std::path::Path;

fn store(root: &Path) -> io::Result<Store> {
    Store::at(&root.join("profile"))
}

fn stand(kept: &mut Kept, store: &Store) -> io::Result<Stand> {
    Ok(kept.look(store)?.1)
}

#[test]
fn the_stand_moves_only_with_a_write_by_anybody() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = store(root.path())?;
    let mut kept = Kept::default();
    let first = stand(&mut kept, &store)?;
    store.chats()?.list()?;
    assert_eq!(stand(&mut kept, &store)?, first);

    // Another connection, as another window or a worker has.
    let id = store.chats()?.create(root.path(), Provider::Claude)?;
    let (chats, other) = kept.look(&store)?;
    assert_ne!(other, first);
    assert_eq!(chats.list()?[0].id, id);

    // Its own, as a reader that finds a dead worker does.
    chats
        .db
        .execute("UPDATE chats SET created=1", [])
        .map_err(db_err)?;
    let own = stand(&mut kept, &store)?;
    assert_ne!(own, other);
    assert_eq!(stand(&mut kept, &store)?, own);
    assert_eq!(kept.opened, 1);
    Ok(())
}

#[test]
fn a_newer_schema_is_refused_as_on_opening_and_an_older_one_is_completed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = store(root.path())?;
    let mut kept = Kept::default();
    kept.look(&store)?;
    let db = Connection::open(store.root.join(DATABASE)).map_err(db_err)?;
    db.execute_batch("DROP TABLE chat_mcp_servers")
        .map_err(db_err)?;
    let id = store.chats()?.create(root.path(), Provider::Claude)?;
    kept.look(&store)?.0.mcp_servers(id)?;
    db.execute_batch("DROP TABLE chat_mcp_servers")
        .map_err(db_err)?;
    kept.look(&store)?.0.mcp_servers(id)?;

    db.pragma_update(None, "user_version", 99).map_err(db_err)?;
    for _ in 0..2 {
        let refused = kept.look(&store).map(drop).unwrap_err();
        assert!(refused.to_string().contains("different schema"));
    }
    db.pragma_update(None, "user_version", 8).map_err(db_err)?;
    assert_eq!(kept.look(&store)?.0.list()?.len(), 1);
    Ok(())
}

#[test]
fn another_profile_and_a_database_put_in_place_are_opened_anew() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (old, new) = (store(root.path())?, store(&root.path().join("new"))?);
    let mut kept = Kept::default();
    let first = stand(&mut kept, &old)?;
    let id = new.chats()?.create(root.path(), Provider::Claude)?;
    let (chats, other) = kept.look(&new)?;
    assert_eq!(chats.list()?[0].id, id);
    assert_ne!(other, first);
    let back = stand(&mut kept, &old)?;
    assert!(back != first && back != other);

    // Windows does not let anybody replace a file that SQLite has open.
    #[cfg(unix)]
    {
        Kept::default().look(&new)?;
        kept.look(&old)?;
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(old.root.join(format!("{DATABASE}{end}")));
        }
        std::fs::rename(new.root.join(DATABASE), old.root.join(DATABASE))?;
        let (chats, now) = kept.look(&old)?;
        assert_eq!(chats.list()?[0].id, id);
        assert_ne!(now, back);
    }
    Ok(())
}

#[test]
fn a_workspace_lists_its_own_chats_and_no_others() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = store(root.path())?.chats()?;
    let (one, two) = (root.path().join("one"), root.path().join("two"));
    std::fs::create_dir(&one)?;
    std::fs::create_dir(&two)?;
    chats.create(&two, Provider::Claude)?;
    let mine = [
        chats.create(&one, Provider::Claude)?,
        chats.create(&one, Provider::Codex)?,
    ];
    let listed = chats.list_in(&one.canonicalize()?)?;
    let filtered: Vec<_> = chats.list()?.into_iter().map(|c| c.id).collect();
    let filtered: Vec<_> = filtered.into_iter().filter(|c| mine.contains(c)).collect();
    assert_eq!(listed.iter().map(|c| c.id).collect::<Vec<_>>(), filtered);
    assert_eq!(listed.len(), 2);
    Ok(())
}

fn turn(chats: &Chats, chat: Uuid, state: &str) -> io::Result<u64> {
    let sql = "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Do it',?,?)";
    let new = Uuid::new_v4().to_string();
    let row = params![chat.to_string(), new, state, super::super::now()];
    chats.db.execute(sql, row).map_err(db_err)?;
    Ok(chats.db.last_insert_rowid() as u64)
}

#[test]
fn only_what_changed_is_read_again() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = store(root.path())?.chats()?;
    let id = chats.create(root.path(), Provider::Claude)?;
    let mut all = vec![];
    for _ in 0..9 {
        all.push(turn(&chats, id, "completed")?);
    }
    all.push(turn(&chats, id, "running")?);
    let (mut known, mut turns) = (Known::default(), vec![]);
    let mut look = |limit| -> io::Result<usize> {
        READ.set(0);
        turns = chats.history_again(&mut known, &turns, id, None, limit)?;
        let whole = chats.history(id, None, limit)?;
        assert_eq!(
            serde_json::to_string(&turns)?,
            serde_json::to_string(&whole)?
        );
        Ok(READ.get())
    };
    assert_eq!(look(10)?, 10);
    // A running turn can have new words of any length.
    assert_eq!(look(10)?, 1);
    let set = |what: &str, turn: u64| {
        let sql = format!("UPDATE turns SET {what} WHERE number=?");
        assert_eq!(chats.db.execute(&sql, [turn]).unwrap(), 1);
    };
    // What came late to a turn that was over: a step, an answer, a failure.
    let step = r#"steps='[{"action":"Read","target":"a"}]'"#;
    for what in [step, "answer='Late'", "error=''", "finished=2"] {
        set(what, all[3]);
        assert_eq!((look(10)?, look(10)?), (2, 1), "{what}");
    }
    set("state='completed'", all[9]);
    assert_eq!((look(10)?, look(10)?), (1, 0));
    // One more moves the page on, and one that went leaves room for the one before.
    all.push(turn(&chats, id, "failed")?);
    assert_eq!((look(10)?, look(10)?), (1, 0));
    set("chat='away'", all[10]);
    assert_eq!((look(10)?, look(10)?), (1, 0));
    Ok(())
}

#[test]
fn a_hold_that_ran_out_and_a_dead_worker_are_noticed_without_a_write() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = store(root.path())?.chats()?;
    let id = chats.create(root.path(), Provider::Claude)?;
    assert!(!chats.passed(id, 0)?);
    assert!(chats.passed(id, 1)?);
    let turn = turn(&chats, id, "running")?;
    assert!(!chats.passed(id, 0)?);
    // It is given up twelve seconds after it was asked for.
    let old = "UPDATE turns SET created=created-60000 WHERE number=?";
    chats.db.execute(old, [turn]).map_err(db_err)?;
    assert!(chats.passed(id, 0)?);
    assert_eq!(chats.history(id, None, 1)?[0].state, "interrupted");
    assert!(!chats.passed(id, 0)?);
    Ok(())
}

/// The steps of SQLite's machine that some work takes, which tell more than time does.
fn steps(chats: &Chats, work: impl FnOnce() -> io::Result<()>) -> io::Result<u64> {
    unsafe extern "C" fn count(steps: *mut std::ffi::c_void) -> std::ffi::c_int {
        unsafe { *steps.cast::<u64>() += 1 };
        0
    }
    let mut steps = 0u64;
    let at = (&raw mut steps).cast();
    // SAFETY: the handler is taken away before what it counts in goes.
    unsafe { ffi::sqlite3_progress_handler(chats.db.handle(), 1, Some(count), at) };
    let done = work();
    unsafe { ffi::sqlite3_progress_handler(chats.db.handle(), 0, None, std::ptr::null_mut()) };
    done.map(|()| steps)
}

#[test]
fn a_look_costs_the_same_beside_thousands_of_other_chats() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = store(root.path())?;
    let chats = store.chats()?;
    let mine = root.path().join("mine");
    std::fs::create_dir(&mine)?;
    let mine = mine.canonicalize()?;
    let id = chats.create(&mine, Provider::Claude)?;
    for _ in 0..3 {
        turn(&chats, id, "completed")?;
    }
    let active = turn(&chats, id, "running")?;
    chats.queue_add(id, "Later".into())?;
    let active = chats.history(id, Some(active + 1), 1)?.remove(0).session;
    // What the desktop's `Chat::read` asks for, in its order.
    let read = || -> io::Result<()> {
        chats.list_in(&mine)?;
        chats.bots()?;
        chats.steers(id)?;
        let (mut known, mut turns) = (Known::default(), vec![]);
        for _ in 0..2 {
            turns = chats.history_again(&mut known, &turns, id, None, 100)?;
        }
        let shown = turns[0].number..=turns[turns.len() - 1].number;
        chats.chat_runs(id, shown.clone())?;
        chats.asks(id, Some(shown.clone()))?;
        chats.bot_record(id, Some(shown))?;
        chats.bot_of_chat(id)?;
        chats.queue_review(id)?;
        chats.queue_upcoming(id, 0)?;
        chats.steerable(id)?;
        chats.interruptible(id)?;
        chats.turn_retry(active)?;
        chats.subagent_stops(id)?;
        chats.options(id, None, None)?;
        chats.plan_mode(id)?;
        chats.thread(id)?;
        chats.rewinds(id)?;
        chats.pending_fork(id)?;
        chats.rewind_undo(id)?;
        chats.forked_from(id)?;
        chats.context_usage(id)?;
        chats.usage_limit(id)?;
        chats.passed(id, 0).map(drop)
    };
    read()?;
    let alone = steps(&chats, read)?;
    chats
        .db
        .execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<4000)
             INSERT INTO chats(id,cwd,provider,created)
                SELECT printf('%08x-0000-4000-8000-000000000000',i),CAST('\"/other/'||i%50||'\"' AS BLOB),'claude',i FROM n;
             INSERT INTO turns(chat,session,prompt,answer,state,created,finished)
                SELECT id,lower(hex(randomblob(16))),'Do it','Done','completed',1,1 FROM chats
                WHERE cwd<>(SELECT cwd FROM chats ORDER BY rowid LIMIT 1);
             INSERT INTO chat_prompts(id,chat,prompt,revision,created)
                SELECT 'q'||id,id,'Later',1,1 FROM chats
                WHERE cwd<>(SELECT cwd FROM chats ORDER BY rowid LIMIT 1);",
        )
        .map_err(db_err)?;
    let beside = steps(&chats, read)?;
    // An index of thousands is a step or two deeper, and no more.
    assert!(beside < alone + alone / 4, "{alone} and then {beside}");

    // A store of an earlier Ruca gets the index as it is opened.
    let drop = "DROP INDEX chats_of_folder";
    chats.db.execute_batch(drop).map_err(db_err)?;
    let without = steps(&chats, read)?;
    // Two for each of the others at least.
    assert!(without > beside + 8000, "{beside} and then {without}");
    assert_eq!(steps(&store.chats()?, || Ok(()))?, 0);
    assert!(steps(&chats, read)? < alone + alone / 4);
    Ok(())
}
