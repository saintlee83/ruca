//! The newest turns of a session that an agent works in now, in its own terminal. Its records are
//! handed over one by one as the agent writes them, so that none is read twice.
use super::{
    PROMPT_LIMIT, Provider, RESULT_LIMIT, Said, Stop, Talk, Uuid, add, claude, steps, time,
};
use crate::chat::{Turn, copilot, import::opencode_text, subagents, wire};
use serde_json::{Value, json};
use std::{collections::HashMap, mem};

mod codex;

/// As many as a page of a chat has.
const KEPT: usize = 25;
/// A picture is kept with a chat of Ruca's, and this is none.
const PICTURE: &str = "The tool gave back a picture, which is not shown here.";

pub struct CliTurns {
    agent: Provider,
    talk: Talk,
    /// Older Codex logs can contain only response items. Keep them separate
    /// until the first actual conversation event settles which format to use.
    codex_items: Option<Box<Talk>>,
    /// How many turns there were once each of Claude's records was said, to see where a prompt
    /// goes on.
    known: HashMap<Uuid, u64>,
    /// Tells the turns apart from those of any other conversation on screen.
    salt: u128,
}

impl CliTurns {
    pub fn new(agent: Provider) -> Self {
        Self {
            agent,
            talk: Talk::default(),
            codex_items: (agent == Provider::Codex).then(Box::default),
            known: HashMap::new(),
            salt: Uuid::new_v4().as_u128(),
        }
    }

    /// Starts over, as the records come from the first one again.
    pub fn restart(&mut self) {
        (self.talk, self.known) = Default::default();
        self.codex_items = (self.agent == Provider::Codex).then(Box::default);
    }

    /// What comes next is not the start of the session.
    pub fn skip(&mut self) {
        self.talk.unshown.earlier = true;
        if let Some(items) = self.codex_items.as_mut() {
            items.unshown.earlier = true;
        }
    }

    fn shown(&self) -> &Talk {
        self.codex_items.as_deref().unwrap_or(&self.talk)
    }

    /// Whether the session has more turns than are kept.
    pub fn earlier(&self) -> bool {
        self.shown().unshown.earlier
    }

    /// Takes in a line of the agent's file. The agent passes over one it cannot read too.
    pub fn line(&mut self, line: &[u8]) {
        if let Ok(record) = wire::parse(line) {
            self.record(record);
        }
    }

    /// Takes in a record of the agent's file, or a message of OpenCode's with its parts.
    pub fn record(&mut self, record: Value) {
        match self.agent {
            Provider::Claude => self.claude(record),
            Provider::Codex => self.codex_record(&record),
            Provider::Gemini => {
                let at = time(&record["timestamp"]).unwrap_or_default();
                if let Some(said) = text(&record["content"]) {
                    match record["type"].as_str() {
                        Some("user") => self.talk.prompt(said, at),
                        Some("gemini") => {
                            let turn = self.talk.turn(at);
                            add(&mut turn.answer, said, RESULT_LIMIT);
                            turn.over = true;
                        }
                        _ => {}
                    }
                }
            }
            Provider::Copilot => self.talk.copilot(&record),
            Provider::OpenCode => self.talk.opencode(&record),
            _ => {}
        }
        if let Some(turn) = self.talk.turns.back_mut() {
            steps::long::place(&mut turn.steps, turn.answer.len());
            steps::long::bound(&mut turn.steps);
            for step in &mut turn.steps {
                // A chat keeps these beside its turns.
                step.all = None;
                if !mem::take(&mut step.gave).is_empty() {
                    step.withheld = Some(PICTURE.to_owned());
                }
            }
        }
        self.talk.keep_page();
        if let Some(items) = self.codex_items.as_mut() {
            items.keep_page();
        }
    }

