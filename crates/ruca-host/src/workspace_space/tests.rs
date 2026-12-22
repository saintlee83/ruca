use super::*;
use std::fs;

fn fixture() -> Result<(tempfile::TempDir, Grants)> {
    let home = tempfile::tempdir()?;
    let cwd = home.path().join("root");
    fs::create_dir(&cwd)?;
    let store = Store::new(home.path().join("profile"));
    store.add_as(&cwd, ProjectKind::Folder)?;
    let grants = Grants::open(&store, &[cwd], &[])?;
    Ok((home, grants))
}

#[tokio::test]
async fn cancellation_is_per_reader_and_connection_drop_releases_the_last_walk() -> Result<()> {
    let (_tmp, grants) = fixture()?;
    let mut a = Connection::default();
    let mut b = Connection::default();
    let service = &grants.0;
    // Delay dispatch until both subscribers are present.
    assert!(a.join(service, "one", "same-id".into(), false).unwrap());
    assert!(!b.join(service, "two", "same-id".into(), false).unwrap());
    let job = b.pending[0].job.clone();
    assert!(!a.cancel(Some("different")));
    assert!(a.cancel(Some("same-id")));
    assert!(!a.cancel(None));
    assert!(!job.stop.load(Ordering::Acquire));
    let (id, value, streaming) = a.next().await;
    assert_eq!(id, "one");
    assert!(!streaming);
    assert_eq!(value.unwrap(), json!({"ok":false,"cancelled":true}));
    service.clone().drive();
    assert_eq!(b.next().await.1.unwrap()["ok"], true);
    assert!(b.join(service, "third", "r".into(), false).unwrap());
    let pending = b.pending[0].job.clone();
    drop(b);
    assert!(pending.stop.load(Ordering::Acquire));
    service.clone().drive();
    assert_eq!(service.state.lock().unwrap().pending, 0);
    Ok(())
}

#[tokio::test]
async fn replacing_a_scan_id_cancels_only_the_old_request_and_checks_revocation_at_delivery()
-> Result<()> {
    let (_tmp, grants) = fixture()?;
    let service = &grants.0;
    let mut c = Connection::default();
    assert!(c.join(service, "old", "same".into(), false).unwrap());
    assert!(!c.join(service, "new", "same".into(), false).unwrap());
    assert_eq!(c.next().await.1.unwrap()["cancelled"], true);
    service.clone().drive();
    // Another frame can win select! while an earlier recheck is running.
    // Its stale successful verdict cannot authorize a reply after revocation.
    let old = service.validate();
    while !old.is_finished() {
        tokio::task::yield_now().await;
    }
    c.pending[0].validation = Some(old);
    let path = &service.roots[0].grant.share.path;
    service.store.remove(path)?;
    service.store.add_as(path, ProjectKind::Folder)?;
    assert_eq!(c.next().await.1, Err(DENIED));
    assert_eq!(
        c.request(&grants, "cached", CACHED, &json!({})).await,
        Err(DENIED)
    );
    assert_eq!(
        c.request(&grants, "cancel", CANCEL, &json!({})).await,
        Err(DENIED)
    );
    Ok(())
}

#[tokio::test]
async fn stream_authorization_is_rechecked_between_progress_and_the_result() -> Result<()> {
    let (_tmp, grants) = fixture()?;
    let service = &grants.0;
    let mut stream = Connection::default();
    assert!(
        stream
            .join(service, "request", "scope".into(), true)
            .unwrap()
    );
    service.clone().drive();
    let (id, first, is_frame) = stream.next().await;
    assert_eq!(id, "request");
    assert!(is_frame);
    assert_eq!(first.unwrap()["kind"], "progress");
    let path = &service.roots[0].grant.share.path;
    service.store.remove(path)?;
    service.store.add_as(path, ProjectKind::Folder)?;
    let (id, last, is_frame) = stream.next().await;
    assert_eq!(id, "request");
    assert_eq!(last, Err(DENIED));
    assert!(!is_frame && !stream.active());
    assert_eq!(service.state.lock().unwrap().pending, 0);
    Ok(())
}

#[tokio::test]
async fn unary_and_stream_subscribers_share_the_worker_but_not_their_delivery_cursor() -> Result<()>
{
    let (_tmp, grants) = fixture()?;
    let service = &grants.0;
    let mut first = Connection::default();
    let mut other = Connection::default();
    assert!(first.join(service, "single", "read".into(), false).unwrap());
    assert!(!first.join(service, "stream", "a".into(), true).unwrap());
    let job = first.pending[1].job.clone();
    let mut progress = progress::Progress::new(&service.roots, 123);
    progress.begin(&job, "repo", "dir");
    let (id, event, streaming) = first.next().await;
    assert_eq!(id, "stream");
    assert!(streaming);
    assert_eq!(event.unwrap()["progress"]["scannedWorktreeCount"], 0);
    assert!(!other.join(service, "parallel", "b".into(), true).unwrap());
    service.clone().drive();
    let mut events = Vec::new();
    while first.active() {
        let (id, answer, frame) = first.next().await;
        if id == "single" {
            assert!(!frame && answer.unwrap()["ok"] == true);
        } else {
            assert!(frame);
            events.push(answer.unwrap());
        }
    }
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["progress"]["scanId"], "a");
    assert_eq!(
        events[0]["progress"]["completedMeasurements"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(events[1]["kind"], "result");
    let other_progress = other.next().await.1.unwrap();
    assert_eq!(other_progress["progress"]["scanId"], "b");
    assert_eq!(
        other_progress["progress"]["completedMeasurements"],
        events[0]["progress"]["completedMeasurements"]
    );
    assert_eq!(other.next().await.1.unwrap(), events[1]);
    assert!(!other.active());
    Ok(())
}

#[tokio::test]
async fn disconnect_drops_only_its_stream_and_reconnect_cannot_cancel_a_sibling() -> Result<()> {
    let (_tmp, grants) = fixture()?;
    let service = &grants.0;
    let mut old = Connection::default();
    let mut sibling = Connection::default();
    assert!(old.join(service, "first", "shared".into(), true).unwrap());
    assert!(
        !sibling
            .join(service, "second", "shared".into(), true)
            .unwrap()
    );
    let job = old.pending[0].job.clone();
    drop(old);
    let mut reconnect = Connection::default();
    assert!(!reconnect.cancel(Some("shared")));
    assert!(!job.stop.load(Ordering::Acquire));
    assert!(
        !reconnect
            .join(service, "retry", "shared".into(), true)
            .unwrap()
    );
    assert!(reconnect.cancel(Some("shared")));
    let (_, answer, stream) = reconnect.next().await;
    assert!(stream);
    assert_eq!(
        answer.unwrap(),
        json!({"kind":"result","result":{"ok":false,"cancelled":true}})
    );
    assert!(!job.stop.load(Ordering::Acquire));
    drop(sibling);
    assert!(job.stop.load(Ordering::Acquire));
    service.clone().drive();
    assert!(service.state.lock().unwrap().cache.cached().is_null());
    Ok(())
}
