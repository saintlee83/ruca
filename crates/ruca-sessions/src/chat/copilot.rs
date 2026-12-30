//! Copilot over the Agent Client Protocol of `copilot --acp`, as Orca drives it: one process for
//! each turn, which opens the saved session again. Terminals and chats share Copilot's session
//! store, so either can continue what the other began.
use super::{
    Chats, Command, Conversation, Provider, RESULT_LIMIT, Stdio, Uuid,
    asks::acp::Asker,
    codex_server::FRAME_LIMIT,
    context_usage::Tracker,
    db_err,
    edits::{Edit, Kind, Outcome},
    images::Message,
    invalid, live,
    model_list::Listed,
    options::Options,
    params, rewind, signed_out, steps, subagents, wire,
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    process::Child,
    sync::mpsc,
    thread::JoinHandle,
    time::{Duration, Instant},
};

pub(super) type Version = (u64, u64, u64);
/// Before this, sessions over the protocol ran without an organization's managed settings.
const OLDEST: Version = (1, 0, 88);
/// From this one Copilot enforces the permission mode itself, through its `allow_all` option.
const ENFORCES: Version = (1, 0, 119);
/// Up to 1.0.89-0 the session that is forked loses all it held. `read_version` does not tell that
/// one from 1.0.89, which would do.
pub(super) const FORKS: Version = (1, 0, 90);
pub(super) const CANT_FORK: &str = "To go back in a Copilot chat, Ruca needs Copilot CLI 1.0.90 or later. Update Copilot, then try again.";
/// It takes less than a second, unless it first has to unpack itself.
const FORKING: Duration = Duration::from_secs(60);

/// The first would widen Ask, the second ends `copilot --acp` at its start.
pub(super) const PERMISSION_ENV: [&str; 2] = ["COPILOT_ALLOW_ALL", "COPILOT_ASSISTED_APPROVAL"];
/// These make Copilot approve everything by itself, behind the conversation's permission mode.
const WITHHELD: [&str; 3] = ["allow-all", "permissions", "autopilot"];
const AGENT_MODE: &str = "https://agentclientprotocol.com/protocol/session-modes#agent";

pub(super) fn read_version(text: &str) -> Option<Version> {
    text.split_whitespace().find_map(|word| {
        let word = word.trim_start_matches('v').trim_end_matches('.');
        let mut parts = word.split(['-', '+']).next()?.split('.').map(str::parse);
        let version = (
            parts.next()?.ok()?,
            parts.next()?.ok()?,
            parts.next()?.ok()?,
        );
        parts.next().is_none().then_some(version)
    })
}

/// Runs `probe`, an agent's program, for the version it says it has.
pub(super) fn ask_version(probe: &mut Command) -> io::Result<Option<Version>> {
    let said = probe.arg("--version").stdin(Stdio::null()).output()?;
    Ok(ruca_terminal::agents::version_lines(&said.stdout, &said.stderr).find_map(read_version))
}

/// Completes the command that starts Copilot, once it is a version that can hold the turn.
pub(super) fn command(agent: &super::delegation::Agent, cmd: &mut Command) -> io::Result<Version> {
    let mut probe = agent.command();
    for name in PERMISSION_ENV {
        cmd.env_remove(name);
        probe.env_remove(name);
    }
    cmd.arg("--acp");
    let version = ask_version(&mut probe)?
        .ok_or_else(|| invalid("Could not read the version of the installed Copilot CLI"))?;
    old_enough(version)?;
    Ok(version)
}

pub(super) fn old_enough(version: Version) -> io::Result<()> {
    if version < OLDEST {
        return Err(invalid(
            "Chat needs Copilot CLI 1.0.88 or later. Update Copilot, then send the message again",
        ));
    }
    Ok(())
}

