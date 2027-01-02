use super::*;
use crate::run_worker::Worker;
use ruca_remote::orchestration::Part;
use rusqlite::{Connection, params};

const OPEN: &str = "orchestration.partyOpen";

fn select(path: &Path, worker: &Worker) -> Value {
    json!({"worktree":path,"run":worker.run,"address":format!("dispatch:{}",worker.task)})
}

#[tokio::test]
async fn party_open_follows_only_the_original_bound_turn_and_never_acknowledges_it() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("shared");
    let other = tmp.path().join("other");
    let store = Store::new(profile.clone());
    for path in [&root, &other] {
        fs::create_dir(path)?;
        store.add_as(path, ProjectKind::Folder)?;
    }
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let selected = Worker::seed(&chats, &db, &root, true)?;
    let sibling = Worker::seed(&chats, &db, &root, true)?;
    let runs = chats.runs(&root)?;
    let worker = runs.worker(selected.run, selected.task)?;
    let chat = worker.task.chat.unwrap();
    let turn = worker.task.turn.unwrap();
    let grant = format!("{}:{}", selected.run, selected.task);
    let link = profile.join("link");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--share-runs", &root),
            ("--share-runs", &other),
            ("--share-run-transcript", Path::new(&grant)),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let invite = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?;
    let mut phone = Peer::authenticate(invite, false).await?;
    let chosen = select(&root, &selected);
    let revision = || db.query_row("PRAGMA data_version", [], |r| r.get::<_, u64>(0));
    let before = revision()?;
    assert_eq!(
        phone.call(OPEN, chosen.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let opened = result(&mut peer, OPEN, chosen.clone()).await?;
    assert_eq!(opened["location"]["sessionId"], chat);
    assert_eq!(
        opened["location"]["workerSessionId"],
        json!(selected.session)
    );
    assert_eq!(opened["location"]["dispatchId"], json!(selected.task));
    assert_eq!(opened["location"]["turn"], turn);
    assert_eq!(opened["access"], json!({"prompt":true,"answer":true}));
    assert!(!opened.to_string().contains("private"));
    assert!(!opened.to_string().contains(root.to_str().unwrap()));
    for address in [
        format!("chat:{chat}"),
        format!("session:{}", selected.session),
    ] {
        let mut by = chosen.clone();
        by["address"] = json!(address);
        assert_eq!(result(&mut peer, OPEN, by).await?, opened);
    }
    for (part, text) in [
        (Part::Prompt, "private instructions"),
        (Part::Answer, "private result"),
    ] {
        let request = RuntimeRequest::Run(Box::new(Request {
            worktree: root.to_string_lossy().into_owned(),
            command: Run::PartyOpen {
                run: selected.run,
                address: format!("session:{}", selected.session),
                part: Some(part),
                offset: None,
            },
        }));
        let page = inspect(Offer::read_file(&link)?, request).await?;
        assert_eq!(page["result"]["page"]["text"], text, "{page}");
        assert_eq!(page["result"]["location"], opened["location"]);
    }
    let not_granted = select(&root, &sibling);
    assert_eq!(
        result(&mut peer, OPEN, not_granted.clone()).await?["access"],
        json!({"prompt":false,"answer":false})
    );
    for part in ["prompt", "answer"] {
        let mut body = not_granted.clone();
        body["part"] = json!(part);
        assert_eq!(
            peer.call(OPEN, body).await?["error"]["code"],
            "permission_denied"
        );
    }
    let mut wrong = chosen.clone();
    wrong["run"] = json!(sibling.run);
    for body in [select(&other, &selected), wrong] {
        assert_eq!(
            peer.call(OPEN, body).await?["error"]["code"],
            "permission_denied"
        );
    }
    for key in ["acknowledged", "input", "approve", "launch", "offset"] {
        let mut body = chosen.clone();
        body[key] = json!(0);
        assert_eq!(
            peer.call(OPEN, body).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(revision()?, before);
    assert_eq!(
        runs.worker_dock(selected.run, None, 8)?["rows"][0]["acknowledged"],
        false
    );
    assert!(sessions.list()?.is_empty());
    let mut prompt = chosen.clone();
    prompt["part"] = json!("prompt");
    db.execute(
        "UPDATE local_runs SET objective='changed' WHERE id=?",
        [selected.run.to_string()],
    )?;
    assert_eq!(
        result(&mut peer, OPEN, chosen.clone()).await?["access"],
        json!({"prompt":false,"answer":false})
    );
    assert_eq!(
        peer.call(OPEN, prompt).await?["error"]["code"],
        "permission_denied"
    );
    runs.worker_release(selected.run, selected.task)?;
    assert_eq!(
        result(&mut peer, OPEN, chosen.clone()).await?,
        json!({"location":null,"lost":"chat"})
    );
    assert_eq!(
        runs.worker(selected.run, selected.task)?.answer,
        "private result"
    );
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(OPEN, chosen).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn output_permission_reads_only_completed_utf8_answer_pages() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path().join("work");
    let profile = tmp.path().join("profile");
    fs::create_dir(&root)?;
    Store::new(profile.clone()).add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let worker = Worker::seed(&chats, &db, &root, false)?;
    let link = profile.join("link");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-run-output", &root)],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut body = select(&root, &worker);
    body["part"] = json!("answer");
    assert_eq!(
        peer.call(OPEN, body.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let prefix = "a".repeat(4095);
    db.execute("UPDATE turns SET state='completed',finished=CAST(unixepoch('subsec')*1000 AS INTEGER),answer=? WHERE session=?",
        params![format!("{prefix}한글"),worker.session.to_string()])?;
    let first = result(&mut peer, OPEN, body.clone()).await?;
    assert_eq!(
        first["page"],
        json!({"text":prefix,"next":4095,"offset":0,"more":true,"part":"answer"})
    );
    assert_eq!(first["access"], json!({"prompt":false,"answer":true}));
    assert!(!first.to_string().contains("private instructions"));
    body["offset"] = json!(4095);
    assert_eq!(
        result(&mut peer, OPEN, body.clone()).await?["page"]["text"],
        "한글"
    );
    body["offset"] = json!(4096);
    assert_eq!(
        peer.call(OPEN, body.clone()).await?["error"]["code"],
        "invalid_params"
    );
    body["part"] = json!("prompt");
    body["offset"] = json!(0);
    assert_eq!(
        peer.call(OPEN, body.clone()).await?["error"]["code"],
        "permission_denied"
    );
    db.execute(
        "UPDATE turns SET session=? WHERE session=?",
        params![Uuid::new_v4().to_string(), worker.session.to_string()],
    )?;
    body["part"] = json!("answer");
    assert_eq!(
        peer.call(OPEN, body).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
