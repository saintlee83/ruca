//! The subagents a turn started. Each event is put with its subagent by the provider's ids, never
//! by order, since several run at once.
//!
//! Claude gives a subagent's own tool calls, what it said between them and the tokens it used. So do
//! Codex's app-server and OpenCode 1's server, each subagent as a session of its own: see
//! `inside`. `codex exec` names a subagent, its prompt and how it stands, `opencode run` a
//! finished one with its result, neither what it did. Gemini's stream shows a tool call like any
//! other, so it keeps its line.
//!
//! The commands and workflows Claude runs in the background are told in the same events, so they are
//! kept here too, each on the step of its call.
use super::{
    Provider,
    context_usage::step_used,
    steps::{self, Step},
    timing,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;

pub mod dock;
pub(super) mod stops;
pub use stops::Stops;

/// The steps kept for one subagent, and for all of a turn's together, beside the turn's own.
const LIMIT: usize = 100;
const TURN_LIMIT: usize = 400;
/// Subagents inside subagents. The saved JSON must stay shallow enough to be read again.
const DEPTH: usize = 8;
/// The most of a prompt and of an answer that is kept.
const TEXT_LIMIT: usize = 8 * 1024;
/// The type of what [`told`] makes.
pub(super) const INSIDE: &str = "subagent";
/// The events kept for subagents whose call is not known yet.
const EARLY: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Working,
    Completed,
    Failed,
    Stopped,
    /// The turn completed and the provider never said how the subagent ended.
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subagent {
    /// What it was started for, in a few words.
    pub name: String,
    /// Its type, such as `general-purpose`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    pub prompt: Text,
    pub state: State,
    /// What it did, a subagent of its own among them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    /// Some of its steps were not kept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub omitted: bool,
    /// The tool calls it made, also those not kept; none when the provider does not report them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calls: Option<usize>,
    /// The tokens it used, when the provider reports them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// Its final reply, or why it failed.
    pub answer: Text,
    /// The id by which later events of Codex and OpenCode name it, and a request to stop it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
}

/// A command or a workflow that runs beside the turn: its call is answered as soon as it has
/// started.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Background {
    pub state: State,
    /// Claude's id for it, also in the request to stop it.
    pub task: String,
    /// Why it failed, when Claude told more than an exit code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

impl Background {
    pub(super) fn of(task: String) -> Self {
        Self {
            state: State::Working,
            task,
            why: None,
        }
    }
}

impl Step {
    /// The id by which the agent can be asked to stop what the call started, while that runs.
    pub fn task(&self) -> Option<&str> {
        let (state, task) = match (&self.agent, &self.background) {
            (Some(agent), _) => (agent.state, agent.thread.as_deref()),
            (_, Some(command)) => (command.state, Some(&*command.task)),
            _ => return None,
        };
        task.filter(|_| state == State::Working)
    }
}

/// A long text, of which only the start may have been kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

impl Text {
    pub(super) fn of(text: &str) -> Self {
        let text = text.trim();
        let end = text.char_indices().nth(TEXT_LIMIT).map(|(end, _)| end);
        Self {
            text: text[..end.unwrap_or(text.len())].to_owned(),
            cut: end.is_some(),
        }
    }
}

/// What a Claude tool result says when the call it answers started a subagent.
#[derive(Debug)]
pub(super) struct Reply {
    /// It runs in the background: the result only says that it started.
    launched: bool,
    text: Text,
    calls: Option<usize>,
    tokens: Option<u64>,
    /// The command goes on in the background under this id, also one Claude moved there itself.
    pub task: Option<String>,
}

pub(super) fn reply(result: &Value, words: &str) -> Reply {
    let launched = match result["status"].as_str() {
        Some(status) => status != "completed",
        None => words.starts_with("Async agent launched"),
    };
    let parts = result["content"].as_array().into_iter().flatten();
    let said: Vec<_> = parts.filter_map(|part| part["text"].as_str()).collect();
    let text = if said.is_empty() {
        handed_back(words)
    } else {
        said.join("\n")
    };
    Reply {
        launched,
        text: Text::of(&text),
        calls: count(&result["totalToolUseCount"]),
        tokens: tokens(&result["totalTokens"]),
        task: result["backgroundTaskId"].as_str().map(str::to_owned),
    }
}

/// Claude frames a report in the result's words: a line that starts `[Subagent hand-back]`, then
/// the report indented by two spaces.
fn handed_back(words: &str) -> String {
    let lines: Vec<_> = words.lines().collect();
    let Some(frame) = lines
        .iter()
        .rposition(|line| line.starts_with("[Subagent hand-back]"))
    else {
        return words.to_owned();
    };
    let report = lines[frame + 1..].iter();
    let report = report.map(|line| line.strip_prefix("  ").unwrap_or(line));
    report.collect::<Vec<_>>().join("\n")
}

fn count(value: &Value) -> Option<usize> {
    value.as_u64().map(|n| n as usize)
}

fn tokens(value: &Value) -> Option<u64> {
    value.as_u64().filter(|tokens| *tokens > 0)
}

impl Subagent {
    /// The subagent a call asks for, by Claude's and OpenCode's names for its parts.
    fn of(input: &Value) -> Self {
        let text = |key: &str| input[key].as_str().unwrap_or("");
        // OpenCode 2 calls the type `agent`.
        let role = input["subagent_type"].as_str().or(input["agent"].as_str());
        let role = steps::step("", role.unwrap_or("")).target;
        let name = steps::step("", text("description")).target;
        Self {
            name: [name, role.clone(), "Subagent".to_owned()]
                .into_iter()
                .find(|name| !name.is_empty())
                .unwrap_or_default(),
            role,
            prompt: Text::of(text("prompt")),
            ..Self::default()
        }
    }

    pub(super) fn settle(&mut self, reply: Reply, failed: bool) {
        // The error a stopped one is answered with only says that it was stopped.
        if reply.launched && !failed || self.state == State::Stopped {
            return;
        }
        let state = if failed {
            State::Failed
        } else {
            State::Completed
        };
        self.tokens = reply.tokens.or(self.tokens);
        self.end(state, reply.text, reply.calls);
    }

    fn end(&mut self, state: State, answer: Text, calls: Option<usize>) {
        self.state = state;
        self.calls = self.calls.max(calls);
        if !answer.text.is_empty() {
            self.answer = answer;
            // Its last message is that answer, which is told once.
            self.steps.pop_if(|step| {
                step.action == steps::MESSAGE && step.detail == steps::output(&self.answer.text)
            });
        }
    }
}

/// The subagent a Claude tool call starts.
pub(super) fn claude(name: &str, input: &Value) -> Option<Box<Subagent>> {
    matches!(name, "Task" | "Agent").then(|| {
        Box::new(Subagent {
            calls: Some(0),
            ..Subagent::of(input)
        })
    })
}

fn started(id: &Value, agent: Subagent) -> Step {
    Step {
        id: id.as_str().map(str::to_owned),
        agent: Some(Box::new(agent.clone())),
        ..steps::step("Started agent", &agent.name)
    }
}

/// The step of a Codex call that spawns a subagent. Its name is the prompt's first line, unless
/// Codex gave it one.
pub(super) fn codex(item: &Value) -> Vec<Step> {
    if item["tool"] != "spawn_agent" {
        return vec![];
    }
    let prompt = item["prompt"].as_str().unwrap_or("");
    let name = item["name"].as_str().unwrap_or(prompt.trim());
    let input = json!({"description": name, "prompt": prompt});
    vec![started(&item["id"], Subagent::of(&input))]
}

/// What OpenCode 1 says of a task: the subagent's session, `running`, `completed` or `error`, and
/// the rest, with the reply in it.
fn task(output: &str) -> Option<(&str, &str, &str)> {
    let (session, rest) = output
        .strip_prefix("<task id=\"")?
        .split_once("\" state=\"")?;
    let (state, rest) = rest.split_once("\">")?;
    Some((session, state, rest))
}

fn tagged<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{tag}>"))?;
    Some(rest.rsplit_once(&format!("</{tag}>")).map_or(rest, |r| r.0))
}

