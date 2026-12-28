//! Workers that begin late, or not at all.
use super::*;

/// A session whose worker ended at once, made to wait for one again.
fn waiting(root: &Path) -> io::Result<(Store, Uuid)> {
    let store = Store::at(&root.join("profile"))?;
    let argv = ["/bin/sleep".into(), "30".into()];
    let began = Instant::now();
    let why = store
        // It takes the request, so that only its end tells.
        .start(root, &argv, Path::new("/usr/bin/tee"))
        .err()
        .expect("nothing ran")
        .to_string();
    // It is seen before anybody gives up waiting. The limit is for a busy computer.
    assert!(why.contains("ended before it could start"), "{why}");
    assert!(began.elapsed() < START_WAIT, "{:?}", began.elapsed());
    let id = store.list()?[0].id;
    assert_eq!(store.open(id)?.info()?.state, State::Failed);
    Ok((store, id))
}

fn boot(store: &Store, id: Uuid, argv: Vec<OsString>) -> io::Result<Bootstrap> {
    Ok(Bootstrap {
        profile: store.root.parent().unwrap().into(),
        id,
        cwd: store.open(id)?.info()?.cwd.into(),
        argv,
        interactive_workspace: false,
        automation: false,
        approval: None,
    })
}

#[test]
fn a_worker_that_begins_after_the_wait_runs_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let ran = root.path().join("ran");
    let begin = |store: &Store, id: Uuid, sql: &str| {
        let touch = vec!["/usr/bin/touch".into(), ran.clone().into()];
        let boot = boot(store, id, touch)?;
        let session = store.open(id)?;
        session.db.execute(sql, [now()]).map_err(db_err)?;
        worker::run(session, &boot)
    };
    let (store, id) = waiting(root.path())?;
    // Whoever waited for it gave up.
    let told = "UPDATE session SET state='failed',stop=1,created=?";
    assert!(begin(&store, id, told).is_err());
    // It was killed, so nobody said that.
    let told = "UPDATE session SET state='starting',stop=0,created=?-31000";
    let why = begin(&store, id, told).unwrap_err().to_string();
    assert!(why.contains("too late"), "{why}");
    let info = store.open(id)?.info()?;
    assert_eq!((info.state, info.error), (State::Failed, Some(why)));
    // It gave up while this one was on its way.
    let told = "UPDATE session SET state='starting',stop=1,created=?";
    let why = begin(&store, id, told).unwrap_err().to_string();
    assert!(why.contains("cancelled"), "{why}");
    assert!(!ran.exists());

    // A worker can host its session only once.
    let other = tempfile::tempdir()?;
    let (store, id) = waiting(other.path())?;
    let told = "UPDATE session SET state='starting',stop=0,created=?";
    begin(&store, id, told)?;
    assert!(ran.exists(), "one in time does");
    Ok(())
}

#[test]
fn a_new_program_gets_longer_and_is_not_taken_for_lost_meanwhile() -> io::Result<()> {
    assert_eq!([false, true].map(start_wait), [START_WAIT, LATEST_START]);
    let root = tempfile::tempdir()?;
    let (store, id) = waiting(root.path())?;
    let session = store.open(id)?;
    let after = |ms: u64| {
        let sql = "UPDATE session SET state='starting',stop=0,created=?";
        session.db.execute(sql, [now() - ms]).map_err(db_err)?;
        Ok::<_, io::Error>(session.info()?.state)
    };
    assert_eq!(after(15_000)?, State::Starting);
    assert_eq!(after(31_000)?, State::Lost);
    // The one that waits for it ends that for good, but not for one that has begun.
    assert_eq!(after(0)?, State::Starting);
    assert!(session.give_up()? && session.stop_requested()?);
    let running = "UPDATE session SET state='running',stop=0";
    session.db.execute(running, []).map_err(db_err)?;
    assert!(!session.give_up()? && !session.stop_requested()?);
    Ok(())
}

#[test]
fn what_is_said_of_a_worker_that_never_began_tells_what_to_do() {
    let late = never_began(START_WAIT, false);
    assert_eq!(late.kind(), io::ErrorKind::TimedOut);
    assert_eq!(
        late.to_string(),
        "Ruca's background program did not start within 12 seconds, so nothing was run. Try again. \
         If that does not help, restart Ruca."
    );
}
