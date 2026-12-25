//! What a Claude conversation runs with besides its model: a reasoning effort and the fast mode.
use super::{
    Command,
    copilot::{Version, ask_version},
    options::Options,
};
use serde_json::{Value, json};
use std::{sync::mpsc, thread, time::Duration};

/// Claude Code's levels. Its own list of models says which of them a model has.
pub const EFFORTS: &[(&str, &str)] = &[
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
    ("max", "Max"),
];

/// Stands behind the levels of a model that also has the fast mode.
pub const FAST: &str = "fast";

/// The first Claude Code that knows `--effort`, as Orca found. An older one ends at an option it
/// does not know, so every turn would fail.
const KNOWS_EFFORT: Version = (2, 1, 38);

/// How long it gets to say its version. A turn does not wait for good for one that never does.
const PATIENCE: Duration = Duration::from_secs(30);

/// Claude takes it over `--effort`.
const EFFORT_ENV: &str = "CLAUDE_CODE_EFFORT_LEVEL";

pub(super) fn has(effort: &str) -> bool {
    EFFORTS.iter().any(|(level, _)| *level == effort)
}

/// None for one that does not say it in time. What still runs then ends with the turn's session.
fn version(mut probe: Command, patience: Duration) -> Option<Version> {
    let (say, said) = mpsc::channel();
    thread::spawn(move || say.send(ask_version(&mut probe)));
    said.recv_timeout(patience).ok()?.ok()?
}

/// Gives a turn's command the options of its conversation. `probe`, the same program, is asked
/// for its version before the turn gets an effort. `plan` is whether the turn plans: that is a
/// setting too, and Claude reads only the last `--settings`.
pub(super) fn apply(cmd: &mut Command, options: &Options, plan: bool, probe: Command) {
    if let Some(effort) = &options.reasoning_effort
        && version(probe, PATIENCE) >= Some(KNOWS_EFFORT)
    {
        cmd.env_remove(EFFORT_ENV).args(["--effort", effort]);
    }
    let mut settings = serde_json::Map::new();
    if plan {
        // By default its own model would decide which commands run while planning; with that
        // off, it asks for what is not only reading.
        settings.insert("useAutoModeDuringPlan".into(), json!(false));
    }
    // Without a named model, Claude would change to one that has the fast mode.
    if options.fast && options.model.is_some() {
        settings.insert("fastMode".into(), json!(true));
    }
    if !settings.is_empty() {
        let settings = Value::Object(settings).to_string();
        cmd.arg("--settings").arg(settings);
    }
}

#[cfg(all(test, unix))]
mod tests;
