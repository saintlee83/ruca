//! What OpenCode 1 asks in a turn over its server: leave for a call, and its questions. A
//! request is kept as its `method` and `params`, with the `call` it belongs to. A yes is `once`.
//! OpenCode's `always` is not offered: for one `echo` it would allow every other.
use super::codex::{Desk, Said};
use super::*;
use crate::chat::{edits, opencode_server::Api};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
    time::Instant,
};

pub(super) const METHOD: &str = "permission.asked";
pub(super) const QUESTION: &str = "question.asked";
/// The request can come just before the call it belongs to is told.
const LATE: Duration = Duration::from_secs(5);

/// Reads a request, or says why it is refused.
pub(super) fn read(request: &Value) -> Result<Wants, &'static str> {
    let request = &for_review(request);
    let params = &request["params"];
    if request["foreign"] == true {
        return Err("it came from another session");
    }
    if request["method"] == QUESTION {
        return questions(params)
            .filter(|asked| asked.iter().all(|q| q.other || !q.options.is_empty()))
            .map(Wants::Questions)
            .ok_or("Ruca could not read its questions");
    }
    let permission = text(&params["permission"]).ok_or("it does not say what it is for")?;
    let empty = Map::new();
    let metadata = params["metadata"].as_object().unwrap_or(&empty);
    let mut call = request["call"]["input"].as_object().cloned();
    if call.is_none() && !params["tool"].is_null() {
        return Err("OpenCode did not say what the call would do");
    }
    let mut change = None;
    // A patch is shown as it was written, which says more than the diffs made of it.
    if let Some(diff) = text(&metadata.get("diff").cloned().unwrap_or_default())
        && !call
            .as_ref()
            .is_some_and(|call| call.contains_key("patchText"))
    {
        let path = metadata.get("filepath").and_then(text).unwrap_or_default();
        let lines = edits::hunks(&diff);
        if !lines.is_empty() {
            change = Some((format!("change {path}"), lines));
            for told in ["oldString", "newString", "content"] {
                call.as_mut().map(|call| call.remove(told));
            }
        }
    }
    let mut input = arguments(&call.unwrap_or_default());
    let repeated: &[&str] = match change {
        Some(_) => &["diff"],
        None if input.iter().any(|(key, _)| key == "patchText") => &["diff", "files"],
        None => &[],
    };
    let patterns = &params["patterns"];
    let told_again = patterns.to_string();
    for (key, value) in arguments(metadata) {
        if !repeated.contains(&&*key)
            && value != told_again
            && !input.iter().any(|(_, shown)| *shown == value)
        {
            input.push((key, value));
        }
    }
    input.extend(change);
    if input.is_empty() {
        return Err("it does not say what would be done");
    }
    let outside = permission == "external_directory";
    let patterns = patterns.as_array().into_iter().flatten();
    let patterns: Vec<_> = patterns
        .map(|pattern| text(pattern).unwrap_or_else(|| pattern.to_string()))
        .filter(|p| outside || p != "*" && !input.iter().any(|(_, shown)| shown.contains(&**p)))
        .collect();
    if !patterns.is_empty() {
        let key = if outside { "access to" } else { "covers" };
        input.push((key.to_owned(), patterns.join("\n")));
    }
    let name = match &*permission {
        "bash" => "this command",
        "edit" => "this file change",
        "read" => "this read",
        "glob" | "grep" | "list" | "websearch" | "codesearch" => "this search",
        "webfetch" => "this web request",
        "task" => "this subagent",
        "external_directory" => "access outside the project",
        "doom_loop" => "the same call again",
        _ => {
            input.push(("tool".to_owned(), permission));
            "this action"
        }
    };
    // A field of a later version is shown as it is.
    let known = [
        "id",
        "sessionID",
        "permission",
        "patterns",
        "metadata",
        "always",
        "tool",
    ];
    for (key, value) in params.as_object().into_iter().flatten() {
        if !known.contains(&&**key) && !value.is_null() {
            input.push((key.clone(), value.to_string()));
        }
    }
    Ok(Wants::Tool(Tool {
        title: None,
        name: name.to_owned(),
        description: None,
        reason: None,
        path: None,
        input,
        turn: vec![],
        once: true,
        words: true,
    }))
}

/// A refusal without words would end OpenCode's turn.
fn reject(message: &str) -> Value {
    json!({"reply":"reject","message":message})
}

pub(super) fn refusal() -> Value {
    reject("Ruca could not show this request to the user, so it was refused.")
}

pub(super) fn decision(request: &Value, answer: &Answer) -> Value {
    let wants = read(request).ok();
    match (wants.filter(|wants| wants.said(answer).is_some()), answer) {
        (Some(Wants::Questions(asked)), Answer::Picked(picked)) => {
            let answers = asked.iter().zip(picked);
            let answers: Vec<_> = answers.map(|(asked, picked)| asked.said(picked)).collect();
            json!({"answers":answers})
        }
        (Some(_), Answer::Once) => json!({"reply":"once"}),
        // OpenCode puts them after "The user rejected … with the following feedback: ".
        (Some(_), Answer::Deny(Some(words))) if !words.trim().is_empty() => reject(words),
        _ => reject("The user denied this action."),
    }
}

/// The requests Ruca itself allowed.
type Allowed = Arc<Mutex<HashSet<String>>>;

/// Follows the server's events for the desk that waits for the answers.
pub(in crate::chat) struct Asker {
    said: Sender<Said>,
    /// The chat's session, then those of its subagents.
    sessions: Vec<String>,
    /// What each call under way would do.
    calls: HashMap<String, Value>,
    /// Requests whose call is not known yet.
    held: Vec<(Instant, Value)>,
    /// The requests of subagents that were passed on, with their sessions.
    passed: Vec<(Value, Value)>,
    allowed: Allowed,
}

