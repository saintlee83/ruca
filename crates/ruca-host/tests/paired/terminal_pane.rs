//! Exercise recovery over a disposable host and a real Ruca PTY. Only the
//! test's marker files advance the program. No terminal input is needed.
use super::{peer::Peer, *};
use base64::engine::general_purpose::STANDARD;
use ruca_remote::{
    RuntimeRequest,
    terminal_follow::{Route, recover_from},
};
use ruca_sessions::{Session, State, Store as Sessions, Uuid};
use serde_json::json;
use std::path::PathBuf;

const METHOD: &str = "terminal.recoverPane";
const WAIT: Duration = Duration::from_secs(30);

struct Fixture {
    session: Session,
    store: Store,
    cwd: PathBuf,
    worktree: String,
    link: PathBuf,
    mobile: PathBuf,
    _temp: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.session.stop();
        let _ = self.session.wait_stopped(Instant::now() + WAIT);
    }
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempdir()?;
        let base = temp.path().canonicalize()?;
        let home = base.join("profile");
        let cwd = base.join("workspace");
        fs::create_dir(&cwd)?;
        let store = Store::new(home.clone());
        let project = store.add_as(&cwd, ProjectKind::Folder)?;
        let worktree = format!("{}::{}", project.runtime_id(), project.path.display());
        let script = r#"
            test -t 0 || exit 9
            echo once >> launches
            echo ready
            while test ! -f continue; do sleep 0.05; done
            echo between-connections
            while test ! -f finish; do sleep 0.05; done
            if test -f drain; then
                (
                    trap '' HUP
                    echo ready > child-ready
                    sleep 1
                    echo after-parent
                ) &
                while test ! -f child-ready; do sleep 0.02; done
                exit 0
            fi
            echo final-output
            echo written > final-sent
        "#;
        let session = Sessions::at(&home)?.start(
            &cwd,
            &["/bin/sh".into(), "-c".into(), script.into()],
            Path::new(env!("CARGO_BIN_EXE_ruca-host")),
        )?;
        let fixture = Self {
            session,
            store,
            cwd,
            worktree,
            link: home.join("runtime.link"),
            mobile: home.join("mobile.link"),
            _temp: temp,
        };
        fixture.wait_for("ready")?;
        Ok(fixture)
    }

    fn wait_for(&self, marker: &str) -> Result<()> {
        let end = Instant::now() + WAIT;
        while !String::from_utf8_lossy(&self.session.screen()?.bytes).contains(marker) {
            anyhow::ensure!(Instant::now() < end, "Missing fixture output {marker}");
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    fn host(&self, allow: bool) -> Result<Host> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        if allow {
            cmd.arg("--allow-terminal-recovery")
                .arg(&self.cwd)
                .arg(self.session.id().to_string());
        }
        start_command(
            cmd,
            self.store.profile_dir(),
            "127.0.0.1:0",
            &self.link,
            Some(&self.mobile),
            &[("--share-terminals", &self.cwd)],
        )
    }

    fn request(&self) -> Value {
        let id = self.session.id();
        json!({"paneKey":format!("{id}:{id}"),"worktreeId":self.worktree,"expectedTerminal":id})
    }

    fn journal(&self) -> PathBuf {
        self.store
            .profile_dir()
            .join("sessions")
            .join(self.session.id().to_string())
    }
}

