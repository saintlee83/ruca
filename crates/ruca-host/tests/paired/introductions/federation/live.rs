use super::*;

const DRAFT: &str = "진행🙂 first draft";
const PRIVATE: &str = "private-tool-sentinel-639";

pub(super) fn read(f: &Fixture, task: Uuid, session: &str, extra: &[&str]) -> Result<Value> {
    let run = f.run.to_string();
    let mut args = vec!["--run", &run, "--session", session];
    args.extend_from_slice(extra);
    call(&f.home, "read", task, &args)
}

fn preview(f: &Fixture, label: &str, text: &str) -> Result<()> {
    let events = [
        json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"answer"}}}),
        json!({"type":"stream_event","event":{"type":"content_block_start","index":0,
            "content_block":{"type":"text","text":text}}}),
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
            "delta":{"type":"thinking_delta","thinking":PRIVATE}}}),
        json!({"type":"stream_event","parent_tool_use_id":"some-tool","event":{"type":"content_block_delta","index":0,
            "delta":{"type":"text_delta","text":PRIVATE}}}),
    ];
    let lines = events
        .iter()
        .map(|event| format!("{event}\n"))
        .collect::<String>();
    fs::write(f.root.join(format!("preview-{label}")), lines)?;
    Ok(())
}

fn append(f: &Fixture, event: Value) -> Result<()> {
    let pending = f.root.join("next-event");
    fs::write(&pending, format!("{event}\n"))?;
    fs::rename(pending, f.root.join(format!("append-{PROMPT}")))?;
    Ok(())
}

fn wait_for(f: &Fixture, task: Uuid, session: &str, expected: &str) -> Result<Value> {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        match read(f, task, session, &[]) {
            Ok(value) if value["text"] == expected => return Ok(value),
            Ok(_) => {}
            // A full message can reach the provider journal during a poll.
            Err(error) if error.to_string().contains("Retry the same page") => {}
            Err(error) => return Err(error),
        }
        ensure!(
            Instant::now() < until,
            "The worker did not publish the expected preview"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_live_answer_resumes_across_restarts_and_rejects_rewritten_text_and_revocation() -> Result<()> {
    let mut f = Fixture::new()?;
    preview(&f, PROMPT, DRAFT)?;
    f.serve(Permissions::Full)?;
    let request = uuid();
    let launch = f.start(&request)?;
    let session = launch["sessionId"].as_str().unwrap();
    f.began()?;
    // A completed-answer grant does not grant a live read.
    refused(read(&f, f.task, session, &[]), "does not share live");
    f.serve(Permissions::Live)?;
    let all = wait_for(&f, f.task, session, DRAFT)?;
    f.metadata(&all);
    assert_eq!(all["runId"], json!(f.run));
    assert_eq!(all["dispatchId"], json!(f.task));
    assert_eq!(all["sessionId"], session);
    assert_eq!(all["offset"], 0);
    assert_eq!(all["more"], false);
    assert!(all["runtimeEpoch"].is_string());
    for op in ["read-output", "stop", "retain", "release"] {
        rejected(f.op(op));
    }
    let first = read(&f, f.task, session, &["--limit", "2"])?;
    assert_eq!(first["text"], "진행");
    assert_eq!(first["more"], true);
    let cursor = first["nextCursor"].as_str().unwrap();
    f.home.restart()?;
    f.serve(Permissions::Live)?;
    assert_eq!(f.start(&request)?["replayed"], true);
    let next = read(&f, f.task, session, &["--cursor", cursor])?;
    assert_eq!(next["runtimeEpoch"], all["runtimeEpoch"]);
    assert_eq!(next["text"], "🙂 first draft");
    assert_eq!(next["offset"], "진행".len());
    let tail = next["nextCursor"].as_str().unwrap();
    assert_eq!(read(&f, f.task, session, &["--cursor", tail])?["text"], "");
    append(
        &f,
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
        "delta":{"type":"text_delta","text":" appended"}}}),
    )?;
    wait_for(&f, f.task, session, &format!("{DRAFT} appended"))?;
    assert_eq!(
        read(&f, f.task, session, &["--cursor", tail])?["text"],
        " appended"
    );
    // The provider replaces its provisional text with a whole message.
    append(
        &f,
        json!({"type":"assistant","message":{"id":"answer",
        "content":[{"type":"text","text":"Corrected answer"}]}}),
    )?;
    let corrected = wait_for(&f, f.task, session, "Corrected answer")?;
    // A separate connection revises text without changing its byte count.
    let db = rusqlite::Connection::open(f.away.home.path().join("sessions/chats.sqlite3"))?;
    assert_eq!(
        db.execute(
            "UPDATE turns SET answer='corrected answer' WHERE session=?",
            [session]
        )?,
        1
    );
    refused(
        read(
            &f,
            f.task,
            session,
            &["--cursor", corrected["nextCursor"].as_str().unwrap()],
        ),
        "without --cursor",
    );
    assert_eq!(read(&f, f.task, session, &[])?["text"], "corrected answer");
    refused(
        read(&f, f.task, session, &["--cursor", cursor]),
        "without --cursor",
    );
    f.serve(Permissions::Start)?;
    refused(read(&f, f.task, session, &[]), "does not share live");
    f.serve(Permissions::Live)?;
    assert_eq!(read(&f, f.task, session, &[])?["text"], "corrected answer");
    f.complete()?;
    rejected(read(&f, f.task, session, &[]));
    rejected(f.op("read-output"));
    f.once()
}

