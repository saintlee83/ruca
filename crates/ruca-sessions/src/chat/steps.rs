//! The tool calls a provider reports during a turn, kept so the conversation can show what
//! the agent did, as Orca's "Read CHANGELOG.md" lines do.

use super::{
    Provider, decided,
    edits::{self, Edit},
    opened_pulls,
    outputs::{self, Output},
    subagents::{self, Background, Subagent, Text},
    timing,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(super) mod long;
pub(super) mod opencode;

pub use long::{cut_off, placed};

/// At most this many are kept per turn; later ones are dropped. Long before that, `long` gives
/// up older ones.
pub const LIMIT: usize = 10_000;
/// The most characters of `Step::target`, before the `…` of one that was cut.
const LINE: usize = 200;
/// The most bytes that the whole commands of a turn take together, and again the diffs of its
/// edits, and the characters that stay of each one before them, fewer in a turn of many steps.
const WHOLE: usize = 512 * 1024;
const START: usize = 1024;

/// One step: what was done, such as `Read`, and to what, such as a file's name. A step of
/// Orca's reasoning keeps what was thought, a compaction that failed the provider's words, and
/// one that changed the agent's task list keeps the list as it then stood; turns kept before
/// either read without them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub action: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<Todo>,
    /// The tool call's id, by which its result is found when it comes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// What the tool gave back, its start only, and whether it failed and with what exit code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<i64>,
    /// All of a longer output is kept too, for `Chats::tool_output`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
    /// The same as it came, until it is kept.
    #[serde(skip)]
    pub all: Option<Output>,
    /// The file an edit changed, or was to change until its result says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<Edit>,
    /// The subagent the call started, with what it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Box<Subagent>>,
    /// How a command stands that Claude runs in the background, beside the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    /// The whole command of a call that creates a pull request, until its result comes.
    #[serde(skip)]
    pub creates: Option<String>,
    /// The addresses of the pull requests the command opened.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulls: Vec<String>,
    /// When the worker saw it begin and end. A step has only what its provider reported, and one
    /// that began without an end was cut off, or still runs while its turn does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
    /// A message of the user's that went into the turn here, its text in `target`. It `failed`
    /// if nobody can tell whether the agent read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer: Option<Steer>,
    /// What the agent program decided by itself or warned of, with its words in `action` and
    /// `target`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<decided::Notice>,
    /// The picture the agent made, kept with those of the chat's messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<super::Uuid>,
    /// The same as it came, in base64, until it is kept.
    #[serde(skip)]
    pub made: Option<String>,
    /// The pictures a tool gave back, kept in the same place, and why there is one that is not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub returned: Vec<super::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withheld: Option<String>,
    /// The same as they came, in base64, until they are kept.
    #[serde(skip)]
    pub gave: Vec<String>,
    /// The path of the picture the agent opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewed: Option<String>,
    /// All of the command, or of what else `target` has the first line of, if that is not all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full: Option<Text>,
    /// The file the call was for, or where it searched or ran, as the provider wrote it, and the
    /// line, from 1, at which it began to read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// The MCP server whose tool was called, where the tool's name does not say it as Claude's do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// How many bytes of the turn's answer came before it: see [`Step::after`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<usize>,
}

impl Step {
    /// The command, or what else the call was given, and whether only its start was kept.
    pub fn told(&self) -> (&str, bool) {
        match &self.full {
            Some(full) => (&full.text, full.cut),
            // One kept before `full` was.
            None => (&self.target, self.target.chars().nth(LINE).is_some()),
        }
    }

    /// The file the call was for, as the provider wrote it.
    pub fn file(&self) -> Option<&str> {
        let edited = self.edit.as_ref().map(|edit| &*edit.path);
        edited.or(self.path.as_deref().filter(|_| !has_place(&self.action)))
    }

    /// Where it searched or ran, as the provider wrote it, if that was said.
    pub fn place(&self) -> Option<&str> {
        self.path.as_deref().filter(|_| has_place(&self.action))
    }

    /// Keep the provider's exact server name, even if the two parts of the
    /// combined name contain the same separator. The target is still the input.
    pub(super) fn name_mcp(&mut self, server: &str, tool: &str) {
        let valid = |name: &str| {
            !name.trim().is_empty() && name.len() <= LINE && !name.contains(char::is_control)
        };
        if valid(server) && valid(tool) && !self.given_up() {
            self.action = format!("mcp__{server}__{tool}");
            self.server = Some(server.to_owned());
        }
    }

    /// The MCP server whose tool was called, and the tool's own name.
    pub fn mcp(&self) -> Option<(&str, &str)> {
        if let Some(server) = &self.server {
            if let Some(tool) = self
                .action
                .strip_prefix("mcp__")
                .and_then(|rest| rest.strip_prefix(&**server)?.strip_prefix("__"))
                .filter(|tool| !tool.is_empty())
            {
                return Some((server, tool));
            }
            let named = self.action.strip_prefix("mcp_");
            let named = named.and_then(|rest| rest.strip_prefix(&**server)?.strip_prefix('_'));
            return Some((server, named.unwrap_or(&self.target)));
        }
        // As Orca reads Claude's names, though a server's own can hold two underscores too.
        let (server, tool) = self.action.strip_prefix("mcp__")?.split_once("__")?;
        (!server.is_empty() && !tool.is_empty()).then_some((server, tool))
    }
}

