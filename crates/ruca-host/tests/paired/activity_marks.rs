#![cfg(unix)]
use super::{bots::result, peer::Peer, run_worker::Worker, *};
use ruca_remote::{
    RuntimeRequest,
    agent_activity::{self, Command as Marks},
};
use rusqlite::{Connection, params};
use serde_json::json;
use std::os::unix::fs::MetadataExt;

// The launch binding and the latest structured turn must agree. No actual
// terminal, provider, activity hook or outside account is needed.
fn native_row(profile: &Path, cwd: &Path, worker: &Worker) -> Result<()> {
    let dir =
        ruca_sessions::owner_directory(&profile.join("sessions").join(worker.session.to_string()))?;
    let db = Connection::open(dir.join("session.sqlite3"))?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
        CREATE TABLE session(id INTEGER PRIMARY KEY,cwd BLOB,title TEXT,state TEXT,
          stop INTEGER,code INTEGER,error TEXT,created INTEGER,position INTEGER);
        CREATE TABLE workspace_activity(root BLOB,interactive INTEGER,last_output_at INTEGER);",
    )?;
    let meta = fs::metadata(cwd)?;
    let key = [meta.dev().to_le_bytes(), meta.ino().to_le_bytes()].concat();
    db.execute("INSERT INTO workspace_activity VALUES(?,0,10)", [key])?;
    db.execute(
        "INSERT INTO session VALUES(1,?,'private session title','exited',0,0,NULL,1,0)",
        params![serde_json::to_vec(cwd.canonicalize()?.as_os_str())?],
    )?;
    Ok(())
}

#[tokio::test]
async fn activity_patch_read_clear_and_context_follow_the_approved_worktree() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("project");
    let other = tmp.path().join("read-only");
    let hidden = tmp.path().join("hidden");
    let catalog = Store::new(profile.clone());
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let mut rows = vec![];
    for path in [&root, &other, &hidden] {
        fs::create_dir(path)?;
        catalog.add_as(path, ProjectKind::Folder)?;
        let worker = Worker::seed(&chats, &db, path, true)?;
        native_row(&profile, path, &worker)?;
        let chat = chats
            .runs(path)?
            .worker(worker.run, worker.task)?
            .task
            .chat
            .unwrap();
        rows.push((format!("chat:{chat}"), worker));
    }
    let (pane, worker) = &rows[0];
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let server = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--edit-activity-marks", &root),
            ("--share-activity-context", &root),
            ("--share-activity-marks", &other),
            ("--share-worktree-ps", &root),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let base = json!({"worktree":root});
    let snapshot = "agentActivity.marks";
    let write = "agentActivity.setRead";
    let clear = "agentActivity.clear";
    let context = "agentActivity.orchestration";
    let change = json!({"worktree":root,"paneKeys":[pane],"read":true});
    assert_eq!(
        phone.call(write, change.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let first = result(&mut peer, snapshot, base.clone()).await?;
    assert_eq!(first["revision"], 0);
    for (method, denied) in [
        (snapshot, json!({"worktree":hidden})),
        (context, json!({"worktree":other})),
        (
            write,
            json!({"worktree":other,"paneKeys":[rows[1].0],"read":true}),
        ),
        (clear, json!({"worktree":root,"paneKeys":[pane,rows[2].0]})),
    ] {
        assert_eq!(
            peer.call(method, denied).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(result(&mut peer, snapshot, base.clone()).await?, first);
    let ps = result(&mut peer, "worktree.ps", json!({"acceptRowDelta":true})).await?;
    let row = &ps["worktrees"][0]["agents"][0];
    assert_eq!(&row["paneKey"], pane);
    assert_eq!(row["unread"], true);
    let applied = inspect(
        Offer::read_file(&link)?,
        RuntimeRequest::AgentActivity(Box::new(agent_activity::Request {
            worktree: root.to_string_lossy().into_owned(),
            command: Marks::SetRead {
                pane_keys: vec![pane.clone()],
                read: true,
                up_to_timestamp: row["updatedAt"].as_u64(),
            },
        })),
    )
    .await?;
    assert_eq!(applied["result"]["revision"], 1, "{applied}");
    let since = json!({"worktree":root,"epoch":first["epoch"],"sinceRevision":0});
    let updated = result(&mut peer, snapshot, since).await?;
    assert_eq!(updated["reset"], false);
    assert_eq!(
        updated["marks"]["acknowledgedAgentsByPaneKey"][pane],
        row["updatedAt"]
    );
    let after = result(
        &mut peer,
        "worktree.ps",
        json!({"afterSnapshotId":ps["snapshotId"],"acceptRowDelta":true}),
    )
    .await?;
    assert_ne!(after["snapshotId"], ps["snapshotId"]);
    assert_eq!(
        result(&mut peer, "worktree.ps", json!({})).await?["worktrees"][0]["agents"][0]["unread"],
        false
    );
    let mark = json!({"worktree":root,"patch":{"manuallyUnreadTurnsByPaneKey":{(pane):row["stateStartedAt"]}}});
    let marked = result(&mut peer, "agentActivity.mark", mark.clone()).await?;
    assert_eq!(marked, result(&mut peer, "agentActivity.mark", mark).await?);
    assert_eq!(marked["revision"], 2);
    let mapped = result(&mut peer, context, base.clone()).await?;
    assert_eq!(
        mapped["contexts"][pane]["dispatchId"],
        worker.task.to_string()
    );
    assert_eq!(
        mapped["contexts"][pane]["orchestrationRunId"],
        worker.run.to_string()
    );
    assert!(!mapped.to_string().contains("private"));
    assert!(!mapped.to_string().contains(&rows[1].0));
    let current = json!({"worktree":root,"sinceRevision":mapped["revision"]});
    assert_eq!(
        result(&mut peer, context, current).await?["unchanged"],
        true
    );
    let cleared = result(&mut peer, clear, json!({"worktree":root,"paneKeys":[pane]})).await?;
    let page = result(&mut peer, "worktree.ps", json!({})).await?;
    assert_eq!(page["worktrees"][0]["agents"][0]["activityCleared"], true);
    assert_eq!(page["worktrees"][0]["hasHostSidebarActivity"], false);
    drop(peer);
    drop(server);
    let next = profile.join("next");
    let _next = start(
        &profile,
        "127.0.0.1:0",
        &next,
        None,
        false,
        &[("--share-activity-marks", &root)],
    )?;
    let mut peer = Peer::open(&next).await?;
    let preserved = result(&mut peer, snapshot, base.clone()).await?;
    assert_eq!(preserved["revision"], cleared["revision"]);
    assert_eq!(preserved["epoch"], cleared["epoch"]);
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(snapshot, base).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
