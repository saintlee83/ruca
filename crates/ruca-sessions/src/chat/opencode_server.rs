//! An OpenCode 1 turn that can ask the user, over `opencode serve`. One server runs one turn. What
//! it reports is put in the words of `opencode run --format json`, so that all that reads a turn
//! stays the same, and both go on with the same sessions.
use super::{
    Command, Provider, Store, Uuid, asks::opencode::Asker, delegation::Agent, invalid, subagents,
    wire,
};
use reqwest::blocking::{Client, Response};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, BufRead, BufReader, Read},
    path::PathBuf,
    process::{Child, ChildStdout, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

/// It can fetch the user's plugins first.
const OPENING: Duration = Duration::from_secs(60);
/// The server sends a sign of life every ten seconds.
const SILENCE: Duration = Duration::from_secs(60);
const ABORTING: Duration = Duration::from_secs(2);
const LISTENS: &str = "opencode server listening on ";
/// A tool's whole output comes in one line.
const FRAME_LIMIT: usize = 32 * 1024 * 1024;
const REPLY_LIMIT: u64 = 1024 * 1024;
pub(super) const DENIED: &str = "OpenCode ended its turn, as it does when a question is dismissed or one of several requests is denied. It reads your answers with your next message.";

/// Completes the command that starts the server, and gives back its password.
pub(super) fn command(cmd: &mut Command) -> String {
    let password = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    // Given so, both win over what the user's settings say. It takes a free port.
    cmd.args(["serve", "--hostname", "127.0.0.1", "--port", "0"])
        // The question tool otherwise depends on a client name the user may have set.
        .env("OPENCODE_ENABLE_QUESTION_TOOL", "1")
        .env("OPENCODE_SERVER_USERNAME", "opencode")
        .env("OPENCODE_SERVER_PASSWORD", &password);
    password
}

/// A message of the user's with its pictures.
pub(super) fn message(prompt: &str, images: &[PathBuf], model: Option<&str>) -> io::Result<Value> {
    let mut parts = Vec::new();
    for path in images {
        let url = url::Url::from_file_path(path).map_err(|()| invalid("Invalid picture path"))?;
        let png = path.extension().is_some_and(|kind| kind == "png");
        parts.push(json!({"type":"file","url":url.as_str(),
            "filename":path.file_name().unwrap_or_default().to_string_lossy(),
            "mime":if png { "image/png" } else { "image/jpeg" }}));
    }
    parts.push(json!({"type":"text","text":prompt}));
    // These replace what the session denied so far. `opencode run` also denies `question` in the
    // sessions it creates.
    let mut message = json!({"parts":parts,"tools":{"plan_enter":false,"plan_exit":false}});
    if let Some(model) = model {
        let (provider, id) = model.split_once('/').unwrap_or((model, ""));
        message["model"] = json!({"providerID":provider,"modelID":id});
    }
    Ok(message)
}

/// The server's own address, from what it prints. The rest of its output is let go.
fn address(output: ChildStdout) -> io::Result<String> {
    let (send, found) = mpsc::channel();
    thread::spawn(move || {
        let mut output = BufReader::new(output);
        let mut line = Vec::new();
        while let Ok(1..) = output.by_ref().take(4096).read_until(b'\n', &mut line) {
            let said = String::from_utf8_lossy(&line);
            if let Some(address) = said.strip_prefix(LISTENS) {
                let _ = send.send(address.trim().to_owned());
                break;
            }
            line.clear();
        }
        drop(send);
        let _ = io::copy(&mut output, &mut io::sink());
    });
    let found = found
        .recv_timeout(OPENING)
        .map_err(|_| invalid("OpenCode could not start its server, so the message was not sent"))?;
    let port = found.strip_prefix("http://127.0.0.1:");
    if port.is_none_or(|port| port.parse::<u16>().is_err()) {
        return Err(invalid(
            "OpenCode's server does not listen on this computer alone, so the message was not sent",
        ));
    }
    Ok(found)
}

/// The turn's server and session.
#[derive(Clone)]
pub(super) struct Api {
    client: Client,
    address: String,
    password: String,
    session: String,
}

/// Copies a session up to the message `until`, which stays out, or all of it, and gives the ID of the
/// copy. Nothing is sent to a model.
pub(super) fn fork(agent: &Agent, session: &str, until: Option<&str>) -> io::Result<String> {
    let mut cmd = agent.command();
    let password = command(&mut cmd);
    let mut child = cmd
        .current_dir(".")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let server = (child.stdout.take().unwrap(), password);
    let forked = Api::open(server).and_then(|api| {
        let mut asked = json!({});
        if let Some(until) = until {
            asked["messageID"] = until.into();
        }
        api.post(&format!("/session/{session}/fork"), &asked, SILENCE)
            .map_err(|_| invalid("no answer"))
    });
    let _ = child.kill();
    child.wait()?;
    let (status, said) = forked?;
    let copy = said["id"].as_str().filter(|_| status == 200);
    let copy = copy.filter(|id| Provider::OpenCode.valid_session(id));
    copy.map(str::to_owned).ok_or_else(|| {
        let why = said["data"]["message"].as_str();
        invalid(why.unwrap_or("no reason given"))
    })
}

impl Api {
    /// Waits for the server that prints to `output`.
    fn open((output, password): (ChildStdout, String)) -> io::Result<Self> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(SILENCE)
            .build()
            .map_err(io::Error::other)?;
        Ok(Self {
            client,
            address: address(output)?,
            password,
            session: String::new(),
        })
    }

    fn post(&self, path: &str, body: &Value, limit: Duration) -> reqwest::Result<(u16, Value)> {
        let sent = self
            .client
            .post(format!("{}{path}", self.address))
            .basic_auth("opencode", Some(&self.password))
            .header("content-type", "application/json")
            .body(body.to_string())
            .timeout(limit)
            .send()?;
        let status = sent.status().as_u16();
        let mut said = Vec::new();
        let _ = sent.take(REPLY_LIMIT).read_to_end(&mut said);
        Ok((status, serde_json::from_slice(&said).unwrap_or_default()))
    }

    /// Ends the turn with what its tools started, which the server's own end leaves running.
    fn abort(&self) {
        let _ = self.stop(&self.session);
    }

    /// Ends what one session does, a subagent's too, with the subagents and commands it started.
    pub fn stop(&self, session: &str) -> io::Result<()> {
        if !Provider::OpenCode.valid_session(session) {
            return Err(invalid("invalid provider session ID"));
        }
        match self.post(&format!("/session/{session}/abort"), &json!({}), ABORTING) {
            Ok((200..300, _)) => Ok(()),
            Ok((status, _)) => Err(io::Error::other(format!("HTTP {status}"))),
            Err(_) => Err(io::Error::other("no answer")),
        }
    }

    /// Answers a request. The turn ends if the server cannot take that, since it would wait on.
    pub fn answer(&self, id: &str, reply: &Value) {
        let (path, body) = if id.starts_with("que") {
            let what = if reply["answers"].is_array() {
                "reply"
            } else {
                "reject"
            };
            (format!("/question/{id}/{what}"), reply)
        } else {
            (format!("/permission/{id}/reply"), reply)
        };
        // One that is gone was withdrawn meanwhile.
        if !matches!(self.post(&path, body, SILENCE), Ok((200..300 | 404, _))) {
            self.abort();
        }
    }
}

