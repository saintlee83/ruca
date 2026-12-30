//! What Codex asks in a turn over its app-server: to run a command, to change files, for more
//! permissions, its questions, and what its MCP servers ask for. A request is kept as `method`,
//! `params` and, for a file change, the `changes` its item named, or for a tool of an MCP server
//! the `call`. A yes grants only what the card shows, and only for this once or
//! for the turn: what Codex offers for the whole session or for good is not taken. The desk that
//! waits for the answers also sends the user's messages into the turn, and serves the agents of
//! `asks/acp.rs` and `asks/opencode.rs`.
use super::*;
use crate::chat::{images::ImageFiles, subagents::stops};
use std::collections::HashMap;

const COMMAND: &str = "item/commandExecution/requestApproval";
const FILES: &str = "item/fileChange/requestApproval";
const PERMISSIONS: &str = "item/permissions/requestApproval";
const QUESTIONS: &str = "item/tool/requestUserInput";
const ELICITATION: &str = "mcpServer/elicitation/request";
const MCP_CALL: &str = "mcp_tool_call";

/// Fields that grant nothing with the answers given here.
const PLAIN: [&str; 12] = [
    "threadId",
    "turnId",
    "itemId",
    "startedAtMs",
    "approvalId",
    "kind",
    "reason",
    "commandActions",
    "proposedExecpolicyAmendment",
    "proposedNetworkPolicyAmendments",
    "availableDecisions",
    "cwd",
];

pub(super) fn asked(request: &Value) -> bool {
    request["method"].is_string()
}

/// Whether the agent's own form of a no has no room for words. OpenCode's has.
pub(super) fn hears_apart(request: &Value) -> bool {
    asked(request) && request["method"] != opencode::METHOD
}

/// Reads a request, or says why it is refused.
pub(super) fn read(request: &Value) -> Result<Wants, &'static str> {
    match request["method"].as_str() {
        Some(acp::METHOD) => return acp::read(request),
        Some(opencode::METHOD | opencode::QUESTION) => return opencode::read(request),
        _ => {}
    }
    let request = &for_review(request);
    let params = &request["params"];
    let mut input = Vec::new();
    let mut turn = Vec::new();
    let mut known = PLAIN.to_vec();
    let name = match request["method"].as_str() {
        Some(COMMAND) => {
            known.extend(["command", "networkApprovalContext", "additionalPermissions"]);
            let offered = &params["availableDecisions"];
            let once = offered
                .as_array()
                .is_none_or(|all| all.iter().any(|decision| decision == "accept"));
            if !once {
                return Err("it cannot be allowed for one time only");
            }
            let network = &params["networkApprovalContext"];
            let command = text(&params["command"]);
            let name = match params["kind"].as_str() {
                None | Some("command") if !network.is_null() => "network access",
                None | Some("command") => "this command",
                Some("writeStdin") => "input to a running terminal",
                Some(_) => return Err("Ruca does not know this kind of command"),
            };
            if command.is_none() && network.is_null() {
                return Err("it does not say which command would run");
            }
            input.extend(command.map(|command| ("command".to_owned(), command)));
            if !network.is_null() {
                input.push(("network".to_owned(), network_said(network)));
            }
            let more = permissions(&params["additionalPermissions"]);
            if !more.is_empty() {
                input.push(("also allows".to_owned(), more.join("\n")));
            }
            name
        }
        Some(FILES) => {
            known.push("grantRoot");
            if !params["grantRoot"].is_null() {
                return Err("it would also allow later changes in a whole folder");
            }
            input = changes(&request["changes"])
                .ok_or("Codex did not say which files would change, and how")?;
            "these file changes"
        }
        Some(PERMISSIONS) => {
            known.push("permissions");
            turn = permissions(&params["permissions"]);
            if turn.is_empty() {
                return Err("it does not say which permissions it needs");
            }
            input.push(("permissions".to_owned(), turn.join("\n")));
            "more permissions"
        }
        Some(QUESTIONS) => return questions(&params["questions"]),
        Some(ELICITATION) => return elicitation(request),
        _ => return Err("Ruca does not know this kind of request"),
    };
    if let Some(cwd) = text(&params["cwd"]) {
        input.push(("directory".to_owned(), cwd));
    }
    // A field of a later version is shown as it is.
    let rest = params.as_object().into_iter().flatten();
    let rest = rest.filter(|(key, value)| !known.contains(&key.as_str()) && !value.is_null());
    let rest = rest.filter(|(key, value)| *key != "environmentId" || *value != "local");
    input.extend(rest.map(|(key, value)| (key.clone(), value.to_string())));
    Ok(Wants::Tool(Tool {
        title: None,
        name: name.to_owned(),
        description: None,
        reason: text(&params["reason"]),
        path: None,
        input,
        once: turn.is_empty(),
        turn,
        words: true,
    }))
}