/// Copies a session up to the event `until`, which stays out, or all of it, and gives the ID of
/// the copy. ACP has no way to do that, but the server Copilot's own SDK drives has one. Nothing is
/// sent to a model, and it needs no sign-in.
pub(super) fn fork(
    agent: &super::delegation::Agent,
    session: &str,
    until: Option<&str>,
) -> io::Result<String> {
    let mut cmd = agent.command();
    for name in PERMISSION_ENV {
        cmd.env_remove(name);
    }
    // Without `--no-auto-update`, with which it is the version once installed and not the newest one
    // it fetched since, that the turns run in.
    let mut child = cmd
        .args(["--headless", "--stdio"])
        .current_dir(".")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let diagnostics = super::last_words(child.stderr.take().unwrap());
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut params = json!({"sessionId":session});
    if let Some(until) = until {
        params["toEventId"] = until.into();
    }
    let (send, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let mut ask = |id: u64, method: &str, params: Value| {
            let asked = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
            let asked = asked.to_string();
            write!(input, "Content-Length: {}\r\n\r\n{asked}", asked.len())?;
            input.flush()?;
            answered(&mut output, id)
        };
        // Only the program that forks can say for certain which version it is.
        let answer = ask(1, "status.get", json!({})).and_then(|status| {
            let version = status["result"]["version"].as_str().and_then(read_version);
            match version {
                Some(version) if version >= FORKS => ask(2, "sessions.fork", params),
                _ => Err(invalid(CANT_FORK)),
            }
        });
        let _ = send.send(answer);
        // Its input ends here, and with it the server.
    });
    let answer = answer.recv_timeout(FORKING);
    let answer = answer.unwrap_or_else(|_| Err(invalid("Copilot did not answer")));
    let copy = answer.and_then(|answer| {
        let copy = answer["result"]["sessionId"].as_str();
        let copy = copy.filter(|id| Provider::Copilot.valid_session(id));
        copy.map(str::to_owned).ok_or_else(|| {
            let why = answer["error"]["message"].as_str();
            invalid(why.unwrap_or("no reason given"))
        })
    });
    let mut forked = String::new();
    end(child, copy.map(|copy| forked = copy), diagnostics)?;
    Ok(forked)
}

/// The answer to a request, which comes with its length in a header of its own.
fn answered(output: &mut impl BufRead, id: u64) -> io::Result<Value> {
    let gone = || invalid("Copilot ended before it answered");
    loop {
        let (mut length, mut line) = (0, String::new());
        while line != "\r\n" {
            line.clear();
            if output.by_ref().take(4096).read_line(&mut line)? == 0 {
                return Err(gone());
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().map_err(io::Error::other)?;
            }
        }
        if length > FRAME_LIMIT as u64 {
            return Err(invalid("A Copilot message exceeds 32 MiB"));
        }
        let mut frame = Vec::new();
        output.by_ref().take(length).read_to_end(&mut frame)?;
        if frame.len() as u64 != length {
            return Err(gone());
        }
        let frame = wire::parse(&frame)?;
        if frame["id"] == id && frame["method"].is_null() {
            return Ok(frame);
        }
    }
}

/// What `initialize` says of Ruca.
pub(super) fn hello() -> Value {
    json!({"protocolVersion":1,
        "clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},
        "clientInfo":{"name":"ruca","version":env!("CARGO_PKG_VERSION")}})
}

pub(super) fn check_protocol(init: &Value) -> io::Result<()> {
    if init["protocolVersion"] != 1 {
        return Err(invalid(
            "The installed Copilot CLI speaks another protocol version",
        ));
    }
    Ok(())
}

struct Peer<W, R> {
    input: W,
    output: R,
    last: u64,
    /// Once somebody can answer what Copilot asks. It has the input then.
    asker: Option<Asker>,
}

impl<W: Write, R: BufRead> Peer<W, R> {
    fn send(&mut self, value: &Value) -> io::Result<()> {
        if let Some(asker) = &self.asker {
            asker.send(value);
            return Ok(());
        }
        let mut line = serde_json::to_vec(value)?;
        line.push(b'\n');
        self.input.write_all(&line)?;
        self.input.flush()
    }

    fn read(&mut self) -> io::Result<Value> {
        let mut line = Vec::new();
        while !wire::event(&line) {
            line.clear();
            self.output
                .by_ref()
                .take((FRAME_LIMIT + 1) as u64)
                .read_until(b'\n', &mut line)?;
            if line.is_empty() {
                return Err(invalid("Copilot ended before it answered"));
            }
        }
        if line.len() > FRAME_LIMIT {
            return Err(invalid("A Copilot message exceeds 32 MiB"));
        }
        let frame = wire::parse(&line)?;
        if frame["jsonrpc"] != "2.0" {
            return Err(invalid("Copilot sent an invalid message"));
        }
        Ok(frame)
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
        notify: impl FnMut(&Value) -> io::Result<()>,
    ) -> io::Result<Value> {
        self.ask(method, params, notify)?.map_err(|e| failure(&e))
    }