#[test]
fn live_reads_cannot_cross_hosts_tasks_sessions_or_registrations() -> Result<()> {
    let mut f = Fixture::new()?;
    preview(&f, PROMPT, DRAFT)?;
    // The JSON-escaped body fills a large response without increasing the
    // limit on incoming requests.
    let large = "\u{1}".repeat(10_240);
    preview(
        &f,
        "other-sentinel-419",
        &format!("{large}unrelated worker"),
    )?;
    f.serve(Permissions::LivePair)?;
    let launch = f.start(&uuid())?;
    f.began()?;
    let other = call(&f.home, "start", f.other, &["--request-id", &uuid()])?;
    let first = launch["sessionId"].as_str().unwrap();
    let second = other["sessionId"].as_str().unwrap();
    let until = Instant::now() + Duration::from_secs(60);
    while !f.root.join("began-other-sentinel-419").exists() {
        ensure!(Instant::now() < until, "The second worker never started");
        thread::sleep(Duration::from_millis(30));
    }
    let all = wait_for(&f, f.task, first, DRAFT)?;
    let full = wait_for(&f, f.other, second, &large)?;
    assert_eq!(full["more"], true);
    let continuation = full["nextCursor"].as_str().unwrap();
    assert_eq!(
        read(&f, f.other, second, &["--cursor", continuation])?["text"],
        "unrelated worker"
    );
    let cursor = all["nextCursor"].as_str().unwrap();
    refused(
        read(&f, f.other, second, &["--cursor", cursor]),
        "without --cursor",
    );
    rejected(read(&f, f.task, second, &[]));
    rejected(read(&f, f.other, first, &[]));
    rejected(read(&f, Uuid::new_v4(), first, &[]));
    rejected(call(
        &f.home,
        "read",
        f.task,
        &["--run", &uuid(), "--session", first],
    ));
    let outsider = Peer::new()?;
    outsider.save("away", &f.away)?;
    f.away.save("outsider", &outsider)?;
    rejected(call(
        &outsider,
        "read",
        f.task,
        &["--run", &f.run.to_string(), "--session", first],
    ));
    // Abandonment leaves the process alive but revokes the live attachment.
    f.chats.runs(&f.root)?.worker_abandon(f.run, f.other)?;
    rejected(read(&f, f.other, second, &[]));
    f.serve(Permissions::Live)?;
    rejected(read(&f, f.other, second, &[]));
    assert_eq!(read(&f, f.task, first, &[])?, all);
    let catalog = Store::new(f.away.home.path().into());
    catalog.remove_environment("home")?;
    rejected(read(&f, f.task, first, &[]));
    f.away.save("home", &f.home)?;
    catalog.remove(&f.root)?;
    catalog.add_as(&f.root, ProjectKind::Folder)?;
    rejected(read(&f, f.task, first, &[]));
    let sessions = Sessions::at(f.away.home.path())?;
    fs::remove_file(f.root.join("hold"))?;
    for id in [first, second] {
        sessions
            .open(id.parse()?)?
            .wait_stopped(Instant::now() + Duration::from_secs(60))?;
    }
    Ok(())
}

#[test]
fn a_new_worker_host_identity_cannot_adopt_an_existing_live_answer() -> Result<()> {
    let mut f = Fixture::new()?;
    preview(&f, PROMPT, DRAFT)?;
    f.serve(Permissions::Live)?;
    let request = uuid();
    let launch = f.start(&request)?;
    let session = launch["sessionId"].as_str().unwrap();
    f.began()?;
    let page = wait_for(&f, f.task, session, DRAFT)?;
    f.restart_worker_host(Permissions::Live, true)?;
    // First the original pairing refuses the changed key.
    refused(read(&f, f.task, session, &[]), "Saved host key");
    let catalog = Store::new(f.home.home.path().into());
    catalog.remove_environment("away")?;
    f.home.save("away", &f.away)?;
    // Re-pairing with that new identity cannot authorize the old worker,
    // even after replaying the original request.
    assert_eq!(f.start(&request)?["replayed"], true);
    rejected(read(&f, f.task, session, &[]));
    let cursor = page["nextCursor"].as_str().unwrap();
    rejected(read(&f, f.task, session, &["--cursor", cursor]));
    f.complete()?;
    f.once()
}
