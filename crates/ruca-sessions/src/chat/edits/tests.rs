use super::super::{Provider, Store, Uuid, steps};
use super::*;
use rusqlite::params;
use serde_json::json;
use std::io;

/// Claude's call and its answer, as `--output-format stream-json` prints them.
fn claude_edit(name: &str, input: Value, result: Value, error: bool, words: &str) -> steps::Step {
    let call = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"role": "assistant",
        "content": [{"type": "tool_use", "id": "toolu_1", "name": name, "input": input}]}});
    let mut kept = vec![];
    steps::merge(&mut kept, steps::of(Provider::Claude, &call));
    // A call alone proves nothing.
    assert!(kept[0].edit.as_ref().is_none_or(|edit| !edit.landed));
    let answer = json!({"type": "user", "message": {"role": "user", "content": [
        {"tool_use_id": "toolu_1", "type": "tool_result", "content": words, "is_error": error}]},
        "tool_use_result": result});
    assert!(steps::answer(
        &mut kept,
        steps::results(Provider::Claude, &answer),
        0
    ));
    kept.remove(0)
}

fn seen(step: &steps::Step) -> (&str, Kind, bool, usize, usize, &str) {
    let e = step.edit.as_ref().unwrap();
    (&e.path, e.kind, e.landed, e.added, e.removed, &e.patch)
}

#[test]
fn claudes_result_gives_the_diff_and_its_place_in_the_file() {
    let input = json!({"file_path": "/w/src/a.rs", "old_string": "b", "new_string": "B\nB2"});
    let result = json!({"filePath": "/w/src/a.rs", "oldString": "b", "newString": "B\nB2",
        "originalFile": "a\nb\nc", "userModified": false, "replaceAll": false,
        "structuredPatch": [{"oldStart": 7, "oldLines": 3, "newStart": 7, "newLines": 4,
            "lines": [" a", "-b", "+B", "+B2", " c", "\\ No newline at end of file"]}]});
    let words = "The file /w/src/a.rs has been updated successfully.";
    let step = claude_edit("Edit", input.clone(), result, false, words);
    let patch = "@@ -7,3 +7,4 @@\n a\n-b\n+B\n+B2\n c\n\\ No newline at end of file\n";
    assert_eq!(
        seen(&step),
        ("/w/src/a.rs", Kind::Edited, true, 2, 1, patch)
    );
    // The card says what the words repeat.
    assert_eq!((step.output, step.failed), (None, false));
    // Without the structured result, the replaced text, its place unknown.
    let step = claude_edit("Edit", input, Value::Null, false, words);
    let patch = "@@ -0,1 +0,2 @@\n-b\n+B\n+B2\n";
    assert_eq!(
        seen(&step),
        ("/w/src/a.rs", Kind::Edited, true, 2, 1, patch)
    );
}

#[test]
fn several_edits_of_one_call_are_one_diff() {
    let input = json!({"file_path": "a.rs", "edits": [
        {"old_string": "one\ntwo\nthree", "new_string": "one\n2\nthree"},
        {"old_string": "gone\n", "new_string": ""}]});
    let step = claude_edit("MultiEdit", input, Value::Null, false, "Applied 2 edits");
    let patch = "@@ -0,3 +0,3 @@\n one\n-two\n+2\n three\n@@ -0,1 +0,0 @@\n-gone\n";
    assert_eq!(seen(&step), ("a.rs", Kind::Edited, true, 1, 2, patch));
}

