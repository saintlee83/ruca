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
        assert!(said(store.chats()).contains("The file is empty"));
        assert_eq!(fs::read(store.chat_file("-wal"))?, b"what was written last");
    }
    let kept = store.set_chats_aside()?;
    let log = kept.with_extension("sqlite3-wal");
    assert_eq!(fs::read(log)?, b"what was written last");
    assert!(store.chats()?.list()?.is_empty());
    // Without a sign of earlier chats, another opener has only just made the file.
    let new = self::store(&root.path().join("new"))?;
    fs::write(new.chat_file(""), "")?;
    assert!(new.chats()?.list()?.is_empty());
    Ok(())
}

/// Another disk, a clean-up or a restore from a backup can take the file away for a while.
#[test]
fn a_file_that_is_gone_or_emptied_is_missed_until_it_is_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let away = root.path().join("away");
    let empty = |store: &Store| fs::write(store.chat_file(""), "");
    let signs: [fn(&Store) -> io::Result<()>; 4] = [
        |_| Ok(()),
        |store| fs::write(store.chat_file("-wal"), "log"),
        |store| fs::create_dir(store.root.join(files::DIRECTORY)),
        |store| fs::write(store.root.join(COPY), "copy"),
    ];
    for (at, sign) in signs.into_iter().enumerate() {
        let store = store(&root.path().join(at.to_string()))?;
        assert!(store.chat_trouble()?.is_none() && !store.chats_outdated());
        assert!(names(&store).is_empty(), "looking makes no file");
        store.chats()?.create(root.path(), Provider::Claude)?;
        if at > 0 {
            // As an earlier Ruca left it.
            store.chat_gate()?.set_len(0)?;
        }
        fs::rename(store.chat_file(""), &away)?;
        sign(&store)?;
        for (file, said_it) in [("gone", "The file is gone"), ("empty", "The file is empty")] {
            if file == "empty" {
                empty(&store)?;
            }
            assert!(store.chats_outdated());
            let error = said(store.chats());
            assert!(error.contains(said_it), "{error}");
            assert!(store.chat_trouble()?.unwrap().damaged);
            assert_eq!(store.chat_file("").exists(), file == "empty");
        }
        let _ = fs::remove_file(store.chat_file("-wal"));
        fs::rename(&away, store.chat_file(""))?;
        assert!(store.chat_trouble()?.is_none());
        assert_eq!(store.chats()?.list()?.len(), 1);
        // Who does not have it any more can begin anew.
        fs::remove_file(store.chat_file(""))?;
        let kept = store.set_chats_aside()?;
        assert!(!kept.exists() && store.chat_trouble()?.is_none());
        assert!(store.chats()?.list()?.is_empty());
    }
    Ok(())
}

/// Ended between two renames, as Windows does the file first.
#[test]
fn what_is_left_of_a_move_that_was_cut_short_waits_for_the_next() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, _) = filled(root.path())?;
    damage_messages(&store);
    let attached = store.root.join(files::DIRECTORY).join("a chat");
    fs::create_dir_all(&attached)?;
    fs::write(store.chat_file("-wal"), "what was written last")?;
    fs::rename(
        store.chat_file(""),
        store.root.join("chats.damaged-one.sqlite3"),
    )?;
    assert!(said(store.chats()).contains("The file is gone"));
    assert!(attached.exists());
    let kept = store.set_chats_aside()?;
    assert!(kept.with_extension("files").join("a chat").exists());
    assert_eq!(
        fs::read(kept.with_extension("sqlite3-wal"))?,
        b"what was written last"
    );
    store.chats()?;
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

    // One that ended without a goodbye left a log: before it was first written into the file, and
    // after.
    let live = root.path().join("live.sqlite3");
    for folded in [false, true] {
        let log = live.with_extension("sqlite3-wal");
        let newer = Connection::open(&live).unwrap();
        newer
            .execute_batch("PRAGMA journal_mode=WAL; PRAGMA user_version=9;")
            .map_err(db_err)?;
        if folded {
            newer
                .execute_batch("PRAGMA wal_checkpoint;")
                .map_err(db_err)?;
        }
        newer
            .execute_batch("CREATE TABLE IF NOT EXISTS later(shape); INSERT INTO later VALUES(1);")
            .map_err(db_err)?;
        let store = self::store(&root.path().join(format!("log-{folded}")))?;
        fs::copy(&live, store.chat_file(""))?;
        fs::copy(&log, store.chat_file("-wal"))?;
        let bytes = || {
            (
                fs::read(store.chat_file("")),
                fs::read(store.chat_file("-wal")),
            )
        };
        let before = (bytes().0?, bytes().1?);
        assert_eq!(before.0.get(60..64) == Some(&[0, 0, 0, 9]), folded);
        assert!(said(store.chats()).contains("Update Ruca"));
        assert!(!store.chat_trouble()?.unwrap().damaged);
        assert_eq!((bytes().0?, bytes().1?), before);
        let index = names(&store).contains(&format!("{DATABASE}-shm"));
        assert!(!(folded && index), "{:?}", names(&store));
        drop(newer);
        fs::remove_file(&live)?;
    }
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
    // The log is not a part of the form. Some network disks never have one.
    raw(&store)
        .execute_batch("PRAGMA journal_mode=DELETE")
        .map_err(db_err)?;
    store.chats()?;
    assert_eq!(fs::metadata(store.root.join(COPY))?.modified()?, before);
    Ok(())
}

