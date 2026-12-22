use super::*;
use crate::run_worker::Worker;
use rusqlite::{Connection, params};

impl Worker {
    fn dispatch(&self, root: &Path) -> Value {
        json!({"worktree":root,"run":self.run,"dispatch":self.task})
    }
    fn subject(&self, root: &Path) -> Value {
        json!({"worktree":root,"sessionId":self.session})
    }
    fn keep(&self, root: &Path, keep: bool) -> Value {
        json!({"worktree":root,"sessionId":self.session,"keep":keep})
    }
}

#[tokio::test]
async fn worker_lifecycle_grants_and_revalidation() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("project");
    let read = tmp.path().join("read");
    let manager = tmp.path().join("manager");
    let catalog = Store::new(profile.clone());
    for path in [&root, &read, &manager] {
        fs::create_dir(path)?;
        catalog.add_as(path, ProjectKind::Folder)?;
    }
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let main = Worker::seed(&chats, &db, &root, true)?;
    let other = Worker::seed(&chats, &db, &read, true)?;
    let managed = Worker::seed(&chats, &db, &manager, true)?;
    chats
        .runs(&manager)?
        .worker_keep_open(managed.session, true)?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--share-runs", &read),
            ("--manage-run-workers", &manager),
            ("--manage-run-workers", &root),
            ("--keep-run-workers", &root),
            ("--stop-runs", &root),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let auto = "orchestration.workerAutoClose";
    let keep = "orchestration.workerKeepOpen";
    let retain = "orchestration.workerRetain";
    let release = "orchestration.workerRelease";
    let abandon = "orchestration.workerAbandon";
    let req = RuntimeRequest::Run(Box::new(Request {
        worktree: root.to_str().unwrap().into(),
        command: Run::WorkerAutoClose {
            session_id: main.session,
        },
    }));
    let response = inspect(Offer::read_file(&link)?, req).await?;
    assert!(
        response["result"]["autoClose"]["closesAt"].is_string(),
        "{response}"
    );
    assert_eq!(
        result(&mut peer, auto, other.subject(&read)).await?["autoClose"]["kept"],
        false
    );
    assert_eq!(
        phone.call(auto, main.subject(&root)).await?["error"]["code"],
        "permission_denied"
    );
    for (method, params) in [
        (keep, other.keep(&read, true)),
        (retain, other.dispatch(&read)),
        (release, other.dispatch(&read)),
        (abandon, other.dispatch(&read)),
        (keep, managed.keep(&manager, false)),
        (auto, other.subject(&root)),
        (keep, other.keep(&root, true)),
        (release, other.dispatch(&root)),
        (
            abandon,
            json!({"worktree":root,"run":other.run,"dispatch":main.task}),
        ),
        (
            "orchestration.workerRead",
            json!({"worktree":root,"run":main.run,"task":main.task}),
        ),
        (
            "orchestration.workerStop",
            json!({"worktree":manager,"run":managed.run,"task":managed.task}),
        ),
    ] {
        let denied = peer.call(method, params).await?;
        assert_eq!(
            denied["error"]["code"], "permission_denied",
            "{method}: {denied}"
        );
    }
    let mut wrong = main.keep(&root, true);
    wrong["paneKey"] = json!("extra");
    assert_eq!(
        peer.call(keep, wrong).await?["error"]["code"],
        "invalid_params"
    );
    let protected = result(&mut peer, release, managed.dispatch(&manager)).await?;
    assert_eq!(protected["reason"], "user_kept");
    let kept = result(&mut peer, keep, main.keep(&root, true)).await?;
    assert_eq!(kept, json!({"autoClose":{"kept":true}}));
    let selected = json!({"worktree":root,"run":main.run,"task":main.task});
    assert_eq!(
        peer.call("orchestration.workerStop", selected.clone())
            .await?["error"]["code"],
        "terminal_kept_open"
    );
    assert_eq!(
        result(&mut peer, release, main.dispatch(&root)).await?["reason"],
        "user_kept"
    );
    assert_eq!(
        result(&mut peer, keep, main.keep(&root, false)).await?["autoClose"]["kept"],
        false
    );
    assert_eq!(
        result(&mut peer, retain, main.dispatch(&root)).await?["reason"],
        "user_requested"
    );
    assert_eq!(
        result(&mut peer, auto, main.subject(&root)).await?["autoClose"],
        Value::Null
    );
    let receipt = result(&mut peer, release, main.dispatch(&root)).await?;
    assert_eq!(receipt["state"], "released");
    assert!(!receipt.to_string().contains("private"));
    assert_eq!(
        result(&mut peer, release, main.dispatch(&root)).await?["state"],
        "already_released"
    );
    let shown = result(&mut peer, "orchestration.workerShow", selected).await?;
    assert_eq!(shown["worker"]["resourceState"], "released");
    assert!(!shown.to_string().contains("private"));
    assert_eq!(
        chats.runs(&root)?.worker(main.run, main.task)?.answer,
        "private result"
    );

    let live = Worker::seed(&chats, &db, &root, false)?;
    let abandoned = result(&mut peer, abandon, live.dispatch(&root)).await?;
    assert_eq!(abandoned["state"], "abandoned");
    assert_eq!(abandoned["processAction"], "none");
    assert_eq!(
        result(&mut peer, abandon, live.dispatch(&root)).await?["alreadySettled"],
        true
    );
    db.execute(
        "UPDATE turns SET session=? WHERE session=?",
        params![Uuid::new_v4().to_string(), live.session.to_string()],
    )?;
    assert_eq!(
        peer.call(abandon, live.dispatch(&root)).await?["error"]["code"],
        "permission_denied"
    );
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(auto, main.subject(&root)).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
