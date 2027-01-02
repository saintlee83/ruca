//! A Codex turn over `codex app-server`, as Orca runs its Codex chats: one that can ask the user,
//! and one in Full access or an unattended bot skill run, which ask nobody. One process runs one turn. What it reports is put in
//! the words of `codex exec --json`, so that all that reads a turn stays the same, and both go on
//! with the same threads and session files.
//!
//! These stay on `exec`: a Codex that cannot do this or did not confirm the mode, a turn with a
//! run's own arguments or a look around, a task from another bot, a chat that keeps to Codex's own
//! settings without bot skills, a turn with `CODEX_API_KEY`, and the short
//! calls of `quick`.
use super::{
    BufReader, Chats, Command, Conversation, Provider, Stdio, Store, Uuid,
    asks::codex::Asker,
    copilot::read_version,
    decided, invalid, last_words, signed_out,
    subagents::{self, State},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    env,
    io::{self, BufRead, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout},
    sync::mpsc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// The oldest version tried. One before it could leave out of a request what a yes would grant.
pub(super) const OLDEST: super::copilot::Version = (0, 180, 0);
/// A diff or an image comes in one line.
pub(super) const FRAME_LIMIT: usize = 32 * 1024 * 1024;
/// Of a longer one that tells of a step.
pub(super) const TOO_LONG: &str =
    "Codex did something here that is too long to show, such as deleting a very large file";
const OPENING: Duration = Duration::from_secs(60);
const CLOSING: Duration = Duration::from_secs(10);
/// The id of the request that starts the turn.
const TURN: u64 = 3;
const MCP_STATUS: &str = "mcpServer/startupStatus/updated";
/// How many of these are kept from before the thread is open, and frames of its turns from before
/// it is known which one has the message.
const EARLY: usize = 1024;
/// The only variable with a login that `exec` takes and the app-server passes over.
const KEY: &str = "CODEX_API_KEY";
/// Not read here, and long or many.
const UNREAD: [&str; 3] = [
    "turn/diff/updated",
    "item/reasoning/textDelta",
    "command/exec/outputDelta",
];

/// The sandbox of a permission mode, and whether Codex asks for what goes past it.
pub(super) fn mode(permission: Option<&str>) -> Option<(&'static str, bool)> {
    match permission {
        Some("ask") => Some(("read-only", true)),
        Some("accept-edits") => Some(("workspace-write", true)),
        Some("full-access") => Some(("danger-full-access", false)),
        _ => None,
    }
}

type Pipes = (ChildStdin, BufReader<ChildStdout>);

pub(super) struct Opened {
    pub child: Child,
    pub pipes: Pipes,
    /// The end of what it prints beside its answers.
    pub stderr: JoinHandle<String>,
    pub thread: String,
    /// Whether the turn may ask the user.
    pub asks: bool,
    /// What it told of MCP servers and warned of before it answered, for `Server::event`.
    pub early: Vec<Value>,
}

/// Starts an app-server with the program and environment of `exec`, and the options in `config`.
fn spawn(
    chats: &Chats,
    chat: &Conversation,
    exec: &Command,
    config: &[String],
) -> io::Result<(Child, Pipes)> {
    let mut cmd = Command::new(exec.get_program());
    for (name, value) in exec.get_envs() {
        match value {
            Some(value) => cmd.env(name, value),
            None => cmd.env_remove(name),
        };
    }
    cmd.arg("app-server")
        .args(config)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = if chat.account.is_some() {
        chats.spawn_with_account(chat.id, Provider::Codex, &mut cmd)?
    } else {
        cmd.spawn()?
    };
    let pipes = (
        child.stdin.take().unwrap(),
        BufReader::new(child.stdout.take().unwrap()),
    );
    Ok((child, pipes))
}

/// Forks a thread with the settings it has, so that a turn of the fork runs as one of the thread
/// would. `until` says where the fork ends. Gives the fork's id once Codex has it on disk;
/// nothing is sent to the model.
pub(super) fn fork(
    chats: &Chats,
    chat: &Conversation,
    exec: &Command,
    source: &str,
    mut until: Value,
) -> io::Result<String> {
    let (mut child, mut pipes) = spawn(chats, chat, exec, &[])?;
    // It fills up and stops Codex if nobody reads it.
    let mut stderr = child.stderr.take().unwrap();
    thread::spawn(move || io::copy(&mut stderr, &mut io::sink()));
    until["threadId"] = source.into();
    until["excludeTurns"] = true.into();
    until["cwd"] = env::current_dir()?.to_str().into();
    // The fork takes over a goal set in the CLI, which would start a turn by itself.
    until["deferGoalContinuation"] = true.into();
    let read = json!({"threadId":source,"includeTurns":false});
    let (send, forked) = mpsc::channel();
    thread::spawn(move || {
        let fork = (|| {
            let mut early = Vec::new();
            if !greet(&mut pipes, &mut early)? {
                return Err(invalid(super::rewind::TOO_OLD));
            }
            // A fork starts with the settings of a new thread, unless it is told others.
            let from = call(&mut pipes, &mut early, 2, "thread/read", read)?;
            until["model"] = from["thread"]["model"].clone();
            until["modelProvider"] = from["thread"]["modelProvider"].clone();
            if let Some(effort) = from["thread"]["reasoningEffort"].as_str() {
                until["config"] = json!({"model_reasoning_effort":effort});
            }
            call(&mut pipes, &mut early, 3, "thread/fork", until)
        })();
        let _ = send.send(fork);
        // Its input ends here, and with it the server.
    });
    let fork = match forked.recv_timeout(OPENING) {
        Ok(fork) => fork,
        Err(_) => Err(invalid("Codex did not answer")),
    };
    if fork.is_err() {
        let _ = child.kill();
    }
    end(&mut child);
    let _ = child.wait();
    fork?["thread"]["id"]
        .as_str()
        .filter(|id| Provider::Codex.valid_session(id) && *id != source)
        .map(str::to_owned)
        .ok_or_else(|| invalid("Codex made no new conversation"))
}

/// Opens the chat's thread in an app-server with the program and environment of `exec`. None
/// where this Codex cannot run the turn so, or not with the same rights where nobody is asked;
/// nothing was sent to the model then. `config` is what `exec` has as options for the bot's own
/// tools.
pub(super) fn open(
    chats: &Chats,
    chat: &Conversation,
    exec: &Command,
    config: &[String],
    previous: Option<&str>,
    (permission, model): (Option<&str>, Option<&str>),
    (skills, attended): (Option<&std::path::Path>, bool),
) -> io::Result<Option<Opened>> {
    let skills = skills.map(|plugin| plugin.join("skills"));
    let (sandbox, asks) = match mode(permission) {
        Some((sandbox, asks)) => (sandbox, asks && attended),
        // With no explicit sandbox keep the agent's settings. A default
        // that would grant full access is not sufficient for a bot skill.
        None if permission.is_none() && skills.is_some() => ("", false),
        _ => return Ok(None),
    };
    if !asks && has_key(exec) {
        return Ok(None);
    }
    let (mut child, mut pipes) = spawn(chats, chat, exec, config)?;
    // With RUST_LOG set, its log fills the pipe before the thread is open.
    let stderr = last_words(child.stderr.take().unwrap());
    let policy = if asks { "on-request" } else { "never" };
    let mut params = json!({"model":model,"approvalPolicy":policy});
    if !sandbox.is_empty() {
        params["sandbox"] = sandbox.into();
    }
    if asks {
        params["approvalsReviewer"] = "user".into();
    }
    let method = match previous {
        Some(id) => {
            params["threadId"] = id.into();
            params["excludeTurns"] = true.into();
            params["cwd"] = env::current_dir()?.to_str().into();
            "thread/resume"
        }
        // It starts in the folder it runs in. One named here would become a trusted project in
        // the user's settings, with the servers and hooks its own settings start.
        None => "thread/start",
    };
    let (send, opened) = mpsc::channel();
    thread::spawn(move || {
        let thread = handshake(&mut pipes, method, params, asks, skills);
        let _ = send.send(thread.map(|thread| (thread, pipes)));
    });
    let opened = opened.recv_timeout(OPENING);
    let checked = match opened {
        Ok(Ok(((thread, early), pipes))) => {
            check(&thread, sandbox, asks).map(|id| Some((id?, early, pipes)))
        }
        // Without anybody to ask, `exec` says it. With a key it has another way in.
        Ok(Err(error)) if asks && signed_out::is(&error) && !has_key(exec) => Err(error),
        _ => Ok(None),
    };
    match checked {
        Ok(Some((thread, early, pipes))) => Ok(Some(Opened {
            child,
            pipes,
            stderr,
            thread,
            asks,
            early,
        })),
        refused => {
            let _ = child.kill();
            let _ = child.wait();
            refused.map(|_| None)
        }
    }
}

/// Whether a line over the limit tells that a step ended, or None if it is not about a step and
/// cannot be left out. Codex tells all of a file that it deleted.
pub(super) fn step_ended(line: &[u8]) -> Option<bool> {
    let tells = |method: &str| line.starts_with(format!("{{\"method\":\"{method}\"").as_bytes());
    let ended = tells("item/completed");
    (ended || tells("item/started")).then_some(ended)
}

/// Whether the turn has a key of its own, with which `exec` would run it.
fn has_key(exec: &Command) -> bool {
    let own = exec.get_envs().find(|(name, _)| *name == KEY);
    let key = own.map_or_else(|| env::var_os(KEY), |(_, key)| key.map(ToOwned::to_owned));
    key.is_some_and(|key| !key.is_empty())
}

fn handshake(
    pipes: &mut Pipes,
    method: &str,
    params: Value,
    asks: bool,
    skills: Option<PathBuf>,
) -> io::Result<(Value, Vec<Value>)> {
    let mut early = Vec::new();
    if !greet(pipes, &mut early)? {
        return Err(invalid("This Codex cannot run a chat"));
    }
    // A turn without a login tries for a while, and ends with words about the connection.
    let login = json!({"refreshToken":false});
    let login = match call(pipes, &mut early, 4, "account/read", login) {
        // It cannot tell, which must not keep the chat from asking.
        Err(_) if asks => Value::Null,
        login => login?,
    };
    if login["account"].is_null() && login["requiresOpenaiAuth"] == true {
        return Err(signed_out::error("Not logged in"));
    }
    if let Some(root) = skills {
        let path = root
            .to_str()
            .ok_or_else(|| invalid("Codex needs a UTF-8 skills path"))?;
        let accepted = call(
            pipes,
            &mut early,
            5,
            "skills/extraRoots/set",
            json!({"extraRoots":[path]}),
        )?;
        if !accepted.is_object() {
            return Err(invalid("Codex did not accept the bot’s skill folder"));
        }
    }
    let thread = call(pipes, &mut early, 2, method, params)?;
    Ok((thread, early))
}

/// Whether the server is a Codex that Ruca can talk with.
fn greet(pipes: &mut Pipes, early: &mut Vec<Value>) -> io::Result<bool> {
    let client = json!({"name":"ruca","title":"Ruca","version":env!("CARGO_PKG_VERSION")});
    // Without the experimental fields, a command's request does not say what else it would get.
    let about = json!({"clientInfo":client,"capabilities":{"experimentalApi":true,
        "requestAttestation":false,"optOutNotificationMethods":UNREAD}});
    let server = call(pipes, early, 1, "initialize", about)?;
    let version = server["userAgent"]
        .as_str()
        .and_then(|agent| read_version(agent.split_once('/')?.1));
    if version.is_none_or(|version| version < OLDEST) {
        return Ok(false);
    }
    writeln!(pipes.0, "{}", json!({"method":"initialized"}))?;
    Ok(true)
}

fn call(
    (input, output): &mut Pipes,
    early: &mut Vec<Value>,
    id: u64,
    method: &str,
    params: Value,
) -> io::Result<Value> {
    let request = json!({"id":id,"method":method,"params":params});
    writeln!(input, "{request}")?;
    loop {
        let mut line = Vec::new();
        output
            .take((FRAME_LIMIT + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if line.is_empty() || line.len() > FRAME_LIMIT {
            return Err(invalid("Codex ended before it answered"));
        }
        // Something it started can print to its output too.
        let Ok(mut frame) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if frame["id"] == id && frame["method"].is_null() {
            return match frame["result"].take() {
                Value::Null => Err(invalid(
                    frame["error"]["message"]
                        .as_str()
                        .unwrap_or("Codex refused the request"),
                )),
                result => Ok(result),
            };
        }
        let told = frame["method"].as_str().unwrap_or("");
        if (told == MCP_STATUS || decided::WARNINGS.contains(&told)) && early.len() < EARLY {
            early.push(frame);
        }
    }
}

const REVIEWED: &str = "Codex would let its own reviewer answer for you in this chat, so Ruca did not go on. Set approvals_reviewer to user in Codex's settings, or ask who manages them, then send the message again.";

/// The id of the opened thread, if it holds to the chat's permission mode and asks the user where
/// the mode does. None where Full access is not what it opened with, so that `exec` runs the turn.
fn check(opened: &Value, sandbox: &str, asks: bool) -> io::Result<Option<String>> {
    let kind = opened["sandbox"]["type"].as_str();
    let policy = &opened["approvalPolicy"];
    if !asks {
        let held = match sandbox {
            "danger-full-access" => kind == Some("dangerFullAccess"),
            "read-only" => kind == Some("readOnly"),
            "workspace-write" | "" => matches!(kind, Some("readOnly" | "workspaceWrite")),
            _ => false,
        };
        if *policy != "never" || !held {
            return Ok(None);
        }
    } else if opened["approvalsReviewer"] != "user" {
        return Err(invalid(REVIEWED));
    } else {
        let held = kind == Some("readOnly")
            || (kind == Some("workspaceWrite") && sandbox == "workspace-write");
        if *policy != "on-request" || !held {
            return Err(invalid(
                "Codex did not take this chat's permission mode, so the message was not sent. Choose another mode, or check Codex's settings.",
            ));
        }
    }
    opened["thread"]["id"]
        .as_str()
        .filter(|id| Provider::Codex.valid_session(id))
        .map(|id| Some(id.to_owned()))
        .ok_or_else(|| invalid("invalid provider session ID"))
}

/// A message of the user's with its pictures.
pub(super) fn input(prompt: &str, images: &[PathBuf]) -> Value {
    let images = images
        .iter()
        .map(|path| json!({"type":"localImage","path":path.to_string_lossy()}));
    images
        .chain([json!({"type":"text","text":prompt})])
        .collect()
}

/// The running turn. Dropping it ends the server's input, and with it the server.
pub(super) struct Server {
    thread: String,
    asker: Asker,
    asks: bool,
    /// The tokens of the whole thread, which `exec` reports too.
    spent: Value,
    /// Codex's turn with the user's message, and the one that runs now.
    first: Value,
    turn: Value,
    /// What turns did before Codex said which one has the message.
    early: VecDeque<Value>,
    goal: Goal,
    pub over: bool,
}

/// The goal a thread can work at. Codex begins a turn for it whenever none runs.
#[derive(Default)]
struct Goal {
    /// Whether there is one to work at, and the turn that said so last.
    active: bool,
    told: Value,
    /// The turn has ended, and the next one is to come.
    rests: bool,
}

impl Goal {
    /// Whether there is more to do after `turn`. What the next one says can come before it begins.
    fn goes_on(&self, turn: &Value) -> bool {
        self.active || !(self.told.is_null() || self.told == *turn)
    }
}

impl Server {
    /// Sends the prompt. The thread gives back whether it was sent.
    pub fn start(
        store: Store,
        turn: (Uuid, Uuid),
        (thread, asks): (String, bool),
        pipe: ChildStdin,
        prompt: &str,
        images: &[PathBuf],
        effort: Option<&str>,
    ) -> (Self, JoinHandle<io::Result<()>>) {
        let params = json!({"threadId":thread,"input":input(prompt, images),"effort":effort});
        let start = json!({"id":TURN,"method":"turn/start","params":params});
        let (asker, writing) = Asker::start(store, turn, (thread.clone(), asks), pipe, start);
        let server = Self {
            thread,
            asker,
            asks,
            spent: Value::Null,
            first: Value::Null,
            turn: Value::Null,
            early: VecDeque::new(),
            goal: Goal::default(),
            over: false,
        };
        (server, writing)
    }

    /// The next frame that waited until Codex said which turn has the message.
    pub fn waited(&mut self) -> Option<Value> {
        if self.first.is_null() {
            return None;
        }
        self.early.pop_front()
    }

    /// Whether the frame is of this thread, but not of the turn that runs now.
    pub fn apart(&self, frame: &Value) -> bool {
        let params = &frame["params"];
        let turn = &params["turnId"];
        params["threadId"] == self.thread && turn.is_string() && *turn != self.turn
    }

    /// The event with which `codex exec --json` says the same, if it does. What became of a
    /// message sent into the turn, which `exec` cannot take, is said as Claude says it.
    pub fn event(
        &mut self,
        frame: &Value,
        questions: Option<(&Chats, &mut super::async_questions::Recorder)>,
    ) -> io::Result<Option<Value>> {
        if self.asker.takes(frame) {
            return Ok(None);
        }
        let (method, params) = (frame["method"].as_str(), &frame["params"]);
        let Some(method) = method else {
            if frame["id"] == TURN {
                self.first = frame["result"]["turn"]["id"].clone();
                self.turn = self.first.clone();
            }
            return match frame["error"]["message"].as_str() {
                Some(said) if frame["id"] == TURN => Err(io::Error::other(said)),
                // A yes says only that the message waits for the model.
                Some(_) => Ok(Some(steered(&frame["id"], "cancelled"))),
                _ => Ok(None),
            };
        };
        let reviewer = &params["threadSettings"]["approvalsReviewer"];
        if self.asks
            && (method == "item/autoApprovalReview/started"
                || (method == "thread/settings/updated" && *reviewer != "user"))
        {
            return Err(invalid(REVIEWED));
        }
        // A subagent's thread reports here too. What Codex warns of at its start is of none.
        let of_none = params["threadId"].is_null() && decided::WARNINGS.contains(&method);
        if params["threadId"] != self.thread && !of_none {
            return Ok(inside(method, params));
        }
        // As `exec` does, leave out what is not of the message's turn, or of one that its goal
        // goes on with: Codex can begin one for an older goal before it has the message.
        if let Some(turn) = turn_of(method, params) {
            if self.first.is_null() {
                if self.early.len() == EARLY {
                    return Err(invalid("Codex did not say which turn has the message"));
                }
                self.early.push_back(frame.clone());
                return Ok(None);
            }
            if *turn != self.turn {
                return Ok(None);
            }
        }
        // Only a notification on the selected root thread and current
        // provider turn can name an asynchronous question. Keep the usual
        // message rendering independent of optional question bookkeeping.
        if method == "item/completed"
            && frame.get("id").is_none()
            && let Some((chats, recorder)) = questions
        {
            let _ = recorder.completed(chats, params);
        }
        Ok(match method {
            "turn/started" => {
                if std::mem::take(&mut self.goal.rests) {
                    // `exec` leaves a goal from before this message to the next one too.
                    if params["turn"]["rootTurnId"] != self.first {
                        self.over = true;
                        return Ok(None);
                    }
                    self.turn = params["turn"]["id"].clone();
                }
                Some(json!({"type":"thread.started","thread_id":self.thread}))
            }
            "thread/goal/updated" | "thread/goal/cleared" => {
                self.goal.told = params["turnId"].clone();
                self.goal.active = params["goal"]["status"] == "active";
                self.over |= self.goal.rests && !self.goal.goes_on(&self.turn);
                None
            }
            "thread/tokenUsage/updated" => {
                self.spent = params["tokenUsage"]["total"].clone();
                None
            }
            "turn/plan/updated" => Some(json!({"type":"item.updated","item":plan(params)})),
            MCP_STATUS => {
                let mut told = params.clone();
                told["type"] = super::mcp_servers::REPORT.into();
                Some(told)
            }
            "item/started" if params["item"]["type"] == "userMessage" => {
                Some(steered(&params["item"]["clientId"], "started"))
            }
            // Of any turn, but not of a subagent's thread, whose compaction leaves the chat's
            // history as it was.
            "item/started" | "item/completed" if params["item"]["type"] == "contextCompaction" => {
                Some(json!({"type":method.replace('/', "."),
                    "item":{"type":"context_compaction","id":params["item"]["id"]}}))
            }
            "item/started" | "item/completed" => told(method, params),
            "model/rerouted" => {
                let model = |side: &str| params[side].as_str().unwrap_or("").to_owned();
                let (from, to) = (model("fromModel"), model("toModel"));
                Some(warned(&format!("model rerouted: {from} -> {to}")))
            }
            _ if decided::WARNINGS.contains(&method) => {
                let summary = params["message"].as_str().or(params["summary"].as_str());
                let said = summary.unwrap_or("");
                Some(match params["details"].as_str() {
                    Some(more) if !more.is_empty() => warned(&format!("{said} ({more})")),
                    _ => warned(said),
                })
            }
            // `exec` keeps this to itself.
            "hook/completed" => Some(json!({"type":decided::HOOK,"run":params["run"]})),
            // It waits before it asks its model again.
            "error" if params["willRetry"] == true => {
                let said = said(&params["error"]).unwrap_or_default();
                Some(json!({"type":"error","message":said}))
            }
            "turn/completed" if params["turn"]["status"] == "completed" => {
                // The modes that ask take one turn at a time, also for a goal.
                self.goal.rests = !self.asks && self.goal.goes_on(&self.turn);
                self.over = !self.goal.rests;
                if self.goal.rests {
                    self.asker.rests();
                }
                let spent = &self.spent;
                Some(json!({"type":"turn.completed","usage":{
                    "input_tokens":spent["inputTokens"],
                    "cached_input_tokens":spent["cachedInputTokens"],
                    "output_tokens":spent["outputTokens"],
                    "reasoning_output_tokens":spent["reasoningOutputTokens"]}}))
            }
            "turn/completed" => {
                let error = &params["turn"]["error"];
                let said = said(error);
                let said = said.unwrap_or_else(|| "Codex stopped before the turn was done".into());
                let info = &error["codexErrorInfo"];
                Some(json!({"type":"turn.failed","error":{"message":said,"info":info}}))
            }
            _ => None,
        })
    }
}

/// The turn that something belongs to which the chat shows, or which ends it.
fn turn_of<'a>(method: &str, params: &'a Value) -> Option<&'a Value> {
    match method {
        "item/started" | "item/completed" if params["item"]["type"] == "contextCompaction" => None,
        "item/started" | "item/completed" | "turn/plan/updated" | "error" => {
            Some(&params["turnId"])
        }
        // The first one's hook can come before Codex says which turn has the message.
        "model/rerouted" | "hook/completed" => {
            Some(&params["turnId"]).filter(|turn| turn.is_string())
        }
        "turn/completed" => Some(&params["turn"]["id"]),
        _ => None,
    }
}

/// An error as `exec` words it.
fn said(error: &Value) -> Option<String> {
    let said = error["message"].as_str()?;
    let why = error["additionalDetails"].as_str();
    let why = why.filter(|why| !why.is_empty());
    Some(why.map_or(said.to_owned(), |why| format!("{said} ({why})")))
}

/// What does not end the turn.
fn warned(said: &str) -> Value {
    json!({"type":"item.completed","item":{"type":"error","message":said}})
}

/// The start or the end of an item.
fn told(method: &str, params: &Value) -> Option<Value> {
    Some(json!({"type":method.replace('/', "."),"item":item(&params["item"])?}))
}

/// What another thread of the server did, for the subagent it belongs to.
fn inside(method: &str, params: &Value) -> Option<Value> {
    let thread = params["threadId"].as_str()?;
    Some(match method {
        "turn/started" => subagents::began(thread),
        "item/started" | "item/completed" => subagents::told(thread, told(method, params)?),
        "thread/tokenUsage/updated" => {
            subagents::spent(thread, &params["tokenUsage"]["total"]["totalTokens"])
        }
        "turn/completed" => {
            let turn = &params["turn"];
            let state = match turn["status"].as_str() {
                Some("completed") => State::Completed,
                Some("interrupted") => State::Stopped,
                _ => State::Failed,
            };
            let mut items = turn["items"].as_array().into_iter().flatten().rev();
            let reply = items.find(|item| item["type"] == "agentMessage");
            let said = turn["error"]["message"].as_str();
            let said = said.or_else(|| reply?["text"].as_str());
            subagents::finished(thread, state, said.unwrap_or(""))
        }
        _ => return None,
    })
}

fn steered(message: &Value, state: &str) -> Value {
    json!({"type":"command_lifecycle","command_uuid":message,"state":state})
}

fn plan(params: &Value) -> Value {
    let tasks = params["plan"].as_array().into_iter().flatten();
    let tasks: Vec<_> = tasks
        .map(|task| json!({"text":task["step"],"completed":task["status"] == "completed"}))
        .collect();
    json!({"type":"todo_list","id":"plan","items":tasks})
}

/// An item as `exec` writes it, of the kinds a turn's steps are made of.
fn item(item: &Value) -> Option<Value> {
    let id = &item["id"];
    let status = match item["status"].as_str() {
        Some("inProgress") => "in_progress",
        Some("completed") => "completed",
        // Also what the user denied.
        _ => "failed",
    };
    Some(match item["type"].as_str()? {
        "agentMessage" => json!({"type":"agent_message","id":id,"text":item["text"]}),
        "commandExecution" => json!({"type":"command_execution","id":id,"status":status,
            "command":item["command"],"cwd":item["cwd"],"exit_code":item["exitCode"],
            "aggregated_output":item["aggregatedOutput"]}),
        "fileChange" => {
            let changes = item["changes"].as_array().into_iter().flatten();
            let changes: Vec<_> = changes
                .map(|change| {
                    // Once it is made, the file is where it was moved to.
                    let to = &change["kind"]["move_path"];
                    let moved = status == "completed" && !to.is_null();
                    json!({"path":if moved { to } else { &change["path"] },
                        "kind":change["kind"]["type"],"moved":to,"diff":change["diff"]})
                })
                .collect();
            json!({"type":"file_change","id":id,"status":status,"changes":changes})
        }
        "mcpToolCall" => {
            json!({"type":"mcp_tool_call","id":id,"status":status,
                "server":item["server"],"tool":item["tool"],
                "result":{"content":item["result"]["content"]},"error":item["error"]})
        }
        "imageGeneration" => json!({"type":"image_generation","id":id,"status":item["status"],
            "failure":item["failure"],"result":item["result"],"saved_path":item["savedPath"]}),
        "imageView" => json!({"type":"image_view","id":id,"path":item["path"]}),
        "webSearch" => json!({"type":"web_search","id":id,"query":item["query"]}),
        "reasoning" => {
            let summary = item["summary"].as_array().into_iter().flatten();
            let summary: Vec<_> = summary.filter_map(Value::as_str).collect();
            json!({"type":"reasoning","id":id,"text":summary.join("\n")})
        }
        "collabAgentToolCall" => {
            let tool = match item["tool"].as_str() {
                Some("spawnAgent") => "spawn_agent",
                other => other?,
            };
            let mut agents = item["agentsStates"].clone();
            for (_, agent) in agents.as_object_mut().into_iter().flatten() {
                if agent["status"] == "pendingInit" {
                    agent["status"] = "pending_init".into();
                }
            }
            json!({"type":"collab_tool_call","id":id,"status":status,"tool":tool,
                "prompt":item["prompt"],"agents_states":agents,
                "receiver_thread_ids":item["receiverThreadIds"]})
        }
        // How Codex tells of a subagent that has a name of its own. Its end is its thread's.
        "subAgentActivity" if item["kind"] == "started" => {
            let name = item["agentPath"]
                .as_str()
                .and_then(|p| p.rsplit('/').next());
            json!({"type":"collab_tool_call","id":id,"status":"completed","tool":"spawn_agent",
                "name":name,"agents_states":{},"receiver_thread_ids":[item["agentThreadId"]]})
        }
        _ => return None,
    })
}

/// Lets the server end by itself after its turn, for the last of its session file.
pub(super) fn end(child: &mut Child) {
    let until = Instant::now() + CLOSING;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= until {
            let _ = child.kill();
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests;
