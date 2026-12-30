//! Like the session list, prefer Codex's conversation events over copies
//! embedded in model input. Reading a live log must also work before there
//! is an event, and after a restart or rollback.
use super::{CliTurns, Stop, Talk};
use serde_json::{Value, json};

impl CliTurns {
    pub(super) fn codex_record(&mut self, record: &Value) {
        let payload = &record["payload"];
        match record["type"].as_str() {
            Some("session_meta") if payload["history_mode"] == "paginated" => {
                self.codex_items = None;
            }
            Some("response_item") if payload["type"] == "message" => {
                if let Some(items) = self.codex_items.as_mut()
                    && let Some((kind, text)) = message(payload)
                {
                    items.codex(&json!({
                        "timestamp":record["timestamp"],
                        "payload":{"type":kind,"message":text},
                    }));
                }
            }
            Some("event_msg") => {
                let visible = match payload["type"].as_str() {
                    Some("user_message" | "agent_message") => true,
                    Some("item_completed") => matches!(
                        payload["item"]["type"].as_str(),
                        Some(
                            "UserMessage"
                                | "AgentMessage"
                                | "user_message"
                                | "agent_message"
                                | "Plan"
                                | "plan"
                        )
                    ),
                    _ => false,
                };
                if visible {
                    self.codex_items = None;
                }
                // Both representations share turn boundaries and rollbacks.
                if let Some(items) = self.codex_items.as_mut() {
                    event(items, record);
                }
                event(&mut self.talk, record);
            }
            _ => {}
        }
    }
}

fn event(talk: &mut Talk, record: &Value) {
    talk.codex(record);
    if let Some(last) = talk.turns.back_mut().filter(|t| t.ended) {
        last.stop = if last.over {
            Stop::Done
        } else {
            Stop::Interrupted
        };
    }
}

fn message(payload: &Value) -> Option<(&'static str, String)> {
    let kind = match payload["role"].as_str()? {
        "user" => "user_message",
        "assistant" => "agent_message",
        _ => return None,
    };
    let content = &payload["content"];
    let text = if let Some(text) = content.as_str() {
        text.to_owned()
    } else {
        content
            .as_array()?
            .iter()
            .filter(|part| {
                matches!(
                    part["type"].as_str(),
                    Some("input_text" | "output_text" | "text" | "Text")
                ) && part["thought"] != true
            })
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    if text.trim().is_empty() {
        return None;
    }
    if kind == "user_message" {
        let start = text.trim_start();
        if start.starts_with(['#', '<']) {
            let request = ["\n## My request:\n", "\n## My request for Codex:\n"]
                .into_iter()
                .filter_map(|marker| text.rfind(marker).map(|i| i + marker.len()))
                .max();
            if let Some(after) = request {
                let typed = text[after..].trim();
                return (!typed.is_empty()).then(|| (kind, typed.to_owned()));
            }
            let head = start
                .chars()
                .take(64)
                .collect::<String>()
                .to_ascii_lowercase();
            if [
                "# agents.md",
                "<user_instructions",
                "<environment_context",
                "<permissions",
                "<turn_aborted",
                "<system-reminder",
                "<codex_internal_context",
                "<developer_instructions",
                "<goal_context",
                "<ide_",
            ]
            .iter()
            .any(|tag| head.starts_with(tag))
            {
                return None;
            }
        }
    }
    Some((kind, text))
}
