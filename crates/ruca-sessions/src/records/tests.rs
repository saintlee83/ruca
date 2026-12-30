//! No worker is started: the records are what one leaves behind.
use super::*;

/// What a terminal of the workspace `owner` that ran in `cwd` leaves behind.
fn record(store: &Store, owner: Option<&Path>, cwd: &Path) -> io::Result<Uuid> {
    let before: Vec<_> = store.list()?.iter().map(|row| row.id).collect();
    // A directory cannot be run.
    let started = match owner {
        Some(owner) => store.start_for_desktop(owner, cwd, &[], &[], cwd),
        None => store.start(cwd, &[], cwd),
    };
    assert!(started.is_err());
    let rows = store.list()?;
    let id = rows.iter().find(|row| !before.contains(&row.id));
    let session = store.open(id.unwrap().id)?;
    session.bind_activity(true, None)?;
    let folder = control::file_id(&control::open_directory(cwd)?)?;
    change(
        &session,
        "UPDATE workspace_activity SET root=?",
        &[&folder.as_slice()],
    );
    change(&session, "UPDATE session SET state='exited'", &[]);
    Ok(session.id)
}

fn change(session: &Session, sql: &str, with: &[&dyn rusqlite::ToSql]) {
    assert_eq!(session.db.execute(sql, with).unwrap(), 1);
}

fn found(store: &Store, workspace: &Path) -> io::Result<Vec<Uuid>> {
    let mut ids = store.workspace_records(workspace, |_| true)?.ids;
    ids.sort();
    Ok(ids)
}

#[test]
fn only_what_was_started_for_exactly_this_workspace_goes_with_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = canonical_path(temp.path())?;
    let store = Store::at(&root.join("profile"))?;
    let [feature, second, other] = ["feature", "feature-2", "other"].map(|name| root.join(name));
    let (nested, spare) = (feature.join("nested"), root.join("spare"));
    for folder in [&feature, &second, &other, &nested, &spare] {
        fs::create_dir(folder)?;
    }
    let mut own = [
        record(&store, Some(&feature), &feature)?,
        record(&store, Some(&feature), &nested)?,
    ];
    own.sort();
    // Beside it, a checkout in it, one that came from elsewhere, one that went elsewhere, and one
    // that no window started.
    let sibling = record(&store, Some(&second), &second)?;
    let within = record(&store, Some(&nested), &nested)?;
    record(&store, Some(&other), &feature)?;
    record(&store, Some(&feature), &other)?;
    record(&store, None, &feature)?;
    assert_eq!(found(&store, &feature)?, own);
    assert_eq!(found(&store, &second)?, [sibling]);
    assert_eq!(found(&store, &nested)?, [within]);
    let all = store.workspace_records(&feature, |_| true)?;
    assert!(all.bytes > 1000, "{}", all.bytes);
    // The window knows better.
    let one = store.workspace_records(&feature, |info| info.id != own[0])?;
    assert_eq!(one.ids, [own[1]]);

    // Its folder was moved away since, and another one is there, maybe with the same number.
    fs::remove_dir_all(&feature)?;
    fs::create_dir_all(&nested)?;
    assert!(found(&store, &feature)?.is_empty());
    let later = record(&store, Some(&feature), &feature)?;
    assert_eq!(found(&store, &feature)?, [later]);
    // One that is older than the record took its place.
    let away = root.join("away");
    fs::rename(&feature, &away)?;
    fs::rename(&spare, &feature)?;
    assert!(found(&store, &feature)?.is_empty());
    fs::rename(&feature, &spare)?;
    fs::rename(&away, &feature)?;
    assert_eq!(found(&store, &feature)?, [later]);
    // Older than its folder, it can only be about an earlier one.
    change(
        &store.open(later)?,
        "UPDATE session SET created=created-60000",
        &[],
    );
    assert!(found(&Store::at(&root.join("profile"))?, &feature)?.is_empty());
    Ok(())
}

