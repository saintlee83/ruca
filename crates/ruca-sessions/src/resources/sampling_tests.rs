//! Private synthetic rows exercise the same read-only SQLite path as the
//! sampler. No terminal program, user database, or profile lookup is needed.
use super::*;
use std::os::unix::fs::MetadataExt;

struct Fixture {
    _temp: tempfile::TempDir,
    store: Store,
    cwd: PathBuf,
    handle: fs::File,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path().canonicalize()?;
        let store = Store::at(&cwd.join("profile"))?;
        let handle = control::open_directory(&cwd)?;
        Ok(Self {
            _temp: temp,
            store,
            cwd,
            handle,
        })
    }

    fn profile(&self) -> &Path {
        self.store.root.parent().unwrap()
    }

    fn session(&self, id: Uuid, state: &str) -> io::Result<PathBuf> {
        let dir = self.store.root.join(id.to_string());
        private::directory(&dir)?;
        let path = dir.join("session.sqlite3");
        let db = connect(&path, true)?;
        db.execute_batch("PRAGMA journal_mode=WAL;
          CREATE TABLE session(id INTEGER PRIMARY KEY, cwd BLOB, title TEXT, created INTEGER, state TEXT, code INTEGER, error TEXT);
          CREATE TABLE workspace_activity(root BLOB PRIMARY KEY, interactive INTEGER, last_output_at INTEGER);").map_err(db_err)?;
        db.execute(
            "INSERT INTO session VALUES(1,?,'sample',1,?,NULL,NULL)",
            params![serde_json::to_vec(self.cwd.as_os_str())?, state],
        )
        .map_err(db_err)?;
        db.execute(
            "INSERT INTO workspace_activity VALUES(?,1,7)",
            [control::file_id(&self.handle)?.as_slice()],
        )
        .map_err(db_err)?;
        fs::File::create_new(dir.join("owner.lock"))?;
        Ok(dir)
    }
}

fn precise(dir: &Path) -> io::Result<bool> {
    let info = dir.join("session.sqlite3").symlink_metadata()?;
    Ok(info.ctime_nsec() != 0 && info.ino() != 0)
}

