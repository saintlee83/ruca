use super::*;
use crate::chat::Provider;
use std::io::{BufRead, Write};

fn store(root: &Path) -> io::Result<Store> {
    Store::at(&root.join("profile"))
}

fn raw(store: &Store) -> Connection {
    Connection::open(store.chat_file("")).unwrap()
}

fn said(result: io::Result<Chats>) -> String {
    result.map(drop).unwrap_err().to_string()
}

/// The names in the folder that begin as the database does.
fn names(store: &Store) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(&store.root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("chats."))
        .collect();
    names.sort();
    names
}

/// A profile with one chat and enough messages for pages of their own.
fn filled(root: &Path) -> io::Result<(Store, Uuid)> {
    let store = store(root)?;
    let chats = store.chats()?;
    let chat = chats.create(root, Provider::Claude)?;
    for _ in 0..200 {
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,?,?,'completed',1)",
                params![chat.to_string(), Uuid::new_v4().to_string(), "p", "a".repeat(2000)],
            )
            .map_err(db_err)?;
    }
    Ok((store, chat))
}

fn write_at(path: &Path, at: u64, bytes: &[u8]) {
    let mut file = fs::File::options().write(true).open(path).unwrap();
    file.seek(io::SeekFrom::Start(at)).unwrap();
    file.write_all(bytes).unwrap();
}

/// Makes the messages unreadable, and leaves the rest as it is.
fn damage_messages(store: &Store) {
    let db = raw(store);
    let root: u64 = db
        .query_row(
            "SELECT rootpage FROM sqlite_schema WHERE name='turns'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    db.close().unwrap();
    write_at(&store.chat_file(""), (root - 1) * 4096, &[0xff; 4096]);
}

#[test]
fn damage_is_said_in_words_wherever_it_is() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    type Damage = fn(&Store);
    let whole: [Damage; 2] = [
        |store| write_at(&store.chat_file(""), 0, &[b'x'; 100]),
        |store| {
            let file = fs::File::options().write(true).open(store.chat_file(""));
            file.unwrap().set_len(3 * 4096 + 17).unwrap();
        },
    ];
    for (at, damage) in whole.into_iter().enumerate() {
        let (store, _) = filled(&root.path().join(at.to_string()))?;
        assert!(store.chat_trouble()?.is_none());
        damage(&store);
        let met = chat_troubles_met();
        let error = said(store.chats());
        assert!(chat_troubles_met() > met);
        let path = store.chat_file("").display().to_string();
        assert!(
            error.contains(&path) && error.contains("damaged"),
            "{error}"
        );
        assert!(
            error.contains("Ruca's window offers to set the file aside"),
            "{error}"
        );
        let trouble = store.chat_trouble()?.unwrap();
        assert!(trouble.damaged && trouble.path == store.chat_file(""));
    }

    // Opening it finds nothing wrong.
    let (store, chat) = filled(&root.path().join("messages"))?;
    damage_messages(&store);
    let chats = store.chats()?;
    let error = chats.history(chat, None, 10).map(drop).unwrap_err();
    assert!(error.to_string().contains("The file is damaged"), "{error}");
    drop(chats);
    let trouble = store.chat_trouble()?.unwrap();
    assert!(trouble.damaged, "{}", trouble.reason);
    Ok(())
}

#[test]
fn an_emptied_file_keeps_its_log() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = store(root.path())?;
    fs::write(store.chat_file(""), "")?;
    fs::write(store.chat_file("-wal"), "what was written last")?;
    for _ in 0..2 {
        assert!(said(store.chats()).contains("its log is not"));
        assert_eq!(fs::read(store.chat_file("-wal"))?, b"what was written last");
    }
    let kept = store.set_chats_aside()?;
    let log = kept.with_extension("sqlite3-wal");
    assert_eq!(fs::read(log)?, b"what was written last");
    assert!(store.chats()?.list()?.is_empty());
    // Without a log there is nothing to lose: another opener has only just made the file.
    let new = self::store(&root.path().join("new"))?;
    fs::write(new.chat_file(""), "")?;
    assert!(new.chats()?.list()?.is_empty());
    Ok(())
}