/// Leaves the older commands and diffs of a turn their start once the newer ones fill the room for
/// whole ones: the steps are written again with each event, and read with each look at the chat.
fn bound(steps: &mut [Step]) {
    // The starts have to fit into the same room again.
    let start = (WHOLE / steps.len().max(1)).clamp(LINE, START);
    fn from_the_end(steps: &mut [Step], start: usize, room: &mut usize, diffs: &mut usize) {
        for step in steps.iter_mut().rev() {
            if let Some(agent) = &mut step.agent {
                from_the_end(&mut agent.steps, start, room, diffs);
            }
            if let Some(edit) = &mut step.edit {
                if edit.patch.len() > *diffs {
                    edit.cut_at(start);
                }
                *diffs = diffs.saturating_sub(edit.patch.len());
            }
            let Some(full) = &mut step.full else {
                continue;
            };
            if full.text.len() > *room
                && let Some((end, _)) = full.text.char_indices().nth(start)
            {
                full.text.truncate(end);
                full.cut = true;
            }
            *room = room.saturating_sub(full.text.len());
        }
    }
    from_the_end(steps, start, &mut { WHOLE }, &mut { WHOLE });
}

/// Whether the path of such a call is where it looked or ran, not what it was for.
pub(super) fn has_place(action: &str) -> bool {
    ["Searched", "Ran"].contains(&action)
}

/// A path as a step keeps it: one that was cut would lead to another file.
pub(super) fn whole_path(path: &str) -> Option<String> {
    edits::named(path).then(|| path.to_owned())
}

/// Orca's words for a picture the agent makes, made, could not make, and one that cannot be shown.
const GENERATING: &str = "Generating image…";
const GENERATED: &str = "Generated image";
const NOT_GENERATED: &str = "Image generation failed";
pub(super) const NO_PREVIEW: &str = "Image generated: preview unavailable";

pub const STEERED: &str = "Steered";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Steer {
    pub images: Vec<super::Uuid>,
    /// How many bytes of the turn's answer came before it.
    pub after: usize,
}

/// A tool's result: the id of the call it answers, what came back in words and in pictures,
/// whether it was an error, and what it says about an edit and about a subagent or a command in
/// the background.
type Answer = (
    String,
    (String, Vec<String>),
    bool,
    edits::Outcome,
    subagents::Reply,
);

/// The most of a tool's output that is kept.
const OUTPUT_LIMIT: usize = 4 * 1024;

/// A tool's output, its start only.
pub(super) fn output(text: &str) -> Option<String> {
    let text = text.trim_end();
    if text.is_empty() {
        return None;
    }
    Some(match text.char_indices().nth(OUTPUT_LIMIT) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    })
}

/// Whether an output that was kept is only the start of what there was.
pub fn cut(output: &str) -> bool {
    output.chars().nth(OUTPUT_LIMIT).is_some()
}

/// The pictures among the parts a tool gave back, in base64: as MCP and its Codex client say it,
/// as Claude does, wrapped as the Agent Client Protocol does, and OpenCode's file parts. One that
/// is only named by an address is left alone.
pub(super) fn pictures(parts: &Value) -> Vec<String> {
    let parts = parts.as_array().into_iter().flatten();
    let found = parts.filter_map(|part| {
        let part = match part["type"].as_str()? {
            "content" => &part["content"],
            _ => part,
        };
        match part["type"].as_str()? {
            "image" => part["data"].as_str().or(part["source"]["data"].as_str()),
            "file" => {
                let whole = part["url"].as_str().or(part["uri"].as_str())?;
                let (_, data) = whole.strip_prefix("data:image/")?.split_once(";base64,")?;
                Some(data)
            }
            _ => None,
        }
    });
    found.map(str::to_owned).collect()
}

