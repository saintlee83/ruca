//! Copilot CLI's hooks, in a file of Ruca's own beside the user's: Copilot reads every one in
//! its folder. A file of that name that holds anything else is the user's and stays.

use super::{COPILOT, State, config};
use ruca_sessions::agent_report;
use serde_json::{Value, json};
use std::{io, path::Path};

/// Orca's, without the ones that say nothing new. `agentStop` is not sent for a subagent.
/// The hook itself looks at the kind too, as older releases ignore a matcher.
const EVENTS: &[(&str, Option<&str>, State)] = &[
    // Also after `/clear`, `/new` and `/resume`: it names the conversation that is open then.
    ("sessionStart", None, State::Idle),
    ("userPromptSubmitted", None, State::Working),
    ("preToolUse", Some("ask_user"), State::Waiting),
    (
        "notification",
        Some("permission_prompt|elicitation_dialog"),
        State::Waiting,
    ),
    ("postToolUse", None, State::Working),
    ("postToolUseFailure", None, State::Working),
    ("agentStop", None, State::Done),
    // Unless it can go on, which the hook sees.
    ("errorOccurred", None, State::Done),
];

fn whole() -> String {
    let hooks: serde_json::Map<_, _> = EVENTS
        .iter()
        .map(|(name, matcher, state)| {
            let command = agent_report::command(COPILOT, *state);
            let mut hook = json!({"type": "command", "bash": command, "timeoutSec": 5});
            if let Some(matcher) = matcher {
                hook["matcher"] = json!(matcher);
            }
            ((*name).to_owned(), json!([hook]))
        })
        .collect();
    format!("{:#}\n", json!({"version": 1, "hooks": hooks}))
}

/// Whether Ruca wrote this hook and nobody added to it or changed it.
/// Changing what [`whole`] writes orphans the files already there: keep the old form here.
fn is_hook(hook: &Value) -> bool {
    hook["bash"].is_string()
        && hook.as_object().is_some_and(|hook| {
            hook.iter().all(|(key, value)| match key.as_str() {
                "bash" => value.as_str().is_some_and(agent_report::is_command),
                "type" => value == "command",
                "timeoutSec" => value == 5,
                "matcher" => EVENTS
                    .iter()
                    .any(|(_, matcher, _)| matcher.is_some_and(|matcher| value == matcher)),
                _ => false,
            })
        })
}

/// Whether Ruca wrote all of it, be it another release.
fn is_ruca(text: &str) -> bool {
    let Ok(Value::Object(file)) = serde_json::from_str(text) else {
        return false;
    };
    let hooks = file.get("hooks").and_then(Value::as_object);
    file.keys().all(|key| key == "version" || key == "hooks")
        && hooks.is_some_and(|hooks| {
            !hooks.is_empty()
                && hooks
                    .values()
                    .all(|list| list.as_array().is_some_and(|list| list.iter().all(is_hook)))
        })
}

pub(super) fn apply(root: &Path, on: bool) -> io::Result<()> {
    let path = root.join("hooks/ruca.json");
    let refuse = |why: &str| {
        io::Error::other(format!(
            "The hooks of Copilot were not changed: {} {why}. Move that file away, then turn this \
             off and on again.",
            path.display()
        ))
    };
    // Ruca makes no link, and removing the file would leave the user's leading nowhere.
    if path.is_symlink() {
        return Err(refuse("is a link"));
    }
    config::update(&path, |text| {
        let own = is_ruca(text);
        // Off, a file that is only the user's is none of Ruca's business.
        let mixed = text.contains("/agent-hooks/status.sh");
        if !own && (mixed || on && !text.trim().is_empty()) {
            return Err(io::Error::other(
                "it has something in it that is not Ruca’s",
            ));
        }
        let wanted = if on { whole() } else { String::new() };
        Ok((text != wanted && (on || own)).then_some(wanted))
    })
    .map_err(|e| refuse(&format!("cannot be used: {e}")))
}

#[cfg(test)]
mod tests;
