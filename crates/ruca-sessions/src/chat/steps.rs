//! The tool calls a provider reports during a turn, kept so the conversation can show what
//! the agent did, as Orca's "Read CHANGELOG.md" lines do.

use super::Provider;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// At most this many are kept per turn; later ones are dropped.
pub const LIMIT: usize = 200;

/// One step: what was done, such as `Read`, and to what, such as a file's name. A step of
/// Orca's reasoning keeps what was thought, and one that changed the agent's task list keeps
/// the list as it then stood; turns kept before either read without them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub action: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<Todo>,
}

/// One task of an agent's list, as Orca's Tasks card shows it: `pending`, `in_progress` or
/// `completed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub text: String,
    pub status: String,
}

/// The most of a reasoning step that is kept.
const DETAIL_LIMIT: usize = 8 * 1024;

/// A step of reasoning: Orca's Thought, with what was thought.
fn thought(text: &str) -> Step {
    let mut detail = text.trim().to_owned();
    if let Some((end, _)) = detail.char_indices().nth(DETAIL_LIMIT) {
        detail.truncate(end);
        detail.push('…');
    }
    Step {
        detail: Some(detail),
        ..step("Thought", "")
    }
}

/// The steps one provider event reports.
pub(super) fn of(provider: Provider, event: &Value) -> Vec<Step> {
    let ty = event["type"].as_str().unwrap_or("");
    match (provider, ty) {
        (Provider::Claude, "assistant") => event["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|block| match block["type"].as_str() {
                Some("tool_use") => Some(tool(
                    block["name"].as_str().unwrap_or("Tool"),
                    &block["input"],
                )),
                Some("thinking") => block["thinking"]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                    .map(thought),
                _ => None,
            })
            .collect(),
        // Orca's Context compacted: the agent folded what came before into a summary.
        (Provider::Claude, "system") if event["subtype"] == "compact_boundary" => {
            vec![step("Context compacted", "")]
        }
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
                "reasoning" => item["text"]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                    .map(thought)
                    .into_iter()
                    .collect(),
                "todo_list" => {
                    let todos = item["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|task| Todo {
                            text: task["text"].as_str().unwrap_or("").to_owned(),
                            status: if task["completed"] == true {
                                "completed"
                            } else {
                                "pending"
                            }
                            .to_owned(),
                        })
                        .collect();
                    vec![Step {
                        todos,
                        ..step("Updated todos", "")
                    }]
                }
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
        "TodoWrite" => {
            // Claude's whole list, as Orca's Tasks card shows it.
            let todos = input["todos"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|task| Todo {
                    text: task["content"].as_str().unwrap_or("").to_owned(),
                    status: task["status"].as_str().unwrap_or("pending").to_owned(),
                })
                .collect();
            return Step {
                todos,
                ..step("Updated todos", "")
            };
        }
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
        ..Step::default()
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

    #[test]
    fn reasoning_task_lists_and_compaction_are_kept_as_orca_shows_them() {
        let claude = json!({"type": "assistant", "message": {"content": [
            {"type": "thinking", "thinking": "Check the tests first.\nThen the build."},
            {"type": "tool_use", "name": "TodoWrite", "input": {"todos": [
                {"content": "Write the test", "status": "completed", "activeForm": "Writing"},
                {"content": "Fix the bug", "status": "in_progress", "activeForm": "Fixing"}]}},
        ]}});
        let found = of(Provider::Claude, &claude);
        assert_eq!(found[0].action, "Thought");
        assert_eq!(
            found[0].detail.as_deref(),
            Some("Check the tests first.\nThen the build.")
        );
        assert_eq!(found[1].action, "Updated todos");
        let statuses: Vec<_> = found[1]
            .todos
            .iter()
            .map(|t| (t.text.as_str(), t.status.as_str()))
            .collect();
        assert_eq!(
            statuses,
            [
                ("Write the test", "completed"),
                ("Fix the bug", "in_progress")
            ]
        );
        let compacted = of(
            Provider::Claude,
            &json!({"type": "system", "subtype": "compact_boundary"}),
        );
        assert_eq!(compacted[0].action, "Context compacted");
        let codex_list = json!({"type": "item.completed", "item": {"type": "todo_list", "items": [
            {"text": "Read", "completed": true}, {"text": "Edit", "completed": false}]}});
        let todos = &of(Provider::Codex, &codex_list)[0].todos;
        assert_eq!(
            (todos[0].status.as_str(), todos[1].status.as_str()),
            ("completed", "pending")
        );
        let codex_thought =
            json!({"type": "item.completed", "item": {"type": "reasoning", "text": "**Plan**"}});
        assert_eq!(
            of(Provider::Codex, &codex_thought)[0].detail.as_deref(),
            Some("**Plan**")
        );
        // A step kept before these fields reads as it was.
        let old: Step =
            serde_json::from_value(json!({"action": "Read", "target": "a.rs"})).unwrap();
        assert_eq!((old.detail, old.todos.len()), (None, 0));
    }
}
