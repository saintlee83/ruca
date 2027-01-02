#![cfg(unix)]
use super::{peer::Peer, *};
use ruca_remote::RuntimeRequest;
use rusqlite::{Connection, params};
use serde_json::json;
use std::os::unix::fs::MetadataExt;
use uuid::Uuid;

const METHOD: &str = "ruca.terminal.recoveryStatus";

// Model a worker holding its normal lock in a private fixture. No PTY command
// needs to start, exit or receive input to exercise the diagnostic endpoint.
#[tokio::test]
async fn approved_terminal_reports_only_metadata_and_keeps_the_owner_untouched() -> Result<()> {
    let temp = tempdir()?;
    let home = temp.path().join("profile");
    let cwd = temp.path().join("project");
    fs::create_dir(&cwd)?;
    let store = Store::new(home.clone());
    let project = store.add_as(&cwd, ProjectKind::Folder)?;
    let epoch = store.grant_repo_settings(&project)?;
    let id = Uuid::new_v4();
    let _sessions = ruca_sessions::Store::at(&home)?;
    let dir = ruca_sessions::owner_directory(&home.join("sessions").join(id.to_string()))?;
    let lock_path = dir.join("owner.lock");
    let owner = fs::File::create_new(&lock_path)?;
    owner.try_lock()?;
    let db = Connection::open(dir.join("session.sqlite3"))?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE session(id INTEGER PRIMARY KEY,cwd BLOB,title TEXT,state TEXT,stop INTEGER,
            code INTEGER,error TEXT,created INTEGER,position INTEGER);
         CREATE TABLE output(end INTEGER PRIMARY KEY,data BLOB NOT NULL);
         CREATE TABLE input(id INTEGER PRIMARY KEY,data BLOB);
         CREATE TABLE workspace_activity(root BLOB,interactive INTEGER,last_output_at INTEGER);
         CREATE TABLE terminal_registration(generation TEXT);
         CREATE TABLE control_workspace(id BLOB);",
    )?;
    let cwd_bytes = serde_json::to_vec(cwd.canonicalize()?.as_os_str())?;
    let meta = fs::metadata(&cwd)?;
    let key = [meta.dev().to_le_bytes(), meta.ino().to_le_bytes()].concat();
    db.execute("INSERT INTO control_workspace VALUES(?)", [&key])?;
    db.execute("INSERT INTO terminal_registration VALUES(?)", [&epoch])?;
    db.execute("INSERT INTO workspace_activity VALUES(?,1,2)", [&key])?;
    let data = b"private-history\n";
    db.execute(
        "INSERT INTO output VALUES(?,?)",
        params![data.len(), data.as_slice()],
    )?;
    db.execute(
        "INSERT INTO session VALUES(1,?,'private-title','running',0,NULL,'private-error',1,?)",
        params![cwd_bytes, data.len()],
    )?;
    let version = || db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0));
    let before = version()?;

    let link = home.join("runtime.link");
    let invite = home.join("mobile.link");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .arg("--inspect-terminal-recovery")
        .arg(&cwd)
        .arg(id.to_string());
    let _host = start_command(command, &home, "127.0.0.1:0", &link, Some(&invite), &[])?;
    let mut peer = Peer::open(&link).await?;
    assert_eq!(
        peer.call(
            "terminal.recoverPane",
            json!({
                "worktreeId":format!("{}::{}", project.runtime_id(), project.path.display()),
                "paneKey":format!("{id}:{id}"), "expectedTerminal":id
            })
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let params = json!({"worktree":cwd,"terminal":id});
    let mobile = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(invite)?, "mobile")?;
    let mut mobile = Peer::authenticate(mobile, false).await?;
    assert_eq!(
        mobile.call(METHOD, params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let request = RuntimeRequest::TerminalRecovery {
        worktree: cwd.to_str().unwrap().into(),
        terminal: id,
    };
    let result = inspect(Offer::read_file(&link)?, request).await?;
    let expected = json!({"terminal":id,"status":"live","history":{"status":"available",
        "firstByte":0,"endByte":data.len(),"truncated":false}});
    assert_eq!(result["result"], expected, "{result}");
    assert_eq!(peer.call(METHOD, params.clone()).await?["result"], expected);
    assert_eq!(
        ruca_sessions::terminal_recovery::inspect(&store, &cwd, id)?,
        expected
    );
    assert!(matches!(
        fs::File::open(&lock_path)?.try_lock_shared(),
        Err(fs::TryLockError::WouldBlock)
    ));
    assert_eq!(version()?, before);
    assert!(db.query_row(
        "SELECT state='running' AND stop=0 AND NOT EXISTS(SELECT 1 FROM input) FROM session",
        [],
        |r| r.get::<_, bool>(0)
    )?);
    assert_eq!(
        db.query_row("SELECT data FROM output", [], |r| r.get::<_, Vec<u8>>(0))?,
        data
    );
    for wrong in [
        json!({"worktree":home,"terminal":id}),
        json!({"worktree":cwd,"terminal":Uuid::new_v4()}),
    ] {
        assert_eq!(
            peer.call(METHOD, wrong).await?["error"]["code"],
            "permission_denied"
        );
    }
    let mut extra = params.clone();
    extra["restart"] = true.into();
    assert_eq!(
        peer.call(METHOD, extra).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call("terminal.show", params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            "session.readTerminalScrollback",
            json!({"worktree":cwd,"ref":format!("v1-{}",id.simple())})
        )
        .await?["error"]["code"],
        "permission_denied"
    );

    // Not `drop`: a program that another test starts at this moment shares the lock until it runs.
    owner.unlock()?;
    let lost = peer.call(METHOD, params.clone()).await?;
    assert_eq!(lost["result"]["status"], "lost");
    assert_eq!(lost["result"]["history"], expected["history"]);
    assert_eq!(version()?, before);
    db.execute("UPDATE session SET state='exited',code=0", [])?;
    assert_eq!(
        peer.call(METHOD, params.clone()).await?["result"]["status"],
        "exited"
    );
    db.execute("UPDATE session SET created=created+1", [])?;
    let changed = peer.call(METHOD, params.clone()).await?;
    assert_eq!(
        changed["result"],
        json!({"terminal":id,"status":"target_changed","history":{"status":"unavailable"}})
    );
    drop(db);
    fs::rename(&dir, temp.path().join("moved"))?;
    assert_eq!(
        peer.call(METHOD, params.clone()).await?["result"]["status"],
        "missing"
    );
    assert!(!dir.exists());
    store.remove(&project.path)?;
    store.add_as(&cwd, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(METHOD, params).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