    fn ask(
        &mut self,
        method: &str,
        params: Value,
        mut notify: impl FnMut(&Value) -> io::Result<()>,
    ) -> io::Result<Result<Value, Value>> {
        self.last += 1;
        self.send(&json!({"jsonrpc":"2.0","id":self.last,"method":method,"params":params}))?;
        loop {
            let frame = self.read()?;
            if self.asker.as_mut().is_some_and(|asker| asker.takes(&frame)) {
                continue;
            }
            match (frame["method"].as_str(), frame.get("id")) {
                (Some("session/request_permission"), Some(id)) => {
                    let outcome = refusal(&frame["params"]);
                    self.send(&json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}}))?;
                }
                (Some(_), Some(id)) => self.send(&json!({"jsonrpc":"2.0","id":id,
                    "error":{"code":-32601,"message":"Unsupported client method"}}))?,
                (Some("session/update"), None) => notify(&frame["params"])?,
                (Some(_), None) => {}
                (None, id) if id.and_then(Value::as_u64) == Some(self.last) => {
                    if let Some(error) = frame.get("error") {
                        return Ok(Err(error.clone()));
                    }
                    return frame
                        .get("result")
                        .cloned()
                        .map(Ok)
                        .ok_or_else(|| invalid("Copilot sent an answer without a result"));
                }
                (None, _) => return Err(invalid("Copilot answered an unknown request")),
            }
        }
    }

    /// Sets an option of the session and returns the options as they are then. Only an answer
    /// that shows the value counts.
    fn set(&mut self, session: &str, option: &str, value: &str) -> io::Result<Value> {
        let answer = self.request(
            "session/set_config_option",
            json!({"sessionId":session,"configId":option,"value":value}),
            |_| Ok(()),
        )?;
        let options = &answer["configOptions"];
        let set = options
            .as_array()
            .into_iter()
            .flatten()
            .any(|o| o["id"] == option && o["currentValue"] == value);
        if !set {
            return Err(invalid(&format!(
                "Copilot did not confirm its {option} setting, so the message was not sent"
            )));
        }
        Ok(options.clone())
    }
}

pub(super) fn failure(error: &Value) -> io::Error {
    let said = error["message"].as_str().unwrap_or("The request failed");
    // The protocol's code for a missing sign-in.
    if error["code"] == -32000 {
        return signed_out::error(said);
    }
    io::Error::other(format!("Copilot: {said}"))
}

/// How a request nobody allows is refused: by its kind and never by its name, and not with an
/// option that another one could be taken for.
pub(super) fn refusal(asked: &Value) -> Value {
    let offered = || asked["options"].as_array().into_iter().flatten();
    let refuse = offered()
        .find(|option| option["kind"] == "reject_once")
        .filter(|refuse| {
            let same = offered().filter(|option| option["optionId"] == refuse["optionId"]);
            same.count() == 1
        })
        .and_then(|option| option["optionId"].as_str());
    match refuse {
        Some(id) => json!({"outcome":"selected","optionId":id}),
        None => json!({"outcome":"cancelled"}),
    }
}

fn select<'a>(options: &'a Value, category: &str) -> Option<&'a Value> {
    options
        .as_array()?
        .iter()
        .find(|o| o["type"] == "select" && o["category"] == category)
}

fn offers(option: &Value, value: &str) -> bool {
    option["options"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|choice| choice["value"] == value || offers(choice, value))
}

const ALLOW_ALL: &str = "allow_all";

/// A configuration update can omit the category. Match the option Copilot
/// actually confirmed, including a custom ID selected before a model change.
#[derive(Debug, PartialEq, Eq)]
struct Permission {
    id: String,
    value: &'static str,
}

