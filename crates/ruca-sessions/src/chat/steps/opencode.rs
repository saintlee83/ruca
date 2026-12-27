//! OpenCode's tool calls. `run --format json` prints each once, when it ended, with when it began.
//! OpenCode 2 keeps the tool's own metadata one level further in than OpenCode 1.
use super::{Step, file_name, picture, pictures, step, tool, whole_path};
use crate::chat::{edits, opened_pulls, outputs, subagents};
use serde_json::Value;

/// The steps one ended call reports.
pub(super) fn opencode(part: &Value) -> Vec<Step> {
    let mut found = match part["tool"].as_str() {
        Some("task" | "subagent") => subagents::opencode(part),
        Some("edit" | "write" | "patch" | "apply_patch") => edits::opencode(part),
        Some(name) if !name.trim().is_empty() => call(name, part).into_iter().collect(),
        _ => vec![],
    };
    let time = &part["state"]["time"];
    if let (Some(start), Some(end)) = (time["start"].as_u64(), time["end"].as_u64())
        && start <= end
    {
        for step in &mut found {
            (step.started_ms, step.ended_ms) = (Some(start), Some(end));
        }
    } else if part["state"]["status"] == "running" {
        for step in &mut found {
            step.started_ms = time["start"].as_u64();
        }
    }
    found
}

/// A part's own id. The model's server makes up the one of the call, and some give each call the
/// same. OpenCode 2 has the call's in `id`.
pub(in crate::chat) fn id(part: &Value) -> Option<&str> {
    let ids = ["partID", "id", "callID"];
    ids.iter().find_map(|key| part[key].as_str())
}

fn call(name: &str, part: &Value) -> Option<Step> {
    let (state, input) = (&part["state"], &part["state"]["input"]);
    let (said, error) = match state["status"].as_str() {
        Some("completed") => (state["output"].as_str().unwrap_or(""), false),
        Some("error") => (state["error"].as_str().unwrap_or(""), true),
        // Told once, for what it prints meanwhile.
        Some("running") if name == "bash" => ("", false),
        _ => return None,
    };
    let id = id(part).map(str::to_owned);
    if name == "todowrite" && !error {
        return Some(Step {
            id,
            ..tool("TodoWrite", input)
        });
    }
    let (action, keys): (_, &[&str]) = match name {
        "read" => ("Read", &["filePath", "path"]),
        "bash" | "shell" => ("Ran", &["command"]),
        "grep" | "glob" => ("Searched", &["pattern"]),
        "websearch" | "codesearch" => ("Searched", &["query"]),
        "webfetch" => ("Fetched", &["url"]),
        _ => (name, &["path", "query", "url", "name", "id", "description"]),
    };
    let target = keys.iter().find_map(|key| input[key].as_str());
    let target = target.unwrap_or("");
    let (ran, read) = (action == "Ran", action == "Read");
    let path = match action {
        "Read" => Some(target),
        "Searched" => input["path"].as_str(),
        "Ran" => input["workdir"].as_str(),
        _ => None,
    };
    let metadata = &state["metadata"];
    let exit = metadata["metadata"]["exit"].as_i64();
    let exit = exit.or(metadata["exit"].as_i64()).filter(|_| ran);
    let failed = error || exit.is_some_and(|code| code != 0);
    let mut gave = pictures(&state["attachments"]);
    gave.extend(pictures(&metadata["content"]));
    let (output, all) = outputs::printed(said);
    Some(Step {
        id,
        output,
        all,
        gave,
        failed,
        exit,
        pulls: if ran {
            opened_pulls::opened(target, said, failed)
        } else {
            vec![]
        },
        viewed: Some(target).filter(|_| read).and_then(picture),
        path: path.and_then(whole_path),
        line: input["offset"].as_u64().filter(|line| read && *line > 0),
        // The name of a tool Ruca does not know is cut like any other word of a line.
        ..step(
            &step("", action).target,
            if read { file_name(target) } else { target },
        )
    })
}

#[cfg(test)]
mod tests;