/// What a tool gave back in words: text, or a list of parts of which the text ones count.
fn words(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Keeps what an event read at `now` adds to a turn's steps. Reports whether anything changed.
pub(super) fn observe(steps: &mut Vec<Step>, provider: Provider, event: &Value, now: u64) -> bool {
    if event["type"] == subagents::INSIDE {
        return subagents::inside(steps, provider, event, now);
    }
    let mut found = of(provider, event);
    timing::date(&mut found, provider, event, now);
    let mut changed = match event["parent_tool_use_id"].as_str() {
        Some(parent) if provider == Provider::Claude => {
            subagents::nest(steps, parent, event, found)
        }
        _ => merge(steps, found),
    };
    // A tool's result goes onto the step of its call.
    changed |= answer(steps, results(provider, event), now);
    changed |= timing::think(steps, provider, event, now);
    changed |= subagents::report(steps, provider, event);
    if changed {
        subagents::clock(steps, now);
    }
    changed
}

/// The tool results an event reports. Claude and Gemini report them apart from the call.
pub(super) fn results(provider: Provider, event: &Value) -> Vec<Answer> {
    if provider == Provider::Gemini && event["type"] == "tool_result" {
        let said = event["output"].as_str();
        let text = said.or(event["error"]["message"].as_str()).unwrap_or("");
        let id = event["tool_id"].as_str().map(str::to_owned);
        let failed = event["status"] == "error";
        let (outcome, reply) = (edits::Outcome::Unsaid, subagents::reply(&Value::Null, text));
        let said = (text.to_owned(), vec![]);
        let answer = id.map(|id| (id, said, failed, outcome, reply));
        return answer.into_iter().collect();
    }
    if provider != Provider::Claude || event["type"] != "user" {
        return vec![];
    }
    let blocks: Vec<_> = event["message"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "tool_result")
        .collect();
    // One structured result comes with the event, so it says which call it is for only alone.
    let structured = match blocks.len() {
        1 => &event["tool_use_result"],
        _ => &Value::Null,
    };
    blocks
        .into_iter()
        .filter_map(|block| {
            let id = block["tool_use_id"].as_str()?.to_owned();
            let text = words(&block["content"]);
            let outcome = edits::outcome(structured, &text);
            let reply = subagents::reply(structured, &text);
            let said = (text, pictures(&block["content"]));
            Some((id, said, block["is_error"] == true, outcome, reply))
        })
        .collect()
}

/// The server in the name of an MCP tool, `mcp_server_tool`, which Gemini itself parts at the first
/// underscore.
pub(super) fn gemini_server(name: &str) -> Option<String> {
    let (server, tool) = name.strip_prefix("mcp_")?.split_once('_')?;
    (!server.is_empty() && !tool.is_empty()).then(|| server.to_owned())
}

/// Adds the steps found while there is room, a step with the id of one already kept taking its
/// place, and a compaction's outcome the place of the step that said it was running, past the
/// limit too. Reports whether anything changed.
pub(super) fn merge(steps: &mut Vec<Step>, found: Vec<Step>) -> bool {
    let mut changed = false;
    for step in found {
        let outcome = [COMPACTED, COMPACTION_FAILED].contains(&step.action.as_str());
        // A turn's pull request or picture often comes last, after more steps than are kept.
        let opens = step.creates.is_some() || !step.pulls.is_empty() || step.made.is_some();
        let room = steps.len() < if opens { 2 * LIMIT } else { LIMIT };
        match steps.iter_mut().rev().find(|kept| {
            (kept.id.is_some() && kept.id == step.id)
                || (outcome && kept.action == COMPACTING)
                || (step.action == timing::THOUGHT && timing::wordless(kept))
        }) {
            Some(kept) => {
                // What a subagent did so far is not in the call that is told again.
                let agent = kept.agent.take().or(step.agent);
                let background = kept.background.take().or(step.background);
                // Nor are its pictures kept twice.
                let shown = !kept.returned.is_empty() || kept.withheld.is_some();
                let gave = match step.gave {
                    _ if shown => vec![],
                    gave if gave.is_empty() => std::mem::take(&mut kept.gave),
                    gave => gave,
                };
                *kept = Step {
                    agent,
                    background,
                    started_ms: kept.started_ms.or(step.started_ms),
                    ended_ms: kept.ended_ms.or(step.ended_ms),
                    image: kept.image.or(step.image),
                    after: kept.after,
                    returned: std::mem::take(&mut kept.returned),
                    withheld: kept.withheld.take(),
                    gave,
                    ..step
                };
            }
            None if room => steps.push(step),
            None => continue,
        }
        changed = true;
    }
    changed
}

/// Orca's compaction row, by its words: the agent compacting the conversation, the compaction
/// done, and the one that failed.
pub const COMPACTING: &str = "Compacting context…";
pub const COMPACTED: &str = "Context compacted";
pub const COMPACTION_FAILED: &str = "Compaction failed";

/// A compaction Claude reports: running, done with the context sizes it gave, or failed with
/// its words, the first 512 characters as a sentence quotes them and the rest kept.
fn compaction(event: &Value) -> Vec<Step> {
    if event["subtype"] == "compact_boundary" {
        let sizes = &event["compact_metadata"];
        return vec![step(
            COMPACTED,
            &sizes_said(&sizes["pre_tokens"], &sizes["post_tokens"]),
        )];
    }
    if event["compact_result"] == "failed" {
        let words = event["compact_error"].as_str().unwrap_or("").trim();
        let quoted: String = words.chars().take(512).collect();
        return vec![Step {
            action: COMPACTION_FAILED.to_owned(),
            target: quoted
                .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
                .to_owned(),
            detail: output(words),
            failed: true,
            ..Step::default()
        }];
    }
    if event["subtype"] == "status" && event["status"] == "compacting" {
        return vec![step(COMPACTING, "")];
    }
    vec![]
}

/// Orca's sizes line: `152k → 9.8k tokens`, `from 152k tokens` or `now 9.8k tokens`, or
/// nothing when Claude gave neither.
pub(super) fn sizes_said(before: &Value, after: &Value) -> String {
    let count = |value: &Value| {
        let count = value.as_f64().filter(|n| n.is_finite() && *n >= 1.0)?;
        Some(tokens(count.round() as u64))
    };
    match (count(before), count(after)) {
        (Some(before), Some(after)) => format!("{before} → {after} tokens"),
        (Some(before), None) => format!("from {before} tokens"),
        (None, Some(after)) => format!("now {after} tokens"),
        (None, None) => String::new(),
    }
}

/// A token count as Orca writes it: `18.6k`, `981.4k`, `1M`, with a capital M, since a
/// lowercase one reads as minutes.
pub fn tokens(count: u64) -> String {
    let (unit, mark) = match count {
        // Compared after rounding, so 999,960 reads `1M` rather than `1000k`.
        _ if (count + 50) / 100 >= 10_000 => (1_000_000.0, "M"),
        1000.. => (1000.0, "k"),
        _ => return count.to_string(),
    };
    let value = count as f64 / unit;
    // Orca's toFixed takes the higher tenth when a quarter lies exactly between two, where
    // Rust takes the even one; elsewhere both round the same.
    let value = if (value * 4.0).fract() == 0.0 {
        value + 0.01
    } else {
        value
    };
    let shown = format!("{value:.1}");
    format!("{}{mark}", shown.strip_suffix(".0").unwrap_or(&shown))
}

/// Puts each result on the step of the call it answers, which ended with it.
pub(super) fn answer(steps: &mut [Step], results: Vec<Answer>, now: u64) -> bool {
    let mut changed = false;
    for (id, (text, gave), failed, outcome, reply) in results {
        if let Some((step, _)) = subagents::find(steps, &id, 0) {
            if let Some(agent) = &mut step.agent {
                agent.settle(reply, failed);
                changed = true;
                continue;
            }
            if let Some(command) = step.creates.take() {
                step.pulls = opened_pulls::opened(&command, &text, failed);
            }
            (step.output, step.all) = outputs::printed(&text);
            (step.whole, step.failed, changed) = (false, failed, true);
            if step.returned.is_empty() && step.withheld.is_none() {
                step.gave = gave;
            }
            step.ended_ms.get_or_insert(now);
            if let Some(task) = reply.task {
                step.background.get_or_insert(Background::of(task));
            }
            if let Some(edit) = &mut step.edit {
                edit.settle(outcome, failed);
                // The card says it; Claude's words only repeat the lines.
                if edit.landed {
                    (step.output, step.all) = (None, None);
                }
            }
        }
    }
    changed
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
pub(super) fn thought(text: &str) -> Step {
    let mut detail = text.trim().to_owned();
    if let Some((end, _)) = detail.char_indices().nth(DETAIL_LIMIT) {
        detail.truncate(end);
        detail.push('…');
    }
    Step {
        detail: Some(detail),
        ..step(timing::THOUGHT, "")
    }
}

/// What a subagent said before its reply, in `detail`. The main thread's words are its answer's.
pub const MESSAGE: &str = "Message";

/// The steps one provider event reports.
pub(super) fn of(provider: Provider, event: &Value) -> Vec<Step> {
    let ty = event["type"].as_str().unwrap_or("");
    match (provider, ty) {
        (Provider::Claude, "assistant") => event["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|block| match block["type"].as_str() {
                Some("tool_use") => {
                    let name = block["name"].as_str().unwrap_or("Tool");
                    let mut call = tool(name, &block["input"]);
                    call.edit = edits::asked(name, &block["input"]);
                    call.agent = subagents::claude(name, &block["input"]);
                    call.id = block["id"].as_str().map(str::to_owned);
                    call.creates = block["input"]["command"]
                        .as_str()
                        .filter(|command| name == "Bash" && opened_pulls::creates(command))
                        .map(str::to_owned);
                    Some(call)
                }
                Some("thinking") => block["thinking"]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                    .map(thought),
                Some("text") if event["parent_tool_use_id"].is_string() => {
                    let said = output(block["text"].as_str().unwrap_or("").trim())?;
                    Some(Step {
                        detail: Some(said),
                        ..step(MESSAGE, "")
                    })
                }
                _ => None,
            })
            .collect(),
        // Orca's Context compacted: the agent folded what came before into a summary. A
        // subagent's compaction leaves the conversation's history as it was.
        (Provider::Claude, "system") if !event["parent_tool_use_id"].is_string() => {
            compaction(event)
        }
        (Provider::Gemini, "tool_use") => {
            let name = event["tool_name"].as_str().unwrap_or("Tool");
            vec![Step {
                id: event["tool_id"].as_str().map(str::to_owned),
                edit: edits::asked(name, &event["parameters"]),
                server: gemini_server(name),
                ..tool(name, &event["parameters"])
            }]
        }
        // Codex's task list arrives when it starts and with each update, not only at the end:
        // each comes as the same item, so its step is replaced, not repeated.
        (Provider::Codex, "item.started" | "item.updated" | "item.completed")
            if event["item"]["type"] == "todo_list" =>
        {
            let item = &event["item"];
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
                id: item["id"].as_str().map(str::to_owned),
                ..step("Updated todos", "")
            }]
        }
        // A call to a subagent comes as the same item when it starts and when it is done.
        (Provider::Codex, "item.started" | "item.updated" | "item.completed")
            if event["item"]["type"] == "collab_tool_call" =>
        {
            subagents::codex(&event["item"])
        }
        (Provider::OpenCode, "tool_use") => opencode::opencode(&event["part"]),
        // The item that is done takes the place of the one that started, by its id.
        (Provider::Codex, "item.started" | "item.updated" | "item.completed")
            if ty == "item.completed" || event["item"]["id"].is_string() =>
        {
            let item = &event["item"];
            let id = item["id"].as_str().map(str::to_owned);
            match item["type"].as_str().unwrap_or("") {
                "command_execution" => {
                    let exit = item["exit_code"].as_i64();
                    let failed = exit.is_some_and(|code| code != 0) || item["status"] == "failed";
                    let command = item["command"].as_str().unwrap_or("");
                    let said = item["aggregated_output"].as_str().unwrap_or("");
                    let (output, all) = outputs::printed(said);
                    vec![Step {
                        id,
                        output,
                        all,
                        exit,
                        failed,
                        pulls: opened_pulls::opened(command, said, failed),
                        path: item["cwd"].as_str().and_then(whole_path),
                        ..step("Ran", command)
                    }]
                }
                // Codex says for all of the files at once whether the patch was applied.
                "file_change" => {
                    let landed = item["status"].as_str().is_none_or(|s| s == "completed");
                    let failed = !landed && ty == "item.completed";
                    item["changes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .enumerate()
                        .map(|(index, change)| {
                            let (action, kind) = match change["kind"].as_str() {
                                Some("add") => ("Created", edits::Kind::Added),
                                Some("delete") => ("Deleted", edits::Kind::Deleted),
                                _ => ("Edited", edits::Kind::Edited),
                            };
                            let path = change["path"].as_str().unwrap_or("");
                            let patch = match failed {
                                true => String::new(),
                                false => edits::codex(kind, change),
                            };
                            Step {
                                id: id.as_ref().map(|id| format!("{id}:{index}")),
                                failed,
                                edit: Some(Edit {
                                    landed,
                                    ..Edit::of(path, kind, patch)
                                }),
                                ..step(action, file_name(path))
                            }
                        })
                        .collect()
                }
                "web_search" => vec![Step {
                    id,
                    ..step("Searched", item["query"].as_str().unwrap_or(""))
                }],
                "reasoning" if ty == "item.completed" => item["text"]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                    .map(thought)
                    .into_iter()
                    .collect(),
                // That it is done, and the size it left, comes from Codex's session file.
                "context_compaction" if ty == "item.started" => vec![step(COMPACTING, "")],
                "image_generation" => vec![generated(id, item)],
                "image_view" => {
                    let path = item["path"].as_str().unwrap_or("");
                    vec![Step {
                        id,
                        viewed: picture(path),
                        path: whole_path(path),
                        ..step("Viewed image", file_name(path))
                    }]
                }
                "mcp_tool_call" => {
                    let content = &item["result"]["content"];
                    let said = item["error"]["message"].as_str().map(str::to_owned);
                    let (output, all) = outputs::printed(&said.unwrap_or_else(|| words(content)));
                    vec![Step {
                        id,
                        output,
                        all,
                        failed: item["status"] == "failed",
                        gave: pictures(content),
                        server: item["server"]
                            .as_str()
                            .map(|server| step("", server).target)
                            .filter(|server| !server.is_empty()),
                        ..step("Called", item["tool"].as_str().unwrap_or(""))
                    }]
                }
                _ => vec![],
            }
        }
        _ => vec![],
    }
}