fn permission_option<'a>(options: &'a Value, id: &str) -> io::Result<Option<&'a Value>> {
    let mut matches = options.as_array().into_iter().flatten().filter(|option| {
        option["id"] == id || option["id"] == ALLOW_ALL || option["category"] == "permissions"
    });
    let Some(option) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some()
        || option["type"] != "select"
        || option["id"].as_str().is_none_or(str::is_empty)
    {
        return Err(invalid(
            "Copilot did not identify one clear permission setting",
        ));
    }
    Ok(Some(option))
}

fn still_allowed(options: &Value, expected: Option<&Permission>) -> io::Result<()> {
    let id = expected.map_or(ALLOW_ALL, |permission| permission.id.as_str());
    let current = permission_option(options, id)?;
    let matches = match expected {
        Some(permission) => current
            .is_some_and(|option| option["id"] == id && option["currentValue"] == permission.value),
        // Versions that predate the option ask for every permission.
        None => current.is_none_or(|option| option["currentValue"] == "off"),
    };
    if !matches {
        return Err(invalid(
            "Copilot changed its permissions during the turn, so it was ended",
        ));
    }
    Ok(())
}

/// The setting of the session that chooses its model.
pub(super) fn model_option(options: &Value) -> Option<&Value> {
    select(options, "model").or_else(|| {
        let all = options.as_array()?;
        all.iter()
            .find(|o| o["type"] == "select" && o["id"] == "model")
    })
}

/// The one for its reasoning effort, which Copilot reports for the model the session runs.
fn effort_option(options: &Value) -> Option<&Value> {
    select(options, "thought_level")
}

/// The values `option` takes with their names, out of the groups they may be in.
fn choices(option: &Value, kept: &mut Vec<Listed>) {
    for choice in option["options"].as_array().into_iter().flatten() {
        match choice["value"].as_str() {
            Some(value) => {
                let name = choice["name"].as_str().unwrap_or_default();
                kept.push((value.to_owned(), name.to_owned()));
            }
            None => choices(choice, kept),
        }
    }
}

/// The models an opened session says the account has.
pub(super) fn models(opened: &Value) -> Vec<Listed> {
    let mut kept = Vec::new();
    if let Some(option) = model_option(&opened["configOptions"]) {
        choices(option, &mut kept);
        return kept;
    }
    let older = opened["models"]["availableModels"].as_array();
    for model in older.into_iter().flatten() {
        if let Some(id) = model["modelId"].as_str() {
            let name = model["name"].as_str().unwrap_or_default();
            kept.push((id.to_owned(), name.to_owned()));
        }
    }
    kept
}

/// The reasoning efforts of the model the session runs.
pub(super) fn efforts(options: &Value) -> Vec<Listed> {
    let mut kept = Vec::new();
    if let Some(option) = effort_option(options) {
        choices(option, &mut kept);
    }
    kept
}

fn withheld(prompt: &str) -> Option<&str> {
    let name = prompt
        .trim_start()
        .strip_prefix('/')?
        .split_whitespace()
        .next()?;
    WITHHELD
        .iter()
        .any(|command| name.eq_ignore_ascii_case(command))
        .then_some(name)
}

