//! A Codex turn that can ask the user, over `codex app-server`, as Orca runs its Codex chats. One
//! process runs one turn. What it reports is put in the words of `codex exec --json`, so that all
//! that reads a turn stays the same, and both go on with the same threads and session files.
use super::{
    BufReader, Chats, Command, Conversation, Provider, Stdio, Store, Uuid,
    asks::codex::Asker,
    copilot::read_version,
    invalid,
    subagents::{self, State},
};
use serde_json::{Value, json};
use std::{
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
const OPENING: Duration = Duration::from_secs(60);
const CLOSING: Duration = Duration::from_secs(10);
/// The id of the request that starts the turn.
const TURN: u64 = 3;
const MCP_STATUS: &str = "mcpServer/startupStatus/updated";
/// How many of these are kept from before the thread is open.
const EARLY: usize = 1024;
/// Not read here, and long or many.
const UNREAD: [&str; 6] = [
    "turn/diff/updated",
    "item/agentMessage/delta",
    "item/commandExecution/outputDelta",
    "item/reasoning/textDelta",
    "item/reasoning/summaryTextDelta",
    "command/exec/outputDelta",
];

/// The sandbox of a permission mode in which Codex asks for what goes past it.
pub(super) fn sandbox(permission: Option<&str>) -> Option<&'static str> {
    match permission {
        Some("ask") => Some("read-only"),
        Some("accept-edits") => Some("workspace-write"),
        _ => None,
    }
}

type Pipes = (ChildStdin, BufReader<ChildStdout>);

pub(super) struct Opened {
    pub child: Child,
    pub pipes: Pipes,
    pub thread: String,
    /// What it told of MCP servers before it answered, for `Server::event`.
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
/// where this Codex cannot run the turn so; nothing was sent to the model then. `config` is what
/// `exec` has as options for the bot's own tools.
pub(super) fn open(
    chats: &Chats,
    chat: &Conversation,
    exec: &Command,
    config: &[String],
    previous: Option<&str>,
    (permission, model): (Option<&str>, Option<&str>),
) -> io::Result<Option<Opened>> {
    let Some(sandbox) = sandbox(permission) else {
        return Ok(None);
    };
    let (mut child, mut pipes) = spawn(chats, chat, exec, config)?;
    let mut params = json!({"model":model,"sandbox":sandbox,
        "approvalPolicy":"on-request","approvalsReviewer":"user",
        "cwd":env::current_dir()?.to_str()});
    let method = match previous {
        Some(id) => {
            params["threadId"] = id.into();
            params["excludeTurns"] = true.into();
            "thread/resume"
        }
        None => "thread/start",
    };
    let (send, opened) = mpsc::channel();
    thread::spawn(move || {
        let thread = handshake(&mut pipes, method, params);
        let _ = send.send(thread.map(|thread| (thread, pipes)));
    });
    let opened = opened.recv_timeout(OPENING);
    let checked = match opened {
        Ok(Ok(((thread, early), pipes))) => {
            check(&thread, sandbox).map(|id| Some((id, early, pipes)))
        }
        _ => Ok(None),
    };
    match checked {
        Ok(Some((thread, early, pipes))) => Ok(Some(Opened {
            child,
            pipes,
            thread,
            early,
        })),
        refused => {
            let _ = child.kill();
            let _ = child.wait();
            refused.map(|_| None)
        }
    }
}

fn handshake(pipes: &mut Pipes, method: &str, params: Value) -> io::Result<(Value, Vec<Value>)> {
    let mut early = Vec::new();
    if !greet(pipes, &mut early)? {
        return Err(invalid("This Codex cannot ask the user"));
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
        if frame["method"] == MCP_STATUS && early.len() < EARLY {
            early.push(frame);
        }
    }
}

const REVIEWED: &str = "Codex would let its own reviewer answer for you in this chat, so Ruca did not go on. Set approvals_reviewer to user in Codex's settings, or ask who manages them, then send the message again.";

/// The id of the opened thread, if it asks the user and holds to the chat's permission mode.
fn check(opened: &Value, sandbox: &str) -> io::Result<String> {
    if opened["approvalsReviewer"] != "user" {
        return Err(invalid(REVIEWED));
    }
    let kind = opened["sandbox"]["type"].as_str();
    let held = kind == Some("readOnly")
        || (kind == Some("workspaceWrite") && sandbox == "workspace-write");
    if opened["approvalPolicy"] != "on-request" || !held {
        return Err(invalid(
            "Codex did not take this chat's permission mode, so the message was not sent. Choose another mode, or check Codex's settings.",
        ));
    }
    opened["thread"]["id"]
        .as_str()
        .filter(|id| Provider::Codex.valid_session(id))
        .map(str::to_owned)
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
    /// The tokens of the whole thread, which `exec` reports too.
    spent: Value,
    pub over: bool,
}

impl Server {
    /// Sends the prompt. The thread gives back whether it was sent.
    pub fn start(
        store: Store,
        turn: (Uuid, Uuid),
        thread: String,
        pipe: ChildStdin,
        prompt: &str,
        images: &[PathBuf],
        effort: Option<&str>,
    ) -> (Self, JoinHandle<io::Result<()>>) {
        let params = json!({"threadId":thread,"input":input(prompt, images),"effort":effort});
        let start = json!({"id":TURN,"method":"turn/start","params":params});
        let (asker, writing) = Asker::start(store, turn, thread.clone(), pipe, start);
        let server = Self {
            thread,
            asker,
            spent: Value::Null,
            over: false,
        };
        (server, writing)
    }