#[test]
fn a_busy_file_is_not_damaged() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, _) = filled(root.path())?;
    let other = raw(&store);
    other
        .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN IMMEDIATE; DELETE FROM turns;")
        .map_err(db_err)?;
    let error = said(store.chats());
    assert!(error.contains("locked"), "{error}");
    let aside = store.set_chats_aside().unwrap_err().to_string();
    assert!(aside.contains("locked"), "{aside}");
    other.execute_batch("ROLLBACK").map_err(db_err)?;
    drop(other);
    assert_eq!(names(&store), [DATABASE]);
    assert_eq!(store.chats()?.list()?.len(), 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_file_that_the_system_does_not_open_is_not_damaged() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir()?;
    let (store, _) = filled(root.path())?;
    let mode = |mode| fs::set_permissions(store.chat_file(""), PermissionsExt::from_mode(mode));
    mode(0)?;
    // The superuser may read anything.
    let refused = fs::File::open(store.chat_file("")).is_err();
    let error = store.chats().map(drop);
    let trouble = store.chat_trouble();
    let aside = store.set_chats_aside();
    mode(0o600)?;
    if refused {
        let error = error.unwrap_err().to_string();
        assert!(
            error.contains("belong to you and can be written"),
            "{error}"
        );
        assert!(error.contains(&store.chat_file("").display().to_string()));
        assert!(!trouble?.unwrap().damaged);
        assert!(aside.is_err());
    }
    assert_eq!(names(&store), [DATABASE]);
    assert_eq!(store.chats()?.list()?.len(), 1);
    Ok(())
}

#[test]
fn a_newer_file_is_never_changed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = store(root.path())?;
    raw(&store)
        .execute_batch("CREATE TABLE chats(shape); PRAGMA user_version=9;")
        .map_err(db_err)?;
    let before = fs::read(store.chat_file(""))?;
    let error = said(store.chats());
    assert!(
        error.contains("Update Ruca") && !error.contains("aside"),
        "{error}"
    );
    assert!(!store.chat_trouble()?.unwrap().damaged);
    assert!(store.set_chats_aside().is_err());
    assert_eq!(fs::read(store.chat_file(""))?, before);
    assert_eq!(names(&store), [DATABASE]);
    Ok(())
}

#[test]
fn one_copy_is_kept_from_before_the_last_change_of_form() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, _) = filled(root.path())?;
    assert_eq!(names(&store), [DATABASE], "a new file needs no copy");
    let copy = || Connection::open(store.root.join(COPY)).unwrap();
    let count = |db: &Connection, sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0));
    let version = "SELECT user_version FROM pragma_user_version";
    let added = "SELECT count(*) FROM sqlite_schema WHERE name='chat_mcp_servers'";
    // What a former version left: first without an addition, then from before a column.
    for (change, form) in [
        ("DROP TABLE chat_mcp_servers", 8),
        (
            "ALTER TABLE chat_prompts DROP COLUMN image_ids; PRAGMA user_version=7;",
            7,
        ),
    ] {
        raw(&store).execute_batch(change).map_err(db_err)?;
        assert!(store.chats_outdated());
        assert_eq!(store.chats()?.list()?.len(), 1);
        assert!(!store.chats_outdated());
        let kept = copy();
        assert_eq!(count(&kept, version).unwrap(), form);
        assert_eq!(count(&kept, added).unwrap(), i64::from(form == 7));
        assert_eq!(count(&kept, "SELECT count(*) FROM turns").unwrap(), 200);
        assert_eq!(names(&store), [COPY, DATABASE]);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(store.root.join(COPY))?.permissions().mode();
        assert_eq!(mode & 0o077, 0);
    }
    let before = fs::metadata(store.root.join(COPY))?.modified()?;
    store.chats()?;
    assert_eq!(fs::metadata(store.root.join(COPY))?.modified()?, before);
    Ok(())
}