/// The end of a subagent in OpenCode 1's background, which the main session gets as a message.
pub(super) fn background(text: &str) -> Option<Value> {
    let (session, state, rest) = task(text)?;
    Some(match state {
        "completed" => finished(session, State::Completed, tagged(rest, "task_result")?),
        "error" => finished(session, State::Failed, tagged(rest, "task_error")?),
        _ => return None,
    })
}

/// The step of an OpenCode task. Only a server tells of one that still runs.
pub(super) fn opencode(part: &Value) -> Vec<Step> {
    let state = &part["state"];
    let (end, answer) = match state["status"].as_str() {
        Some("running") => (State::Working, ""),
        // Sent to the background, the run never says how it ended.
        Some("completed")
            if state["metadata"]["metadata"]["status"] == "running"
                || state["output"]
                    .as_str()
                    .and_then(task)
                    .is_some_and(|t| t.1 == "running") =>
        {
            (State::Working, "")
        }
        Some("completed") => (State::Completed, state["output"].as_str().unwrap_or("")),
        Some("error") if state["error"] == "Task cancelled" => (State::Stopped, ""),
        Some("error") => (State::Failed, state["error"].as_str().unwrap_or("")),
        _ => return vec![],
    };
    // The reply stands in a tag, after or beside the id of its session.
    let answer = if let Some(reply) = tagged(answer, "task_result") {
        reply
    } else if let Some((_, rest)) = answer
        .strip_prefix("<subagent ")
        .and_then(|tag| tag.split_once('>'))
    {
        rest.rsplit_once("</subagent>").map_or(rest, |r| r.0)
    } else {
        answer
    };
    let mut agent = Subagent::of(&state["input"]);
    agent.end(end, Text::of(answer), None);
    agent.thread = state["metadata"]["sessionId"].as_str().map(str::to_owned);
    // Who tells of its start tells of what it does.
    agent.calls = (state["status"] == "running").then_some(0);
    let id = [&part["callID"], &part["id"]];
    let id = id.into_iter().find(|id| id.is_string());
    vec![started(id.unwrap_or(&Value::Null), agent)]
}