/// A server's own request, or Codex's for leave to call one of the server's tools. A server can
/// claim to be the second, so that one is read from the call Codex announced.
fn elicitation(request: &Value) -> Result<Wants, &'static str> {
    let (params, about) = (&request["params"], &request["params"]["_meta"]);
    let fields = params["requestedSchema"]["properties"].as_object();
    match &about["codex_approval_kind"] {
        Value::Null => return form::read(&params["serverName"], params),
        kind if kind != MCP_CALL => return Err("Ruca does not know this kind of request"),
        _ if params["mode"] == "url" || fields.is_some_and(|fields| !fields.is_empty()) => {
            return form::read(&params["serverName"], params);
        }
        _ => {}
    }
    let call = &request["call"];
    let (Some(server), Some(tool)) = (text(&call["server"]), text(&call["tool"])) else {
        return Err("it asks for a tool of an MCP server that Codex did not say it would use");
    };
    let mut input = match &call["arguments"] {
        Value::Null => vec![],
        Value::Object(given) => arguments(given),
        other => vec![("input".to_owned(), other.to_string())],
    };
    let said = text(&about["tool_description"]);
    input.extend(said.map(|said| ("the server says of this tool".to_owned(), said)));
    // A field of a later version is shown as it is.
    let known = [
        "codex_approval_kind",
        "persist",
        "tool_name",
        "tool_title",
        "tool_description",
        "tool_annotations",
        "tool_params",
        "tool_params_display",
    ];
    let rest = about.as_object().into_iter().flatten();
    let rest = rest.filter(|(key, value)| !known.contains(&key.as_str()) && !value.is_null());
    input.extend(rest.map(|(key, value)| (key.clone(), value.to_string())));
    Ok(Wants::Tool(Tool {
        title: None,
        name: format!("{tool} of the MCP server {server}"),
        description: None,
        reason: None,
        path: None,
        input,
        turn: vec![],
        once: true,
        words: true,
    }))
}

fn network_said(context: &Value) -> String {
    let parts = (context["protocol"].as_str(), context["host"].as_str());
    match (parts, context.as_object().map(Map::len)) {
        ((Some(protocol), Some(host)), Some(2)) => format!("{host} ({protocol})"),
        _ => context.to_string(),
    }
}

/// Each permission of a profile on a line, in Codex's own form where this version has no words.
fn permissions(profile: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    let mut add = |line: String| {
        if !lines.contains(&line) {
            lines.push(line);
        }
    };
    let Some(profile) = profile.as_object() else {
        if !profile.is_null() {
            add(profile.to_string());
        }
        return lines;
    };
    for (key, value) in profile.iter().filter(|(_, value)| !value.is_null()) {
        let files = value.as_object().filter(|_| key == "fileSystem");
        if key == "network" && *value == json!({"enabled":true}) {
            add("network access".to_owned());
        } else if let Some(files) = files {
            for (key, value) in files.iter().filter(|(_, value)| !value.is_null()) {
                match (key.as_str(), value.as_array()) {
                    ("read" | "write", Some(paths)) => {
                        for path in paths {
                            let said = path.as_str().map_or(path.to_string(), str::to_owned);
                            add(format!("{key} {said}"));
                        }
                    }
                    ("entries", Some(entries)) => entries.iter().for_each(|entry| {
                        add(entry_said(entry).unwrap_or_else(|| entry.to_string()));
                    }),
                    _ => add(format!("{key}: {value}")),
                }
            }
        } else {
            add(format!("{key}: {value}"));
        }
    }
    lines
}

