//! What an agent program decides in a turn by itself and says beside its model's words: that another
//! model answers, what it warns of as it starts, that a hook failed, and that a hook kept a message
//! from the model. Each is a step of the turn, and so stands where it happened.
//!
//! `codex exec` says nothing of hooks. Of those that fail, Claude tells only as its session begins,
//! or where one left an action unchecked. Gemini, Copilot and OpenCode tell of none of this.
use super::{
    Connection, Provider, Uuid,
    bots::own_tools::launch::scrub,
    mcp_servers::line,
    params,
    steps::{self, COMPACTING, LIMIT, Step},
};
use crate::plain_transcript;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The type of the event in which `codex_server` passes on what became of a hook.
pub(super) const HOOK: &str = "hook";
/// How Codex's app-server warns, some of it before a thread is open.
pub(super) const WARNINGS: [&str; 4] = [
    "configWarning",
    "deprecationNotice",
    "guardianWarning",
    "warning",
];
/// The most of them in a turn, as a hook can fail at each step in other words.
const MANY: usize = 20;
const WORDS: usize = 600;
const NAME: usize = 120;

// Orca's words.
const BLOCKED: &str = "Blocked by hook";
const STOPPED: &str = "Hook stopped";
const FEEDBACK: &str = "Stop hook feedback";

/// What a step is that no tool took.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Notice {
    /// It happened here, such as a switch of the model.
    Decided,
    /// A warning, or a hook that failed. A chat has it once: every turn starts the agent anew.
    Warned,
    /// A hook kept the last message before it from the model.
    Held,
}

/// All that a notice says.
pub fn words(notice: &Step) -> String {
    match notice.told().0 {
        "" => format!("{}.", notice.action),
        said => format!("{}: {said}", notice.action),
    }
}

/// Whether a stop hook sent the agent back to work with it: what it said before was its answer.
pub fn sent_back(step: &Step) -> bool {
    step.notice.is_some() && step.action == FEEDBACK
}

/// Foreign words as one plain line, without the values of this turn's tools.
fn plain(text: &str, limit: usize) -> String {
    line(&scrub(&plain_transcript(text.as_bytes())), limit).unwrap_or_default()
}

fn notice(kind: Notice, head: &str, said: &str) -> Step {
    Step {
        notice: Some(kind),
        ..steps::step(head, &plain(said, WORDS))
    }
}

fn switched(agent: &str, from: &str, to: &str) -> Option<Step> {
    let (from, to) = (plain(from, NAME), plain(to, NAME));
    let told = !from.is_empty() && !to.is_empty() && from != to;
    let head = format!("{agent} switched models");
    told.then(|| notice(Notice::Decided, &head, &format!("{from} → {to}")))
}

/// What a hook said, without the command Claude puts before it, which can hold a secret.
fn without_command(said: &str) -> &str {
    let after = said.strip_prefix('[').and_then(|s| s.split_once("]: "));
    after.map_or(said, |(_, said)| said)
}

/// What kept a message from Claude's model, where a notice or the result of that message says so.
fn held(e: &Value) -> Option<(&'static str, &str)> {
    let (said, outcome) = match e["type"].as_str()? {
        "system"
            if e["subtype"] == "informational"
                && e["level"] == "warning"
                && e["prevent_continuation"] == true =>
        {
            (&e["content"], &e["prompt_submit_outcome"])
        }
        "result" if e["num_turns"] == 0 => (&e["result"], &e["prompt_ending"]),
        _ => return None,
    };
    let said = said.as_str()?.trim();
    // An older Claude has only the words.
    let (event, rest) = said.split_once(" by hook").unwrap_or_default();
    let head = match outcome["kind"].as_str() {
        Some("stopped_by_hook") => STOPPED,
        Some("blocked_by_hook" | "dropped_by_hook" | "not_passed_on") => BLOCKED,
        // Claude itself, for want of a hook's answer.
        Some("no_verdict") => return Some(("Claude stopped", said)),
        _ if event == "Operation stopped" => STOPPED,
        _ if event.ends_with(" operation blocked") && event.split(' ').count() == 3 => BLOCKED,
        _ => return None,
    };
    let why = outcome["reason"].as_str().unwrap_or_else(|| {
        let why = rest.split("\n\nOriginal prompt:").next().unwrap_or("");
        without_command(why.trim_start_matches(':').trim())
    });
    Some((head, why))
}