#[derive(Default)]
struct State {
    over: AtomicBool,
    denied: AtomicBool,
}

/// The running turn.
pub(super) struct Server {
    api: Api,
    state: Arc<State>,
}

impl Server {
    /// Sends the message to the server that prints to `output`. Also gives back what it reports.
    pub fn start(
        store: &Store,
        turn: (Uuid, Uuid),
        server: (ChildStdout, String),
        previous: Option<&str>,
        message: &Value,
    ) -> io::Result<(Self, Events)> {
        let mut api = Api::open(server)?;
        let unsent = |why: &str| {
            invalid(&format!(
                "OpenCode's server {why}, so the message was not sent"
            ))
        };
        let events = api
            .client
            .get(format!("{}/event", api.address))
            .basic_auth("opencode", Some(&api.password))
            .send()
            .map_err(|_| unsent("does not answer"))?;
        if events.status() != 200 {
            return Err(unsent("does not report what it does"));
        }
        api.session = match previous {
            Some(id) => id.to_owned(),
            None => {
                let created = api.post("/session", &json!({}), SILENCE);
                let (_, created) = created.map_err(|_| unsent("does not answer"))?;
                let id = created["id"].as_str();
                id.filter(|id| Provider::OpenCode.valid_session(id))
                    .ok_or_else(|| unsent("did not open a session"))?
                    .to_owned()
            }
        };
        let asker = Asker::start(store.clone(), turn, &api.session, api.clone());
        abort_on_stop(store.clone(), turn.1, api.clone())?;
        let path = format!("/session/{}/prompt_async", api.session);
        match api.post(&path, message, SILENCE) {
            Ok((200..300, _)) => {}
            Ok((404, _)) => return Err(invalid("saved OpenCode session is unavailable")),
            Ok((_, said)) => {
                let why = said["data"]["message"]
                    .as_str()
                    .unwrap_or("no reason given");
                return Err(invalid(&format!("OpenCode refused the message: {why}")));
            }
            Err(_) => {
                api.abort();
                return Err(invalid(
                    "OpenCode did not confirm the message, so the turn was ended. It may have begun: check what it did before you send the message again",
                ));
            }
        }
        let state = Arc::new(State::default());
        let events = Events {
            events: BufReader::new(events),
            session: api.session.clone(),
            asker,
            state: state.clone(),
            running: HashSet::new(),
            line: vec![],
            read: 0,
        };
        Ok((Self { api, state }, events))
    }

