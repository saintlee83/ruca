//! Old Codex logs can have only response items. A newer CLI can resume the
//! same file and start reporting conversation events. Prefer its messages
//! for the current turn while keeping the earlier history and rollback order.
use super::{CliTurns, Stop, time};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq)]
enum Role {
    User,
    Assistant,
}

fn event_role(payload: &Value) -> Option<Role> {
    match payload["type"].as_str()? {
        "user_message" => Some(Role::User),
        "agent_message" => Some(Role::Assistant),
        "item_completed" => match payload["item"]["type"].as_str()? {
            "UserMessage" | "user_message" => Some(Role::User),
            "AgentMessage" | "agent_message" | "Plan" | "plan" => Some(Role::Assistant),
            _ => None,
        },
        _ => None,
    }
}

impl CliTurns {
    pub(super) fn codex_record(&mut self, record: &Value) {
        let payload = &record["payload"];
        let role = match record["type"].as_str() {
            Some("session_meta") if payload["history_mode"] == "paginated" => {
                self.codex_events = true;
                return;
            }
            Some("response_item") if !self.codex_events && payload["type"] == "message" => {
                let Some((role, message)) = message(payload) else {
                    return;
                };
                let kind = match role {
                    Role::User => "user_message",
                    Role::Assistant => "agent_message",
                };
                self.talk.codex(&json!({
                    "timestamp":record["timestamp"],
                    "payload":{"type":kind,"message":message},
                }));
                Some(role)
            }
            Some("event_msg") => {
                let role = event_role(payload);
                if let Some(role) = role
                    && !self.codex_events
                {
                    self.codex_events = true;
                    // The model copy can precede its matching display event.
                    // Without turn IDs a prompt after an answer is a new turn.
                    if let Some(last) = self.talk.turns.back_mut().filter(|t| !t.ended) {
                        let mirrored = role == Role::User
                            && !last.prompt.is_empty()
                            && time(&record["timestamp"]) == Some(last.began)
                            && event_prompt(payload).as_deref() == Some(last.prompt.as_str());
                        if role == Role::User
                            && (!last.end.is_empty() || last.answer.is_empty() || mirrored)
                        {
                            last.prompt.clear();
                            last.answer.clear();
                            last.steps.retain(|step| step.steer.is_none());
                            last.over = false;
                        } else if role == Role::Assistant {
                            last.answer.clear();
                            last.over = false;
                        }
                    }
                }
                self.talk.codex(record);
                role
            }
            _ => return,
        };
        if let Some(last) = self.talk.turns.back_mut() {
            if last.ended {
                last.stop = if last.over {
                    Stop::Done
                } else {
                    Stop::Interrupted
                };
            } else if last.end.is_empty()
                && role == Some(Role::Assistant)
                && !last.answer.is_empty()
            {
                // Older logs have no task_complete. Once the next prompt
                // arrives a previous answer should look complete.
                last.over = true;
            }
        }
    }
}

fn message(payload: &Value) -> Option<(Role, String)> {
    let role = match payload["role"].as_str()? {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        _ => return None,
    };
    if payload["thought"] == true {
        return None;
    }
    text_blocks(&payload["content"], role).map(|text| (role, text))
}

// With no turn identifier, identical wording alone is ambiguous. The event
// must also share the recorded time of the original prompt.
fn event_prompt(payload: &Value) -> Option<String> {
    let content = if payload["type"] == "item_completed" {
        &payload["item"]["content"]
    } else {
        &payload["message"]
    };
    text_blocks(content, Role::User)
}

fn text_blocks(content: &Value, role: Role) -> Option<String> {
    let parts = content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| {
            matches!(
                part["type"].as_str(),
                Some("input_text" | "output_text" | "text" | "Text")
            ) && part["thought"] != true
        })
        .filter_map(|part| part["text"].as_str());
    let text = content
        .as_str()
        .into_iter()
        .chain(parts)
        .filter_map(|part| match role {
            Role::User => user_text(part),
            Role::Assistant => Some(part),
        })
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then_some(text)
}

/// Generated context and the actual question can be separate input blocks.
fn user_text(text: &str) -> Option<&str> {
    let start = text.trim_start();
    if !start.starts_with(['#', '<']) {
        return Some(text);
    }
    let head = start
        .chars()
        .take(64)
        .collect::<String>()
        .to_ascii_lowercase();
    if head.starts_with("# agents.md") {
        return None;
    }
    let request = ["\n## My request:\n", "\n## My request for Codex:\n"]
        .into_iter()
        .filter_map(|marker| text.rfind(marker).map(|i| i + marker.len()))
        .max();
    if let Some(after) = request {
        let typed = text[after..].trim();
        return (!typed.is_empty()).then_some(typed);
    }
    let generated = [
        "<user_instructions",
        "<environment_context",
        "<permissions",
        "<turn_aborted",
        "<system-reminder",
        "<codex_internal_context",
        "<developer_instructions",
        "<goal_context",
        "<ide_",
    ];
    (!generated.iter().any(|tag| head.starts_with(tag))).then_some(text)
}
