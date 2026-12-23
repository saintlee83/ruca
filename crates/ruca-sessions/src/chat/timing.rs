//! When a turn's steps began and ended, by when the worker read the events that say so.
//!
//! Claude, Codex and Gemini report a tool call when it starts and again when it is done, with an id
//! that joins the two. Only Claude streams its thinking, so only it says how long that took.
//! OpenCode reports a tool once it ended, with its own times, which `steps::opencode` keeps.
use super::{
    Provider,
    steps::{LIMIT, Step},
};
use serde_json::Value;

pub const THOUGHT: &str = "Thought";

/// A thought that has begun and whose words have not come yet.
pub fn wordless(step: &Step) -> bool {
    step.action == THOUGHT && step.detail.is_none()
}

/// Dates the steps an event reported. A call without an id could never be seen to end, so it is
/// not said to have started.
pub(super) fn date(found: &mut [Step], provider: Provider, event: &Value, now: u64) {
    let starts = match provider {
        Provider::Claude | Provider::Gemini => true,
        Provider::Codex => event["type"] != "item.completed",
        // Copilot dates its own.
        Provider::OpenCode | Provider::Copilot | Provider::Unsupported => return,
    };
    for step in found {
        if step.action == THOUGHT || step.id.is_some() && !starts {
            step.ended_ms = Some(now);
        } else if step.id.is_some() {
            step.started_ms = Some(now);
        }
    }
}

/// Follows Claude's thinking as it streams: a step from when it begins, which the thought itself
/// takes over with its words. One whose words Claude keeps to itself is dropped again.
pub(super) fn think(steps: &mut Vec<Step>, provider: Provider, event: &Value, now: u64) -> bool {
    if provider != Provider::Claude
        || event["type"] != "stream_event"
        || event["parent_tool_use_id"].is_string()
    {
        return false;
    }
    let part = &event["event"];
    match part["type"].as_str() {
        // The words come just before or just after this.
        Some("content_block_stop") => {
            let open = steps.iter_mut().rev().find(|step| wordless(step));
            let Some(step) = open.filter(|step| step.ended_ms.is_none()) else {
                return false;
            };
            step.ended_ms = Some(now);
            true
        }
        Some("message_start" | "content_block_start" | "message_delta") => {
            let before = steps.len();
            steps.retain(|step| !wordless(step));
            let begins = part["content_block"]["type"] == "thinking" && steps.len() < LIMIT;
            if begins {
                steps.push(Step {
                    action: THOUGHT.to_owned(),
                    started_ms: Some(now),
                    ..Step::default()
                });
            }
            begins || steps.len() != before
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