#[test]
fn what_something_else_refers_to_stays() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = canonical_path(temp.path())?;
    let store = Store::at(&root.join("profile"))?;
    let workspace = root.join("topic");
    fs::create_dir(&workspace)?;
    let new = || record(&store, Some(&workspace), &workspace);
    let free = new()?;
    let chats = store.chats()?;
    let chat = chats.create(&workspace, chat::Provider::Codex)?.to_string();
    let say = |id: Uuid| {
        let mention = chat::mentions::Mention::new(
            "Shell",
            chat::mentions::Target::Terminal(id),
            "ruca-session",
        );
        let end = chat::mentions::notes(&[mention.unwrap()]);
        format!("See @\"Shell\"{end}")
    };
    let db = Connection::open(store.root.join("chats.sqlite3")).unwrap();
    let put = |sql: &str, with: &[&dyn rusqlite::ToSql]| {
        assert_eq!(db.execute(sql, with).unwrap(), 1);
    };
    let sent = new()?;
    put(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,'a',?,'completed',1)",
        &[&chat, &say(sent)],
    );
    let steered = new()?;
    let step = serde_json::json!([{"action": "Steered", "target": say(steered)}]);
    put(
        "INSERT INTO turns(chat,session,prompt,state,created,steps) VALUES(?,'b','',?,1,?)",
        &[&chat, &"completed", &step.to_string()],
    );
    let queued = new()?;
    put(
        "INSERT INTO chat_prompts(id,chat,prompt,revision,created) VALUES('c',?,?,1,1)",
        &[&chat, &say(queued)],
    );
    let run = new()?;
    put(
        "INSERT INTO schedule_terminal_runs(run,session,state,started,finished)
         VALUES('d',?,'completed',1,1)",
        &[&run.to_string()],
    );
    let follows = new()?;
    agent_run::record(&store.open(follows)?.db, Uuid::new_v4())?;
    for table in ["terminal_chat", "approved_start"] {
        let id = new()?;
        let sql = format!("CREATE TABLE {table}(x)");
        store.open(id)?.db.execute_batch(&sql).unwrap();
    }
    // A turn of a chat, and one whose worker never said where it ran.
    change(
        &store.open(new()?)?,
        "UPDATE workspace_activity SET interactive=0",
        &[],
    );
    change(&store.open(new()?)?, "DELETE FROM workspace_activity", &[]);
    assert_eq!(found(&store, &workspace)?, [free]);

    // A message named it after the confirmation did.
    put(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,'e',?,'completed',1)",
        &[&chat, &say(free)],
    );
    let before = store.list()?.len();
    store.delete_records(&[free], Duration::ZERO)?;
    assert_eq!(store.list()?.len(), before);
    Ok(())
}

#[test]
fn a_record_goes_as_a_whole_once_its_worker_is_gone() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = canonical_path(temp.path())?;
    let store = Store::at(&root.join("profile"))?;
    let [held, free] = [
        record(&store, Some(&root), &root)?,
        record(&store, Some(&root), &root)?,
    ];
    // As it was listed, it is known to have ended.
    assert_eq!(store.list()?.len(), 2);
    let folder = |id: Uuid| store.root.join(id.to_string());
    let worker = fs::File::open(folder(held).join("owner.lock"))?;
    // Not `try_lock`: a program another test starts right now can hold a copy for a moment.
    worker.lock()?;
    let gone = Uuid::new_v4();
    let error = store
        .delete_records(&[held, gone, free], Duration::from_millis(100))
        .unwrap_err();
    assert!(error.to_string().contains("has not stopped"), "{error}");
    assert!(folder(held).join("session.sqlite3").exists());
    let left: Vec<_> = store.list()?.iter().map(|row| row.id).collect();
    assert_eq!(left, [held]);
    let open = store.open(free).err().unwrap();
    assert_eq!(open.kind(), io::ErrorKind::NotFound);
    // Asking for it did not make it again.
    assert!(!folder(free).exists());

    // One that still runs, and ends in time.
    change(
        &store.open(held)?,
        "UPDATE session SET state='running'",
        &[],
    );
    let store = Store::at(&root.join("profile"))?;
    let (other, begun) = (store.clone(), std::sync::Barrier::new(2));
    thread::scope(|scope| {
        let deletion = scope.spawn(|| {
            begun.wait();
            other.delete_records(&[held], Duration::from_secs(60))
        });
        begun.wait();
        let session = store.open(held)?;
        thread::sleep(Duration::from_millis(60));
        assert!(folder(held).join("session.sqlite3").exists());
        change(&session, "UPDATE session SET state='stopped'", &[]);
        drop((session, worker));
        deletion.join().unwrap()
    })?;
    assert!(store.list()?.is_empty());
    // The worker of one that begins does not have its lock yet.
    let begins = record(&store, Some(&root), &root)?;
    let session = store.open(begins)?;
    change(&session, "UPDATE session SET state='starting'", &[]);
    assert!(store.delete_records(&[begins], Duration::ZERO).is_err());
    assert_eq!(session.info()?.state, State::Starting);
    assert!(folder(begins).join("session.sqlite3").exists());
    let mut names = store.root.read_dir()?.flatten().map(|e| e.file_name());
    assert!(!names.any(|name| name.to_string_lossy().starts_with(GONE)));
    Ok(())
}