/// A turn's step with this id, and how many subagents it stands in.
pub(super) fn find<'a>(
    steps: &'a mut [Step],
    id: &str,
    depth: usize,
) -> Option<(&'a mut Step, usize)> {
    for step in steps {
        if step.id.as_deref() == Some(id) {
            return Some((step, depth));
        }
        if let Some(agent) = &mut step.agent
            && let Some(found) = find(&mut agent.steps, id, depth + 1)
        {
            return Some(found);
        }
    }
    None
}

fn all(steps: &mut [Step], visit: &mut impl FnMut(&mut Subagent)) {
    for agent in steps.iter_mut().filter_map(|step| step.agent.as_mut()) {
        visit(agent);
        all(&mut agent.steps, visit);
    }
}

/// An event of a subagent's own session: one a turn has too, or one of these below.
pub(super) fn told(session: &str, event: Value) -> Value {
    json!({"type":INSIDE,"session":session,"event":event})
}

pub(super) fn began(session: &str) -> Value {
    told(session, json!({"type":"began"}))
}

pub(super) fn finished(session: &str, state: State, answer: &str) -> Value {
    told(
        session,
        json!({"type":"finished","state":state,"answer":answer}),
    )
}

/// The tokens its session has used so far.
pub(super) fn spent(session: &str, tokens: &Value) -> Value {
    told(session, json!({"type":"spent","tokens":tokens}))
}

/// The id of the call that started the subagent, the last if several went on with its session.
fn starter<'a>(steps: &'a [Step], session: &str) -> Option<&'a str> {
    steps.iter().rev().find_map(|step| {
        let agent = step.agent.as_ref()?;
        let own = step.id.as_deref();
        own.filter(|_| agent.thread.as_deref() == Some(session))
            .or_else(|| starter(&agent.steps, session))
    })
}

/// Reads a turn's events, and keeps those of a subagent that come before its call names it.
#[derive(Default)]
pub(super) struct Reader(VecDeque<Value>);

impl Reader {
    pub fn observe(
        &mut self,
        steps: &mut Vec<Step>,
        provider: Provider,
        event: &Value,
        now: u64,
    ) -> bool {
        let changed = self.take(steps, provider, event, now);
        if changed {
            for early in std::mem::take(&mut self.0) {
                self.take(steps, provider, &early, now);
            }
        }
        changed
    }

    fn take(&mut self, steps: &mut Vec<Step>, provider: Provider, event: &Value, now: u64) -> bool {
        let unknown = event["type"] == INSIDE
            && starter(steps, event["session"].as_str().unwrap_or("")).is_none();
        if unknown {
            if self.0.len() == EARLY {
                self.0.pop_front();
            }
            self.0.push_back(event.clone());
            return false;
        }
        steps::observe(steps, provider, event, now)
    }
}

/// What a subagent said, by the names Codex and OpenCode have for it.
fn message(event: &Value) -> Option<Step> {
    let said = match event["type"].as_str() {
        Some("text") => &event["part"],
        Some("item.completed") if event["item"]["type"] == "agent_message" => &event["item"],
        _ => return None,
    };
    Some(Step {
        id: said["id"].as_str().map(str::to_owned),
        detail: Some(steps::output(said["text"].as_str()?.trim())?),
        ..steps::step(steps::MESSAGE, "")
    })
}

