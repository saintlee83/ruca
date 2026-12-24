//! Gemini CLI's hooks, in the same form as Claude's in the `settings.json` it shares with the
//! user. Orca takes Gemini to have no hook for its questions. It has one: `Notification`, which
//! its scheduler awaits right before it asks for an approval or an answer.

use super::{Event, GEMINI, State, config, explain};
use std::{io, path::Path};

const fn event(name: &'static str, state: State) -> Event {
    Event {
        agent: GEMINI,
        name,
        since: (0, 0, 0),
        // It compares one of these with the source of a session as a whole, not as a pattern.
        matcher: None,
        state,
    }
}

pub(super) const EVENTS: &[Event] = &[
    event("SessionStart", State::Idle),
    event("BeforeAgent", State::Working),
    // Before the question, if there is one.
    event("BeforeTool", State::Working),
    event("Notification", State::Waiting),
    event("AfterTool", State::Working),
    event("AfterAgent", State::Done),
];

pub(super) fn apply(root: &Path, on: bool) -> io::Result<()> {
    let path = root.join("settings.json");
    let edited = config::update(&path, |text| config::edit(text, EVENTS, |_| Some(on)));
    explain(edited, &path, on)
}

#[cfg(test)]
mod tests;