    /// Names only, from this turn's own loopback server. An old or busy server
    /// leaves the tool's combined name in the transcript.
    pub fn mcp_names(&self) -> Option<Vec<String>> {
        let reply = self
            .api
            .client
            .get(format!("{}/mcp", self.api.address))
            .basic_auth("opencode", Some(&self.api.password))
            .timeout(Duration::from_millis(600))
            .send()
            .ok()?
            .error_for_status()
            .ok()?;
        let mut bytes = vec![];
        reply.take(REPLY_LIMIT).read_to_end(&mut bytes).ok()?;
        let status: Value = serde_json::from_slice(&bytes).ok()?;
        let servers = status.as_object()?;
        if servers.len() > 256 || servers.keys().any(|name| name.len() > 200) {
            return None;
        }
        Some(
            servers
                .iter()
                .filter(|(_, entry)| entry["status"] == "connected")
                .map(|(name, _)| name.clone())
                .collect(),
        )
    }

    /// Whether OpenCode ended the turn because the user dismissed a question, or denied one
    /// of several requests: it withdraws the others, and then does not go on, whatever the user wrote.
    pub fn denied(&self) -> bool {
        self.state.denied.load(Ordering::Acquire)
    }

    /// Ends the server. Whether its turn was over.
    pub fn end(&self, child: &mut Child) -> bool {
        let over = self.state.over.load(Ordering::Acquire);
        if over {
            let _ = child.kill();
        } else {
            self.api.abort();
        }
        over
    }
}

/// OpenCode gives a shell command a process group of its own, so that it survives the server.
/// The turn's owner waits a moment for this before it ends the server.
fn abort_on_stop(store: Store, session: Uuid, api: Api) -> io::Result<()> {
    store.open(session)?.ends_itself()?;
    thread::spawn(move || {
        let Ok(session) = store.open(session) else {
            return;
        };
        while !session.stop_requested().unwrap_or(false) {
            thread::sleep(Duration::from_millis(50));
        }
        api.abort();
    });
    Ok(())
}

/// What the server reports of the turn, as the lines of `opencode run`. It ends with the turn.
pub(super) struct Events {
    events: BufReader<Response>,
    session: String,
    asker: Asker,
    state: Arc<State>,
    /// The commands that were told while they run.
    running: HashSet<String>,
    line: Vec<u8>,
    read: usize,
}

impl Read for Events {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.read == self.line.len() {
            if self.state.over.load(Ordering::Acquire) {
                return Ok(0);
            }
            self.read = 0;
            self.line.clear();
            let event = self.next()?;
            self.asker.observe(&event)?;
            if let Some(event) = self.told(&event) {
                self.line = format!("{event}\n").into_bytes();
                // What a subagent wrote does not end the turn by its size.
                if event["type"] == subagents::INSIDE && self.line.len() > FRAME_LIMIT {
                    self.line.clear();
                }
            }
        }
        let count = (&self.line[self.read..]).read(buffer)?;
        self.read += count;
        Ok(count)
    }
}