    /// The event with which `codex exec --json` says the same, if it does. What became of a
    /// message sent into the turn, which `exec` cannot take, is said as Claude says it.
    pub fn event(&mut self, frame: &Value) -> io::Result<Option<Value>> {
        if self.asker.takes(frame) {
            return Ok(None);
        }
        let (method, params) = (frame["method"].as_str(), &frame["params"]);
        let Some(method) = method else {
            return match frame["error"]["message"].as_str() {
                Some(said) if frame["id"] == TURN => Err(io::Error::other(said)),
                // A yes says only that the message waits for the model.
                Some(_) => Ok(Some(steered(&frame["id"], "cancelled"))),
                _ => Ok(None),
            };
        };
        let reviewer = &params["threadSettings"]["approvalsReviewer"];
        if method == "item/autoApprovalReview/started"
            || (method == "thread/settings/updated" && *reviewer != "user")
        {
            return Err(invalid(REVIEWED));
        }
        // A subagent's thread reports here too.
        if params["threadId"] != self.thread {
            return Ok(inside(method, params));
        }
        Ok(match method {
            "turn/started" => Some(json!({"type":"thread.started","thread_id":self.thread})),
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
            // Not for a subagent's thread, whose compaction leaves the chat's history as it was.
            "item/started" | "item/completed" if params["item"]["type"] == "contextCompaction" => {
                Some(json!({"type":method.replace('/', "."),
                    "item":{"type":"context_compaction","id":params["item"]["id"]}}))
            }
            "item/started" | "item/completed" => told(method, params),
            // It waits before it asks its model again.
            "error" if params["willRetry"] == true => {
                let error = &params["error"];
                let mut said = error["message"].as_str().unwrap_or("").to_owned();
                if let Some(why) = error["additionalDetails"].as_str() {
                    said = format!("{said} ({why})");
                }
                Some(json!({"type":"error","message":said}))
            }
            "turn/completed" if params["turn"]["status"] == "completed" => {
                self.over = true;
                let spent = &self.spent;
                Some(json!({"type":"turn.completed","usage":{
                    "input_tokens":spent["inputTokens"],
                    "cached_input_tokens":spent["cachedInputTokens"],
                    "output_tokens":spent["outputTokens"],
                    "reasoning_output_tokens":spent["reasoningOutputTokens"]}}))
            }
            "turn/completed" => {
                let said = params["turn"]["error"]["message"].as_str();
                let said = said.unwrap_or("Codex stopped before the turn was done");
                Some(json!({"type":"turn.failed","error":{"message":said}}))
            }
            _ => None,
        })
    }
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
                .map(|change| json!({"path":change["path"],"kind":change["kind"]["type"]}))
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