fn entry_said(entry: &Value) -> Option<String> {
    let path = match entry["path"]["type"].as_str()? {
        "path" => entry["path"]["path"].as_str(),
        "glob_pattern" => entry["path"]["pattern"].as_str(),
        _ => None,
    };
    Some(format!("{} {}", entry["access"].as_str()?, path?))
}

/// The files first, so that a long diff does not hide the next one.
fn changes(all: &Value) -> Option<Vec<(String, String)>> {
    let all = all.as_array().filter(|all| !all.is_empty())?;
    let mut rows = Vec::new();
    for change in all {
        let path = text(&change["path"])?;
        let kind = change["kind"]["type"].as_str()?;
        let said = match &change["kind"]["move_path"] {
            Value::Null => format!("{kind} {path}"),
            to => format!("{kind} {path} → {}", to.as_str()?),
        };
        let diff = change["diff"].as_str()?;
        rows.push((
            said,
            if diff.is_empty() { "(empty)" } else { diff }.to_owned(),
        ));
    }
    if rows.len() > 1 {
        let files: Vec<_> = rows.iter().map(|(said, _)| said.as_str()).collect();
        rows.insert(0, ("files".to_owned(), files.join("\n")));
    }
    Some(rows)
}

fn questions(asked: &Value) -> Result<Wants, &'static str> {
    const UNREADABLE: &str = "Ruca could not read its questions";
    let all = asked.as_array().ok_or(UNREADABLE)?;
    if all.iter().any(|question| question["isSecret"] != false) {
        return Err("it asks for a secret, which Ruca would keep in the conversation");
    }
    let ids: Option<BTreeSet<_>> = all.iter().map(|q| text(&q["id"])).collect();
    if ids.is_none_or(|ids| ids.len() != all.len()) {
        return Err(UNREADABLE);
    }
    super::questions(&json!({"questions":asked}))
        .map(Wants::Questions)
        .ok_or(UNREADABLE)
}

/// What Codex is told instead of a yes. It goes on with the turn. In Full access it asks nothing
/// of what a mode decides, and gets this at once for anything else, as `exec` waits for nobody too.
pub(super) fn refusal(request: &Value) -> Value {
    match request["method"].as_str() {
        Some(COMMAND | FILES) => json!({"decision":"decline"}),
        Some(PERMISSIONS) => json!({"permissions":{},"scope":"turn"}),
        Some(QUESTIONS) => json!({"answers":{}}),
        Some(acp::METHOD) => acp::refusal(request),
        Some(opencode::METHOD | opencode::QUESTION) => opencode::refusal(),
        Some(ELICITATION) => json!({"action":"decline","content":null,"_meta":null}),
        _ => json!({"error":{"code":-32601,"message":"Ruca does not support this request"}}),
    }
}