#[test]
fn a_written_file_is_new_only_when_claude_says_so() {
    let input = json!({"file_path": "/w/n.txt", "content": "one\r\n-- two\n"});
    let whole = "@@ -0,0 +1,2 @@\n+one\n+-- two\n";
    let created = json!({"type": "create", "filePath": "/w/n.txt", "content": "one\r\n-- two\n",
        "structuredPatch": [], "originalFile": null});
    let step = claude_edit("Write", input.clone(), created, false, "ok");
    assert_eq!(seen(&step), ("/w/n.txt", Kind::Added, true, 2, 0, whole));
    let words = "File created successfully at: /w/n.txt";
    let step = claude_edit("Write", input.clone(), Value::Null, false, words);
    assert_eq!(seen(&step), ("/w/n.txt", Kind::Added, true, 2, 0, whole));
    let updated = json!({"type": "update", "structuredPatch": [
        {"oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1, "lines": ["-1", "+one"]}]});
    let step = claude_edit("Write", input.clone(), updated, false, "ok");
    let patch = "@@ -1,1 +1,1 @@\n-1\n+one\n";
    assert_eq!(seen(&step), ("/w/n.txt", Kind::Edited, true, 1, 1, patch));
    // An overwrite whose old text is unknown has no diff to show.
    let step = claude_edit("Write", input, Value::Null, false, "updated");
    assert_eq!(seen(&step), ("/w/n.txt", Kind::Edited, true, 0, 0, ""));
}

#[test]
fn a_failed_or_denied_edit_did_not_land() {
    let input = json!({"file_path": "a.rs", "old_string": "a", "new_string": "b"});
    let why = "Claude requested permissions to write to a.rs, but you haven't granted it yet.";
    let step = claude_edit("Edit", input, json!(format!("Error: {why}")), true, why);
    assert_eq!(seen(&step), ("a.rs", Kind::Edited, false, 0, 0, ""));
    assert_eq!((step.output.as_deref(), step.failed), (Some(why), true));
    // Other tools carry no edit.
    let read = claude_edit(
        "Read",
        json!({"file_path": "a.rs"}),
        Value::Null,
        false,
        "a",
    );
    assert!(read.edit.is_none());
}

#[test]
fn one_structured_result_is_not_taken_for_two_calls() {
    let answer = json!({"type": "user", "message": {"content": [
        {"tool_use_id": "1", "type": "tool_result", "content": "ok"},
        {"tool_use_id": "2", "type": "tool_result", "content": "ok"}]},
        "tool_use_result": {"type": "create"}});
    let results = steps::results(Provider::Claude, &answer);
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r.3 == Outcome::Unsaid));
}

#[test]
fn an_oversized_edit_keeps_its_start_and_its_counts() {
    let new = "é line\n".repeat(5000);
    let input = json!({"file_path": "a.rs", "old_string": "x", "new_string": new});
    let edit = claude_edit("Edit", input, Value::Null, false, "ok")
        .edit
        .unwrap();
    assert_eq!((edit.cut, edit.added, edit.removed), (true, 5000, 1));
    assert_eq!(edit.patch.chars().count(), PATCH_LIMIT + 1);
    assert!(edit.patch.ends_with('…'));
}

#[test]
fn codex_names_the_files_and_whether_the_patch_was_applied() {
    let event = |status: &str| {
        json!({"type": "item.completed", "item": {"id": "item_3", "type": "file_change",
            "changes": [{"path": "/w/a.rs", "kind": "update"}, {"path": "/w/n.rs", "kind": "add"},
                {"path": "/w/o.rs", "kind": "delete"}], "status": status}})
    };
    let found = steps::of(Provider::Codex, &event("completed"));
    assert_eq!(
        found.iter().map(seen).collect::<Vec<_>>(),
        [
            ("/w/a.rs", Kind::Edited, true, 0, 0, ""),
            ("/w/n.rs", Kind::Added, true, 0, 0, ""),
            ("/w/o.rs", Kind::Deleted, true, 0, 0, ""),
        ]
    );
    let failed = steps::of(Provider::Codex, &event("failed"));
    assert!(
        failed
            .iter()
            .all(|s| s.failed && !s.edit.as_ref().unwrap().landed)
    );
}

#[test]
fn edits_are_read_back_and_an_old_conversation_reads_without_them() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let id = chats.create(root.path(), Provider::Claude)?;
    let input = json!({"file_path": "a.rs", "old_string": "a", "new_string": "b"});
    let new = claude_edit("Edit", input, Value::Null, false, "ok");
    let old = json!([{"action": "Edited", "target": "a.rs", "id": "t", "output": "ok"}]);
    for steps in [old.to_string(), serde_json::to_string(&[&new])?] {
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,state,prompt,steps,created) VALUES(?,?,'completed','go',?,1)",
                params![id.to_string(), Uuid::new_v4().to_string(), steps],
            )
            .unwrap();
    }
    let turns = chats.history(id, None, 10)?;
    assert!(turns[0].steps[0].edit.is_none());
    assert_eq!(turns[0].steps[0].output.as_deref(), Some("ok"));
    assert_eq!(turns[1].steps, [new]);
    Ok(())
}