impl Events {
    fn next(&mut self) -> io::Result<Value> {
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = self
                .events
                .by_ref()
                .take((FRAME_LIMIT + 1) as u64)
                .read_until(b'\n', &mut line);
            if !matches!(read, Ok(1..)) {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "OpenCode's server ended or stopped answering before the turn was done",
                ));
            }
            if line.len() > FRAME_LIMIT {
                return Err(invalid("OpenCode event exceeds 32 MiB"));
            }
            if let Some(event) = line.strip_prefix(b"data:") {
                return Ok(wire::parse(event)?);
            }
        }
    }

    /// What `opencode run --format json` prints for the event, if it does.
    fn told(&mut self, event: &Value) -> Option<Value> {
        let told = &event["properties"];
        let text = &told["part"]["text"];
        if told["part"]["synthetic"] == true
            && let Some(ended) = subagents::background(text.as_str().unwrap_or(""))
        {
            return Some(ended);
        }
        if told["sessionID"] != *self.session {
            return self.inside(event);
        }
        let line = |kind: &str, key: &str, value: &Value| {
            Some(json!({"type":kind,"sessionID":self.session,key:value}))
        };
        match event["type"].as_str()? {
            // `run` keeps to itself that it waits before it asks the model again.
            "session.status" => return line("session_status", "status", &told["status"]),
            "session.idle" => self.state.over.store(true, Ordering::Release),
            "permission.replied" if told["reply"] == "reject" => {
                self.state.denied.store(true, Ordering::Release);
            }
            "question.rejected" => self.state.denied.store(true, Ordering::Release),
            "session.error" => {
                let mut error = told["error"].clone();
                let said = error["data"]["message"].as_str();
                // It can bring the place in OpenCode's own code.
                if let Some((said, _)) = said.and_then(|said| said.split_once("\n    at ")) {
                    error["data"]["message"] = said.to_owned().into();
                }
                return line("error", "error", &error);
            }
            "message.part.delta" if told["field"] == "text" => {
                let part = json!({"id":told["partID"],"delta":told["delta"]});
                return line("text_delta", "part", &part);
            }
            "message.part.updated" => {
                let part = &told["part"];
                match (part["type"].as_str()?, part["state"]["status"].as_str()) {
                    ("step-start", _) => {
                        self.state.denied.store(false, Ordering::Release);
                        return line("step_start", "part", part);
                    }
                    ("step-finish", _) => return line("step_finish", "part", part),
                    ("text", _) if part["time"]["end"].is_number() => {
                        return line("text", "part", part);
                    }
                    // The user's own text has no time. What follows is for `live`.
                    ("text", _) if part["time"]["start"].is_number() => {
                        return line("text_part", "part", part);
                    }
                    ("tool", Some("running")) if part["tool"] == "bash" => {
                        let first = self.running.insert(part["id"].to_string());
                        let kind = if first { "tool_use" } else { "tool_output" };
                        return line(kind, "part", part);
                    }
                    ("tool", status) if told_of(part, status) => {
                        return line("tool_use", "part", part);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        None
    }

    /// The same of a subagent's session.
    fn inside(&self, event: &Value) -> Option<Value> {
        let told = &event["properties"];
        let session = told["sessionID"].as_str()?;
        if !self.asker.known(&told["sessionID"]) {
            return None;
        }
        if told["error"]["name"] == "MessageAbortedError" {
            return Some(subagents::finished(session, subagents::State::Stopped, ""));
        }
        let part = &told["part"];
        let status = part["state"]["status"].as_str();
        let kind = match part["type"].as_str()? {
            "step-finish" => "step_finish",
            "text" if part["time"]["end"].is_number() => "text",
            "tool" if told_of(part, status) => "tool_use",
            _ => return None,
        };
        Some(subagents::told(session, json!({"type":kind,"part":part})))
    }
}

/// Whether a tool call is told: once it ended, and a subagent's from its start.
fn told_of(part: &Value, status: Option<&str>) -> bool {
    matches!(status, Some("completed" | "error"))
        || status == Some("running") && part["tool"] == "task"
}