#[test]
fn without_a_copy_the_form_stays_and_the_chats_wait() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, _) = filled(root.path())?;
    raw(&store)
        .execute_batch("DROP TABLE chat_mcp_servers")
        .map_err(db_err)?;
    // Nothing can be written where the copy would grow.
    let blocked = store.root.join(PARTIAL);
    fs::create_dir(&blocked)?;
    let error = said(store.chats());
    assert!(
        error.contains("nothing was changed") && !error.contains("aside"),
        "{error}"
    );
    fs::remove_dir(&blocked)?;
    // The windows and pages that ask again do not each try it again.
    assert_eq!(said(store.chats()), error);
    let form = "SELECT count(*) FROM sqlite_schema WHERE name='chat_mcp_servers'";
    let missing: i64 = raw(&store).query_row(form, [], |r| r.get(0)).unwrap();
    assert_eq!(missing, 0);
    assert_eq!(names(&store), [DATABASE]);
    // Who asks to look again gets it at once.
    assert!(store.update_chats()?.is_none());
    assert_eq!(names(&store), [COPY, DATABASE]);

    assert_eq!(no_room(5_000_000, 5_000_000, root.path()), None);
    let why = no_room(5_000_001, 4_000_000, root.path()).unwrap();
    assert!(
        why.contains("needs 6 MB") && why.contains("4 MB are free"),
        "{why}"
    );
    Ok(())
}

/// The log counts as well, and a file with a hole makes it larger than any disk.
#[cfg(target_os = "linux")]
#[test]
fn a_disk_without_room_is_said_before_anything_is_written() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, _) = filled(root.path())?;
    let other = raw(&store);
    other
        .execute_batch("DROP TABLE chat_mcp_servers")
        .map_err(db_err)?;
    let log = fs::File::options()
        .write(true)
        .open(store.chat_file("-wal"))?;
    let length = log.metadata()?.len();
    log.set_len(8 << 40)?;
    let trouble = store.update_chats()?.unwrap();
    assert!(
        trouble.reason.contains("Free some space"),
        "{}",
        trouble.reason
    );
    assert!(!trouble.damaged && !store.root.join(PARTIAL).exists());
    log.set_len(length)?;
    assert!(store.update_chats()?.is_none());
    Ok(())
}

#[test]
fn a_damaged_file_is_set_aside_whole_and_only_when_nobody_uses_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, _) = filled(root.path())?;
    raw(&store)
        .execute_batch("DROP TABLE chat_mcp_servers")
        .map_err(db_err)?;
    assert!(store.chats()?.list()?.len() == 1 && store.set_chats_aside().is_err());
    damage_messages(&store);
    let user = store.chats()?;
    let error = store.set_chats_aside().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock, "{error}");
    assert!(store.root.join(COPY).exists());
    // Who had it open goes on.
    user.create(root.path(), Provider::Codex)?;
    drop(user);
    let before = fs::read(store.chat_file(""))?;
    let attached = Path::new("a chat/an attachment/notes.txt");
    let files = store.root.join(files::DIRECTORY).join(attached);
    fs::create_dir_all(files.parent().unwrap())?;
    fs::write(&files, "attached")?;
    let kept = store.set_chats_aside()?;
    assert_eq!(fs::read(&kept)?, before);
    // The new file knows nothing of them.
    store.chats()?.tidy_files();
    let files = kept.with_extension("files").join(attached);
    assert_eq!(fs::read(files)?, b"attached");
    let copy = kept.with_extension("before-update.sqlite3");
    let turns: i64 = Connection::open(&copy)
        .and_then(|db| db.query_row("SELECT count(*) FROM turns", [], |r| r.get(0)))
        .map_err(db_err)?;
    assert_eq!(turns, 200);
    assert!(!store.root.join(COPY).exists());
    assert!(store.chats()?.list()?.is_empty() && store.chat_trouble()?.is_none());
    assert_eq!(fs::read(&kept)?, before);
    Ok(())
}