impl Asker {
    pub fn start(store: Store, turn: (Uuid, Uuid), session: &str, api: Api) -> Self {
        let (said, frames) = mpsc::channel();
        let allowed = Allowed::default();
        let input = Box::new(Replies {
            api,
            allowed: allowed.clone(),
        });
        thread::spawn(move || Desk::new(store, turn, Provider::OpenCode, input).run(&frames));
        Self {
            said,
            sessions: vec![session.to_owned()],
            calls: HashMap::new(),
            held: vec![],
            passed: vec![],
            allowed,
        }
    }

    pub fn known(&self, id: &Value) -> bool {
        self.sessions.iter().any(|session| *id == **session)
    }

    pub fn observe(&mut self, event: &Value) -> io::Result<()> {
        let told = &event["properties"];
        match event["type"].as_str().unwrap_or_default() {
            "session.created" if self.known(&told["info"]["parentID"]) => {
                self.sessions.extend(text(&told["info"]["id"]));
            }
            "message.part.updated" if told["part"]["type"] == "tool" => {
                let (part, state) = (&told["part"], &told["part"]["state"]);
                let child = &state["metadata"]["sessionId"];
                // A subagent that goes on with an earlier session creates none.
                if part["tool"] == "task" && self.known(&part["sessionID"]) && !self.known(child) {
                    self.sessions.extend(text(child));
                }
                let id = call_id(part);
                match state["status"].as_str() {
                    Some("running") => {
                        let call = json!({"tool":part["tool"],"input":state["input"]});
                        self.calls.insert(id, call);
                        self.release();
                    }
                    Some("completed" | "error") => {
                        self.calls.remove(&id);
                    }
                    _ => {}
                }
            }
            "server.heartbeat" => self.release(),
            kind @ (METHOD | QUESTION) => {
                let id = text(&told["id"]).filter(|id| {
                    id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                });
                if id.is_none() {
                    return Err(invalid(
                        "OpenCode sent a request that cannot be answered, so the turn was ended",
                    ));
                }
                let mut request = json!({"method":kind,"params":told});
                if !self.known(&told["sessionID"]) {
                    request["foreign"] = true.into();
                } else if told["sessionID"] != *self.sessions[0] {
                    request["agent_id"] = told["sessionID"].clone();
                }
                self.held.push((Instant::now(), request));
                self.release();
            }
            "permission.replied" => {
                let id = &told["requestID"];
                let mine = |allowed: &HashSet<String>| allowed.iter().any(|mine| *id == **mine);
                if told["reply"] != "reject"
                    && !mine(&self.allowed.lock().unwrap_or_else(PoisonError::into_inner))
                {
                    return Err(invalid(
                        "Something other than you allowed what OpenCode asked, so Ruca ended the turn. If a plugin of yours answers for you, allow it in OpenCode's own settings instead",
                    ));
                }
                self.held
                    .retain(|(_, request)| request["params"]["id"] != *id);
                let _ = self.said.send(Said::Withdrawn(id.clone()));
            }
            // OpenCode does not take back what a subagent asked that was stopped.
            "session.idle" if self.known(&told["sessionID"]) => {
                let of = &told["sessionID"];
                self.held
                    .retain(|(_, request)| request["params"]["sessionID"] != *of);
                for (_, id) in self.passed.extract_if(.., |(session, _)| session == of) {
                    let _ = self.said.send(Said::Withdrawn(id));
                }
            }
            "question.replied" | "question.rejected" => {
                let _ = self.said.send(Said::Withdrawn(told["requestID"].clone()));
            }
            // It would wait for an answer that never comes.
            kind if kind.ends_with(".asked") => {
                return Err(invalid(
                    "OpenCode asked in a way this version of Ruca does not know, so the turn was ended",
                ));
            }
            _ => {}
        }
        Ok(())
    }

    /// Passes on the requests whose call is known by now, or was never told.
    fn release(&mut self) {
        for (since, mut request) in std::mem::take(&mut self.held) {
            let of = &request["params"]["tool"];
            let call = self.calls.get(&call_id(of));
            let waits = request["method"] == METHOD && request["foreign"].is_null();
            if waits && !of.is_null() && call.is_none() && since.elapsed() < LATE {
                self.held.push((since, request));
                continue;
            }
            request["call"] = call.cloned().unwrap_or_default();
            let id = request["params"]["id"].clone();
            if !request["agent_id"].is_null() {
                self.passed.push((request["agent_id"].clone(), id.clone()));
            }
            // It fails only once the turn is over.
            let _ = self.said.send(Said::Asked(id, request));
        }
    }
}

/// A model may use the id of a call again in another message.
fn call_id(told: &Value) -> String {
    format!("{} {}", told["messageID"], told["callID"])
}

/// Takes the desk's answers to the server.
struct Replies {
    api: Api,
    allowed: Allowed,
}

impl Write for Replies {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let frame: Value = serde_json::from_slice(line)?;
        if let Some(subagent) = frame["stop"].as_str() {
            return self.api.stop(subagent).map(|()| line.len());
        }
        let (id, reply) = (frame["id"].as_str().unwrap_or_default(), &frame["result"]);
        if reply["reply"] == "once" {
            let mut allowed = self.allowed.lock().unwrap_or_else(PoisonError::into_inner);
            allowed.insert(id.to_owned());
        }
        self.api.answer(id, reply);
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