fn shared_memory(dir: &Path) -> io::Result<Option<(u64, i64, i64)>> {
    match dir.join("session.sqlite3-shm").symlink_metadata() {
        Ok(info) => Ok(Some((info.ino(), info.ctime(), info.ctime_nsec()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[test]
fn repeated_measurement_does_not_rewrite_shared_memory_for_closed_sessions() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let dir = fixture.session(Uuid::new_v4(), "exited")?;
    let mut sampler = Sampler::default();
    let mut sample =
        || sampler.measure(fixture.profile(), &[(&fixture.cwd, &fixture.handle)], false);
    assert!(sample()?.rows.is_empty());
    let initial = shared_memory(&dir)?;
    thread::sleep(Duration::from_millis(25));
    for _ in 0..3 {
        assert!(sample()?.rows.is_empty());
        if precise(&dir)? {
            assert_eq!(shared_memory(&dir)?, initial);
        }
    }
    Ok(())
}

impl Fixture {
    /// The boundary callback runs for every database opened, even outside
    /// the selected workspace. Verify omissions independently of the OS VFS.
    fn scanned(&self, cache: &mut activity::Finished) -> io::Result<HashSet<Uuid>> {
        let mut opened = HashSet::new();
        activity::visit_bound_with(
            self.profile(),
            &[(&self.cwd, &self.handle)],
            false,
            Some(cache),
            |s| {
                opened.insert(s.id());
                Ok(())
            },
            |_, _, _, _, _, _| Ok(()),
        )?;
        Ok(opened)
    }

    fn expect_scan(
        &self,
        cache: &mut activity::Finished,
        required: &[Uuid],
        unchanged: &[Uuid],
    ) -> io::Result<()> {
        let mut expected: HashSet<_> = required.iter().copied().collect();
        // On filesystems that cannot tell multiple writes in the same second
        // apart we require fresh reads, even for unchanged final sessions.
        for id in unchanged {
            if !precise(&self.store.root.join(id.to_string()))? {
                expected.insert(*id);
            }
        }
        assert_eq!(self.scanned(cache)?, expected);
        Ok(())
    }
}

#[test]
fn only_final_states_are_omitted_and_activity_still_reads_the_last_output() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let mut all = HashSet::new();
    let mut uncertain = Vec::new();
    let mut closed = Vec::new();
    for state in [
        "exited", "stopped", "failed", "starting", "running", "unknown",
    ] {
        let id = Uuid::new_v4();
        let dir = fixture.session(id, state)?;
        all.insert(id);
        if matches!(state, "starting" | "running" | "unknown") {
            uncertain.push(id);
        } else {
            closed.push(id);
        }
        // Checking for final rows must not use the worker ownership probe.
        fs::remove_file(dir.join("owner.lock"))?;
    }
    let mut cache = activity::Finished::default();
    assert_eq!(fixture.scanned(&mut cache)?, all);
    fixture.expect_scan(&mut cache, &uncertain, &closed)?;
    for id in &uncertain {
        fs::remove_dir_all(fixture.store.root.join(id.to_string()))?;
    }
    fixture.expect_scan(&mut cache, &[], &closed)?;
    let rows = activity::workspaces(fixture.profile(), &[(&fixture.cwd, &fixture.handle)])?;
    assert_eq!(rows[0].last_output_at, Some(7));
    assert_eq!(rows[0].live_terminals, 0);
    Ok(())
}

#[test]
fn a_live_worker_visible_only_in_the_wal_is_still_a_nested_boundary() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let id = Uuid::new_v4();
    let directory = fixture.session(id, "exited")?;
    let path = directory.join("session.sqlite3");
    let mut cache = activity::Finished::default();
    fixture.scanned(&mut cache)?;
    fixture.expect_scan(&mut cache, &[], &[id])?;
    let before = path.metadata()?.modified()?;
    let db = connect(&path, false)?;
    // A different workspace's worker is excluded from every measured tree
    // even though that workspace itself was not selected.
    let other = fixture.cwd.join("other");
    db.execute_batch(
        "CREATE TABLE resource_root(worker INTEGER,worker_born INTEGER,pid INTEGER,born INTEGER);
        INSERT INTO resource_root VALUES(71,101,72,102);",
    )
    .map_err(db_err)?;
    db.execute(
        "UPDATE session SET state='running',cwd=?",
        [serde_json::to_vec(other.as_os_str())?],
    )
    .map_err(db_err)?;
    assert_eq!(path.metadata()?.modified()?, before);
    assert!(directory.join("session.sqlite3-wal").metadata()?.len() > 0);
    for _ in 0..2 {
        let mut identities = vec![];
        activity::visit_bound_with(
            fixture.profile(),
            &[(&fixture.cwd, &fixture.handle)],
            false,
            Some(&mut cache),
            |s| {
                identities.push(identity(s)?);
                Ok(())
            },
            |_, _, _, _, _, _| panic!("must not grant a workspace binding to another directory"),
        )?;
        assert_eq!(identities, [Some((71, 101, 72, 102))]);
    }
    db.execute("UPDATE session SET state='stopped'", [])
        .map_err(db_err)?;
    // Even a final state visible in a populated WAL needs revalidation.
    for _ in 0..2 {
        assert!(fixture.scanned(&mut cache)?.contains(&id));
    }
    drop(db);
    assert!(fixture.scanned(&mut cache)?.contains(&id));
    fixture.expect_scan(&mut cache, &[], &[id])?;
    Ok(())
}

#[test]
fn new_replaced_or_moved_session_files_and_profile_switches_are_rescanned() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let first = Fixture::new()?;
    let second = Fixture::new()?;
    let id = Uuid::new_v4();
    let dir = first.session(id, "exited")?;
    let path = dir.join("session.sqlite3");
    let mut cache = activity::Finished::default();
    assert!(first.scanned(&mut cache)?.contains(&id));
    first.expect_scan(&mut cache, &[], &[id])?;

    let added = Uuid::new_v4();
    let added_dir = first.session(added, "failed")?;
    first.expect_scan(&mut cache, &[added], &[id])?;
    fs::remove_dir_all(added_dir)?;
    first.expect_scan(&mut cache, &[], &[id])?;

    let replacement = dir.join("replacement");
    let before = path.metadata()?;
    fs::copy(&path, &replacement)?;
    fs::File::open(&replacement)?.set_modified(before.modified()?)?;
    fs::rename(replacement, &path)?;
    assert_eq!(path.metadata()?.len(), before.len());
    assert_eq!(path.metadata()?.modified()?, before.modified()?);
    assert_ne!(path.metadata()?.ino(), before.ino());
    assert!(first.scanned(&mut cache)?.contains(&id));
    first.expect_scan(&mut cache, &[], &[id])?;

    // New directory, same basename and original database.
    let retired = first.store.root.join(".retired");
    fs::rename(&dir, &retired)?;
    fs::create_dir(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    for entry in retired.read_dir()? {
        let entry = entry?;
        fs::rename(entry.path(), dir.join(entry.file_name()))?;
    }
    assert!(first.scanned(&mut cache)?.contains(&id));
    first.expect_scan(&mut cache, &[], &[id])?;

    second.session(id, "starting")?;
    assert!(second.scanned(&mut cache)?.contains(&id));
    assert!(second.scanned(&mut cache)?.contains(&id));
    assert!(first.scanned(&mut cache)?.contains(&id));
    Ok(())
}

#[test]
fn private_directory_permissions_and_no_follow_checks_precede_cache_reuse() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let fixture = Fixture::new()?;
    let dir = fixture.session(Uuid::new_v4(), "exited")?;
    let mut sampler = Sampler::default();
    let mut sample =
        || sampler.measure(fixture.profile(), &[(&fixture.cwd, &fixture.handle)], false);
    sample()?;
    sample()?;
    let root = &fixture.store.root;
    fs::set_permissions(root, fs::Permissions::from_mode(0o755))?;
    assert_eq!(
        sample().err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
    assert_eq!(sample()?.missing_terminals, 0);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
    assert_eq!(sample()?.missing_terminals, 1);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    assert_eq!(sample()?.missing_terminals, 0);
    let db = dir.join("session.sqlite3");
    let original = dir.join("original");
    fs::rename(&db, &original)?;
    symlink(&original, &db)?;
    assert_eq!(sample()?.missing_terminals, 1);
    fs::remove_file(&db)?;
    fs::rename(original, &db)?;
    assert_eq!(sample()?.missing_terminals, 0);
    let target = fixture.store.root.join(".moved");
    fs::rename(&dir, &target)?;
    symlink(&target, &dir)?;
    assert_eq!(sample()?.missing_terminals, 1);
    Ok(())
}

#[test]
fn an_in_place_update_is_rechecked_even_when_size_and_mtime_are_restored() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let id = Uuid::new_v4();
    let dir = fixture.session(id, "exited")?;
    let db_path = dir.join("session.sqlite3");
    // A legacy rollback-mode database has no WAL/SHM to signal a change.
    connect(&db_path, false)?
        .execute_batch("PRAGMA journal_mode=DELETE;")
        .map_err(db_err)?;
    let mut cache = activity::Finished::default();
    fixture.scanned(&mut cache)?;
    fixture.expect_scan(&mut cache, &[], &[id])?;
    let before = db_path.metadata()?;
    thread::sleep(Duration::from_millis(25));
    connect(&db_path, false)?
        .execute("UPDATE session SET state='running'", [])
        .map_err(db_err)?;
    fs::File::open(&db_path)?.set_modified(before.modified()?)?;
    let after = db_path.metadata()?;
    assert_eq!(before.ino(), after.ino());
    assert_eq!(before.modified()?, after.modified()?);
    assert_eq!(before.len(), after.len());
    assert!(fixture.scanned(&mut cache)?.contains(&id));
    assert!(fixture.scanned(&mut cache)?.contains(&id));
    Ok(())
}

#[test]
fn missing_or_corrupt_rows_are_never_masked_by_a_prior_success() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let dir = fixture.session(Uuid::new_v4(), "exited")?;
    let mut sampler = Sampler::default();
    let mut sample =
        || sampler.measure(fixture.profile(), &[(&fixture.cwd, &fixture.handle)], true);
    sample()?;
    sample()?;
    let db = dir.join("session.sqlite3");
    let original = dir.join("original");
    fs::rename(&db, &original)?;
    assert_eq!(sample()?.missing_terminals, 1);
    fs::write(&db, b"not a database")?;
    assert_eq!(sample()?.missing_terminals, 1);
    fs::rename(original, &db)?;
    assert_eq!(sample()?.missing_terminals, 0);
    // Keep checking the independent per-profile chat database when the
    // requested scope includes chats, even if all PTY rows are final.
    std::os::unix::fs::symlink(&db, fixture.store.root.join("chats.sqlite3"))?;
    assert!(sample().is_err());
    assert!(
        sampler
            .measure(fixture.profile(), &[(&fixture.cwd, &fixture.handle)], false)?
            .rows
            .is_empty()
    );
    Ok(())
}