/// A picture the agent makes. Codex gives it whole, and says where it saved it too.
fn generated(id: Option<String>, item: &Value) -> Step {
    let status = item["status"].as_str().unwrap_or("");
    let failed = status == "failed" || !item["failure"].is_null();
    let made = item["result"].as_str().filter(|data| !data.is_empty());
    let made = made.filter(|_| status == "completed" && !failed);
    let action = match status {
        _ if failed => NOT_GENERATED,
        "in_progress" | "inProgress" | "generating" => GENERATING,
        _ if made.is_some() => GENERATED,
        _ => NO_PREVIEW,
    };
    Step {
        id,
        failed,
        output: output(item["saved_path"].as_str().unwrap_or("")),
        made: made.map(str::to_owned),
        ..step(action, "")
    }
}

/// The path of a file, if it is a picture that can be shown.
pub(super) fn picture(path: &str) -> Option<String> {
    let (_, extension) = file_name(path).rsplit_once('.')?;
    let shown = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];
    let known = shown
        .iter()
        .any(|kind| extension.eq_ignore_ascii_case(kind));
    whole_path(path).filter(|_| known)
}

/// A named tool call, put in Orca's words where it has them.
fn tool(name: &str, input: &Value) -> Step {
    let action = match name {
        "Read" | "read_file" | "read_many_files" => "Read",
        "Edit" | "MultiEdit" | "NotebookEdit" | "replace" => "Edited",
        "Write" | "write_file" => "Wrote",
        "Bash" | "run_shell_command" => "Ran",
        "Grep"
        | "Glob"
        | "search_file_content"
        | "grep_search"
        | "glob"
        | "WebSearch"
        | "google_web_search" => "Searched",
        "WebFetch" | "web_fetch" => "Fetched",
        "Task" | "Agent" => "Started agent",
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
    let path = [
        "file_path",
        "absolute_path",
        "path",
        "notebook_path",
        "dir_path",
    ]
    .iter()
    .find_map(|key| input[key].as_str());
    let target = match path {
        Some(path) if !has_place(action) => file_name(path),
        _ => ["command", "pattern", "query", "url", "description"]
            .iter()
            .find_map(|key| input[key].as_str())
            .unwrap_or(""),
    };
    let line = match name {
        "Read" => &input["offset"],
        "read_file" => &input["start_line"],
        _ => &Value::Null,
    };
    Step {
        viewed: path.filter(|_| action == "Read").and_then(picture),
        path: path.and_then(whole_path),
        line: line.as_u64().filter(|line| *line > 0),
        ..step(action, target)
    }
}

pub(super) fn step(action: &str, target: &str) -> Step {
    // One line of a long command or query is enough to say what it was; `full` has the rest.
    let all = target.trim();
    let line = all.lines().next().unwrap_or("").trim();
    let target = match line.char_indices().nth(LINE) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    };
    Step {
        action: action.to_owned(),
        full: (target != all).then(|| Text::of(all)),
        target,
        ..Step::default()
    }
}

