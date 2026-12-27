//! What a step's line says of when it ran: its tense and how long it took. `live` is whether the
//! turn, and the subagent the step belongs to, still work.
use super::{span, steps::Step};
use ruca_sessions::chat::{
    retries::{Cause, Retry},
    subagents::State,
    timing::{THOUGHT, wordless},
};

/// The step's first word, which must not claim what is not done, or was not made.
pub(super) fn verb(step: &Step, live: bool) -> &str {
    // One in the background did run, however it stands now.
    if let Some(command) = &step.background
        && !(live && command.state == State::Working)
    {
        return &step.action;
    }
    let edit = step.edit.as_ref().filter(|edit| !edit.landed);
    let told = step.started_ms.is_some() || edit.is_some();
    // The name of an MCP server's tool stands after the verb.
    let action = step.mcp().map_or(step.action.as_str(), |_| "Called");
    // A step kept before times were, or never seen to start, only says what it was.
    if !told {
        return action;
    }
    let (doing, tried) = match action {
        THOUGHT => ("Thinking", THOUGHT),
        "Read" => ("Reading", "Tried to read"),
        "Edited" | "Wrote" | "Created" | "Deleted" => ("Editing", "Tried to edit"),
        "Ran" => ("Running", "Tried to run"),
        "Searched" => ("Searching", "Tried to search"),
        "Fetched" => ("Fetching", "Tried to fetch"),
        "Called" => ("Calling", "Tried to call"),
        other => return other,
    };
    let open = step.ended_ms.is_none() && !step.failed;
    // A command that failed did run.
    match (open, live) {
        (true, true) => doing,
        (true, false) => tried,
        _ if step.failed && action != "Ran" => tried,
        _ => action,
    }
}

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Orca's words for how a background command stands, for a step that is one.
pub(super) fn background(step: &Step) -> Option<String> {
    let kind = match step.action.as_str() {
        "Monitor" => "Background monitor",
        "Workflow" => "Background workflow",
        _ => "Background command",
    };
    let state = match step.background.as_ref()?.state {
        State::Working => "working",
        State::Completed => "done",
        State::Failed => "failed",
        State::Stopped => "stopped",
        State::Unknown => "status unavailable",
    };
    Some(format!("{kind} · {state}"))
}

/// How long the step took, or has taken so far once that is a second.
pub(super) fn clock(step: &Step, live: bool, now_ms: u64) -> Option<String> {
    let until = step.ended_ms.or(live.then_some(now_ms))?;
    took(
        until.saturating_sub(step.started_ms?),
        step.ended_ms.is_some(),
    )
}

pub(super) fn took(ms: u64, ended: bool) -> Option<String> {
    match ms {
        0..1000 => ended.then(|| format!("{ms}ms")),
        _ => Some(span(ms)),
    }
}

/// Orca's words for a turn whose agent waits before it asks its model again.
pub(super) fn waits(retry: &Retry, now_ms: u64) -> String {
    let what = match retry.cause {
        Cause::RateLimited => "Rate limited",
        Cause::ServerBusy => "Server busy",
        Cause::Failed => "Request failed",
    };
    let left = retry.next_ms.map_or(0, |at| at.saturating_sub(now_ms));
    let wait = match left {
        0 => String::new(),
        left => format!(" in {}", span(left.next_multiple_of(1000))),
    };
    let tries = retry.tries.map(|(one, of)| format!(" ({one}/{of})"));
    format!("{what} · retrying{wait}{}", tries.unwrap_or_default())
}

/// A thought's heading, with how long it took when the provider told.
pub(super) fn thought(step: &Step, live: bool) -> String {
    match (step.started_ms, step.ended_ms) {
        // An agent that tells no times tells a thought once it is over.
        (Some(_), None) if live => "Thinking".to_owned(),
        (Some(start), Some(end)) => {
            format!("Thought for {}", span(end.saturating_sub(start).max(1000)))
        }
        _ => THOUGHT.to_owned(),
    }
}

/// Whether the step is drawn: a thought without words only while it lasts.
pub(super) fn listed(step: &Step, live: bool) -> bool {
    !wordless(step) || live && step.ended_ms.is_none()
}

#[cfg(test)]
mod tests;