#[test]
fn a_session_that_cannot_be_read_does_not_hide_the_others() -> io::Result<()> {
    let fixture = Fixture::new()?;
    // Unreadable ones on both sides of the good ones, whatever the folder's order is.
    for _ in 0..4 {
        fixture.session(Uuid::new_v4(), "starting")?;
        let broken = fixture.session(Uuid::new_v4(), "running")?;
        fs::write(broken.join("session.sqlite3"), b"not a database")?;
    }
    let rows = activity::workspaces(fixture.profile(), &[(&fixture.cwd, &fixture.handle)])?;
    assert_eq!(rows[0].last_output_at, Some(7));
    // Four that are starting. Nothing runs any more in the four that cannot be read.
    assert_eq!(rows[0].unverifiable_terminals, 4);
    let mut cache = activity::Finished::default();
    assert_eq!(fixture.scanned(&mut cache)?.len(), 4);
    let report = measure(fixture.profile(), &[(&fixture.cwd, &fixture.handle)], false)?;
    assert_eq!(report.missing_terminals, 4);
    // What the visitor refuses still ends the whole read.
    let refused = activity::visit_bound(
        fixture.profile(),
        &[(&fixture.cwd, &fixture.handle)],
        false,
        |_| Ok(()),
        |_, _, _, _, _, _| Err(io::Error::other("Too many")),
    );
    assert_eq!(refused.unwrap_err().to_string(), "Too many");
    Ok(())
}

