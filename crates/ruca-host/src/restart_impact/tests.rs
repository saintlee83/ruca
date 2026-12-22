use super::*;

#[test]
fn unauthorized_or_extended_queries_never_sample_host_state() {
    let off = Activity::new(false);
    let on = Activity::new(true);
    assert!(off.connected().is_none());
    assert!(off.request("status.get").is_none());
    for (activity, mobile, params, fault) in [
        (&off, false, json!({}), DENIED),
        (&on, true, json!({}), DENIED),
        (&on, true, json!({"restart":true}), DENIED),
        (&on, false, json!({"restart":false}), INVALID),
        (&on, false, json!({"worktree":"another"}), INVALID),
        (&on, false, Value::Null, INVALID),
        (&on, false, json!([]), INVALID),
    ] {
        assert_eq!(
            activity.read(mobile, &params, || panic!("unexpected read")),
            Err(fault)
        );
    }
}

fn idle() -> Resources {
    Resources {
        unsaved: Some(0),
        upload_slots: Some(0),
        chunked: Some((0, 0)),
        folder_receipts: Some(0),
        image_slots: Some(0),
        images: Some(0),
        releases: Some(0),
        ..Default::default()
    }
}

#[test]
fn concurrent_dispatches_are_counted_until_dropped_without_counting_the_inspection() {
    let activity = Activity::new(true);
    let _own_socket = activity.connected();
    let _inspection = activity.request(METHOD);
    let read = || activity.read(false, &json!({}), idle).unwrap();
    let first = read();
    assert!(
        first["counts"]
            .as_object()
            .unwrap()
            .values()
            .all(|n| n == 0)
    );
    assert!(first.get("safeToRestart").is_none());
    assert!(first["advisory"].as_str().unwrap().contains("Zero"));
    std::thread::scope(|scope| {
        let (ready, wait) = std::sync::mpsc::channel();
        let (release, done) = std::sync::mpsc::channel();
        let other = &activity;
        scope.spawn(move || {
            let _socket = other.connected();
            let _request = other.request("files.saveCommit");
            ready.send(()).unwrap();
            let _ = done.recv();
        });
        wait.recv().unwrap();
        let active = read();
        assert_eq!(active["counts"]["otherAuthenticatedConnections"], 1);
        assert_eq!(active["counts"]["inFlightRpcRequests"], 1);
        assert_eq!(active, read());
        release.send(()).unwrap();
    });
    assert_eq!(first, read());
}

#[test]
fn unavailable_counters_stay_unknown_and_resume_advice_follows_at_risk_work() {
    let work = Resources {
        coordinators: 2,
        skill_bundles: 1,
        ..Default::default()
    };
    let report = work.report(Some(0), 0);
    for field in [
        "unconfirmedChunkUploads",
        "publishedChunkReceipts",
        "reportedUnsavedWorkspaces",
        "clipboardUploadSlotsInUse",
        "temporaryClipboardImages",
        "stagedBackendReleases",
        "folderImportReceipts",
    ] {
        assert_eq!(report["counts"].get(field), Some(&Value::Null));
    }
    assert_eq!(report["counts"]["activeRunCoordinators"], 2);
    assert_eq!(report["counts"]["stagedSkillBundles"], 1);
    let advice = report["afterRestart"].to_string();
    for expected in [
        "run coordinator-status",
        "SHA-256",
        "skill hash",
        "clipboard",
        "managed-runtime status",
    ] {
        assert!(advice.contains(expected), "{expected}");
    }
    assert!(
        !idle().report(Some(0), 0)["afterRestart"]
            .to_string()
            .contains("run coordinate")
    );
}