/// Gives the opened session the mode, model and permissions the turn runs with. Returns the
/// permission value Copilot now enforces, if it is a version that does.
fn prepare<W: Write, R: BufRead>(
    peer: &mut Peer<W, R>,
    session: &str,
    opened: &Value,
    chosen: &Options,
    version: Version,
) -> io::Result<Option<Permission>> {
    let permission = chosen.permission.as_deref();
    let full_access = permission == Some("full-access");
    let wanted = chosen.model.as_deref();
    if let Some(model) = wanted
        && !models(opened).iter().any(|(id, _)| id == model)
    {
        return Err(invalid(&format!(
            "Copilot does not offer the model {model} here, so the message was not sent. Choose another model, then send it again"
        )));
    }
    let refused = |error: io::Error| match wanted {
        Some(model) => io::Error::other(format!(
            "The model {model} could not be used, so the message was not sent. Choose another model, then send it again. {error}"
        )),
        None => error,
    };
    let initial_id = permission_option(&opened["configOptions"], ALLOW_ALL)?
        .and_then(|option| option["id"].as_str());
    let mut options = opened["configOptions"].clone();
    // A terminal may have left the session in Autopilot, which goes on without the user.
    if let Some(mode) = select(&options, "mode")
        && mode["currentValue"] != AGENT_MODE
        && offers(mode, AGENT_MODE)
        && let Some(id) = mode["id"].as_str()
    {
        options = peer.set(session, id, AGENT_MODE)?;
    }
    let mode = match select(&options, "mode") {
        Some(option) => &option["currentValue"],
        None => &opened["modes"]["currentModeId"],
    };
    if mode.as_str().is_some_and(|m| m.ends_with("autopilot")) {
        return Err(invalid(
            "This Copilot session is in Autopilot. Switch it back to Agent in the terminal, then send the message again",
        ));
    }
    // Copilot can report one model and run another until the reported one is written.
    if let Some(option) = model_option(&options)
        && let (Some(id), Some(model)) = (
            option["id"].as_str(),
            wanted.or(option["currentValue"].as_str()),
        )
    {
        options = peer.set(session, id, model).map_err(refused)?;
    } else if let Some(model) = wanted.or(opened["models"]["currentModelId"].as_str()) {
        let model = json!({"sessionId":session,"modelId":model});
        peer.request("session/set_model", model, |_| Ok(()))
            .map_err(refused)?;
    }
    if let Some(effort) = &chosen.reasoning_effort {
        let id = effort_option(&options)
            .filter(|option| offers(option, effort))
            .and_then(|option| option["id"].as_str())
            .ok_or_else(|| {
                invalid(&format!(
                    "Copilot does not offer the reasoning effort {effort} for this model, so the message was not sent. Choose another, then send it again"
                ))
            })?;
        options = peer.set(session, id, effort)?;
    }
    let permissions = permission_option(&options, initial_id.unwrap_or(ALLOW_ALL))?;
    // Assisted is the CLI's own model review. It is never inferred from a tool's
    // display kind, or upgraded to full access if the organization disallows it.
    let assisted = permission == Some("assisted");
    if assisted && !permissions.is_some_and(|option| offers(option, "auto")) {
        return Err(invalid(
            "Copilot does not offer Assisted here. Choose Ask for approval, then send the message again",
        ));
    }
    if version >= ENFORCES || permissions.is_some() || initial_id.is_some() {
        let allowed = if full_access {
            "on"
        } else if assisted {
            "auto"
        } else {
            "off"
        };
        let id = permissions
            .and_then(|option| option["id"].as_str())
            .or(initial_id)
            .unwrap_or(ALLOW_ALL)
            .to_owned();
        options = peer.set(session, &id, allowed)?;
        let permission = Permission { id, value: allowed };
        still_allowed(&options, Some(&permission))?;
        still_runs(&options, wanted)?;
        return Ok(Some(permission));
    }
    still_runs(&options, wanted)?;
    if full_access {
        return Err(invalid(
            "Full access needs Copilot CLI 1.0.119 or later. Update Copilot, or choose Ask for approval",
        ));
    }
    // Older versions ask for each permission.
    Ok(None)
}

/// Another setting can move the session to another model.
fn still_runs(options: &Value, wanted: Option<&str>) -> io::Result<()> {
    if let (Some(model), Some(option)) = (wanted, model_option(options))
        && option["currentValue"] != model
    {
        return Err(invalid(&format!(
            "Copilot left the model {model} for another one, so the message was not sent. Choose another model or reasoning effort, then send it again"
        )));
    }
    Ok(())
}

