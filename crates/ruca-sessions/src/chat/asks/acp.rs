//! What an agent that speaks the Agent Client Protocol asks before it uses a tool: Copilot and
//! Gemini. A request is kept as its `method` and `params`, with what the call told about itself
//! before. A yes is its `allow_once`. What it offers as `allow_always` is not taken, since nothing
//! says how far that reaches.
use super::codex::{Desk, Said};
use super::*;
use crate::chat::{copilot, edits};
use std::collections::HashMap;

pub(super) const METHOD: &str = "session/request_permission";
/// What a call says of itself. An update leaves out what did not change.
const TOLD: [&str; 5] = ["title", "kind", "rawInput", "locations", "content"];

/// The most calls whose words are kept at once. One more is asked for with what its request says.
const CALLS: usize = 256;

/// The one answer that allows this call and nothing later.
fn once(params: &Value) -> Option<&str> {
    let all = params["options"].as_array()?;
    let mut allow = all.iter().filter(|option| option["kind"] == "allow_once");
    let id = &allow.next()?["optionId"];
    let clear = allow.next().is_none()
        && all
            .iter()
            .filter(|option| option["optionId"] == *id)
            .count()
            == 1;
    id.as_str().filter(|_| clear)
}

/// Reads a request, or says why it is refused.
pub(super) fn read(request: &Value) -> Result<Wants, &'static str> {
    let request = &for_review(request);
    let (params, call) = (&request["params"], &request["params"]["toolCall"]);
    if request["foreign"] == true {
        return Err("it came from another session");
    }
    if once(params).is_none() {
        return Err("it does not offer one clear way to allow it for one time only");
    }
    let title = text(&call["title"]);
    let mut input = Vec::new();
    match &call["rawInput"] {
        Value::Null => {}
        Value::Object(raw) => {
            let mut raw = raw.clone();
            if raw.get("commands") == Some(&json!([raw.get("command")])) {
                raw.remove("commands");
            }
            input = arguments(&raw);
        }
        raw => input.extend(
            text(raw)
                .or_else(|| (!raw.is_string()).then(|| raw.to_string()))
                .map(|raw| ("input".to_owned(), raw)),
        ),
    }
    for place in call["locations"].as_array().into_iter().flatten() {
        let path = text(&place["path"]).unwrap_or_else(|| place.to_string());
        if !input.iter().any(|(_, value)| *value == path) {
            input.push(("path".to_owned(), path));
        }
    }
    for part in call["content"].as_array().into_iter().flatten() {
        input.extend(shown(part).filter(|(_, value)| title.as_ref() != Some(value)));
    }
    if title.is_none() && input.is_empty() {
        return Err("it does not say what would be done");
    }
    let bare = input.is_empty();
    // Gemini names an MCP tool's server only here.
    let server = &call["_meta"]["gemini-cli"]["mcp"]["server_name"];
    input.extend(text(server).map(|name| ("server".to_owned(), name)));
    // The request can name a server's tool without its server, where the call did not.
    input.extend(text(&request["announced"]).map(|name| ("tool".to_owned(), name)));
    // A field of a later version is shown as it is.
    let known = [
        "sessionId",
        "toolCall",
        "options",
        "_meta",
        "toolCallId",
        "status",
        "rawOutput",
    ];
    for (key, value) in [params, call]
        .into_iter()
        .filter_map(Value::as_object)
        .flatten()
    {
        if !known.contains(&&**key) && !TOLD.contains(&&**key) && !value.is_null() {
            input.push((key.clone(), value.to_string()));
        }
    }
    let name = match call["kind"].as_str() {
        Some("execute") => "this command",
        Some("edit") => "this file change",
        Some("delete") => "this deletion",
        Some("move") => "this move",
        Some("read") => "this read",
        Some("search") => "this search",
        Some("fetch") => "this web request",
        _ => "this action",
    };
    Ok(Wants::Tool(Tool {
        title: None,
        name: name.to_owned(),
        description: title,
        reason: bare.then(|| "the agent gave no more details than this".to_owned()),
        path: None,
        input,
        turn: vec![],
        once: true,
        words: true,
    }))
}