#[test]
fn a_list_leaves_out_a_record_that_is_deleted_while_it_is_read() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = canonical_path(temp.path())?;
    let store = Store::at(&root.join("profile"))?;
    let [goes, stays] = [record(&store, None, &root)?, record(&store, None, &root)?];
    let other = Store::at(&root.join("profile"))?;
    let rows = other.list_for_desktop(|id| {
        if id == goes {
            store
                .delete_records(&[id], Duration::from_secs(60))
                .unwrap();
        }
        true
    })?;
    let ids: Vec<_> = rows.iter().map(|(info, _)| info.id).collect();
    assert_eq!(ids, [stays]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_in_place_of_a_record_or_in_it_leads_to_nothing_that_goes() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let root = canonical_path(temp.path())?;
    let store = Store::at(&root.join("profile"))?;
    let id = record(&store, Some(&root), &root)?;
    let kept = root.join("kept");
    fs::create_dir(&kept)?;
    fs::write(kept.join("file"), "x")?;
    symlink(&kept, store.root.join(id.to_string()).join("link"))?;
    store.delete_records(&[id], Duration::from_secs(60))?;
    assert!(store.list()?.is_empty() && kept.join("file").exists());

    // The record itself was put elsewhere.
    let id = record(&store, Some(&root), &root)?;
    let (folder, away) = (store.root.join(id.to_string()), root.join("away"));
    fs::rename(&folder, &away)?;
    symlink(&away, &folder)?;
    assert!(store.delete_records(&[id], Duration::ZERO).is_err());
    assert!(away.join("session.sqlite3").exists() && folder.is_symlink());
    assert!(found(&Store::at(&root.join("profile"))?, &root)?.is_empty());
    // It is still told of when nobody can follow the link, and not taken for a deleted one.
    fs::rename(&away, root.join("unplugged"))?;
    let rows = Store::at(&root.join("profile"))?.list()?;
    assert!(rows.len() == 1 && rows[0].id == id && rows[0].unread());

    // So was the workspace, and what goes is only the link.
    let (feature, moved) = (root.join("feature"), root.join("moved"));
    fs::create_dir(&feature)?;
    let id = record(&store, Some(&feature), &feature)?;
    assert_eq!(found(&store, &feature)?, [id]);
    fs::rename(&feature, &moved)?;
    symlink(&moved, &feature)?;
    assert!(found(&store, &feature)?.is_empty());
    Ok(())
}

#[test]
fn old_output_needs_a_missing_folder_and_a_fresh_review() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = canonical_path(temp.path())?;
    let store = Store::at(&root.join("profile"))?;
    let home = root.join("gone");
    let away = root.join("restored");
    fs::create_dir(&home)?;
    let ended = record(&store, Some(&home), &home)?;
    let still_open = record(&store, Some(&home), &home)?;
    let not_a_terminal = record(&store, Some(&home), &home)?;
    change(
        &store.open(not_a_terminal)?,
        "UPDATE workspace_activity SET interactive=0",
        &[],
    );
    let cli = record(&store, None, &home)?;
    let shared = record(&store, Some(&home), &home)?;
    store
        .open(shared)?
        .db
        .execute_batch("CREATE TABLE approved_start(x)")
        .unwrap();
    let read = || store.earlier_output(|id| id == still_open);
    assert!(read()?.is_empty());
    fs::rename(&home, &away)?;
    let rows = read()?;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.workspace(), home);
    assert_eq!(row.terminals().len(), 1);
    assert_eq!(row.terminals()[0].0, ended);
    assert!(row.bytes() > 0);
    assert!(store.delete_earlier_output(row, |id| id == ended).is_err());
    fs::rename(&away, &home)?;
    assert!(store.delete_earlier_output(row, |_| false).is_err());
    assert!(store.open(ended).is_ok());
    fs::rename(&home, &away)?;
    // A disk can return after the first check, while waiting for the owner to let go.
    let called = std::cell::Cell::new(false);
    let returning = |_| {
        if called.replace(true) {
            fs::rename(&away, &home).unwrap();
        }
        false
    };
    assert!(store.delete_earlier_output(row, returning).is_err());
    assert!(store.open(ended).is_ok());
    fs::rename(&home, &away)?;
    let later = record(&store, Some(&away), &away)?;
    store.delete_earlier_output(row, |id| id == still_open)?;
    assert!(store.open(ended).is_err());
    for id in [still_open, not_a_terminal, cli, shared, later] {
        assert!(store.open(id).is_ok());
    }
    assert!(away.is_dir());
    Ok(())
}
