use super::super::tests::{A, claude, write};
use super::*;
use serde_json::json;

#[test]
fn the_files_and_the_session_say_what_each_subagent_does() {
    let temp = tempfile::tempdir().unwrap();
    let log = claude(temp.path(), A, temp.path(), "Fix the build");
    assert_eq!(count(&log), 0);
    let folder = log.with_extension("").join("subagents");
    let asked = |text: &str| json!({"type":"user","isSidechain":true,"message":{"content":text}});
    let now = SystemTime::now();
    let file = |id: &str, minutes: u64| {
        let path = folder.join(format!("agent-{id}.jsonl"));
        let said = json!({"type":"assistant","isSidechain":true,
            "message":{"content":[{"type":"text","text":"Found"}]}});
        write(&path, &[asked("Look for the cause"), said]);
        let at = now - Duration::from_secs(minutes * 60);
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(at).unwrap();
    };
    for (id, minutes) in [("now", 1), ("old", 60), ("done", 2), ("bad", 3), ("off", 4)] {
        file(id, minutes);
    }
    file("again", 0);
    let meta = json!({"agentType":"Explore","description":"Read\nthe logs"});
    fs::write(folder.join("agent-done.meta.json"), meta.to_string()).unwrap();
    fs::write(folder.join("agent-old.meta.json"), "{\"descr").unwrap();
    fs::write(folder.join("notes.jsonl"), "").unwrap();
    let told = |id: &str, status: &str| {
        json!({"type":"user","message":{"content":format!(
            "<task-notification>\n<task-id>{id}</task-id>\n<status>{status}</status>\n<summary>\
             <task-id>now</task-id><status>failed</status></summary>\n</task-notification>")}})
    };
    let quoted = json!({"type":"user","message":{"content":
        "What is <task-notification><task-id>now</task-id><status>failed</status>?"}});
    let result = |id: &str, status: &str| {
        json!({"type":"user","message":{"content":[]},
            "toolUseResult":{"agentId":id,"status":status}})
    };
    write(
        &log,
        &[
            result("now", "async_launched"),
            result("done", "completed"),
            told("bad", "failed"),
            told("off", "killed"),
            result("again", "completed"),
            result("again", "async_launched"),
            quoted,
        ],
    );
    assert_eq!(count(&log), 6);
    let found = read(&log, now).unwrap();
    assert!(found.whole);
    let seen: Vec<_> = found
        .all
        .iter()
        .map(|agent| {
            let name = agent.path.file_stem().unwrap().to_str().unwrap();
            (name, agent.title.as_str(), agent.state)
        })
        .collect();
    let first = "Look for the cause";
    assert_eq!(
        seen,
        [
            ("agent-again", first, Some(State::Working)),
            ("agent-now", first, Some(State::Working)),
            ("agent-done", "Read the logs", Some(State::Done)),
            ("agent-bad", first, Some(State::Failed)),
            ("agent-off", first, Some(State::Stopped)),
            ("agent-old", first, None),
        ]
    );
    assert_eq!(found.all[2].kind.as_deref(), Some("Explore"));
    assert_eq!(found.all[0].messages, 2);

    // One that cannot be read does not hide the others.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let closed = folder.join("agent-old.jsonl");
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it all the same.
        if fs::File::open(&closed).is_err() {
            let found = read(&log, now).unwrap();
            assert_eq!((found.all.len(), found.whole), (5, false));
        }
        // A link can lead anywhere.
        let real = temp.path().join("real");
        fs::rename(&folder, &real).unwrap();
        symlink(&real, &folder).unwrap();
        assert_eq!(count(&log), 0);
        assert!(read(&log, now).is_err());
    }
}