/// It still has what was deleted since.
#[test]
fn an_old_copy_goes_when_the_chats_are_whole() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, _) = filled(root.path())?;
    let copy = store.root.join(COPY);
    fs::write(&copy, "copy")?;
    let days_old = |days: u64| {
        let at = std::time::SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
        fs::File::options()
            .write(true)
            .open(&copy)
            .and_then(|file| file.set_modified(at))
    };
    days_old(13)?;
    store.tidy_chat_copy()?;
    assert!(copy.exists());
    days_old(15)?;
    let whole = fs::read(store.chat_file(""))?;
    damage_messages(&store);
    assert!(store.tidy_chat_copy().is_err() && copy.exists());
    fs::write(store.chat_file(""), whole)?;
    store.tidy_chat_copy()?;
    assert!(!copy.exists());
    Ok(())
}

#[test]
fn a_page_that_was_not_read_is_not_damaged() -> io::Result<()> {
    let head = "*** in database main ***\n";
    let of = |lines: &str| fault(&format!("{head}{lines}")).map(|found| found.map(str::to_owned));
    for line in [
        "Tree 9 page 12: unable to get the page. error code=266",
        "Freelist: failed to get page 12",
    ] {
        let error = of(&format!("{line}\nPage 13: never used")).unwrap_err();
        assert!(error.to_string().contains("did not give"), "{error}");
    }
    assert_eq!(of("Page 13: never used\nPage 14: never used")?, None);
    let broken = "Tree 9 page 12: btreeInitPage() returns error code 11";
    let found = of(&format!("Page 3: never used\n{broken}"))?;
    assert_eq!(found.as_deref(), Some(broken));
    assert_eq!(fault("NULL value in chats.id")?, None);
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
    assert!(!store.chat_trouble_still()?.unwrap().damaged);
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
    // What rewinding brings back to a workspace, and the folder for a workspace that came later.
    let snapshots = root.path().join("profile").join(file_snapshots::FOLDER);
    fs::create_dir_all(snapshots.join("a workspace/git"))?;
    let kept = store.set_chats_aside()?;
    assert_eq!(fs::read(&kept)?, before);
    // The new file knows nothing of them.
    store.chats()?.tidy_files();
    let files = kept.with_extension("files").join(attached);
    assert_eq!(fs::read(files)?, b"attached");
    let stamp = kept.file_stem().unwrap().to_str().unwrap();
    let moved = stamp.replace("chats", file_snapshots::FOLDER);
    let moved = snapshots.with_file_name(moved);
    assert!(moved.join("a workspace/git").exists() && !snapshots.exists());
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
                    let chats = store.chats();
                    match chats.and_then(|chats| chats.create(root.path(), Provider::Claude)) {
                        Ok(id) => made.lock().unwrap().push(id),
                        // On a slow disk the others can take longer than SQLite waits.
                        Err(e) => assert!(e.to_string().contains("database is locked"), "{e}"),
                    }
                    thread::sleep(Duration::from_millis(3));
                }
            });
        }
        let until = Instant::now() + Duration::from_secs(90);
        let kept = loop {
            match store.set_chats_aside() {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {
                    thread::sleep(Duration::from_millis(20));
                }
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

/// Such as from a move that was cut short in the same second.
#[test]
fn what_was_set_aside_before_is_never_written_over() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, _) = filled(root.path())?;
    damage_messages(&store);
    fs::write(store.root.join(COPY), "new")?;
    let now = jiff::Zoned::now();
    let before: Vec<_> = (0..60)
        .map(|after| {
            let at = &now + Duration::from_secs(after);
            let stamp = at.strftime("%Y-%m-%d-%H%M%S");
            store
                .root
                .join(format!("chats.damaged-{stamp}.before-update.sqlite3"))
        })
        .collect();
    for copy in &before {
        fs::write(copy, "old")?;
    }
    let error = store.set_chats_aside().unwrap_err().to_string();
    assert!(error.contains("is there already"), "{error}");
    for copy in &before {
        assert_eq!(fs::read(copy)?, b"old");
    }
    assert!(store.chat_file("").exists() && store.root.join(COPY).exists());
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