pub(super) fn file_name(path: &str) -> &str {
    // Agents write a folder with a slash behind it too.
    let mut name = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']);
    let name = name.next().unwrap_or("");
    if name.is_empty() { path } else { name }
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
    fn a_pull_request_is_kept_with_its_command_past_the_limits_of_a_turn() {
        let url = "https://github.com/acme/app/pull/42";
        // Longer than the words and the output that are kept.
        let command = format!("git commit -m '{}'\ngh pr create --fill", "x".repeat(300));
        let said = format!("{}\n{url}", "hook output\n".repeat(1000));
        let mut steps = vec![step("Read", "a"); LIMIT];
        let call = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "1", "name": "Bash", "input": {"command": command}},
            {"type": "tool_use", "id": "2", "name": "Bash", "input": {"command": "ls"}}]}});
        assert!(observe(&mut steps, Provider::Claude, &call, 1));
        assert_eq!(steps.len(), LIMIT + 1);
        assert!(steps[LIMIT].pulls.is_empty());
        let result = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "1", "content": said}]}});
        assert!(observe(&mut steps, Provider::Claude, &result, 1));
        assert_eq!(steps[LIMIT].pulls, [url]);
        let codex = json!({"type": "item.completed", "item": {"type": "command_execution",
            "command": format!("/bin/zsh -lc \"{command}\""), "aggregated_output": said,
            "exit_code": 0, "status": "completed"}});
        assert_eq!(of(Provider::Codex, &codex)[0].pulls, [url]);
        // The same address in a reply or in another command's output opens nothing.
        let codex = json!({"type": "item.completed", "item": {"type": "command_execution",
            "command": "cat notes", "aggregated_output": url, "exit_code": 0}});
        assert!(of(Provider::Codex, &codex)[0].pulls.is_empty());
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
    fn a_step_has_all_of_its_command_its_path_and_its_server() {
        let claude = |name: &str, input: Value| {
            let call = json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "1", "name": name, "input": input}]}});
            of(Provider::Claude, &call).remove(0)
        };
        let gemini = |name: &str, input: Value| {
            let call = json!({"type": "tool_use", "tool_name": name, "parameters": input});
            of(Provider::Gemini, &call).remove(0)
        };
        let codex = |item: Value| {
            let event = json!({"type": "item.completed", "item": item});
            of(Provider::Codex, &event).remove(0)
        };
        let script = "cat <<EOF > a\none\nEOF";
        for step in [
            claude("Bash", json!({"command": script, "description": "Write"})),
            gemini(
                "run_shell_command",
                json!({"command": format!("\n{script}\n")}),
            ),
            codex(json!({"type": "command_execution", "command": script})),
        ] {
            assert_eq!((&*step.action, &*step.target), ("Ran", "cat <<EOF > a"));
            assert_eq!(step.told(), (script, false));
        }
        // It is kept once where one line is all of it.
        assert_eq!(claude("Bash", json!({"command": "ls"})).full, None);

        let read = claude("Read", json!({"file_path": "/w/src/a.rs", "offset": 120}));
        let same = gemini(
            "read_file",
            json!({"file_path": "src/a.rs", "start_line": 9}),
        );
        assert_eq!(
            (&*read.target, read.file(), read.line),
            ("a.rs", Some("/w/src/a.rs"), Some(120))
        );
        assert_eq!((same.file(), same.line), (Some("src/a.rs"), Some(9)));
        let long = "a/".repeat(3000);
        assert_eq!(claude("Read", json!({"file_path": long})).file(), None);
        let change = json!({"type": "file_change", "status": "failed",
            "changes": [{"path": "/w/src/b.rs", "kind": "update"}]});
        assert_eq!(codex(change).file(), Some("/w/src/b.rs"));

        // What was looked for, then where.
        for step in [
            claude("Grep", json!({"pattern": "foo", "path": "/w/src"})),
            gemini(
                "grep_search",
                json!({"pattern": "foo", "dir_path": "/w/src"}),
            ),
        ] {
            assert_eq!((&*step.action, &*step.target), ("Searched", "foo"));
            assert_eq!((step.place(), step.file()), (Some("/w/src"), None));
        }
        let ran = json!({"command": "make", "dir_path": "sub"});
        assert_eq!(gemini("run_shell_command", ran).target, "make");

        let search = json!({"query": "bugs"});
        let step = claude("mcp__github__find_issues", search.clone());
        assert_eq!(step.mcp(), Some(("github", "find_issues")));
        assert_eq!(step.target, "bugs");
        let step = gemini("mcp_github_find_issues", search);
        assert_eq!(step.mcp(), Some(("github", "find_issues")));
        let call = json!({"type": "mcp_tool_call", "server": "github", "tool": "find_issues"});
        assert_eq!(codex(call).mcp(), Some(("github", "find_issues")));
        // Kept before the server was, or no such call.
        assert_eq!(step_of("Called", "find_issues").mcp(), None);
        assert_eq!(claude("mcp__github__", json!({})).mcp(), None);
        assert_eq!(gemini("mcp_github", json!({})).mcp(), None);
    }

    fn step_of(action: &str, target: &str) -> Step {
        serde_json::from_value(json!({"action": action, "target": target})).unwrap()
    }

    #[test]
    fn a_long_command_is_cut_and_says_so_and_other_versions_read_the_step() {
        let long = format!("cat <<EOF\n{}\nEOF", "é".repeat(9000));
        let cut = step("Ran", &long);
        let (told, is_cut) = cut.told();
        assert!(is_cut && long.starts_with(told));
        assert_eq!(told.chars().count(), 8 * 1024);
        // An earlier Ruca reads the words it knows; its own steps say what they lack.
        let kept = serde_json::to_value(&cut).unwrap();
        assert_eq!(kept["target"], "cat <<EOF");
        assert_eq!(
            serde_json::to_value(step("Ran", "ls")).unwrap(),
            json!({"action": "Ran", "target": "ls"})
        );
        assert_eq!(step_of("Ran", "ls").told(), ("ls", false));
        assert!(step_of("Ran", &format!("{}…", "x".repeat(200))).told().1);
        // What a subagent ran is told the same way.
        let call = |id: &str, name: &str, parent: Value| {
            json!({"type": "assistant", "parent_tool_use_id": parent, "message": {"content": [
                {"type": "tool_use", "id": id, "name": name,
                 "input": {"command": "a\nb", "description": "Look", "prompt": "Look"}}]}})
        };
        let mut steps = vec![];
        observe(
            &mut steps,
            Provider::Claude,
            &call("1", "Agent", Value::Null),
            1,
        );
        observe(
            &mut steps,
            Provider::Claude,
            &call("2", "Bash", json!("1")),
            2,
        );
        let inside = &steps[0].agent.as_ref().unwrap().steps[0];
        assert_eq!(inside.told(), ("a\nb", false));
    }

    #[test]
    fn the_older_commands_of_a_turn_give_way_to_the_newer_ones() {
        let long = |n: usize| step("Ran", &format!("echo {n}\n{}", "é".repeat(7000)));
        let mut steps: Vec<_> = (0..40).map(long).collect();
        // What a subagent ran counts as well, where it stands.
        steps[1].agent = Some(Box::new(Subagent {
            steps: vec![long(40)],
            ..Subagent::default()
        }));
        steps[0] = step("Ran", "ls\npwd");
        bound(&mut steps);
        let kept = |step: &Step| step.told().0.chars().count();
        let whole = |step: &Step| !step.told().1 && kept(step) > 7000;
        // 14 kB each, so that 37 of them have room.
        assert!(steps[3..].iter().all(whole));
        for cut in [
            &steps[2],
            &steps[1],
            &steps[1].agent.as_ref().unwrap().steps[0],
        ] {
            assert_eq!((kept(cut), cut.told().1), (START, true));
        }
        assert_eq!(steps[0].told(), ("ls\npwd", false));
        let before = steps.clone();
        bound(&mut steps);
        assert_eq!(steps, before);
    }

    #[test]
    fn the_older_diffs_of_a_turn_give_way_to_the_newer_ones() {
        let edited = || Step {
            edit: Some(Edit::of("a", edits::Kind::Edited, "+é\n".repeat(2000))),
            ..step("Edited", "a")
        };
        let mut steps: Vec<_> = (0..70).map(|_| edited()).collect();
        steps[1].agent = Some(Box::new(Subagent {
            steps: vec![edited()],
            ..Subagent::default()
        }));
        bound(&mut steps);
        let kept = |step: &Step| {
            let edit = step.edit.as_ref().unwrap();
            assert_eq!(edit.added, 2000);
            (edit.patch.chars().count(), edit.cut)
        };
        // 8 kB each, so that 65 of them have room.
        assert!(steps[5..].iter().all(|step| kept(step) == (6000, false)));
        let inside = &steps[1].agent.as_ref().unwrap().steps[0];
        for cut in steps[..5].iter().chain([inside]) {
            assert_eq!(kept(cut), (START + 1, true));
        }
        let before = steps.clone();
        bound(&mut steps);
        assert_eq!(steps, before);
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
        // Codex's list as it starts and as it is updated: one card, the latest.
        let list = |event: &str, done: bool| {
            json!({"type": event, "item": {"id": "plan", "type": "todo_list",
            "items": [{"text": "Read", "completed": done}]}})
        };
        let mut kept = vec![];
        merge(&mut kept, of(Provider::Codex, &list("item.started", false)));
        assert_eq!(kept[0].todos[0].status, "pending");
        merge(&mut kept, of(Provider::Codex, &list("item.updated", true)));
        assert_eq!(
            (kept.len(), kept[0].todos[0].status.as_str()),
            (1, "completed")
        );
        let codex_thought =
            json!({"type": "item.completed", "item": {"type": "reasoning", "text": "**Plan**"}});
        assert_eq!(
            of(Provider::Codex, &codex_thought)[0].detail.as_deref(),
            Some("**Plan**")
        );
        // A tool's result comes apart from its call, and goes onto it.
        let call = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "false"}}]}});
        let mut calls = of(Provider::Claude, &call);
        let result = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "is_error": true,
             "content": [{"type": "text", "text": "exit 1"}]}]}});
        assert!(answer(&mut calls, results(Provider::Claude, &result), 0));
        assert_eq!(
            (calls[0].output.as_deref(), calls[0].failed),
            (Some("exit 1"), true)
        );
        let ran = json!({"type": "item.completed", "item": {"type": "command_execution",
            "command": "cargo test", "aggregated_output": "ok\n", "exit_code": 0, "status": "completed"}});
        let ran = &of(Provider::Codex, &ran)[0];
        assert_eq!(
            (ran.output.as_deref(), ran.exit, ran.failed),
            (Some("ok"), Some(0), false)
        );
        // A step kept before these fields reads as it was.
        let old: Step =
            serde_json::from_value(json!({"action": "Read", "target": "a.rs"})).unwrap();
        assert_eq!((old.detail, old.todos.len()), (None, 0));
    }

    #[test]
    fn a_compaction_runs_then_gives_its_sizes_or_why_it_failed() {
        // Claude's frames around a compaction, in the order Orca captured them.
        let compacting = json!({"type": "system", "subtype": "status", "status": "compacting"});
        let succeeded = json!({"type": "system", "subtype": "status", "status": null,
            "compact_result": "success"});
        let boundary = json!({"type": "system", "subtype": "compact_boundary",
            "compact_metadata": {"trigger": "manual", "pre_tokens": 13576, "post_tokens": 1011}});
        let mut kept = vec![];
        merge(&mut kept, of(Provider::Claude, &compacting));
        assert_eq!(kept[0].action, COMPACTING);
        merge(&mut kept, of(Provider::Claude, &succeeded));
        merge(&mut kept, of(Provider::Claude, &boundary));
        let said = |step: &Step| (step.action.clone(), step.target.clone());
        assert_eq!(
            kept.iter().map(said).collect::<Vec<_>>(),
            [(COMPACTED.into(), "13.6k → 1k tokens".into())]
        );
        // A later compaction is a step of its own, and one that failed keeps Claude's words.
        merge(&mut kept, of(Provider::Claude, &compacting));
        let failed = json!({"type": "system", "subtype": "status", "status": null,
            "compact_result": "failed", "compact_error": "API Error: Request was aborted."});
        merge(&mut kept, of(Provider::Claude, &failed));
        assert_eq!(kept.len(), 2);
        assert_eq!(
            (said(&kept[1]), kept[1].detail.as_deref(), kept[1].failed),
            (
                (
                    COMPACTION_FAILED.into(),
                    "API Error: Request was aborted".into()
                ),
                Some("API Error: Request was aborted."),
                true
            )
        );
        // A turn at the limit keeps no new step, but the outcome still takes the running one's
        // place.
        let mut full = vec![step("Read", "a.rs"); LIMIT - 1];
        assert!(merge(&mut full, of(Provider::Claude, &compacting)));
        assert!(merge(&mut full, of(Provider::Claude, &boundary)));
        assert_eq!(
            (full.len(), full[LIMIT - 1].action.as_str()),
            (LIMIT, COMPACTED)
        );
        assert!(!merge(&mut full, of(Provider::Claude, &compacting)));
        // Claude may give one size, or none.
        assert_eq!(sizes_said(&json!(152000), &Value::Null), "from 152k tokens");
        assert_eq!(sizes_said(&Value::Null, &json!(9800)), "now 9.8k tokens");
        assert_eq!(sizes_said(&json!(0), &json!("9800")), "");
        // A subagent's compaction is not the conversation's.
        let child = json!({"type": "system", "subtype": "compact_boundary",
            "parent_tool_use_id": "toolu_1"});
        assert!(of(Provider::Claude, &child).is_empty());
    }

    #[test]
    fn token_counts_read_as_orca_writes_them() {
        // What Orca's formatContextTokenCount gives for each.
        let said = [
            (999, "999"),
            (1000, "1k"),
            (1049, "1k"),
            (1050, "1.1k"),
            (1150, "1.1k"),
            (1250, "1.3k"),
            (1350, "1.4k"),
            (1750, "1.8k"),
            (2250, "2.3k"),
            (9999, "10k"),
            (13576, "13.6k"),
            (99950, "100k"),
            (981400, "981.4k"),
            (999949, "999.9k"),
            (999950, "1M"),
            (1150000, "1.1M"),
            (1250000, "1.3M"),
            (2050000, "2M"),
            (12345678, "12.3M"),
        ];
        for (count, written) in said {
            assert_eq!(tokens(count), written, "{count}");
        }
    }

    #[test]
    fn the_pictures_a_tool_gave_back_are_found_in_each_agent_s_words() {
        // As `codex exec` 0.180.0 and `opencode run` 1.19.6 print them.
        let codex = json!({"type":"item.completed","item":{"id":"item_1","type":"mcp_tool_call",
            "server":"pics","tool":"shot","arguments":{},"result":{"content":[
                {"type":"text","text":"a shot"},{"type":"image","data":"QQ==","mimeType":"image/png"}],
                "structured_content":null},"error":null,"status":"completed"}});
        let file = json!({"type":"file","mime":"image/png","url":"data:image/png;base64,QQ==",
            "id":"prt_2","sessionID":"ses_1","messageID":"msg_1"});
        let one = json!({"type":"tool_use","part":{"type":"tool","tool":"pics_shot","callID":"call_1",
            "state":{"status":"completed","input":{},"output":"a shot","metadata":{"truncated":false},
                "title":"","time":{"start":1,"end":2},"attachments":[file]}}});
        // OpenCode 2 has the parts beside the tool's metadata.
        let two = json!({"type":"tool_use","part":{"type":"tool","tool":"pics_shot","id":"call_1",
            "state":{"status":"completed","input":{},"output":"a shot","metadata":{"metadata":{},
                "content":[{"type":"text","text":"a shot"},
                    {"type":"file","uri":"data:image/png;base64,QQ==","mime":"image/png"}]}}}});
        for (provider, event) in [
            (Provider::Codex, codex),
            (Provider::OpenCode, one),
            (Provider::OpenCode, two),
        ] {
            assert_eq!(of(provider, &event)[0].gave, ["QQ=="], "{event}");
        }
        // Nothing is read or fetched from where a part leads, and other files are no pictures.
        for address in [
            "file:///etc/a.png",
            "https://a.example/a.png",
            "data:application/pdf;base64,QQ==",
        ] {
            let parts = json!([{"type":"file","mime":"image/png","url":address},
                {"type":"image","source":{"type":"url","url":address}}]);
            assert!(pictures(&parts).is_empty(), "{address}");
        }
    }

    #[test]
    fn a_picture_that_was_read_leads_to_its_file() {
        let read = |path: &str| {
            let call = json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"a","name":"Read","input":{"file_path":path}}]}});
            of(Provider::Claude, &call).pop().unwrap().viewed
        };
        assert_eq!(read("/work/A b.PNG").as_deref(), Some("/work/A b.PNG"));
        assert_eq!(read("/work/a.svg"), None);
        assert_eq!(read("/work/png"), None);
        let part = |tool: &str| {
            let part = json!({"type":"tool","tool":tool,"callID":"a","state":{"status":"completed",
                "input":{"filePath":"/work/a.webp","path":"/work/a.webp"},"output":""}});
            let event = json!({"type":"tool_use","part":part});
            of(Provider::OpenCode, &event).pop().unwrap().viewed
        };
        assert_eq!(part("read").as_deref(), Some("/work/a.webp"));
        assert_eq!(part("list"), None);
    }
}