    fn claude(&mut self, mut record: Value) {
        if record["isSidechain"] == true {
            return;
        }
        let id = |key: &str| -> Option<Uuid> { record[key].as_str()?.parse().ok() };
        let (own, before) = (id("uuid"), id("parentUuid").or(id("logicalParentUuid")));
        let kind = record["type"].as_str().unwrap_or_default().to_owned();
        let last = self.talk.last();
        let place = match before {
            // As Claude does, over one that is missing to what was written before.
            Some(before) => self.known.get(&before).copied().unwrap_or(last),
            None if kind == "system" || own.is_none() => last,
            None => 0,
        };
        let begun = self.talk.begun;
        match kind.as_str() {
            "user" | "assistant" | "attachment" => {
                self.told(&record, &kind);
                self.talk.claude(&record);
            }
            "system" if record["subtype"] == "compact_boundary" => self.talk.claude(&record),
            _ => {}
        }
        if matches!(kind.as_str(), "user" | "assistant")
            && let Some(turn) = self.talk.turns.back_mut()
        {
            // The name it has where Claude prints its events.
            record["tool_use_result"] = record["toolUseResult"].take();
            let at = time(&record["timestamp"]).unwrap_or(turn.until);
            steps::observe(&mut turn.steps, Provider::Claude, &record, at);
        }
        let mut now = place;
        if self.talk.begun != begun {
            // What the user took back stays in the file: the prompt names the place it goes on
            // from. That can be in a turn that is gone, as nothing was said in it.
            now = now.min(self.talk.last() - 1);
            if let Some(before) = before {
                self.known.insert(before, now);
            }
            let prompt = self.talk.turns.pop_back();
            let kept = now.saturating_sub(self.talk.gone) as usize;
            self.talk.turns.truncate(kept);
            self.talk.turns.extend(prompt);
            now = self.talk.last();
        }
        if let Some(own) = own {
            self.known.insert(own, now);
        }
    }

    /// How a subagent or a command in the background ended, which Claude is told as if by the user.
    fn told(&mut self, record: &Value, kind: &str) {
        let content = match kind {
            "user" => &record["message"]["content"],
            _ => &record["attachment"]["prompt"],
        };
        let said = claude::words(content);
        if !said.trim_start().starts_with("<task-notification>") {
            return;
        }
        let tag = |tag: &str| claude::between(&said, tag);
        let event = json!({"type":"system","subtype":"task_notification",
            "tool_use_id":tag("tool-use-id"),"status":tag("status"),
            "summary":tag("result").or(tag("summary"))});
        for turn in self.talk.turns.iter_mut().rev() {
            let at = time(&record["timestamp"]).unwrap_or(turn.until);
            if steps::observe(&mut turn.steps, Provider::Claude, &event, at) {
                break;
            }
        }
    }

    /// The turns as a chat shows them. While the agent is `working` the last one goes on, unless
    /// it is said to be over: the agent has a new prompt then, which is not written yet.
    pub fn turns(&self, working: bool) -> Vec<Turn> {
        let shown = self.shown();
        let count = shown.turns.len();
        let mut before = 0;
        let turns = shown.turns.iter().enumerate();
        let turns = turns.filter_map(|(index, said)| {
            let last = index + 1 == count;
            let running = working && last && said.stop == Stop::Open;
            let silent = said.answer.is_empty() && said.steps.is_empty();
            // Such as `/model`: only the agent's program has something to say to it.
            let own = said.prompt.is_empty() || said.command;
            if own && silent && !running && !matches!(said.stop, Stop::Failed(_)) {
                return None;
            }
            let state = match said.stop {
                Stop::Open if running => "running",
                Stop::Interrupted => "interrupted",
                Stop::Failed(_) => "failed",
                // The end of the last one may not be written yet.
                Stop::Open if !said.over && !last => "interrupted",
                Stop::Open | Stop::Done => "completed",
            };
            let mut steps = said.steps.clone();
            if !(working && last) {
                subagents::ended(&mut steps, state);
            }
            // The time it began stays the same when the records are read again.
            let number = said.began.max(before + 1);
            before = number;
            Some(Turn {
                number,
                session: Uuid::from_u128(self.salt.wrapping_add(number.into())),
                state: state.to_owned(),
                prompt: said.prompt.clone(),
                image_attachments: vec![],
                answer: said.answer.clone(),
                error: match &said.stop {
                    Stop::Failed(why) => Some(why.clone()),
                    _ => None,
                },
                created_ms: said.began,
                steps,
                finished_ms: (!running).then_some(said.until.max(said.began)),
                context_cleared: false,
            })
        });
        turns.collect()
    }
}

/// A text that says something.
fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

impl Talk {
    fn keep_page(&mut self) {
        while self.turns.len() > KEPT {
            self.turns.pop_front();
            self.gone += 1;
            self.unshown.earlier = true;
        }
    }

    /// The number of the last turn, counted from the first one that was read.
    fn last(&self) -> u64 {
        self.gone + self.turns.len() as u64
    }

    fn prompt(&mut self, said: &str, at: u64) {
        if let Some((message, command)) = claude::typed(said) {
            let mut prompt = String::new();
            add(&mut prompt, &message, PROMPT_LIMIT);
            self.begin(Said {
                prompt,
                command,
                began: at,
                until: at,
                ..Said::default()
            });
        }
    }

    fn stop(&mut self, stop: Stop) {
        if let Some(turn) = self.turns.back_mut() {
            turn.stop = stop;
        }
    }

