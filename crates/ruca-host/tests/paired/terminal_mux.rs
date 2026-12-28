use super::{peer::Peer, *};
use ruca_sessions::{Session, Store as Sessions};
use ruca_transport::terminal as wire;
use serde_json::json;
struct Pty(Session);
impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}
fn start_pty(home: &Path, work: &Path) -> Result<Pty> {
    let sessions = Sessions::at(home)?;
    let session=Pty(sessions.start(work,&["/bin/sh".into(),"-c".into(),
        "stty -echo; printf 'READY\\n'; while IFS= read -r line; do printf 'received:%s\\n' \"$line\"; done".into()],&std::env::current_exe()?)?);
    let until = Instant::now() + Duration::from_secs(60);
    // The journal commits before the worker publishes a grid. A snapshot
    // test needs to wait for the grid it will assert on, not just the bytes.
    while !String::from_utf8_lossy(&session.0.screen()?.bytes).contains("READY") {
        anyhow::ensure!(Instant::now() < until, "PTY did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(session)
}
async fn expect_size(pty: &Pty, rows: u16, cols: u16) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let screen = pty.0.screen()?;
        if screen.rows == rows && screen.cols == cols {
            return Ok(());
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "Expected {rows}x{cols} got {}x{}",
            screen.rows,
            screen.cols
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn binary_stream_scopes_sequenced_input_snapshot_credit_and_viewport_restoration()
-> Result<()> {
    let temp = tempdir()?;
    let home = temp.path().join("home");
    let work = temp.path().join("project");
    fs::create_dir(&work)?;
    let store = Store::new(home.clone());
    store.add_as(&work, ProjectKind::Folder)?;
    let link = home.join("link");
    let mobile = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--control-terminals", &work)],
    )?;
    let pty = start_pty(&home, &work)?;
    let handle = pty.0.id();
    let client = json!({"type":"desktop","id":"viewer"});
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let method = "terminal.multiplex";
    assert_eq!(
        phone.call(method, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    let grant = a
        .call(
            "terminal.openInputSession",
            json!({"terminal":handle,"client":client}),
        )
        .await?;
    let input = &grant["result"]["inputSessionId"];
    assert!(input.is_string(), "{grant}");
    for peer in [&mut a, &mut b] {
        assert_eq!(
            peer.call(method, json!({})).await?["result"]["type"],
            "ready"
        );
    }
    let subscribe = json!({"terminal":handle,"client":client,"streamId":17,"inputSessionId":input,"capabilities":{"ackOutput":1,"inputAck":1,"outputPause":1}});
    let bytes = serde_json::to_vec(&subscribe)?;
    b.binary(wire::SUBSCRIBE, 0, 0, &bytes).await?;
    assert_eq!(b.binary_reply().await?.0, wire::ERROR);
    assert_eq!(b.recv().await?["result"]["type"], "end");
    a.binary(wire::SUBSCRIBE, 0, 0, &bytes).await?;
    let reply = a.recv().await?;
    assert_eq!(reply["result"]["type"], "subscribed", "{reply}");
    assert_eq!(reply["result"]["streamId"], 17);
    assert_eq!(a.binary_reply().await?.0, wire::SNAPSHOT_START);
    let mut snapshot = Vec::new();
    loop {
        let (op, id, _, chunk) = a.binary_reply().await?;
        assert_eq!(id, 17);
        if op == wire::SNAPSHOT_END {
            break;
        }
        assert_eq!(op, wire::SNAPSHOT_CHUNK);
        snapshot.extend_from_slice(&chunk);
    }
    assert!(String::from_utf8_lossy(&snapshot).contains("READY"));
    let resize =
        json!({"client":client,"terminal":handle,"viewport":{"rows":32,"cols":100},"claim":true});
    assert_eq!(
        b.call("terminal.updateViewport", resize.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call("terminal.updateViewport", resize).await?["result"]["applied"],
        true
    );
    expect_size(&pty, 32, 100).await?;
    a.binary(wire::PAUSE, 17, 0, br#"{"paused":true}"#).await?;
    a.binary(wire::INPUT, 17, 2, b"late\r").await?;
    assert_eq!(a.binary_reply().await?, (wire::INPUT_ACK, 17, 0, vec![2]));
    for _ in 0..2 {
        a.binary(wire::INPUT, 17, 1, b"one\r").await?;
        assert_eq!(a.binary_reply().await?, (wire::INPUT_ACK, 17, 1, vec![]));
    }
    a.binary(wire::PAUSE, 17, 0, br#"{"paused":false}"#).await?;
    let mut data = Vec::new();
    while !String::from_utf8_lossy(&data).contains("received:one") {
        let (op, id, _, bytes) = a.binary_reply().await?;
        assert_eq!((op, id), (wire::OUTPUT, 17));
        data.extend_from_slice(&bytes);
        a.binary(
            wire::ACK,
            id,
            0,
            &serde_json::to_vec(&json!({"bytes":bytes.len()}))?,
        )
        .await?;
    }
    a.binary(wire::UNSUBSCRIBE, 17, 0, &[]).await?;
    assert_eq!(a.recv().await?["result"]["type"], "end");
    expect_size(&pty, 24, 80).await?;
    let text = String::from_utf8_lossy(&pty.0.transcript()?).into_owned();
    assert_eq!(text.matches("received:one").count(), 1);
    assert!(!text.contains("late"));
    Ok(())
}

#[tokio::test]
async fn two_read_only_streams_have_independent_output_and_finish_cleanly() -> Result<()> {
    use ruca_remote::{terminal_follow::Route, terminal_mux};
    let temp = tempdir()?;
    let home = temp.path().join("home");
    let work = temp.path().join("project");
    fs::create_dir(&work)?;
    Store::new(home.clone()).add_as(&work, ProjectKind::Folder)?;
    let link = home.join("link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-terminals", &work)],
    )?;
    let mut one = start_pty(&home, &work)?;
    let mut two = start_pty(&home, &work)?;
    let terminals = [one.0.id(), two.0.id()];
    let mut output = [String::new(), String::new()];
    let mut ends = 0;
    let mut stopped = [false; 2];
    let task = terminal_mux::follow(
        Offer::read_file(&link)?,
        Route::Direct,
        &terminals,
        |event| {
            let i = event["streamId"].as_u64().unwrap() as usize - 1;
            assert_eq!(event["terminal"], terminals[i].to_string());
            let s = if i == 0 { &mut one.0 } else { &mut two.0 };
            match event["type"].as_str() {
                Some("snapshotEnd") => s.send(format!("text-{i}\r").as_bytes())?,
                Some("output") => {
                    output[i].push_str(event["chunk"].as_str().unwrap());
                    if !stopped[i] && output[i].contains(&format!("text-{i}")) {
                        s.stop()?;
                        stopped[i] = true;
                    }
                }
                Some("end") => ends += 1,
                _ => {}
            }
            Ok(())
        },
    );
    tokio::time::timeout(Duration::from_secs(15), task).await??;
    assert_eq!(ends, 2);
    assert!(output[0].contains("received:text-0") && !output[0].contains("text-1"));
    assert!(output[1].contains("received:text-1") && !output[1].contains("text-0"));
    Ok(())
}

#[tokio::test]
async fn a_viewer_that_has_seen_all_output_is_told_of_a_clear() -> Result<()> {
    let temp = tempdir()?;
    let home = temp.path().join("home");
    let work = temp.path().join("project");
    fs::create_dir(&work)?;
    Store::new(home.clone()).add_as(&work, ProjectKind::Folder)?;
    let link = home.join("link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-terminals", &work)],
    )?;
    let terminal = start_pty(&home, &work)?;
    let mut peer = Peer::open(&link).await?;
    let id = terminal.0.id();
    let shown = peer
        .call("terminal.subscribe", json!({ "terminal": id }))
        .await?;
    assert_eq!(shown["result"]["lines"], json!(["READY"]));
    assert_eq!(shown["result"]["truncated"], false);
    assert!(terminal.0.request_clear()?);
    // Nothing is printed after it.
    let shown = tokio::time::timeout(Duration::from_secs(20), peer.recv()).await??;
    assert_eq!(shown["result"]["type"], "scrollback");
    assert_eq!(shown["result"]["lines"], json!([]));
    let screen = shown["result"]["serialized"].as_str().unwrap();
    assert!(!screen.contains("READY"), "{screen}");
    // One that comes later misses nothing that is still there.
    let mut late = Peer::open(&link).await?;
    let shown = late
        .call("terminal.subscribe", json!({ "terminal": id }))
        .await?;
    assert_eq!(shown["result"]["lines"], json!([]));
    assert_eq!(shown["result"]["truncated"], false);
    Ok(())
}

#[tokio::test]
async fn json_stream_credit_uses_utf16_and_is_bound_to_one_socket() -> Result<()> {
    let temp = tempdir()?;
    let home = temp.path().join("home");
    let work = temp.path().join("project");
    fs::create_dir(&work)?;
    Store::new(home.clone()).add_as(&work, ProjectKind::Folder)?;
    let link = home.join("link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-terminals", &work)],
    )?;
    let mut terminal = start_pty(&home, &work)?;
    let mut peer = Peer::open(&link).await?;
    let mut other = Peer::open(&link).await?;
    let info = peer
        .call(
            "terminal.subscribe",
            json!({"terminal":terminal.0.id(),"capabilities":{"outputAck":1}}),
        )
        .await?;
    assert_eq!(info["result"]["outputAck"], true);
    let token = &info["result"]["streamToken"];
    assert_eq!(peer.recv().await?["result"]["type"], "scrollback");
    terminal.0.send("한글🙂\r".as_bytes())?;
    let mut output = String::new();
    while !output.contains("🙂") {
        let event = peer.recv().await?;
        output.push_str(event["result"]["chunk"].as_str().unwrap());
    }
    let units = output.encode_utf16().count();
    let frame = |units: usize| json!({"streamToken":token,"units":units});
    let method = "terminal.ackOutput";
    assert_eq!(
        other.call(method, frame(units)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(method, frame(output.len())).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call(method, frame(units)).await?["result"]["acknowledged"],
        true
    );
    assert_eq!(
        peer.call(method, frame(units)).await?["error"]["code"],
        "invalid_params"
    );
    Ok(())
}

#[tokio::test]
async fn an_earlier_grid_catches_up_from_its_journal_offset_exactly_once() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let work = tmp.path().join("project");
    fs::create_dir(&work)?;
    Store::new(home.clone()).add_as(&work, ProjectKind::Folder)?;
    let link = home.join("runtime");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-terminals", &work)],
    )?;
    let mut pty = start_pty(&home, &work)?;
    let id = pty.0.id();
    // Reproduce the interval after output commits and before the first grid
    // update, with a stable, idle PTY and only this test's temporary database.
    let db = rusqlite::Connection::open(
        home.join("sessions")
            .join(id.to_string())
            .join("session.sqlite3"),
    )?;
    // The writer can still have a pending notification for READY even
    // after its first grid was published. Hold only grid publication in
    // this disposable database until the initial wire snapshot is complete.
    // Journal records and the running PTY stay live throughout.
    db.execute_batch(
        "BEGIN IMMEDIATE;
         UPDATE session SET screen=X'',position=0,revision=revision+1;
         CREATE TRIGGER hold_test_grid BEFORE UPDATE OF screen,position ON session
         BEGIN SELECT RAISE(IGNORE); END;
         COMMIT;",
    )?;
    assert_eq!(pty.0.screen()?.position, 0);
    assert!(String::from_utf8_lossy(&pty.0.transcript()?).contains("READY"));
    let mut peer = Peer::open(&link).await?;
    assert_eq!(
        peer.call("terminal.multiplex", json!({})).await?["result"]["type"],
        "ready"
    );
    let open = json!({"terminal":id,"streamId":12,"client":{"type":"desktop","id":"lag-test"},"capabilities":{"ackOutput":1}});
    peer.binary(wire::SUBSCRIBE, 0, 0, &serde_json::to_vec(&open)?)
        .await?;
    assert_eq!(peer.recv().await?["result"]["type"], "subscribed");
    assert_eq!(peer.binary_reply().await?.0, wire::SNAPSHOT_START);
    assert_eq!(peer.binary_reply().await?.0, wire::SNAPSHOT_END);
    assert_eq!(pty.0.screen()?.position, 0);
    db.execute_batch("DROP TRIGGER hold_test_grid")?;
    let mut text = String::new();
    tokio::time::timeout(Duration::from_secs(8), async {
        let mut sent = false;
        while !text.contains("received:next") {
            let (op, stream, _, data) = peer.binary_reply().await?;
            assert_eq!((op, stream), (wire::OUTPUT, 12));
            text.push_str(std::str::from_utf8(&data)?);
            peer.binary(
                wire::ACK,
                stream,
                0,
                &serde_json::to_vec(&json!({"bytes":data.len()}))?,
            )
            .await?;
            if text.contains("READY") && !sent {
                pty.0.send(b"next\r")?;
                sent = true;
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    assert_eq!(text.matches("READY").count(), 1);
    assert_eq!(text.matches("received:next").count(), 1);
    peer.binary(wire::UNSUBSCRIBE, 12, 0, &[]).await?;
    assert_eq!(peer.recv().await?["result"]["type"], "end");
    Ok(())
}
