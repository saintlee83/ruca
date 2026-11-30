//! The tool calls a provider reports during a turn, kept so the conversation can show what
//! the agent did, as Orca's "Read CHANGELOG.md" lines do.

use super::Provider;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// At most this many are kept per turn; later ones are dropped.
pub(super) const LIMIT: usize = 200;

/// One tool call: what was done, such as `Read`, and to what, such as a file's name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub action: String,
    pub target: String,
}

/// The steps one provider event reports.
pub(super) fn of(provider: Provider, event: &Value) -> Vec<Step> {
    let ty = event["type"].as_str().unwrap_or("");
    match (provider, ty) {
        (Provider::Claude, "assistant") => event["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "tool_use")
            .map(|block| tool(block["name"].as_str().unwrap_or("Tool"), &block["input"]))
            .collect(),
        (Provider::Gemini, "tool_use") => vec![tool(
            event["tool_name"].as_str().unwrap_or("Tool"),
            &event["parameters"],
        )],
        (Provider::Codex, "item.completed") => {
            let item = &event["item"];
            match item["type"].as_str().unwrap_or("") {
                "command_execution" => vec![step("Ran", item["command"].as_str().unwrap_or(""))],
                "file_change" => item["changes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|change| {
                        let action = match change["kind"].as_str() {
                            Some("add") => "Created",
                            Some("delete") => "Deleted",
                            _ => "Edited",
                        };
                        step(action, file_name(change["path"].as_str().unwrap_or("")))
                    })
                    .collect(),
                "web_search" => vec![step("Searched", item["query"].as_str().unwrap_or(""))],
                "mcp_tool_call" => vec![step("Called", item["tool"].as_str().unwrap_or(""))],
                _ => vec![],
            }
        }
        _ => vec![],
    }
}

/// A named tool call, put in Orca's words where it has them.
fn tool(name: &str, input: &Value) -> Step {
    let action = match name {
        "Read" | "read_file" | "read_many_files" => "Read",
        "Edit" | "MultiEdit" | "NotebookEdit" | "replace" => "Edited",
        "Write" | "write_file" => "Wrote",
        "Bash" | "run_shell_command" => "Ran",
        "Grep" | "Glob" | "search_file_content" | "glob" | "WebSearch" | "google_web_search" => {
            "Searched"
        }
        "WebFetch" | "web_fetch" => "Fetched",
        "Task" => "Started agent",
        "TodoWrite" => "Updated todos",
        other => other,
    };
    let path = ["file_path", "absolute_path", "path", "notebook_path"]
        .iter()
        .find_map(|key| input[key].as_str());
    let target = match path {
        Some(path) => file_name(path),
        None => ["command", "pattern", "query", "url", "description"]
            .iter()
            .find_map(|key| input[key].as_str())
            .unwrap_or(""),
    };
    step(action, target)
}

fn step(action: &str, target: &str) -> Step {
    // One line of a long command or query is enough to say what it was.
    let line = target.lines().next().unwrap_or("").trim();
    let target = match line.char_indices().nth(200) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    };
    Step {
        action: action.to_owned(),
        target,
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn steps(provider: Provider, event: Value) -> Vec<(String, String)> {
        of(provider, &event)
            .into_iter()
            .map(|s| (s.action, s.target))
            .collect()
    }

    #[test]
    fn each_provider_reports_its_tool_calls_in_orcas_words() {
        let claude = json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": "Looking"},
            {"type": "tool_use", "name": "Read", "input": {"file_path": "/w/CHANGELOG.md"}},
            {"type": "tool_use", "name": "Bash", "input": {"command": "cargo test\n--quiet"}},
            {"type": "tool_use", "name": "mcp__x__y", "input": {}},
        ]}});
        assert_eq!(
            steps(Provider::Claude, claude),
            [
                ("Read".into(), "CHANGELOG.md".into()),
                ("Ran".into(), "cargo test".into()),
                ("mcp__x__y".into(), String::new()),
            ]
        );
        let codex = json!({"type": "item.completed", "item": {"type": "file_change", "changes": [
            {"path": "src\\a.rs", "kind": "update"}, {"path": "b.rs", "kind": "add"}]}});
        assert_eq!(
            steps(Provider::Codex, codex),
            [
                ("Edited".into(), "a.rs".into()),
                ("Created".into(), "b.rs".into())
            ]
        );
        let gemini =
            json!({"type": "tool_use", "tool_name": "glob", "parameters": {"pattern": "**/*.rs"}});
        assert_eq!(
            steps(Provider::Gemini, gemini),
            [("Searched".into(), "**/*.rs".into())]
        );
        // A message is not a step, nor is another provider's event.
        assert!(
            of(
                Provider::Codex,
                &json!({"type": "item.completed", "item": {"type": "agent_message"}})
            )
            .is_empty()
        );
        assert!(of(Provider::Codex, &json!({"type": "assistant"})).is_empty());
        let long = "x".repeat(300);
        assert_eq!(step("Ran", &long).target.chars().count(), 201);
    }
}