/// What Codex is told. Only an answer this request offers grants anything.
pub(super) fn decision(request: &Value, answer: &Answer) -> Value {
    if request["method"] == acp::METHOD {
        return acp::decision(request, answer);
    }
    if request["method"] == opencode::METHOD || request["method"] == opencode::QUESTION {
        return opencode::decision(request, answer);
    }
    let wants = read(request).ok();
    let Some(wants) = wants.filter(|wants| wants.said(answer).is_some()) else {
        return refusal(request);
    };
    match (wants, answer) {
        (wants @ (Wants::Form(_) | Wants::Page(_)), answer) => form::reply(&wants, answer),
        (Wants::Tool(_), Answer::Once) if request["method"] == ELICITATION => {
            json!({"action":"accept","content":null,"_meta":null})
        }
        (Wants::Tool(_), Answer::Once) => json!({"decision":"accept"}),
        (Wants::Tool(_), Answer::Turn) => {
            let mut granted = request["params"]["permissions"].clone();
            if let Some(granted) = granted.as_object_mut() {
                granted.retain(|_, value| !value.is_null());
            }
            json!({"permissions":granted,"scope":"turn"})
        }
        (Wants::Questions(asked), Answer::Picked(picked)) => {
            let mut answers = Map::new();
            for (index, (question, picked)) in asked.iter().zip(picked).enumerate() {
                let said = question.said(picked);
                if let Some(id) = request["params"]["questions"][index]["id"].as_str()
                    && !said.is_empty()
                {
                    answers.insert(id.to_owned(), json!({"answers":said}));
                }
            }
            json!({"answers":answers})
        }
        _ => refusal(request),
    }
}

fn respond(id: &Value, reply: &Value) -> Value {
    match &reply["error"] {
        Value::Null => json!({"id":id,"result":reply}),
        error => json!({"id":id,"error":error}),
    }
}

/// The server's input, held open until the turn ends.
pub(in crate::chat) struct Asker {
    said: Sender<Said>,
    thread: String,
    /// Whether the turn may ask the user. If not, no request waits for one.
    asks: bool,
    /// What each file change under way would do, by its thread and item.
    changes: HashMap<(String, String), Value>,
    /// The calls of MCP servers' tools under way, by the same.
    calls: HashMap<(String, String), Value>,
    /// What servers asked during their calls: the request, its thread and its server.
    asked: Vec<(Value, String, Value)>,
}

pub(super) enum Said {
    Asked(Value, Value),
    Withdrawn(Value),
    /// To the agent, as it is.
    Write(Value),
    /// Codex's turn runs and takes messages from now on: `turn/steer` without the message.
    Began(Value),
    /// The turn a subagent's thread runs now: `turn/interrupt` for it.
    Inside(Value),
    /// Codex's answer to that.
    Stopped(Value),
    /// The turn ended, and Codex is to begin another for its goal.
    Rests,
}

/// How long Codex may take for that, as in `exec`. It can decline without a word.
const NEXT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

impl Asker {
    /// Sends `start`, then the answers. The thread gives back whether `start` was sent.
    pub fn start(
        store: Store,
        turn: (Uuid, Uuid),
        (thread, asks): (String, bool),
        input: ChildStdin,
        start: Value,
    ) -> (Self, JoinHandle<io::Result<()>>) {
        let (said, frames) = mpsc::channel();
        let work = move || {
            let mut desk = Desk::new(store, turn, Provider::Codex, Box::new(input));
            let sent = desk.write(&start);
            desk.run(&frames);
            sent
        };
        let asker = Self {
            said,
            thread,
            asks,
            changes: HashMap::new(),
            calls: HashMap::new(),
            asked: vec![],
        };
        (asker, thread::spawn(work))
    }

    pub fn rests(&self) {
        let _ = self.said.send(Said::Rests);
    }