/// Keeps what a tool call's start or update says in the turn's steps.
pub(super) fn tool(kept: &mut Vec<steps::Step>, update: &Value, now: u64) -> bool {
    let Some(id) = update["toolCallId"].as_str() else {
        return false;
    };
    let place = |kept: &[steps::Step]| kept.iter().position(|s| s.id.as_deref() == Some(id));
    let before = place(kept);
    let described = describe(update, before.map_or("", |at| &kept[at].action));
    let at = match before {
        Some(at) => at,
        None => {
            let begun = steps::Step {
                id: Some(id.to_owned()),
                started_ms: Some(now),
                ..described.clone()
            };
            steps::merge(kept, vec![begun]);
            let Some(at) = place(kept) else {
                return false;
            };
            at
        }
    };
    let step = &mut kept[at];
    // Copilot can name the tool in a later update. Neither its title nor
    // arguments supplied by the model identify an MCP server.
    let meta = &update["_meta"]["github.com/copilot"];
    let server = meta["mcpConfigServerName"]
        .as_str()
        .or_else(|| meta["mcpServerName"].as_str());
    if let (Some(server), Some(tool)) = (server, meta["mcpToolName"].as_str()) {
        step.name_mcp(server, tool);
    }
    // The command says what runs, which a title in the model's words that came first does not.
    let command = step.ended_ms.is_none() && update["rawInput"]["command"].is_string();
    if step.target.is_empty() || command {
        (step.target, step.full) = (described.target, described.full);
        (step.path, step.line) = (described.path, described.line);
    }
    let failed = match update["status"].as_str() {
        Some("completed") => false,
        Some("failed") => true,
        _ => return true,
    };
    let (text, exit) = result(update);
    let failed = failed || exit.is_some_and(|code| code != 0);
    let reply = subagents::reply(&Value::Null, &text);
    let said = (text, steps::pictures(&update["content"]));
    let answer = (id.to_owned(), said, failed, Outcome::Unsaid, reply);
    steps::answer(kept, vec![answer], now);
    kept[at].exit = exit;
    if failed {
        return true;
    }
    let mut files: Vec<&str> = Vec::new();
    for part in update["content"].as_array().into_iter().flatten() {
        if part["type"] == "diff"
            && let Some(path) = part["path"].as_str()
        {
            // On Windows Copilot puts a slash before the drive.
            let path = path
                .strip_prefix('/')
                .filter(|p| p.as_bytes().get(1) == Some(&b':'))
                .unwrap_or(path);
            if !files.contains(&path) {
                files.push(path);
            }
        }
    }
    // A regular edit can take the place of its opening step. An MCP call
    // also has its own server, input and output, so keep it alongside its files.
    let offset = usize::from(kept[at].server.is_some());
    for (index, path) in files.into_iter().enumerate() {
        let edited = steps::Step {
            id: Some(match index + offset {
                0 => id.to_owned(),
                part => format!("{id}:{part}"),
            }),
            edit: Some(Edit {
                landed: true,
                ..Edit::of(path, Kind::Edited, String::new())
            }),
            ended_ms: Some(now),
            ..steps::step("Edited", steps::file_name(path))
        };
        steps::merge(kept, vec![edited]);
    }
    true
}

/// `before` is the action that its call has so far: an update leaves out what did not change.
fn describe(update: &Value, before: &str) -> steps::Step {
    let title = update["title"].as_str().unwrap_or("").trim();
    let action = match update["kind"].as_str().unwrap_or("") {
        "read" => "Read",
        "edit" => "Edited",
        "delete" => "Deleted",
        "move" => "Moved",
        "search" => "Searched",
        "execute" => "Ran",
        "fetch" => "Fetched",
        _ => "",
    };
    let has_place = steps::has_place(if action.is_empty() { before } else { action });
    let input = &update["rawInput"];
    // The protocol's locations are the files a call is about, not where a command runs.
    let about = update["locations"][0]["path"].as_str();
    let path = input["path"].as_str();
    let path = path.or(about.filter(|_| !has_place));
    let target = match path {
        Some(path) if !has_place => Some(steps::file_name(path)),
        _ => ["command", "pattern", "query", "url", "description"]
            .iter()
            .find_map(|key| input[key].as_str()),
    };
    let step = match (action, title) {
        ("", "") => steps::step("Tool", target.unwrap_or("")),
        // The tool's own name, or a sentence of the model: one short line of it.
        ("", title) => steps::step(&steps::step("", title).target, target.unwrap_or("")),
        (action, title) => steps::step(action, target.unwrap_or(title)),
    };
    steps::Step {
        path: path.and_then(steps::whole_path),
        line: input["view_range"][0].as_u64().filter(|line| *line > 0),
        ..step
    }
}