/// Whether the result only says that its message was kept from the model, which is no reply.
pub(super) fn is_held(result: &Value) -> bool {
    result["type"] == "result" && held(result).is_some()
}

fn claude(e: &Value) -> Vec<Step> {
    if e["parent_tool_use_id"].is_string() {
        return vec![];
    }
    if let Some((head, why)) = held(e) {
        return vec![notice(Notice::Held, head, why)];
    }
    let text = |value: &Value| value.as_str().unwrap_or("").to_owned();
    let found = match (e["type"].as_str(), e["subtype"].as_str()) {
        (Some("system"), Some("informational")) if e["level"] == "warning" => {
            let said = e["content"].as_str().filter(|said| !said.trim().is_empty());
            said.map(|said| notice(Notice::Warned, "Claude warning", said))
        }
        (Some("system"), Some("hook_response")) if e["outcome"] == "error" => {
            let mut head = format!("Claude {} hook failed", plain(&text(&e["hook_name"]), NAME));
            if let Some(code) = e["exit_code"].as_i64() {
                head += &format!(" (exit code {code})");
            }
            let said = ["stderr", "output", "stdout"].map(|from| text(&e[from]));
            let said = said.into_iter().find(|said| !said.trim().is_empty());
            Some(notice(Notice::Warned, &head, &said.unwrap_or_default()))
        }
        // A `local` one is of a subagent or a question beside the turn.
        (Some("system"), Some("model_fallback" | "model_refusal_fallback"))
            if e["scope"] != "local" =>
        {
            let (from, to) = (text(&e["original_model"]), text(&e["fallback_model"]));
            switched("Claude", &from, &to)
        }
        (Some("assistant"), _) => {
            let blocks = e["message"]["content"].as_array().into_iter().flatten();
            let blocks = blocks.filter(|block| block["type"] == "fallback");
            let models = blocks.map(|b| (text(&b["from"]["model"]), text(&b["to"]["model"])));
            return models
                .filter_map(|(from, to)| switched("Claude", &from, &to))
                .collect();
        }
        // The message with which Claude goes on, as the hook asked.
        (Some("user"), _) if e["isSynthetic"] == true => {
            let content = &e["message"]["content"];
            let said = content.as_str().or(content[0]["text"].as_str());
            let said = said.and_then(|said| said.strip_prefix("Stop hook feedback:"));
            said.map(|said| {
                // The command can have lines of its own.
                let said = without_command(said.trim_start());
                let said: Vec<_> = said.lines().map(without_command).collect();
                notice(Notice::Decided, FEEDBACK, &said.join("\n"))
            })
        }
        _ => None,
    };
    found.into_iter().collect()
}

fn codex(e: &Value) -> Option<Step> {
    if e["type"] == HOOK {
        return hook(&e["run"]);
    }
    // Only what does not end the turn comes as an item.
    let item = &e["item"];
    if e["type"] != "item.completed" || item["type"] != "error" {
        return None;
    }
    let said = item["message"].as_str().filter(|s| !s.trim().is_empty())?;
    let models = said.strip_prefix("model rerouted: ");
    match models.and_then(|models| models.split_once(" -> ")) {
        Some((from, to)) => switched("Codex", from, to.split(" (").next().unwrap_or(to)),
        None => Some(notice(Notice::Warned, "Codex warning", said)),
    }
}

fn hook(run: &Value) -> Option<Step> {
    let event = plain(run["eventName"].as_str()?, NAME);
    let entries = run["entries"].as_array().into_iter().flatten();
    // The rest is for the model.
    let entries = entries.filter(|entry| entry["kind"] != "context");
    let said: Vec<_> = entries.filter_map(|entry| entry["text"].as_str()).collect();
    let said = said.join("\n");
    let starts = ["userPromptSubmit", "sessionStart"].contains(&&*event);
    Some(match run["status"].as_str()? {
        "blocked" if starts => notice(Notice::Held, BLOCKED, &said),
        "stopped" if starts => notice(Notice::Held, STOPPED, &said),
        "blocked" if event == "stop" => notice(Notice::Decided, FEEDBACK, &said),
        "failed" => {
            // As the setting is spelled.
            let (first, rest) = event.split_at_checked(1)?;
            let event = first.to_uppercase() + rest;
            notice(Notice::Warned, &format!("Codex {event} hook failed"), &said)
        }
        _ => return None,
    })
}