    /// Whether the frame was a request to the user, or the end of one.
    pub fn takes(&mut self, frame: &Value) -> bool {
        let params = &frame["params"];
        let of = |item: &Value| {
            let thread = params["threadId"].as_str().unwrap_or_default();
            (
                thread.to_owned(),
                item.as_str().unwrap_or_default().to_owned(),
            )
        };
        let said = match (frame["method"].as_str(), &frame["id"]) {
            (Some("serverRequest/resolved"), _) => Said::Withdrawn(params["requestId"].clone()),
            (Some("turn/started"), _) if params["threadId"] == self.thread => {
                let turn = json!({"threadId":self.thread,"expectedTurnId":params["turn"]["id"]});
                let _ = self.said.send(Said::Began(turn));
                return false;
            }
            (Some("turn/started"), _) => {
                let turn = json!({"threadId":params["threadId"],"turnId":params["turn"]["id"]});
                let _ = self.said.send(Said::Inside(turn));
                return false;
            }
            (None, _) if stops::answers(&frame["id"]) => Said::Stopped(frame.clone()),
            (Some("item/started"), _) if params["item"]["type"] == "fileChange" => {
                let item = &params["item"];
                self.changes
                    .insert(of(&item["id"]), item["changes"].clone());
                return false;
            }
            (Some("item/fileChange/patchUpdated"), _) => {
                self.changes
                    .insert(of(&params["itemId"]), params["changes"].clone());
                return false;
            }
            (Some("item/started"), _) if params["item"]["type"] == "mcpToolCall" => {
                let item = &params["item"];
                self.calls.insert(of(&item["id"]), item.clone());
                return false;
            }
            (Some("item/completed"), _) => {
                let at = of(&params["item"]["id"]);
                self.changes.remove(&at);
                if let Some(call) = self.calls.remove(&at) {
                    self.over(&at.0, &call["server"]);
                }
                return false;
            }
            (Some(_), id) if !id.is_null() && !self.asks => {
                Said::Write(respond(id, &refusal(frame)))
            }
            (Some(method), id) if !id.is_null() => {
                let mut request = json!({"method":method,"params":params});
                if method == FILES {
                    let changes = self.changes.get(&of(&params["itemId"]));
                    request["changes"] = changes.cloned().unwrap_or_default();
                } else if method == ELICITATION {
                    let (thread, _) = of(&Value::Null);
                    self.elicited(id, thread, &mut request);
                }
                if params["threadId"]
                    .as_str()
                    .is_some_and(|id| id != self.thread)
                {
                    request["agent_id"] = params["threadId"].clone();
                }
                Said::Asked(id.clone(), request)
            }
            _ => return false,
        };
        // It fails only once the server's input is gone, which its reader sees too.
        let _ = self.said.send(said);
        true
    }
}

impl Asker {
    fn elicited(&mut self, id: &Value, thread: String, request: &mut Value) {
        let (server, about) = (
            &request["params"]["serverName"],
            &request["params"]["_meta"],
        );
        let calls = self.calls.iter().filter(|((of, _), _)| *of == thread);
        let mut calls = calls
            .map(|(_, call)| call)
            .filter(|call| call["server"] == *server)
            .peekable();
        let during = calls.peek().is_some();
        let given = |arguments: &Value| match arguments {
            Value::Null => json!({}),
            arguments => arguments.clone(),
        };
        let call = calls.find(|call| {
            call["tool"] == about["tool_name"]
                && given(&call["arguments"]) == given(&about["tool_params"])
        });
        let call = call
            .filter(|_| about["codex_approval_kind"] == MCP_CALL)
            .map(|call| json!({"server":server,"tool":call["tool"],"arguments":call["arguments"]}));
        if during {
            self.asked.push((id.clone(), thread, server.clone()));
        }
        if let Some(call) = call {
            request["call"] = call;
        }
    }

    /// Codex does not tell when a server takes back what it asked. Once the last call to the
    /// server has ended, nobody waits for the answer.
    fn over(&mut self, thread: &str, server: &Value) {
        let mut calls = self.calls.iter();
        if calls.any(|((of, _), call)| of == thread && call["server"] == *server) {
            return;
        }
        let gone = |(_, of, by): &mut (Value, String, Value)| of == thread && by == server;
        for (id, ..) in self.asked.extract_if(.., gone) {
            let _ = self.said.send(Said::Withdrawn(id));
        }
    }
}

struct Waiting {
    id: Value,
    item: Uuid,
    request: Value,
}

pub(super) struct Desk {
    store: Store,
    /// The chat and the turn's session.
    turn: (Uuid, Uuid),
    provider: Provider,
    input: Box<dyn Write + Send>,
    waiting: Vec<Waiting>,
    /// What [`Said::Began`] brought.
    steer: Option<Value>,
    /// What [`Said::Inside`] brought, the latest of each thread.
    inside: HashMap<String, Value>,
    /// The pictures of the messages sent into the turn, kept until it is over.
    pictures: Vec<ImageFiles>,
}