/// What a tool gave back, and a command's exit code.
fn result(update: &Value) -> (String, Option<i64>) {
    let raw = &update["rawOutput"];
    let exit = raw["contents"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|part| part["type"] == "shell_exit")
        .and_then(|part| part["exitCode"].as_i64());
    let said = raw["content"].as_str().or(raw.as_str());
    // That is what the model got. Of a command it can be shortened, and the other is for people.
    let whole = raw["detailedContent"].as_str().filter(|_| exit.is_some());
    let said = whole
        .filter(|all| all.len() > said.map_or(0, str::len))
        .or(said);
    let text = match said.or(raw["message"].as_str()) {
        // The exit code is kept apart from what the command printed.
        Some(text) => match text.rsplit_once("<shellId: ") {
            Some((before, trailer))
                if exit.is_some() && trailer.contains(" completed with exit code ") =>
            {
                before.trim_end().to_owned()
            }
            _ => text.to_owned(),
        },
        None => update["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["content"]["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    };
    (text, exit)
}

impl Chats {
    /// Runs one turn. The caller ends the process, whose input closes when this returns.
    pub(super) fn copilot_turn(
        &self,
        chat: &Conversation,
        sid: Uuid,
        (agent, previous): (&super::delegation::Agent, Option<&str>),
        (chosen, version, tools): (&Options, Version, Vec<Value>),
        message: Message,
        (input, output): (impl Write + Send + 'static, impl BufRead),
    ) -> io::Result<()> {
        let blocks = match message {
            Message::Stdin(text) => vec![json!({"type":"text","text":text})],
            Message::Gemini(blocks) => blocks,
        };
        let prompt = blocks.last().and_then(|block| block["text"].as_str());
        if let Some(name) = prompt.and_then(withheld) {
            return Err(invalid(&format!(
                "/{name} would change what Copilot may do on its own. Use the conversation's permission setting instead"
            )));
        }
        let mut peer = Peer {
            input: Box::new(input) as Box<dyn Write + Send>,
            output,
            last: 0,
            asker: None,
        };
        let init = peer.request("initialize", hello(), |_| Ok(()))?;
        let can = &init["agentCapabilities"];
        check_protocol(&init)?;
        if blocks.len() > 1 && can["promptCapabilities"]["image"] != true {
            return Err(invalid("The installed Copilot CLI does not take images"));
        }
        let cwd = chat
            .cwd
            .to_str()
            .ok_or_else(|| invalid("Copilot needs a UTF-8 workspace path"))?;
        let mut open = json!({"cwd":cwd,"mcpServers":tools});
        let method = match previous {
            None => "session/new",
            Some(id) => {
                open["sessionId"] = id.into();
                if can["loadSession"] == true {
                    "session/load"
                } else if !can["sessionCapabilities"]["resume"].is_null() {
                    "session/resume"
                } else {
                    return Err(invalid(
                        "The installed Copilot CLI cannot open a saved conversation",
                    ));
                }
            }
        };
        // Loading replays the earlier turns, which the conversation already has.
        let opened = peer.request(method, open, |_| Ok(()))?;
        let session = previous
            .or(opened["sessionId"].as_str())
            .filter(|id| Provider::Copilot.valid_session(id))
            .ok_or_else(|| invalid("Copilot gave an invalid session ID"))?;
        let enforced = prepare(&mut peer, session, &opened, chosen, version)?;
        let full_access = enforced
            .as_ref()
            .is_some_and(|permission| permission.value == "on");

        // Copilot may not keep a session nothing was said in, so its ID waits for the first words.
        // They also say that the model has the message.
        let home = rewind::session_home(Provider::Copilot, &agent.command(), &chat.cwd);
        let mut saved = false;
        let save = |saved: &mut bool| -> io::Result<()> {
            if *saved {
                return Ok(());
            }
            if previous.is_none() {
                self.db
                    .execute(
                        "UPDATE chats SET thread=? WHERE id=?",
                        params![session, chat.id.to_string()],
                    )
                    .map_err(db_err)?;
            }
            if let Some(home) = &home {
                self.session_reached(sid, session, home)?;
            }
            *saved = true;
            Ok(())
        };
        let store = |answer: &str| {
            self.db
                .execute(
                    "UPDATE turns SET answer=? WHERE session=?",
                    params![answer, sid.to_string()],
                )
                .map_err(db_err)
        };
        let mut answer = String::new();
        let mut taken: Vec<steps::Step> = Vec::new();
        let mut apart = false;
        let mut live = live::Writer::new(&self.store, sid, Provider::Copilot);
        let mut context = Tracker::new(&self.db, chat.id);
        let prompt = json!({"sessionId":session,"prompt":blocks});
        if !full_access && self.asks_enabled(sid)? {
            let input = std::mem::replace(&mut peer.input, Box::new(io::sink()));
            let turn = (chat.id, sid);
            let store = self.store.clone();
            let asker = Asker::start(store, turn, Provider::Copilot, session, input);
            peer.asker = Some(asker);
        }
        let outcome = peer.ask("session/prompt", prompt, |event| {
            if event["sessionId"] != session {
                return Ok(());
            }
            let update = &event["update"];
            match update["sessionUpdate"].as_str().unwrap_or("") {
                "agent_message_chunk" if update["content"]["type"] == "text" => {
                    save(&mut saved)?;
                    let text = update["content"]["text"].as_str().unwrap_or("");
                    if text.is_empty() {
                        return Ok(());
                    }
                    // What it says after a tool call is another message.
                    let gap = if apart && !answer.is_empty() {
                        "\n\n"
                    } else {
                        ""
                    };
                    apart = false;
                    if answer.len() + gap.len() + text.len() > RESULT_LIMIT {
                        return Err(invalid("assistant response exceeds 1 MiB"));
                    }
                    answer.push_str(gap);
                    answer.push_str(text);
                    live.message(live::REPLY, &format!("{gap}{text}"));
                }
                "agent_thought_chunk" => save(&mut saved)?,
                "tool_call" | "tool_call_update" => {
                    save(&mut saved)?;
                    // What it said before is a whole message now.
                    if !std::mem::replace(&mut apart, true) {
                        store(&answer)?;
                        live.settle_reply(answer.len(), &taken);
                    }
                    if tool(&mut taken, update, crate::now()) {
                        steps::long::place(&mut taken, answer.len());
                        self.store_steps(sid, &mut taken)?;
                    }
                }
                "usage_update" => context.observe(Provider::Copilot, update),
                "config_option_update" if !full_access => {
                    still_allowed(&update["configOptions"], enforced.as_ref())?;
                }
                _ => {}
            }
            Ok(())
        });
        // A failed or interrupted prompt can leave the previous reading stale too.
        context.finish(Provider::Copilot);
        // Also what it had not finished when it broke off: nothing tells where a message ends.
        store(&answer)?;
        let result = outcome?.map_err(|error| {
            super::limits::prompt_error(self, Provider::Copilot, sid, &error);
            failure(&error)
        })?;
        save(&mut saved)?;
        match result["stopReason"].as_str() {
            Some("end_turn") => Ok(()),
            reason => Err(io::Error::other(format!(
                "Copilot ended the turn early: {}",
                reason.unwrap_or("no reason given")
            ))),
        }
    }
}

/// What an agent that is gone printed as errors. A server it started can outlive it and hold them
/// open.
pub(super) fn printed(diagnostics: JoinHandle<String>) -> String {
    let until = Instant::now() + Duration::from_secs(2);
    while !diagnostics.is_finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    if diagnostics.is_finished() {
        diagnostics.join().unwrap_or_default()
    } else {
        String::new()
    }
}

/// Ends the process of a turn. A finished one gets a moment to write its session, since the
/// answer is already in; on a failure, what Copilot printed goes with the error.
pub(super) fn end(
    mut child: Child,
    turn: io::Result<()>,
    diagnostics: JoinHandle<String>,
) -> io::Result<()> {
    if turn.is_ok() {
        let until = Instant::now() + Duration::from_secs(5);
        while child.try_wait()?.is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let _ = child.kill();
    child.wait()?;
    let Err(error) = turn else {
        return Ok(());
    };
    Err(match printed(diagnostics).trim() {
        "" => error,
        // What it prints beside this can be of any kind, and the cause is known.
        _ if signed_out::is(&error) => error,
        printed => io::Error::other(format!("{error} ({printed})")),
    })
}

#[cfg(test)]
mod tests;