fn shown(part: &Value) -> Option<(String, String)> {
    let path = part["path"].as_str().filter(|_| part["type"] == "diff");
    Some(match (path, part["newText"].as_str()) {
        (Some(path), Some(new)) => {
            let (kind, old) = match part["oldText"].as_str() {
                Some(old) => ("change", old),
                None => ("write", ""),
            };
            let diff = match edits::rewritten(old, new) {
                diff if diff.is_empty() => "(no line changes, at most their endings)".to_owned(),
                diff => diff,
            };
            (format!("{kind} {path}"), diff)
        }
        _ if part["content"]["type"] == "text" => {
            ("details".to_owned(), text(&part["content"]["text"])?)
        }
        _ => ("details".to_owned(), part.to_string()),
    })
}

/// What the agent is told instead of a yes. Copilot goes on with its turn only after a refusal it
/// offered itself.
pub(super) fn refusal(request: &Value) -> Value {
    if request["foreign"] == true {
        return cancelled();
    }
    json!({"outcome":copilot::refusal(&request["params"])})
}

pub(super) fn cancelled() -> Value {
    json!({"outcome":{"outcome":"cancelled"}})
}

pub(super) fn decision(request: &Value, answer: &Answer) -> Value {
    match once(&request["params"]) {
        Some(id) if *answer == Answer::Once && read(request).is_ok() => {
            json!({"outcome":{"outcome":"selected","optionId":id}})
        }
        _ => refusal(request),
    }
}

/// The agent's input from its prompt on, held open until the turn ends.
pub(in crate::chat) struct Asker {
    said: Sender<Said>,
    session: String,
    /// What each call that has not ended told, by its id.
    calls: HashMap<String, Value>,
}

impl Asker {
    pub fn start(
        store: Store,
        turn: (Uuid, Uuid),
        provider: Provider,
        session: &str,
        input: Box<dyn Write + Send>,
    ) -> Self {
        let (said, frames) = mpsc::channel();
        thread::spawn(move || Desk::new(store, turn, provider, input).run(&frames));
        Self {
            said,
            session: session.to_owned(),
            calls: HashMap::new(),
        }
    }

    /// It fails only once the agent's input is gone, which its reader sees too.
    pub fn send(&self, frame: &Value) {
        let _ = self.said.send(Said::Write(frame.clone()));
    }

    /// Whether the frame was a request to the user, or the end of one.
    pub fn takes(&mut self, frame: &Value) -> bool {
        let params = &frame["params"];
        let said = match (frame["method"].as_str(), frame.get("id")) {
            (Some("session/update"), None) if params["sessionId"] == *self.session => {
                self.follow(&params["update"]);
                return false;
            }
            (Some("$/cancel_request"), None) => Said::Withdrawn(params["requestId"].clone()),
            (Some(METHOD), Some(id)) => Said::Asked(id.clone(), self.request(params)),
            _ => return false,
        };
        let _ = self.said.send(said);
        true
    }

    fn follow(&mut self, update: &Value) {
        let kind = update["sessionUpdate"].as_str();
        let Some(id) = update["toolCallId"].as_str() else {
            return;
        };
        if !matches!(kind, Some("tool_call" | "tool_call_update")) {
            return;
        }
        if matches!(update["status"].as_str(), Some("completed" | "failed")) {
            self.calls.remove(id);
            return;
        }
        if self.calls.len() >= CALLS && !self.calls.contains_key(id) {
            return;
        }
        let call = self.calls.entry(id.to_owned()).or_insert(json!({}));
        for key in TOLD.into_iter().chain(["_meta"]) {
            if !update[key].is_null() {
                call[key] = update[key].clone();
            }
        }
    }

    fn request(&self, params: &Value) -> Value {
        let mut request = json!({"method":METHOD,"params":params});
        if params["sessionId"] != *self.session {
            request["foreign"] = true.into();
            return request;
        }
        let id = params["toolCall"]["toolCallId"].as_str();
        let Some(told) = id.and_then(|id| self.calls.get(id)) else {
            return request;
        };
        let call = &mut request["params"]["toolCall"];
        for key in TOLD {
            if call[key].is_null() && !told[key].is_null() {
                call[key] = told[key].clone();
            }
        }
        if call["title"] != told["title"] {
            request["announced"] = told["title"].clone();
        }
        request["agent_id"] = told["_meta"]["github.com/copilot"]["agentId"].clone();
        request
    }
}

#[cfg(test)]
mod tests;