/// Keeps what an event of a subagent's own session says with the call that started it.
pub(super) fn inside(steps: &mut [Step], provider: Provider, event: &Value, now: u64) -> bool {
    let (session, event) = (event["session"].as_str().unwrap_or(""), &event["event"]);
    let Some(parent) = starter(steps, session).map(str::to_owned) else {
        return false;
    };
    let mut found = steps::of(provider, event);
    timing::date(&mut found, provider, event, now);
    nest(steps, &parent, event, found);
    // It may tell of a subagent of its own.
    report(steps, provider, event);
    let Some(agent) = find(steps, &parent, 0).and_then(|(step, _)| step.agent.as_mut()) else {
        return false;
    };
    // From now on it is known that what it does is reported.
    agent.calls.get_or_insert(0);
    match event["type"].as_str() {
        Some("began") => agent.state = State::Working,
        Some("finished") => {
            let state = serde_json::from_value(event["state"].clone()).unwrap_or_default();
            agent.end(
                state,
                Text::of(event["answer"].as_str().unwrap_or("")),
                None,
            );
        }
        Some("spent") => agent.tokens = tokens(&event["tokens"]).or(agent.tokens),
        Some("step_finish") => {
            let used = step_used(&event["part"]["tokens"]);
            agent.tokens = used
                .map(|used| used + agent.tokens.unwrap_or(0))
                .or(agent.tokens);
        }
        _ => {
            // The end can be told before the reply it repeats.
            let answer = steps::output(&agent.answer.text);
            let said = message(event).filter(|said| said.detail != answer);
            nest(steps, &parent, event, said.into_iter().collect());
        }
    }
    clock(steps, now);
    true
}

/// Keeps what a subagent did with the call that started it. One whose call was not kept is left
/// out, so its steps never read as the main thread's.
pub(super) fn nest(steps: &mut [Step], parent: &str, event: &Value, found: Vec<Step>) -> bool {
    if found.is_empty() {
        return false;
    }
    let mut held = 0;
    all(steps, &mut |agent| held += agent.steps.len());
    let Some((step, depth)) = find(steps, parent, 0) else {
        return false;
    };
    if step.agent.is_none() && depth >= DEPTH {
        return false;
    }
    // A skill may run as a subagent, which only its first event tells.
    let agent = step.agent.get_or_insert_with(|| {
        let input = json!({
            "description": event["task_description"], "subagent_type": event["subagent_type"]});
        Box::new(Subagent {
            calls: Some(0),
            ..Subagent::of(&input)
        })
    });
    let limit = LIMIT.min(agent.steps.len() + TURN_LIMIT.saturating_sub(held));
    for mut step in found {
        let known = step.id.is_some() && agent.steps.iter().any(|kept| kept.id == step.id);
        if !known {
            if step.id.is_some() && step.action != steps::MESSAGE {
                *agent.calls.get_or_insert(0) += 1;
            }
            if agent.steps.len() >= limit {
                agent.omitted = true;
                continue;
            }
        }
        if depth + 1 >= DEPTH && step.agent.take().is_some() {
            agent.omitted = true;
        }
        steps::merge(&mut agent.steps, vec![step]);
    }
    true
}