fn same(one: &Step, other: &Step) -> bool {
    one.notice == other.notice && one.action == other.action && one.told() == other.told()
}

/// The steps since the last message that went into the turn.
fn since_message(steps: &[Step]) -> &[Step] {
    let last = steps.rsplit(|step| step.steer.is_some()).next();
    last.unwrap_or_default()
}

fn holds(step: &Step) -> bool {
    step.notice == Some(Notice::Held)
}

/// Follows one turn's events.
pub(super) struct Tracker<'a> {
    pub db: &'a Connection,
    pub turn: Uuid,
}

impl Tracker<'_> {
    /// Adds what the event tells to the steps, `said` bytes into the answer. Whether there was
    /// anything new.
    pub fn observe(
        &self,
        steps: &mut Vec<Step>,
        provider: Provider,
        e: &Value,
        said: usize,
    ) -> bool {
        let found = match provider {
            Provider::Claude => claude(e),
            Provider::Codex => codex(e).into_iter().collect(),
            _ => return false,
        };
        let before = steps.len();
        for step in found {
            let new = if holds(&step) {
                // The result repeats a notice, not always in the same words.
                let mut told = since_message(steps).iter().filter(|step| holds(step));
                !told.any(|told| e["type"] == "result" || same(told, &step))
            } else {
                // Each marks another answer, which would else be taken for a word on the way.
                let back = sent_back(&step);
                let counts = |step: &&Step| step.notice.is_some() && !sent_back(step);
                let notices = steps.iter().filter(counts).count();
                let full = notices >= MANY && !back || steps.len() >= 2 * LIMIT;
                let here = |told: &Step| !back || told.after.is_none_or(|after| after == said);
                let told = steps.iter().any(|told| same(told, &step) && here(told));
                !(full || told || step.notice == Some(Notice::Warned) && self.known(&step))
            };
            if new {
                // One that runs is told by the turn's last step.
                let compacts = steps.last().is_some_and(|last| last.action == COMPACTING);
                steps.insert(steps.len() - usize::from(compacts), step);
            }
        }
        steps.len() != before
    }

    /// Whether an earlier turn of the chat has the same warning.
    fn known(&self, step: &Step) -> bool {
        let known = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns t, json_each(t.steps) s
             WHERE t.chat=(SELECT chat FROM turns WHERE session=?1) AND t.session!=?1
             AND instr(t.steps,'\"notice\":\"warned\"')
             AND json_extract(s.value,'$.notice')='warned' AND json_extract(s.value,'$.action')=?2
             AND coalesce(json_extract(s.value,'$.full.text'),json_extract(s.value,'$.target'))=?3)",
            params![self.turn.to_string(), step.action, step.told().0],
            |r| r.get(0),
        );
        // Better twice than never.
        known.unwrap_or(false)
    }
}

/// Why the turn did nothing, if a hook kept its message from the model, and each that went into it.
pub(super) fn refused(steps: &[Step], answer: &str) -> Option<String> {
    let ran = |step: &Step| step.notice.is_none() && step.steer.is_none();
    if !answer.trim().is_empty() || steps.iter().any(ran) {
        return None;
    }
    let held = since_message(steps).iter().find(|step| holds(step))?;
    Some(words(held))
}

/// Whether a result only repeats what was said. Where Claude switched models within a message, it has
/// both parts in one.
pub(super) fn repeats(said: &str, result: &str) -> bool {
    let words = |text: &str| text.split_whitespace().collect::<String>();
    said.trim_end().ends_with(result.trim_end()) || words(said).ends_with(&words(result))
}

#[cfg(test)]
mod tests;