#[test]
fn a_connection_of_another_process_keeps_the_file_in_place() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, _) = filled(root.path())?;
    damage_messages(&store);
    let mut other = Command::new(env::current_exe()?)
        .args(["--exact", "chat::database::tests::another_process"])
        .args(["--ignored", "--nocapture"])
        .env("RUCA_TEST_CHATS", root.path().join("profile"))
        .env("HOME", root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut lines = BufReader::new(other.stdout.take().unwrap()).lines();
    let ready = lines.any(|line| line.is_ok_and(|line| line.contains("chats are open")));
    let error = store.set_chats_aside().map_err(|e| e.kind());
    drop(other.stdin.take());
    assert!(other.wait()?.success() && ready);
    assert_eq!(error, Err(io::ErrorKind::WouldBlock));
    store.set_chats_aside()?;
    Ok(())
}

#[test]
#[ignore = "the other process of the test above"]
fn another_process() -> io::Result<()> {
    let profile = env::var_os("RUCA_TEST_CHATS").unwrap();
    let chats = Store::at(Path::new(&profile))?.chats()?;
    println!("chats are open");
    io::stdin().read_to_end(&mut Vec::new())?;
    drop(chats);
    Ok(())
}

/// Each chat that was made is in one of the two files, whoever came first.
#[test]
fn chats_made_meanwhile_are_in_one_file_or_the_other() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, first) = filled(root.path())?;
    damage_messages(&store);
    let made = Mutex::new(vec![first]);
    let done = AtomicBool::new(false);
    let kept = thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    let id = store
                        .chats()
                        .and_then(|chats| chats.create(root.path(), Provider::Claude))
                        .unwrap();
                    made.lock().unwrap().push(id);
                    thread::sleep(Duration::from_millis(3));
                }
            });
        }
        let until = Instant::now() + Duration::from_secs(90);
        let kept = loop {
            match store.set_chats_aside() {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {}
                kept => break kept,
            }
        };
        thread::sleep(Duration::from_millis(100));
        done.store(true, Ordering::Relaxed);
        kept
    })?;
    let mut found = Vec::new();
    for file in [&kept, &store.chat_file("")] {
        let db = Connection::open(file).map_err(db_err)?;
        let mut query = db.prepare("SELECT id FROM chats").map_err(db_err)?;
        let ids = query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_err)?;
        found.extend(ids.map(|id| id.unwrap().parse::<Uuid>().unwrap()));
    }
    let mut made = made.into_inner().unwrap();
    assert!(made.len() > 1);
    made.sort();
    found.sort();
    assert_eq!(made, found);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_file_opened_just_before_it_was_set_aside_is_let_go() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, _) = filled(root.path())?;
    damage_messages(&store);
    let open = || connect(&store.chat_file(""), false);
    assert!(kept_current(open()?, WAIT)?.is_some());
    let early = open()?;
    let kept = store.set_chats_aside()?;
    store.chats()?.create(root.path(), Provider::Codex)?;
    assert!(kept_current(early, WAIT)?.is_none());
    assert_eq!(store.chats()?.list()?.len(), 1);
    assert!(kept.exists());
    Ok(())
}

#[test]
fn a_failed_rename_takes_back_the_others() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let at = |name: &str| root.path().join(name);
    fs::write(at("one"), "1")?;
    fs::write(at("two"), "2")?;
    let moves = [
        (at("one"), at("one-aside")),
        (at("missing"), at("missing-aside")),
        (at("two"), at("no-such-folder/two")),
    ];
    assert!(rename_all(&moves).is_err());
    assert_eq!(fs::read(at("one"))?, b"1");
    assert_eq!(fs::read(at("two"))?, b"2");
    assert!(!at("one-aside").exists());
    Ok(())
}