#[test]
fn a_nested_session_that_cannot_be_read_is_not_counted_for_its_parent() -> io::Result<()> {
    let fixture = Fixture::new()?;
    // A terminal's shell, and below it one that was called as the worker of another session.
    fs::write(fixture.cwd.join(crate::WORKER), "read line")?;
    let mut shell = Command::new("/bin/sh")
        .args(["-c", "exec 3<&0; /bin/sh \"$0\" <&3 & read line"])
        .arg(crate::WORKER)
        .current_dir(&fixture.cwd)
        .stdin(Stdio::piped())
        .spawn()?;
    let result = (|| {
        let id = Uuid::new_v4();
        let pid = shell.id();
        let born = birth(pid).ok_or_else(invalid_sample)?;
        let root = Root {
            session: id,
            workspace: 0,
            pid,
            born,
            chat: None,
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        let nested = loop {
            let tree = collect(std::slice::from_ref(&root), &HashSet::new())?;
            let mut pids = tree[&id].keys();
            if let Some(pid) = pids.find(|pid| turn_tree::is_worker(**pid).unwrap_or(false)) {
                break *pid;
            }
            assert!(Instant::now() < deadline, "the nested worker did not start");
            thread::sleep(Duration::from_millis(10));
        };
        let dir = fixture.session(id, "running")?;
        connect(&dir.join("session.sqlite3"), false)?
            .execute_batch(&format!(
                "CREATE TABLE resource_root(worker INTEGER, worker_born INTEGER, pid INTEGER, born INTEGER);
                 INSERT INTO resource_root VALUES({pid},{born},{pid},{born});"
            ))
            .map_err(db_err)?;
        let owner = fs::File::open(dir.join("owner.lock"))?;
        // Not `try_lock`: a program another test starts right now holds a copy of the worker's for a moment.
        owner.lock()?;
        let broken = fixture.session(Uuid::new_v4(), "running")?;
        fs::write(broken.join("session.sqlite3"), b"not a database")?;
        let report = measure(fixture.profile(), &[(&fixture.cwd, &fixture.handle)], false)?;
        assert_eq!((report.rows.len(), report.missing_terminals), (1, 1));
        let own = native::read(pid)?.memory;
        let other = native::read(nested)?.memory;
        assert!(report.rows[0].memory < own + other / 2);
        Ok(())
    })();
    // Both shells read this pipe until it ends.
    drop(shell.stdin.take());
    shell.wait()?;
    result
}