#[tokio::test]
async fn disconnected_pane_rejoins_its_worker_then_only_reads_history() -> Result<()> {
    let f = Fixture::new()?;
    let _host = f.host(true)?;
    let id = f.session.id();
    let terminal = json!({"terminal":id});
    let mut first = Peer::open(&f.link).await?;
    let show = first.call("terminal.show", terminal.clone()).await?;
    assert_eq!(show["result"]["terminal"]["worktreeId"], f.worktree);
    let snapshot = first.call("terminal.subscribe", terminal).await?;
    assert_eq!(snapshot["result"]["type"], "scrollback");
    let cutoff = f.session.transcript()?.len();
    drop(first);

    fs::write(f.cwd.join("continue"), "")?;
    f.wait_for("between-connections")?;
    let mut kinds = Vec::new();
    let mut output = String::new();
    tokio::time::timeout(
        WAIT,
        recover_from(
            Offer::read_file(&f.link)?,
            Route::Direct,
            &f.worktree,
            id,
            None,
            |event| {
                let kind = event["type"].as_str().unwrap();
                kinds.push(kind.to_owned());
                match kind {
                    "pane" => {
                        let pane = &event["terminal"];
                        assert_eq!(pane["connected"], true);
                        assert_eq!(pane["writable"], false);
                        assert_eq!(pane["ptyId"], id.to_string());
                        assert_eq!(pane["state"], "running");
                        assert!(!event.to_string().contains("between-connections"));
                    }
                    "scrollback" => {
                        assert!(
                            event["lines"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .any(|s| s == "between-connections")
                        );
                        fs::write(f.cwd.join("finish"), "")?;
                    }
                    "data" => output.push_str(event["chunk"].as_str().unwrap()),
                    "end" => (),
                    _ => anyhow::bail!("Unexpected pane event"),
                }
                Ok(())
            },
        ),
    )
    .await??;
    assert_eq!(kinds[0], "pane");
    assert_eq!(kinds[1], "scrollback");
    assert_eq!(kinds.last().unwrap(), "end");
    assert_eq!(output.matches("final-output").count(), 1);
    assert!(!output.contains("between-connections"));
    assert_eq!(f.session.info()?.state, State::Exited);
    let journal = f.session.transcript()?;

    // Reconnecting to an ended PTY must not launch its command again.
    let mut bytes = Vec::new();
    let mut ended = false;
    tokio::time::timeout(
        WAIT,
        recover_from(
            Offer::read_file(&f.link)?,
            Route::Direct,
            &f.worktree,
            id,
            Some(cutoff as u64),
            |event| {
                match event["type"].as_str().unwrap() {
                    "pane" => {
                        assert_eq!(event["terminal"]["connected"], false);
                        assert!(event["terminal"]["ptyId"].is_null());
                        assert_eq!(event["terminal"]["state"], "exited");
                    }
                    "cursor" => assert_eq!(event["offset"], cutoff),
                    "bytes" => bytes.extend(STANDARD.decode(event["base64"].as_str().unwrap())?),
                    "end" => ended = true,
                    _ => anyhow::bail!("Unexpected history event"),
                }
                Ok(())
            },
        ),
    )
    .await??;
    assert!(ended);
    assert_eq!(bytes, journal[cutoff..]);
    assert_eq!(f.session.transcript()?, journal);
    assert_eq!(fs::read_to_string(f.cwd.join("launches"))?, "once\n");
    assert_eq!(Sessions::at(f.store.profile_dir())?.list()?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_recovered_stream_keeps_its_cursor_while_the_worker_drains_output() -> Result<()> {
    check_final_output(false).await
}

async fn screen_reply(peer: &mut Peer, subscription: &Value) -> Result<Value> {
    tokio::time::timeout(WAIT, async {
        loop {
            let reply = peer.recv().await?;
            if reply["_keepalive"] != true {
                assert_eq!(reply["id"], subscription["id"]);
                return Ok(reply);
            }
        }
    })
    .await?
}

#[tokio::test]
async fn a_recovered_screen_tracks_silent_resize_clear_and_exact_final_bytes() -> Result<()> {
    let f = Fixture::new()?;
    let _host = f.host(true)?;
    let mut peer = Peer::open(&f.link).await?;
    let pane = peer.call(METHOD, f.request()).await?;
    let subscription = peer
        .call(
            "terminal.subscribe",
            json!({
                "terminal":f.session.id(),"capabilities":{"recoveryScreen":1}
            }),
        )
        .await?;
    let first = &subscription["result"];
    let offset = f.session.screen()?.position;
    assert_eq!(first["type"], "scrollback");
    assert_eq!(first["nextOffset"], offset);
    assert_eq!(pane["result"]["terminal"]["history"]["endByte"], offset);
    assert_eq!(first["rows"], 24);
    assert_eq!(first["cols"], 80);
    assert!(first["serialized"].as_str().unwrap().contains("ready"));

    // Only the local owner changes the actual grid. The child is silent.
    f.session.resize(36, 114)?;
    let resized = screen_reply(&mut peer, &subscription).await?;
    let resized = &resized["result"];
    assert_eq!(resized["type"], "scrollback");
    assert_eq!(resized["rows"], 36);
    assert_eq!(resized["cols"], 114);
    assert_eq!(resized["nextOffset"], offset);
    assert!(resized["serialized"].as_str().unwrap().contains("ready"));
    assert!(f.session.request_clear()?);
    let cleared = screen_reply(&mut peer, &subscription).await?;
    assert_eq!(cleared["result"]["type"], "scrollback");
    assert_eq!(cleared["result"]["nextOffset"], offset);
    assert_eq!(cleared["result"]["lines"], json!([]));
    assert!(!cleared["result"].to_string().contains("ready"));

    // The same size must not cause another screen for ordinary output.
    f.session.resize(36, 114)?;
    fs::write(f.cwd.join("continue"), "")?;
    fs::write(f.cwd.join("finish"), "")?;
    let mut received = Vec::new();
    loop {
        let reply = screen_reply(&mut peer, &subscription).await?;
        let event = &reply["result"];
        if event["type"] == "end" {
            break;
        }
        assert_eq!(event["type"], "data", "{reply}");
        assert!(event.get("chunk").is_none());
        assert_eq!(event["offset"], offset + received.len() as u64);
        received.extend(STANDARD.decode(event["base64"].as_str().unwrap())?);
        assert_eq!(event["nextOffset"], offset + received.len() as u64);
    }
    assert_eq!(received, f.session.transcript()?);
    let text = String::from_utf8(received)?;
    assert_eq!(text.matches("between-connections").count(), 1);
    assert_eq!(text.matches("final-output").count(), 1);
    assert!(!text.contains("ready"));
    Ok(())
}

#[tokio::test]
async fn recovery_screen_requires_a_local_negotiation_and_rechecks_the_grant() -> Result<()> {
    let f = Fixture::new()?;
    let _host = f.host(true)?;
    let id = f.session.id();
    let params = json!({"terminal":id,"capabilities":{"recoveryScreen":1}});
    let mut recovered = Peer::open(&f.link).await?;
    assert_eq!(recovered.call(METHOD, f.request()).await?["ok"], true);
    // A different socket and a caller without the capability keep the
    // original JSON shape even though the terminal has a recovery grant.
    let mut ordinary = Peer::open(&f.link).await?;
    let plain = ordinary.call("terminal.subscribe", params.clone()).await?;
    let legacy = recovered
        .call("terminal.subscribe", json!({"terminal":id}))
        .await?;
    for reply in [plain, legacy] {
        assert_eq!(reply["result"]["type"], "scrollback");
        assert!(reply["result"].get("nextOffset").is_none());
    }
    drop(ordinary);
    let offset = f.session.screen()?.position;
    let raw = recovered.call("terminal.subscribeBytes",json!({
        "terminal":id,"afterByte":offset,"client":{"id":"raw"},"capabilities":{"recoveryScreen":1}
    })).await?;
    assert_eq!(raw["result"], json!({"type":"cursor","offset":offset}));
    drop(recovered);

    let mut peer = Peer::open(&f.link).await?;
    assert_eq!(peer.call(METHOD, f.request()).await?["ok"], true);
    let mut ack = params.clone();
    ack["capabilities"]["outputAck"] = 1.into();
    assert_eq!(
        peer.call("terminal.subscribe", ack).await?["error"]["code"],
        "unsupported_capability"
    );
    // The cursor remains mandatory even when dropping serialized data.
    let minimum = json!({"type":"scrollback","lines":[],"truncated":true,
        "rows":24,"cols":80,"nextOffset":offset});
    let mut limited = params;
    limited["snapshotByteBudget"] = json!(serde_json::to_vec(&minimum)?.len() - 1);
    assert_eq!(
        peer.call("terminal.subscribe", limited.clone()).await?["error"]["code"],
        "snapshot_too_large"
    );
    limited["snapshotByteBudget"] = json!(serde_json::to_vec(&minimum)?.len());
    let subscription = peer.call("terminal.subscribe", limited).await?;
    assert_eq!(subscription["result"], minimum);
    f.store.remove(&f.cwd)?;
    f.store.add_as(&f.cwd, ProjectKind::Folder)?;
    f.session.resize(38, 120)?;
    let revoked = screen_reply(&mut peer, &subscription).await?;
    assert_eq!(revoked["error"]["code"], "permission_denied");
    assert!(revoked.get("result").is_none());
    Ok(())
}

// Linux can keep a PTY open in a background child after the session
// leader exits. On macOS that write can fail even when the child ignores HUP.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_recovered_stream_includes_a_childs_late_output_after_the_shell_exits() -> Result<()> {
    check_final_output(true).await
}

async fn check_final_output(child: bool) -> Result<()> {
    let f = Fixture::new()?;
    let _host = f.host(true)?;
    if child {
        fs::write(f.cwd.join("drain"), "")?;
    }
    let mut journal = rusqlite::Connection::open(f.journal().join("session.sqlite3"))?;
    fs::write(f.cwd.join("continue"), "")?;
    f.wait_for("between-connections")?;
    let offset = f.session.transcript()?.len();
    let mut bytes = Vec::new();
    let mut ended = false;
    tokio::time::timeout(
        WAIT,
        recover_from(
            Offer::read_file(&f.link)?,
            Route::Direct,
            &f.worktree,
            f.session.id(),
            Some(offset as u64),
            |event| {
                match event["type"].as_str().unwrap() {
                    "pane" => assert_eq!(event["terminal"]["connected"], true),
                    "cursor" => {
                        assert_eq!(event["offset"], offset);
                        if child {
                            fs::write(f.cwd.join("finish"), "")?;
                        } else {
                            // Hold the final journal write, not the PTY. The
                            // shell writes its last line before exit, while
                            // the separate host keeps polling the old cursor.
                            let hold = journal.transaction_with_behavior(
                                rusqlite::TransactionBehavior::Immediate,
                            )?;
                            fs::write(f.cwd.join("finish"), "")?;
                            let deadline = Instant::now() + WAIT;
                            while !f.cwd.join("final-sent").is_file() {
                                anyhow::ensure!(
                                    Instant::now() < deadline,
                                    "The shell never wrote its last line"
                                );
                                std::thread::sleep(Duration::from_millis(10));
                            }
                            // Exercise the old half-second cutoff, staying
                            // below the journal writer's three-second timeout.
                            std::thread::sleep(Duration::from_millis(850));
                            assert_eq!(f.session.transcript()?.len(), offset);
                            hold.rollback()?;
                        }
                    }
                    "bytes" => bytes.extend(STANDARD.decode(event["base64"].as_str().unwrap())?),
                    "end" => ended = true,
                    _ => anyhow::bail!("Unexpected event while draining"),
                }
                Ok(())
            },
        ),
    )
    .await??;
    assert!(ended);
    assert_eq!(f.session.info()?.state, State::Exited);
    assert_eq!(bytes, f.session.transcript()?[offset..]);
    assert_eq!(
        String::from_utf8_lossy(&bytes)
            .matches(if child {
                "after-parent"
            } else {
                "final-output"
            })
            .count(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn only_the_exact_selected_pane_can_be_recovered_without_input() -> Result<()> {
    let f = Fixture::new()?;
    let read_only = f.host(false)?;
    let mut peer = Peer::open(&f.link).await?;
    assert_eq!(
        peer.call(METHOD, f.request()).await?["error"]["code"],
        "permission_denied"
    );
    drop(peer);
    drop(read_only);
    fs::remove_file(&f.link)?;
    fs::remove_file(&f.mobile)?;
    let _host = f.host(true)?;
    let mobile =
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&f.mobile)?, "mobile")?;
    let mut mobile = Peer::authenticate(mobile, false).await?;
    assert_eq!(
        mobile.call(METHOD, f.request()).await?["error"]["code"],
        "permission_denied"
    );
    let mut peer = Peer::open(&f.link).await?;
    let initial = f.session.transcript()?;
    let other = Uuid::new_v4();
    let mut unselected = f.request();
    unselected["expectedTerminal"] = json!(other);
    unselected["paneKey"] = json!(format!("{other}:{other}"));
    assert_eq!(
        peer.call(METHOD, unselected).await?["error"]["code"],
        "permission_denied"
    );
    for key in ["worktreeId", "paneKey", "expectedTerminal"] {
        let mut wrong = f.request();
        wrong[key] = json!(Uuid::new_v4());
        assert_eq!(
            peer.call(METHOD, wrong).await?["error"]["code"],
            "permission_denied"
        );
        let mut missing = f.request();
        missing.as_object_mut().unwrap().remove(key);
        assert_eq!(
            peer.call(METHOD, missing).await?["error"]["code"],
            "invalid_params"
        );
    }
    for extra in ["command", "restart", "input", "viewport"] {
        let mut wrong = f.request();
        wrong[extra] = true.into();
        assert_eq!(
            peer.call(METHOD, wrong).await?["error"]["code"],
            "invalid_params"
        );
    }
    let first = peer.call(METHOD, f.request()).await?;
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(
        peer.call(METHOD, f.request()).await?["result"],
        first["result"]
    );
    for method in [
        "terminal.send",
        "terminal.resizeForClient",
        "terminal.resetInputModes",
        "terminal.create",
    ] {
        let result = peer
            .call(method, json!({"terminal":f.session.id(),"text":"blocked"}))
            .await?;
        assert_eq!(
            result["error"]["code"], "permission_denied",
            "{method}: {result}"
        );
    }
    assert_eq!(f.session.transcript()?, initial);
    assert_eq!(fs::read_to_string(f.cwd.join("launches"))?, "once\n");
    Ok(())
}

#[tokio::test]
async fn a_lost_worker_only_returns_the_original_recording() -> Result<()> {
    let f = Fixture::new()?;
    let _host = f.host(true)?;
    // Clear affects the screen and plain transcript, not the raw journal.
    assert!(f.session.request_clear()?);
    let until = Instant::now() + WAIT;
    while f.session.cleared_at()? == 0 {
        anyhow::ensure!(
            Instant::now() < until,
            "The worker did not clear its screen"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::write(f.cwd.join("continue"), "")?;
    fs::write(f.cwd.join("finish"), "")?;
    f.session.wait_stopped(Instant::now() + WAIT)?;
    let (_, journal) = f.session.output_between(0, i64::MAX as u64)?;
    assert!(String::from_utf8_lossy(&journal).contains("ready"));
    assert!(!String::from_utf8_lossy(&f.session.transcript()?).contains("ready"));
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(f.journal().join("owner.lock"))?;
    let until = Instant::now() + WAIT;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) => (),
            Err(fs::TryLockError::Error(error)) => return Err(error.into()),
        }
        anyhow::ensure!(
            Instant::now() < until,
            "The worker did not release ownership"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    lock.unlock()?;
    // Model an interruption before the worker committed its final state.
    // The original owner is gone and its private output is still present.
    let db = rusqlite::Connection::open(f.journal().join("session.sqlite3"))?;
    db.execute("UPDATE session SET state='running',code=NULL", [])?;
    let mut data = Vec::new();
    let mut state = None;
    tokio::time::timeout(
        WAIT,
        recover_from(
            Offer::read_file(&f.link)?,
            Route::Direct,
            &f.worktree,
            f.session.id(),
            Some(0),
            |event| {
                if event["type"] == "pane" {
                    assert_eq!(event["terminal"]["connected"], false);
                    assert!(event["terminal"]["ptyId"].is_null());
                    state = Some(event["terminal"]["state"].clone());
                } else if let Some(payload) = event["base64"].as_str() {
                    data.extend(STANDARD.decode(payload)?);
                }
                Ok(())
            },
        ),
    )
    .await??;
    assert_eq!(state, Some(json!("lost")));
    assert_eq!(data, journal);
    assert_eq!(f.session.info()?.state, State::Lost);
    assert_eq!(fs::read_to_string(f.cwd.join("launches"))?, "once\n");
    assert!(db.query_row(
        "SELECT state='running' AND stop=0 AND NOT EXISTS(SELECT 1 FROM input) FROM session",
        [],
        |r| r.get::<_, bool>(0)
    )?);
    Ok(())
}

#[tokio::test]
async fn a_changed_worker_identity_cannot_be_adopted() -> Result<()> {
    let f = Fixture::new()?;
    let _host = f.host(true)?;
    let mut peer = Peer::open(&f.link).await?;
    assert_eq!(
        peer.call(METHOD, f.request()).await?["result"]["terminal"]["connected"],
        true
    );
    let db = rusqlite::Connection::open(f.journal().join("session.sqlite3"))?;
    db.execute("UPDATE resource_root SET worker_born=worker_born+1", [])?;
    assert_eq!(
        peer.call(METHOD, f.request()).await?["error"]["code"],
        "permission_denied"
    );
    // The established connection cannot silently fall back to a generic
    // UUID lookup even though this workspace has a normal output grant.
    let reply = peer
        .call("terminal.subscribe", json!({"terminal": f.session.id()}))
        .await?;
    assert_eq!(reply["error"]["code"], "permission_denied");
    assert!(reply.get("result").is_none());
    assert_eq!(f.session.info()?.state, State::Running);
    Ok(())
}

#[tokio::test]
async fn recovered_stream_rechecks_registration_and_cannot_follow_a_reused_path() -> Result<()> {
    for replace in [false, true] {
        let f = Fixture::new()?;
        let _host = f.host(true)?;
        let mut read = false;
        let error = tokio::time::timeout(
            WAIT,
            recover_from(
                Offer::read_file(&f.link)?,
                Route::Direct,
                &f.worktree,
                f.session.id(),
                None,
                |event| {
                    if event["type"] == "scrollback" {
                        assert!(!read);
                        read = true;
                        if replace {
                            fs::rename(&f.cwd, f.cwd.with_file_name("original"))?;
                            fs::create_dir(&f.cwd)?;
                        } else {
                            f.store.remove(&f.cwd)?;
                            f.store.add_as(&f.cwd, ProjectKind::Folder)?;
                        }
                    } else {
                        assert_eq!(event["type"], "pane");
                    }
                    Ok(())
                },
            ),
        )
        .await?
        .unwrap_err();
        assert!(
            read && error.to_string().contains("permission_denied"),
            "{error}"
        );
        let result = inspect(
            Offer::read_file(&f.link)?,
            RuntimeRequest::TerminalRecoverPane {
                worktree_id: f.worktree.clone(),
                terminal: f.session.id(),
            },
        )
        .await?;
        assert_eq!(result["error"]["code"], "permission_denied");
    }
    Ok(())
}
