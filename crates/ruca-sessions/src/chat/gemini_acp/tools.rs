//! The tool calls of a Gemini turn with pictures, which come over its protocol: a call when it
//! starts, or waits for approval, and an update when it is done. Only its kind, a title, the files
//! and what it showed are told; neither the tool's name nor its input.
use super::super::{
    edits::{self, Edit, Kind},
    steps::{self, Step},
    subagents,
};
use serde_json::Value;

/// Keeps what an update adds to the turn's steps. Reports whether anything changed.
pub(super) fn observe(kept: &mut Vec<Step>, update: &Value, now: u64) -> bool {
    let failed = match update["status"].as_str() {
        Some("completed") => Some(false),
        Some("failed") => Some(true),
        _ => None,
    };
    let begins = match update["sessionUpdate"].as_str() {
        Some("tool_call") => true,
        Some("tool_call_update") if failed.is_some() => false,
        _ => return false,
    };
    let Some(id) = update["toolCallId"].as_str().filter(|id| !id.is_empty()) else {
        return false;
    };
    let place = |kept: &[Step]| kept.iter().position(|s| s.id.as_deref() == Some(id));
    let known = place(kept);
    if begins || known.is_none() {
        let step = Step {
            id: Some(id.to_owned()),
            started_ms: begins.then_some(now),
            ..describe(update)
        };
        if !steps::merge(kept, vec![step]) {
            return false;
        }
    }
    let Some(failed) = failed else {
        return true;
    };
    let text = update["content"].as_array().into_iter().flatten();
    let text: Vec<_> = text.filter_map(|p| p["content"]["text"].as_str()).collect();
    let text = text.join("\n");
    let reply = subagents::reply(&Value::Null, &text);
    let answer = (id.to_owned(), text, failed, edits::Outcome::Unsaid, reply);
    steps::answer(kept, vec![answer], now);
    if !failed
        && let Some(edit) = edit(update)
        && let Some(at) = place(kept)
    {
        let step = &mut kept[at];
        step.action = action(edit.kind).to_owned();
        step.target = steps::step("", steps::file_name(&edit.path)).target;
        step.output = None;
        step.edit = Some(Edit {
            landed: true,
            ..edit
        });
    }
    true
}

fn action(kind: Kind) -> &'static str {
    match kind {
        Kind::Added => "Created",
        Kind::Deleted => "Deleted",
        Kind::Edited => "Edited",
    }
}

fn describe(update: &Value) -> Step {
    if let Some(edit) = edit(update) {
        return Step {
            edit: Some(edit.clone()),
            ..steps::step(action(edit.kind), steps::file_name(&edit.path))
        };
    }
    let title = update["title"].as_str().unwrap_or("");
    let (action, file) = match update["kind"].as_str() {
        Some("read") => ("Read", true),
        Some("edit") => ("Edited", true),
        Some("delete") => ("Deleted", true),
        Some("search") => ("Searched", false),
        Some("execute") => ("Ran", false),
        Some("fetch") => ("Fetched", false),
        _ => ("Called", false),
    };
    // A call over several files is told by its title.
    let path = match update["locations"].as_array().map(Vec::as_slice) {
        Some([one]) if file => one["path"].as_str().map(steps::file_name),
        _ => None,
    };
    steps::step(action, path.unwrap_or(title))
}

/// The change a call shows: the file's whole text before and after.
fn edit(update: &Value) -> Option<Edit> {
    let mut parts = update["content"].as_array()?.iter();
    let diff = parts.find(|part| part["type"] == "diff")?;
    let path = diff["path"].as_str().filter(|path| edits::named(path))?;
    let new = diff["newText"].as_str()?;
    let old = diff["oldText"].as_str().unwrap_or("");
    let kind = match (old, new) {
        ("", _) => Kind::Added,
        (_, "") => Kind::Deleted,
        _ => Kind::Edited,
    };
    Some(Edit::of(path, kind, edits::rewritten(old, new)))
}

#[cfg(test)]
mod tests;