    fn copilot(&mut self, record: &Value) {
        let data = &record["data"];
        // A subagent's records are in its parent's file.
        if text(&record["agentId"]).is_some() || text(&data["parentToolCallId"]).is_some() {
            return;
        }
        let last = self.turns.back().map_or(0, |turn| turn.until);
        let at = time(&record["timestamp"]).unwrap_or(last);
        match record["type"].as_str() {
            // One agent can prompt another.
            Some("user.message")
                if !text(&data["source"]).is_some_and(|from| from.starts_with("agent-")) =>
            {
                self.prompt(data["content"].as_str().unwrap_or_default(), at);
            }
            Some("assistant.message") => {
                let calls = data["toolRequests"]
                    .as_array()
                    .map_or(&[][..], |calls| calls);
                let turn = self.turn(at);
                let said = data["content"].as_str().unwrap_or_default();
                add(&mut turn.answer, said, RESULT_LIMIT);
                (turn.over, turn.stop) = (calls.is_empty(), Stop::Open);
                for call in calls {
                    let started = json!({"toolCallId":call["toolCallId"],"title":call["name"],
                        "kind":kind(&call["name"]),"rawInput":input(&call["arguments"])});
                    copilot::tool(&mut turn.steps, &started, at);
                }
            }
            Some("tool.execution_start") if data["mcpToolName"].is_string() => {
                let began = json!({"toolCallId":data["toolCallId"],"title":data["toolName"],
                    "rawInput":input(&data["arguments"]),"_meta":{"github.com/copilot":data}});
                copilot::tool(&mut self.turn(at).steps, &began, at);
            }
            Some("tool.execution_complete") => {
                let failed = data["success"] == false;
                let said = if failed {
                    &data["error"]
                } else {
                    &data["result"]
                };
                let ended = json!({"toolCallId":data["toolCallId"],"title":data["toolName"],
                    "status":if failed { "failed" } else { "completed" },"rawOutput":said});
                copilot::tool(&mut self.turn(at).steps, &ended, at);
            }
            Some("session.compaction_complete") if data["success"] != false => {
                let sizes = ["preCompactionTokens", "postCompactionTokens"].map(|key| &data[key]);
                self.compacted(&steps::sizes_said(sizes[0], sizes[1]), at);
            }
            Some("abort") => self.stop(Stop::Interrupted),
            Some("session.error") => {
                let why = text(&data["message"]).unwrap_or("Copilot reported an error.");
                self.stop(Stop::Failed(why.to_owned()));
            }
            _ => {}
        }
    }

    fn opencode(&mut self, message: &Value) {
        let last = self.turns.back().map_or(0, |turn| turn.until);
        let when = |key: &str| message["time"][key].as_u64();
        let at = when("created").unwrap_or(last);
        // The rule of the import, which refuses what it does not know.
        let said = opencode_text(message, usize::MAX).unwrap_or_default();
        let parts = message["content"].as_array().map_or(&[][..], |parts| parts);
        if message["role"] == "user" {
            if parts.iter().any(|part| part["type"] == "compaction") {
                self.compacted("", at);
            }
            return self.prompt(&said, at);
        }
        let turn = self.turn(when("completed").unwrap_or(at));
        add(&mut turn.answer, &said, RESULT_LIMIT);
        for part in parts.iter().filter(|part| part["type"] == "tool") {
            let event = json!({"type":"tool_use","part":part});
            steps::observe(&mut turn.steps, Provider::OpenCode, &event, at);
        }
        turn.over = message["finish"] != "tool-calls";
        let error = &message["error"];
        turn.stop = match error["name"].as_str() {
            Some("MessageAbortedError") => Stop::Interrupted,
            Some(name) => Stop::Failed(text(&error["data"]["message"]).unwrap_or(name).to_owned()),
            None if message["finish"] == "stop" => Stop::Done,
            None => Stop::Open,
        };
    }
}

/// What kind of tool it is, in the words Copilot has for it in a chat.
fn kind(name: &Value) -> &'static str {
    match name.as_str().unwrap_or_default() {
        "view" => "read",
        "edit" | "create" | "str_replace_editor" | "apply_patch" => "edit",
        "grep" | "glob" | "rg" | "web_search" => "search",
        "bash" | "powershell" => "execute",
        "web_fetch" => "fetch",
        _ => "other",
    }
}

/// A call's input, which older versions wrote as a text.
fn input(arguments: &Value) -> Value {
    let told = arguments
        .as_str()
        .and_then(|text| serde_json::from_str(text).ok());
    told.unwrap_or_else(|| arguments.clone())
}

#[cfg(test)]
mod tests;
