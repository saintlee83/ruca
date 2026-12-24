//! OpenCode's edits. `run --format json` prints a tool call once, when it ended, with what it
//! changed. OpenCode 2 keeps the tool's own metadata one level further in than OpenCode 1.
use super::super::steps::{self, Step};
use super::{Edit, Kind, Outcome, named, snippet, whole};
use serde_json::Value;

/// The steps of an edit tool's call, one for each file.
pub(in crate::chat) fn opencode(part: &Value) -> Vec<Step> {
    let state = &part["state"];
    let failed = match state["status"].as_str() {
        Some("completed") => false,
        Some("error") => true,
        _ => return vec![],
    };
    let mut edits = match part["tool"].as_str() {
        Some("edit") => edited(state),
        Some("write") => written(state),
        Some("patch" | "apply_patch") => patched(state),
        _ => return vec![],
    };
    edits.retain(|edit| named(&edit.path));
    // A turn keeps no more steps than this.
    edits.truncate(steps::LIMIT);
    let id = part["callID"].as_str().or(part["id"].as_str());
    let settled = edits.into_iter().enumerate().map(|(index, mut edit)| {
        edit.landed = !failed;
        if failed {
            edit.keep(String::new());
        }
        let action = match edit.kind {
            Kind::Added => "Created",
            Kind::Deleted => "Deleted",
            Kind::Edited => "Edited",
        };
        let step = Step {
            id: id.map(|id| format!("{id}:{index}")),
            failed,
            output: state["error"].as_str().and_then(steps::output),
            ..steps::step(action, steps::file_name(&edit.path))
        };
        Step {
            edit: Some(edit),
            ..step
        }
    });
    settled.collect()
}

fn path(input: &Value) -> &str {
    let path = input["path"].as_str().or(input["filePath"].as_str());
    path.unwrap_or("")
}

/// The files the tool says it changed, with their diffs.
fn files(state: &Value) -> Vec<Edit> {
    let metadata = &state["metadata"];
    let list = [&metadata["metadata"]["files"], &metadata["files"]];
    let list = list.into_iter().find_map(Value::as_array);
    let files = list.into_iter().flatten().take(steps::LIMIT);
    files
        .map(|file| {
            // The place a file was moved to is where it is now.
            let path = ["movePath", "filePath", "file"];
            let path = path.iter().find_map(|key| file[key].as_str());
            let kind = match file["status"].as_str().or(file["type"].as_str()) {
                Some("added" | "add") => Kind::Added,
                Some("deleted" | "delete") => Kind::Deleted,
                _ => Kind::Edited,
            };
            let patch = file["patch"].as_str().unwrap_or("");
            Edit::of(path.unwrap_or(""), kind, hunks(patch))
        })
        .collect()
}

/// A unified diff without the headers that name its file.
pub(in crate::chat) fn hunks(patch: &str) -> String {
    let lines = patch.lines().skip_while(|line| !line.starts_with("@@ "));
    lines.flat_map(|line| [line, "\n"]).collect()
}

fn edited(state: &Value) -> Vec<Edit> {
    let files = files(state);
    if !files.is_empty() {
        return files;
    }
    let (input, metadata) = (&state["input"], &state["metadata"]);
    let said = metadata["filediff"]["patch"].as_str();
    let said = said.or(metadata["diff"].as_str()).map(hunks);
    let patch = said.filter(|patch| !patch.is_empty()).unwrap_or_else(|| {
        let text = |key: &str| input[key].as_str().unwrap_or("");
        snippet(text("oldString"), text("newString"))
    });
    vec![Edit::of(path(input), Kind::Edited, patch)]
}

fn written(state: &Value) -> Vec<Edit> {
    let input = &state["input"];
    let content = input["content"].as_str().unwrap_or("");
    let mut edit = Edit::of(path(input), Kind::Added, whole(content));
    let words = state["output"].as_str().unwrap_or("");
    let created = state["metadata"]["exists"] == false || words.starts_with("Created file");
    edit.settle(
        if created {
            Outcome::Created
        } else {
            Outcome::Unsaid
        },
        false,
    );
    vec![edit]
}

fn patched(state: &Value) -> Vec<Edit> {
    let files = files(state);
    if !files.is_empty() {
        return files;
    }
    // One that failed names its files only in the patch it was given.
    let text = state["input"]["patchText"].as_str().unwrap_or("");
    let named = text.lines().filter_map(|line| {
        let (verb, path) = line.strip_prefix("*** ")?.split_once(" File: ")?;
        let kind = match verb {
            "Add" => Kind::Added,
            "Delete" => Kind::Deleted,
            "Update" => Kind::Edited,
            _ => return None,
        };
        Some(Edit::of(path.trim(), kind, String::new()))
    });
    named.take(steps::LIMIT).collect()
}