impl Desk {
    pub fn new(
        store: Store,
        turn: (Uuid, Uuid),
        provider: Provider,
        input: Box<dyn Write + Send>,
    ) -> Self {
        Self {
            store,
            turn,
            provider,
            input,
            waiting: vec![],
            steer: None,
            inside: HashMap::new(),
            pictures: vec![],
        }
    }

    pub fn run(&mut self, frames: &Receiver<Said>) {
        let mut chats = None;
        let mut rests: Option<Instant> = None;
        // With its input the server ends too.
        while rests.is_none_or(|since| since.elapsed() < NEXT) {
            // OpenCode's turn takes requests to stop a subagent from its start.
            let polls = self.steer.is_some() || self.provider == Provider::OpenCode;
            let said = if self.waiting.is_empty() && !polls {
                frames.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                frames.recv_timeout(POLL)
            };
            if chats.is_none() {
                chats = self.store.chats().ok();
            }
            match said {
                Ok(Said::Write(frame)) => {
                    let _ = self.write(&frame);
                }
                Ok(Said::Rests) => rests = Some(Instant::now()),
                Ok(Said::Began(turn)) => {
                    rests = None;
                    if let Some(chats) = &chats {
                        let _ = chats.open_steers(self.turn.1, false);
                    }
                    self.steer = Some(turn);
                }
                Ok(Said::Inside(turn)) => {
                    let thread = turn["threadId"].as_str().unwrap_or_default();
                    self.inside.insert(thread.to_owned(), turn);
                }
                Ok(Said::Stopped(answer)) => {
                    // A yes comes before the subagent's end.
                    if let (Some(chats), Some(why)) = (&chats, answer["error"]["message"].as_str())
                    {
                        self.not_stopped(chats, &answer["id"], why);
                    }
                }
                Ok(Said::Withdrawn(id)) => {
                    if let Some(at) = self.waiting.iter().position(|asked| asked.id == id) {
                        let gone = self.waiting.remove(at);
                        if let Some(chats) = &chats {
                            let _ = chats.close_ask(gone.item);
                        }
                        // These settled it themselves; the others wait for an answer still.
                        if !matches!(self.provider, Provider::Codex | Provider::OpenCode) {
                            let _ = self.respond(&gone.id, &acp::cancelled());
                        }
                    }
                }
                // Asked again, it keeps the card it has.
                Ok(Said::Asked(id, _)) if self.waiting.iter().any(|asked| asked.id == id) => {}
                Ok(Said::Asked(id, request)) => match self.open(chats.as_ref(), &request) {
                    Ok(item) => self.waiting.push(Waiting { id, item, request }),
                    Err(why) => {
                        // A refusal has no words for Codex, so the user reads them.
                        if let Some(chats) = &chats {
                            let _ = chats.note_refused(self.turn, self.provider, why);
                        }
                        let _ = self.respond(&id, &refusal(&request));
                    }
                },
                Err(RecvTimeoutError::Timeout) => {}
                // The turn is over: the server withdraws what still waits.
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let Some(chats) = &chats else { continue };
            self.steer(chats);
            if let Ok(Some((id, subagent))) = chats.take_subagent_stop(self.turn.1)
                && self.stop(&id, &subagent).is_err()
            {
                self.not_stopped(chats, &id.into(), "");
            }
            for asked in std::mem::take(&mut self.waiting) {
                // A failed read is tried again: it is no answer.
                match chats.take_answer(asked.item, &asked.request) {
                    Ok(None) | Err(_) => self.waiting.push(asked),
                    Ok(Some(decision)) => {
                        // What the user said with a no goes first: Codex hands both to the model
                        // at once, and would break off a reply it had begun without them.
                        while self.steer(chats) {}
                        let _ = self.respond(&asked.id, &decision);
                    }
                }
            }
        }
        if let Some(chats) = chats.filter(|_| self.steer.is_some()) {
            // Should it fail, the end of the turn does the same.
            let _ = chats.close_steers(self.turn.1);
        }
    }

    /// Writes the next message the user sent into the turn. Codex names it by its id once the
    /// model gets it, or refuses it. False when there is none, or it could not be written.
    fn steer(&mut self, chats: &Chats) -> bool {
        let Some(mut params) = self.steer.clone() else {
            return false;
        };
        let Ok(Some(message)) = chats.take_steer(self.turn.1) else {
            return false;
        };
        let id = message.id.to_string();
        let Ok((input, pictures)) = chats.steer_input(self.turn, &message) else {
            let _ = chats.return_steer(self.turn.1, &id);
            return false;
        };
        self.pictures.extend(pictures);
        params["clientUserMessageId"] = id.as_str().into();
        params["input"] = input;
        self.write(&json!({"id":id,"method":"turn/steer","params":params}))
            .is_ok()
    }

    fn stop(&mut self, id: &str, subagent: &str) -> io::Result<()> {
        if self.provider == Provider::OpenCode {
            return self.write(&json!({"id":id,"stop":subagent}));
        }
        let turn = self.inside.get(subagent).cloned();
        let turn = turn.ok_or_else(|| invalid("it has not begun"))?;
        self.write(&json!({"id":id,"method":"turn/interrupt","params":turn}))?;
        // The commands it runs would go on.
        self.write(&json!({"id":format!("{id} commands"),
            "method":"thread/backgroundTerminals/clean","params":{"threadId":subagent}}))
    }

    fn not_stopped(&self, chats: &Chats, id: &Value, why: &str) {
        let answer = json!({"request_id":id,"error":why});
        let _ = chats.subagent_stop_answered(self.turn.1, self.provider, &answer);
    }

    fn respond(&mut self, id: &Value, reply: &Value) -> io::Result<()> {
        let mut frame = respond(id, reply);
        if self.provider != Provider::Codex {
            frame["jsonrpc"] = "2.0".into();
        }
        self.write(&frame)
    }

    fn write(&mut self, frame: &Value) -> io::Result<()> {
        self.input.write_all(format!("{frame}\n").as_bytes())?;
        self.input.flush()
    }

    fn open(&self, chats: Option<&Chats>, request: &Value) -> Result<Uuid, &'static str> {
        let wants = read(request)?;
        if self.waiting.len() >= MOST_WAITING {
            return Err("too many requests wait for you already");
        }
        let body = request.to_string();
        if body.len() > REQUEST_LIMIT {
            return Err("it is too long to show in full");
        }
        const UNSHOWN: &str = "Ruca could not show it";
        let chats = chats.ok_or(UNSHOWN)?;
        chats.add_ask(self.turn, &wants, &body).map_err(|_| UNSHOWN)
    }
}

impl Chats {
    pub(super) fn note_refused(
        &self,
        turn: (Uuid, Uuid),
        provider: Provider,
        why: &str,
    ) -> io::Result<()> {
        let agent = match provider {
            Provider::Claude => "Claude",
            Provider::Copilot => "Copilot",
            Provider::Gemini => "Gemini",
            Provider::OpenCode => "OpenCode",
            _ => "Codex",
        };
        self.note(turn, &format!("Ruca refused a request from {agent}: {why}"))
    }

    /// A row under the turn, beside what became of its requests.
    pub(in crate::chat) fn note(&self, turn: (Uuid, Uuid), said: &str) -> io::Result<()> {
        self.db
            .execute(
                "INSERT INTO chat_asks(item,chat,session,created,label,state,said)
                 VALUES(?,?,?,?,'','done',?)",
                params![
                    Uuid::new_v4().to_string(),
                    turn.0.to_string(),
                    turn.1.to_string(),
                    now(),
                    said
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
