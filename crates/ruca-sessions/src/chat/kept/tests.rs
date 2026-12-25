use super::*;
use crate::chat::Provider;
use rusqlite::Connection;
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