/// Takes what an event says about how a subagent stands.
pub(super) fn report(steps: &mut [Step], provider: Provider, event: &Value) -> bool {
    match provider {
        Provider::Claude if event["type"] == "system" && event["subtype"] == "task_started" => {
            let id = event["tool_use_id"].as_str().unwrap_or("");
            let (Some((step, _)), Some(task)) = (find(steps, id, 0), event["task_id"].as_str())
            else {
                return false;
            };
            if let Some(agent) = &mut step.agent {
                agent.thread = Some(task.to_owned());
                return true;
            }
            // A command that takes a few seconds is told as a task too while the turn waits for it.
            let workflow = event["task_type"] == "local_workflow";
            let command = event["task_type"] == "local_bash" && event["is_backgrounded"] == true;
            if workflow {
                // The call itself only holds the script.
                let told = steps::step("", event["description"].as_str().unwrap_or(""));
                (step.target, step.full) = (told.target, told.full);
            }
            let behind = workflow || command;
            if behind {
                step.background = Some(Background::of(task.to_owned()));
            }
            behind
        }
        // The end of what runs in the background, and of any other subagent before its call is
        // answered.
        Provider::Claude
            if event["type"] == "system" && event["subtype"] == "task_notification" =>
        {
            let state = match event["status"].as_str() {
                Some("completed") => State::Completed,
                Some("failed") => State::Failed,
                Some("stopped" | "killed") => State::Stopped,
                _ => return false,
            };
            let id = event["tool_use_id"].as_str().unwrap_or("");
            let Some((step, _)) = find(steps, id, 0) else {
                return false;
            };
            if let Some(command) = &mut step.background {
                command.state = state;
                step.failed = state == State::Failed;
                let summary = event["summary"].as_str().unwrap_or("");
                step.exit = exit(summary);
                command.why = why(summary).filter(|_| step.failed && step.exit.is_none());
                return true;
            }
            let Some(agent) = &mut step.agent else {
                return false;
            };
            let answer = match state {
                // What it was started for, not a reply.
                State::Stopped => Text::default(),
                _ => Text::of(event["summary"].as_str().unwrap_or("")),
            };
            agent.tokens = tokens(&event["usage"]["total_tokens"]).or(agent.tokens);
            agent.end(state, answer, count(&event["usage"]["tool_uses"]));
            true
        }
        Provider::Codex if event["item"]["type"] == "collab_tool_call" => {
            let item = &event["item"];
            let mut changed = false;
            if item["tool"] == "spawn_agent"
                && let Some((step, _)) = find(steps, item["id"].as_str().unwrap_or(""), 0)
                && let Some(agent) = &mut step.agent
            {
                // The new thread may be named only when the call is done.
                if let Some(thread) = item["receiver_thread_ids"][0].as_str() {
                    agent.thread = Some(thread.to_owned());
                    changed = true;
                }
                if item["status"] == "failed" {
                    agent.state = State::Failed;
                    changed = true;
                }
            }
            for (thread, said) in item["agents_states"].as_object().into_iter().flatten() {
                let state = match said["status"].as_str() {
                    Some("pending_init" | "running") => State::Working,
                    Some("completed") => State::Completed,
                    Some("errored") => State::Failed,
                    Some("interrupted" | "shutdown") => State::Stopped,
                    _ => continue,
                };
                let answer = Text::of(said["message"].as_str().unwrap_or(""));
                all(steps, &mut |agent| {
                    // Closing one that had ended does not change how it ended.
                    let closed = state == State::Stopped && agent.state != State::Working;
                    if agent.thread.as_ref() == Some(thread) && !closed {
                        agent.end(state, answer.clone(), None);
                        changed = true;
                    }
                });
            }
            changed
        }
        // A server tells of a task when it starts, and again when it ended.
        Provider::OpenCode if event["type"] == "tool_use" => {
            let task = matches!(event["part"]["tool"].as_str(), Some("task" | "subagent"));
            let told = task.then(|| opencode(&event["part"]).pop()).flatten();
            let Some((id, now)) = told.and_then(|step| step.id.zip(step.agent)) else {
                return false;
            };
            let Some((step, _)) = find(steps, &id, 0) else {
                return false;
            };
            let Some(agent) = &mut step.agent else {
                return false;
            };
            // Its session may be named only after the call was first told.
            let named = agent.thread.is_none() && now.thread.is_some();
            if named {
                agent.thread = now.thread;
            }
            let ended = agent.state == State::Working && now.state != State::Working;
            if ended {
                agent.end(now.state, now.answer, None);
            }
            named || ended
        }
        _ => false,
    }
}

/// The code a command ended with. Claude tells it only in the sentence that names the command,
/// at its end.
fn exit(summary: &str) -> Option<i64> {
    let (_, code) = summary.rsplit_once("exit code ")?;
    code.trim_end_matches(')').parse().ok()
}

/// The error a workflow ended with, after the words that name the workflow.
fn why(summary: &str) -> Option<String> {
    let (_, said) = summary.split_once("\" failed: ")?;
    Some(steps::step("", said).target).filter(|said| !said.is_empty())
}

/// Ends the step of a subagent or a background command when that ended, which is not when its
/// call was answered: one in the background is answered at once.
pub(super) fn clock(steps: &mut [Step], now: u64) {
    for step in steps {
        let agent = step.agent.as_ref().map(|agent| agent.state);
        let state = agent.or(step.background.as_ref().map(|command| command.state));
        match state {
            Some(State::Working) => step.ended_ms = None,
            Some(_) => _ = step.ended_ms.get_or_insert(now),
            None => {}
        }
        if let Some(agent) = &mut step.agent {
            clock(&mut agent.steps, now);
        }
    }
}

/// No subagent and no command outlives its turn here, so one still working in a turn that is over
/// ended with it.
pub(super) fn ended(steps: &mut [Step], turn: &str) {
    let state = match turn {
        "queued" | "running" => return,
        "completed" => State::Unknown,
        _ => State::Stopped,
    };
    for step in steps {
        if let Some(command) = &mut step.background
            && command.state == State::Working
        {
            command.state = state;
        }
        if let Some(agent) = &mut step.agent {
            if agent.state == State::Working {
                agent.state = state;
            }
            ended(&mut agent.steps, turn);
        }
    }
}

#[cfg(test)]
mod tests;
