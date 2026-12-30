//! Gemini's turns over the Agent Client Protocol, on its own stdio. A message it cannot take that way
//! goes to `gemini --output-format stream-json`, which cannot ask: `Chats::gemini_open` decides that
//! before anything of the message was sent, so no message is sent twice.
use super::{
    Chats, Conversation, Provider, RESULT_LIMIT, Uuid, approvals, asks::acp::Asker,
    codex_server::FRAME_LIMIT, context_usage, copilot, delegation, images, invalid, live, retries,
    signed_out, steps, stopped, usage, wire,
};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::resources::turn_tree::TurnTree;
use rusqlite::params;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

mod input;
mod tools;
pub(super) use input::is_command;

/// The oldest whose protocol all messages go over. Orca asks for the same one.
const OLDEST: copilot::Version = (0, 68, 0);
/// Gemini first connects its MCP servers.
const OPENING: Duration = Duration::from_secs(60);
const CLOSING: Duration = Duration::from_secs(5);
/// Its approval modes as the protocol names them, each with more rights than the one before.
const MODES: [&str; 4] = ["plan", "default", "autoEdit", "yolo"];
const PERMISSION: &str = "session/request_permission";
const POLL: Duration = Duration::from_millis(50);
const MAX_PENDING: usize = 8;
const MAX_REQUESTS: usize = 64;

struct Pending {
    id: Value,
    offer: approvals::Offer,
    deadline: Instant,
    selected: Option<String>,
}

struct Peer<'a> {
    input: Box<dyn Write + Send>,
    /// Once somebody at the desktop can answer. It has the input then.
    asker: Option<Asker>,
    frames: Receiver<io::Result<Value>>,
    priority_frames: Arc<AtomicUsize>,
    chats: &'a Chats,
    chat: Uuid,
    sid: Uuid,
    /// The ID of the last request, and whether Gemini still works on it.
    last: u64,
    busy: bool,
    /// Until when Gemini has to have answered, before its turn starts.
    until: Option<Instant>,
    /// A new session that is not the chat's yet.
    fresh: Option<String>,
    native: Option<String>,
    pending: Vec<Pending>,
    next_poll: Instant,
    seen: BTreeSet<String>,
}

// Count replies, server requests and withdrawals before the reader blocks
// on the one-frame channel. A progress update may be in front of them.
fn priority(frame: &Value) -> bool {
    frame.get("id").is_some() || matches!(frame["method"].as_str(), None | Some("$/cancel_request"))
}

fn read_frame(output: &mut impl BufRead) -> io::Result<Value> {
    let mut line = Vec::new();
    while !wire::event(&line) {
        line.clear();
        output
            .by_ref()
            .take((FRAME_LIMIT + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if line.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Gemini CLI ended before it answered",
            ));
        }
        // It then takes what is written to it for the code to sign in with.
        if line.starts_with(b"https://accounts.google.com/") {
            return Err(signed_out::error(
                "Gemini CLI is not signed in and asked for a code",
            ));
        }
    }
    if line.len() > FRAME_LIMIT {
        return Err(invalid("Gemini ACP frame exceeds 32 MiB"));
    }
    let frame = wire::parse(&line)?;
    if frame["jsonrpc"] != "2.0" {
        return Err(invalid("Invalid Gemini ACP frame"));
    }
    Ok(frame)
}

impl Drop for Peer<'_> {
    fn drop(&mut self) {
        for request in &self.pending {
            let _ = self.chats.finish_approval(request.offer.item_id, false);
        }
    }
}

impl Peer<'_> {
    fn send(&mut self, value: &Value) -> io::Result<()> {
        if let Some(asker) = &self.asker {
            asker.send(value);
            return Ok(());
        }
        serde_json::to_writer(&mut self.input, value)?;
        self.input.write_all(b"\n")?;
        self.input.flush()
    }

    fn cancel(&mut self, id: &Value) -> io::Result<()> {
        if let Some(index) = self.pending.iter().position(|p| p.id == *id) {
            let request = self.pending.remove(index);
            self.chats.finish_approval(request.offer.item_id, false)?;
        }
        self.send(&json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}}))
    }

    fn permission(&mut self, id: &Value, params: &Value) -> io::Result<()> {
        let Some(native) = self.native.as_deref() else {
            return self.cancel(id);
        };
        let valid = id.is_i64()
            || id.is_u64()
            || id.as_str().is_some_and(|s| {
                !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control)
            });
        if !valid
            || self.seen.len() >= MAX_REQUESTS
            || !self.seen.insert(id.to_string())
            || self.pending.len() >= MAX_PENDING
        {
            return self.cancel(id);
        }
        let deadline = Instant::now() + approvals::LIFETIME;
        match self
            .chats
            .offer_approval(self.chat, self.sid, native, params)?
        {
            Some(offer) => {
                self.pending.push(Pending {
                    id: id.clone(),
                    offer,
                    deadline,
                    selected: None,
                });
                Ok(())
            }
            None => self.cancel(id),
        }
    }

    // Wait for a provider frame or a user decision. Continue draining ACP
    // while a card is visible so client requests can be withdrawn promptly.
    fn receive(&mut self, notify: &mut impl FnMut(&Value) -> io::Result<()>) -> io::Result<Value> {
        let closed = || invalid("Gemini ACP connection ended");
        loop {
            if self.pending.is_empty() {
                let Some(until) = self.until else {
                    return self.frames.recv().map_err(|_| closed())?;
                };
                let late = || invalid("Gemini CLI did not answer in time");
                let left = until.saturating_duration_since(Instant::now());
                // One that never stops talking has not answered either.
                if left.is_zero() {
                    return Err(late());
                }
                return self.frames.recv_timeout(left).map_err(|e| match e {
                    RecvTimeoutError::Timeout => late(),
                    RecvTimeoutError::Disconnected => closed(),
                })?;
            }
            if let Some(expired) = self.pending.iter().find(|p| Instant::now() >= p.deadline) {
                let id = expired.id.clone();
                self.cancel(&id)?;
                continue;
            }
            // Progress notifications must not restart the decision timer.
            let wait = self.next_poll.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                match self.frames.recv_timeout(wait) {
                    Ok(frame) => return frame,
                    Err(RecvTimeoutError::Disconnected) => return Err(closed()),
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
            self.next_poll = Instant::now() + POLL;
            for index in (0..self.pending.len()).rev() {
                let pending = &mut self.pending[index];
                let native = self.native.as_deref().ok_or_else(closed)?;
                if pending.selected.is_none() {
                    match self.chats.poll_approval(&pending.offer, native)? {
                        approvals::Action::Wait => continue,
                        approvals::Action::Cancel => {
                            let id = pending.id.clone();
                            self.cancel(&id)?;
                            continue;
                        }
                        approvals::Action::Select(option) => pending.selected = Some(option),
                    }
                }
                // Consume at most one queued notification before rechecking
                // ownership. Preserve text chunks and native session checks.
                match self.frames.try_recv() {
                    Ok(Ok(frame)) if !priority(&frame) => {
                        if frame["method"] == "session/update" {
                            notify(&frame["params"])?;
                        }
                    }
                    Ok(frame) => {
                        self.next_poll = Instant::now();
                        return frame;
                    }
                    Err(TryRecvError::Disconnected) => return Err(closed()),
                    Err(TryRecvError::Empty) => {}
                }
                if !self.chats.may_write_approval(
                    &pending.offer,
                    native,
                    pending.selected.as_deref().unwrap_or_default(),
                ) {
                    let id = pending.id.clone();
                    self.cancel(&id)?;
                    continue;
                }
                // A withdrawal, EOF or final result may have arrived during
                // SQLite work. Handle it in wire order and retry immediately
                // if this selection survives. Updates alone never defer it.
                if self.priority_frames.load(Ordering::Acquire) != 0 {
                    self.next_poll = Instant::now();
                    return self.frames.recv().map_err(|_| closed())?;
                }
                let request = self.pending.remove(index);
                let item = request.offer.item_id;
                if Instant::now() >= request.deadline {
                    self.chats.finish_approval(item, false)?;
                    self.cancel(&request.id)?;
                    continue;
                }
                let result = self.send(&json!({"jsonrpc":"2.0","id":request.id,
                    "result":{"outcome":{"outcome":"selected","optionId":request.selected}}}));
                self.chats.finish_approval(item, result.is_ok())?;
                result?;
            }
        }
    }

    /// The chat goes on with a new session only once the model replied in it: Gemini loads none in
    /// which the first message failed, so the chat could never go on.
    fn replied(&mut self, frame: &Value) -> io::Result<()> {
        let replies = match frame["params"]["update"]["sessionUpdate"].as_str() {
            Some(kind) => ["agent_message_chunk", "usage_update"].contains(&kind),
            None => frame["method"] == PERMISSION,
        };
        if replies
            && let Some(thread) = &self.fresh
            && frame["params"]["sessionId"] == **thread
        {
            let chat = self.chat.to_string();
            self.chats.keep(
                "UPDATE chats SET thread=? WHERE id=?",
                params![thread, chat],
            )?;
            self.fresh = None;
        }
        Ok(())
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
        notify: impl FnMut(&Value) -> io::Result<()>,
    ) -> io::Result<Value> {
        self.ask(method, params, notify)?.map_err(|e| failure(&e))
    }

    /// The result, or the error Gemini answered with.
    fn ask(
        &mut self,
        method: &str,
        params: Value,
        mut notify: impl FnMut(&Value) -> io::Result<()>,
    ) -> io::Result<Result<Value, Value>> {
        self.last += 1;
        let id = self.last;
        let mut request = json!({"jsonrpc":"2.0","id":id,"method":method});
        request["params"] = params;
        self.busy = true;
        self.send(&request)?;
        drop(request);
        loop {
            let frame = self.receive(&mut notify)?;
            if priority(&frame) {
                self.priority_frames.fetch_sub(1, Ordering::AcqRel);
            }
            self.replied(&frame)?;
            if self.asker.as_mut().is_some_and(|asker| asker.takes(&frame)) {
                continue;
            }
            if let Some(method) = frame["method"].as_str() {
                if let Some(server_id) = frame.get("id") {
                    if method == PERMISSION {
                        self.permission(server_id, &frame["params"])?;
                    } else {
                        self.send(&json!({"jsonrpc":"2.0","id":server_id,"error":{"code":-32601,"message":"Unsupported client method"}}))?;
                    }
                } else if method == "$/cancel_request" {
                    let withdrawn = &frame["params"]["requestId"];
                    if self.pending.iter().any(|p| p.id == *withdrawn) {
                        self.cancel(withdrawn)?;
                    }
                } else if method == "session/update" {
                    notify(&frame["params"])?;
                }
            } else if frame["id"].as_u64() == Some(id) {
                self.busy = false;
                if let Some(error) = frame.get("error") {
                    return Ok(Err(error.clone()));
                }
                let result = frame.get("result").cloned();
                return result
                    .map(Ok)
                    .ok_or_else(|| invalid("Missing Gemini ACP result"));
            } else {
                return Err(invalid("Unexpected Gemini ACP response ID"));
            }
        }
    }
}

impl Peer<'_> {
    /// Opens the chat's session, or a new one, and checks that Gemini works in it with the rights
    /// the user chose. Nothing of this reaches the model.
    fn open(&mut self, cwd: &Path, previous: Option<&str>, turn: &Wanted) -> io::Result<Ready> {
        self.until = Some(Instant::now() + OPENING);
        let hello = json!({"protocolVersion":1,"clientCapabilities":{}});
        let init = self.request("initialize", hello, |_| Ok(()))?;
        let able = &init["agentCapabilities"];
        if init["protocolVersion"] != 1
            || (turn.pictures && able["promptCapabilities"]["image"] != true)
        {
            return Err(invalid(
                "The installed Gemini CLI does not support ACP image input",
            ));
        }
        let version = init["agentInfo"]["version"].as_str();
        let version = version.and_then(copilot::read_version);
        if !turn.pictures && version.is_none_or(|version| version < OLDEST) {
            return Err(invalid("That needs Gemini CLI 0.68.0 or later"));
        }
        // The folder as Gemini itself finds it, resolved: its sessions are kept by that name.
        let cwd = cwd
            .to_str()
            .ok_or_else(|| invalid("Gemini ACP requires a UTF-8 workspace path"))?;
        if !turn.servers.is_empty() && version.is_none_or(|version| version < OLDEST) {
            return Err(invalid("Bot tools need Gemini CLI 0.68.0 or later"));
        }
        let mut session = json!({"cwd":cwd,"mcpServers":turn.servers});
        let (opened, thread) = if let Some(previous) = previous {
            if able["loadSession"] != true {
                return Err(invalid(
                    "The installed Gemini CLI cannot load the saved conversation",
                ));
            }
            session["sessionId"] = previous.into();
            let loaded = self.request("session/load", session, |update| {
                check_session(update, previous)
            })?;
            self.replay_ends()?;
            (loaded, previous.to_owned())
        } else {
            let new = self.request("session/new", session, |_| Ok(()))?;
            let thread = new["sessionId"]
                .as_str()
                .filter(|id| Provider::Gemini.valid_session(id))
                .ok_or_else(|| invalid("Invalid Gemini ACP session ID"))?
                .to_owned();
            (new, thread)
        };
        self.confirm(&thread, &opened["modes"]["currentModeId"], turn)?;
        self.fresh = previous.is_none().then(|| thread.clone());
        self.until = None;
        Ok(Ready {
            thread,
            closes: able["sessionCapabilities"]["close"].is_object(),
        })
    }

    /// Loading tells the old messages again. Gemini before 0.68.0 goes on with that after it said
    /// that the session is loaded, with the next as soon as one is written. So none is left once
    /// a request was there and back without one in between.
    fn replay_ends(&mut self) -> io::Result<()> {
        let mut told = true;
        while told {
            told = false;
            // Nobody knows it, and that is the answer.
            let _ = self.ask("_ruca/replayed", json!({}), |_| {
                told = true;
                Ok(())
            })?;
        }
        Ok(())
    }

    fn confirm(&mut self, thread: &str, told: &Value, turn: &Wanted) -> io::Result<()> {
        const UNTRUSTED: &str =
            "Gemini CLI does not trust this folder. Run `gemini` there once and trust the folder";
        // The versions that do not say it only get pictures.
        let pictures_only = turn.pictures_only();
        if *told != turn.mode && !(pictures_only && told.is_null()) {
            return Err(match told.as_str() {
                Some("default") => invalid(UNTRUSTED),
                _ => invalid("Gemini CLI did not confirm the permission you chose"),
            });
        }
        // It works in the default mode in any folder, and does not say which one it trusts. But only
        // there can the mode be another. Pictures have no other way, and get what was chosen.
        if turn.mode == "default" && !pictures_only {
            for mode in ["autoEdit", "default"] {
                let set = json!({"sessionId":thread,"modeId":mode});
                self.ask("session/set_mode", set, |_| Ok(()))?
                    .map_err(|_| invalid(UNTRUSTED))?;
            }
        }
        Ok(())
    }
}

/// What a turn needs of Gemini.
struct Wanted {
    mode: &'static str,
    pictures: bool,
    servers: Vec<Value>,
}

impl Wanted {
    fn pictures_only(&self) -> bool {
        self.pictures && self.servers.is_empty()
    }
}

struct Ready {
    thread: String,
    /// It ends a session when asked to.
    closes: bool,
}

/// Gemini with the chat's session open, before it was sent anything of the message.
pub(super) struct Opened<'a> {
    child: Child,
    diagnostics: JoinHandle<String>,
    peer: Peer<'a>,
    session: Ready,
    mode: &'static str,
}

impl Chats {
    /// Starts Gemini for a message and opens the chat's session, or gives none when the message
    /// has to go to it without the protocol. `base` is the command of `agent` so far.
    pub(super) fn gemini_open(
        &self,
        (chat, sid): (&Conversation, Uuid),
        previous: Option<&str>,
        prompt: &images::Message,
        (approval, model): (&str, Option<&str>),
        (agent, base): (&delegation::Agent, &Command),
        servers: Vec<Value>,
    ) -> io::Result<Option<Opened<'_>>> {
        let turn = Wanted {
            servers,
            mode: match approval {
                "auto_edit" => "autoEdit",
                "yolo" => "yolo",
                _ => "default",
            },
            pictures: matches!(prompt, images::Message::Gemini(_)),
        };
        let mut cmd = Command::new(&agent.exe);
        if agent.handoff {
            // A task handed over by another bot does not get the whole environment. This way
            // `input` sees that, too.
            for (name, _) in env::vars_os() {
                cmd.env_remove(name);
            }
        }
        for (name, value) in base.get_envs() {
            match value {
                Some(value) => cmd.env(name, value),
                None => cmd.env_remove(name),
            };
        }
        let opened = if input::is_command(prompt) {
            Err(invalid(
                "A message that begins with `/` or `$` goes to it as a command",
            ))
        } else if input::sandboxed(&cmd, &chat.cwd) {
            Err(invalid(
                "Gemini CLI takes neither pictures nor questions while its sandbox is on (`tools.sandbox` in its settings, or `GEMINI_SANDBOX`)",
            ))
        } else if input::hooked(&cmd, &chat.cwd) {
            Err(invalid(
                "Gemini CLI takes neither pictures nor questions while its tools have hooks (`BeforeTool` or `AfterTool` in its settings, the project's or an extension's)",
            ))
        } else {
            cmd.args(["--acp", "--approval-mode", approval]);
            cmd.args(model.iter().flat_map(|model| ["--model", *model]));
            cmd.args(base.get_args());
            self.gemini_start((chat, sid), previous, &turn, cmd)
        };
        match opened {
            Ok(opened) => Ok(Some(opened)),
            Err(error) if turn.pictures || !turn.servers.is_empty() => Err(error),
            Err(error) => {
                if self.asks_enabled(sid)? {
                    let why = steps::step("", &error.to_string()).target;
                    let said = format!(
                        "Gemini could not ask you in this turn, so what needs your approval is refused. {why}."
                    );
                    self.note((chat.id, sid), &said)?;
                }
                Ok(None)
            }
        }
    }

    fn gemini_start(
        &self,
        (chat, sid): (&Conversation, Uuid),
        previous: Option<&str>,
        turn: &Wanted,
        mut cmd: Command,
    ) -> io::Result<Opened<'_>> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let diagnostics = super::last_words(child.stderr.take().unwrap());
        let (send, frames) = mpsc::sync_channel(1);
        let priority_frames = Arc::new(AtomicUsize::new(0));
        let queued = priority_frames.clone();
        thread::spawn(move || {
            loop {
                let frame = read_frame(&mut output);
                let failed = frame.is_err();
                if failed || frame.as_ref().is_ok_and(priority) {
                    queued.fetch_add(1, Ordering::Release);
                }
                if send.send(frame).is_err() || failed {
                    break;
                }
            }
        });
        let mut peer = Peer {
            input: Box::new(BufWriter::new(input)),
            asker: None,
            frames,
            priority_frames,
            chats: self,
            chat: chat.id,
            sid,
            last: 0,
            busy: false,
            until: None,
            fresh: None,
            native: None,
            pending: vec![],
            next_poll: Instant::now(),
            seen: BTreeSet::new(),
        };
        match peer.open(&chat.cwd, previous, turn) {
            Ok(session) => Ok(Opened {
                child,
                diagnostics,
                peer,
                session,
                mode: turn.mode,
            }),
            Err(error) => {
                // Before its input ends: one in a sandbox would start on what it has read.
                kill(&mut child);
                drop(peer);
                Err(explained(error, diagnostics))
            }
        }
    }

    /// Sends the message, after what was `retold`. From here on it goes no other way.
    pub(super) fn gemini_turn(
        &self,
        (chat, sid): (&Conversation, Uuid),
        opened: Opened<'_>,
        prompt: images::Message,
        retold: Option<String>,
    ) -> io::Result<()> {
        let Opened {
            mut child,
            diagnostics,
            mut peer,
            session,
            mode,
        } = opened;
        let mut blocks = input::blocks(prompt, &chat.cwd);
        if let Some(retold) = retold {
            blocks.insert(0, json!({"type":"text","text":retold}));
        }
        let turn = self.gemini_prompt((chat.id, sid), &mut peer, &session.thread, mode, blocks);
        let gone = [io::ErrorKind::UnexpectedEof, io::ErrorKind::BrokenPipe];
        if peer.busy && turn.as_ref().is_err_and(|e| !gone.contains(&e.kind())) {
            // Ruca gave up what Gemini still works on, and it would go on with its tools.
            kill(&mut child);
            return turn;
        }
        if session.closes {
            let _ = peer.send(&json!({"jsonrpc":"2.0","id":peer.last + 1,
                "method":"session/close","params":{"sessionId":session.thread}}));
        }
        // Its input ends here, and with it Gemini and the command it still runs.
        drop(peer);
        end(child, turn, diagnostics)
    }

    fn gemini_prompt(
        &self,
        (chat, sid): (Uuid, Uuid),
        peer: &mut Peer<'_>,
        thread: &str,
        mode: &str,
        blocks: Vec<Value>,
    ) -> io::Result<()> {
        let mut answer = String::new();
        // Where the reply that comes in now begins, after the last tool.
        let mut reply = 0;
        let mut taken = Vec::new();
        let mut calls = tools::Calls::default();
        let mut waiting = retries::Waiting::default();
        let mut context = context_usage::Tracker::new(&self.db, chat);
        let mut live = live::Writer::new(&self.store, sid, Provider::Gemini);
        let store = |text: &str| {
            let store = "UPDATE turns SET answer=? WHERE session=?";
            self.keep(store, params![text, sid.to_string()])
        };
        let mut prompt = json!({"sessionId":thread});
        prompt["prompt"] = Value::Array(blocks);
        if self.turn_approvals_enabled(sid)? {
            peer.native = Some(thread.to_owned());
        } else if self.asks_enabled(sid)? {
            let input = std::mem::replace(&mut peer.input, Box::new(io::sink()));
            let store = self.store.clone();
            let turn = (chat, sid);
            peer.asker = Some(Asker::start(store, turn, Provider::Gemini, thread, input));
        }
        let outcome = peer.ask("session/prompt", prompt, |event| {
            check_session(event, thread)?;
            let update = &event["update"];
            context.observe(Provider::Gemini, update);
            waiting.observe(&self.db, sid, Provider::Gemini, update);
            if calls.observe(&mut taken, update, crate::now()) {
                steps::long::place(&mut taken, answer.len());
                self.store_steps(sid, &mut taken)?;
            }
            // What it said before is a whole message now.
            if update["toolCallId"].is_string() {
                if answer.len() > reply {
                    store(&answer)?;
                    reply = answer.len();
                }
                live.settle_reply(reply, &taken);
            }
            if update["sessionUpdate"] == "agent_message_chunk"
                && update["content"]["type"] == "text"
            {
                let text = update["content"]["text"]
                    .as_str()
                    .ok_or_else(|| invalid("Invalid Gemini ACP text"))?;
                // It tells a change of its mode as words of its own.
                if let Some(now) = text.strip_prefix("[MODE_UPDATE] ").and_then(rights) {
                    if Some(now) > rights(mode) {
                        return Err(invalid(
                            "Gemini took more rights than you chose, so Ruca stopped it",
                        ));
                    }
                    return Ok(());
                }
                // The reply broke off, and this is the start of another try.
                if update["_meta"]["reset"] == true {
                    answer.truncate(reply);
                    live.settle_reply(reply, &taken);
                }
                if answer.len() + text.len() > RESULT_LIMIT {
                    return Err(invalid("assistant response exceeds 1 MiB"));
                }
                answer.push_str(text);
                live.message(live::REPLY, text);
            }
            Ok(())
        });
        // Also what it had not finished when it broke off: nothing tells where a message ends.
        store(&answer)?;
        let result = outcome?.map_err(|error| {
            super::limits::prompt_error(self, Provider::Gemini, sid, &error);
            failure(&error)
        })?;
        match result["stopReason"].as_str() {
            Some("end_turn") if answer.trim().is_empty() && taken.is_empty() => {
                return Err(invalid("Gemini ended its turn without an answer"));
            }
            Some("end_turn") => {}
            Some("max_tokens") => {
                return Err(invalid("Gemini reached the longest answer it can give"));
            }
            Some("max_turn_requests") => {
                return Err(invalid(
                    "Gemini reached the most steps its settings allow in a turn, or it repeated itself",
                ));
            }
            other => {
                let why = steps::step("", other.unwrap_or("no reason given")).target;
                return Err(invalid(&format!("Gemini stopped before its end: {why}")));
            }
        }
        let used = &result["usage"];
        let mut tokens = usage::Capture::default();
        tokens.observe(
            Provider::Gemini,
            &json!({"type":"result","stats":{"input_tokens":used["inputTokens"],
                "output_tokens":used["outputTokens"],
                "cached_input_tokens":used["cachedReadTokens"]}}),
        );
        let _ = tokens.save(&self.db, sid);
        Ok(())
    }
}

/// How many rights a mode has, by its place among them.
fn rights(mode: &str) -> Option<usize> {
    MODES.iter().position(|known| *known == mode)
}

/// What went wrong, in the words for the user. The model's service answers in JSON of its own.
fn failure(error: &Value) -> io::Error {
    let said = error["data"]["details"].as_str();
    let said = said.or(error["message"].as_str());
    let said = said.unwrap_or("Gemini ACP request failed");
    let inner = serde_json::from_str::<Value>(said).unwrap_or_default();
    let said = inner["error"]["message"].as_str().unwrap_or(said);
    // With no more than a key in its environment it opens a new session, but none that was saved.
    if error["code"] == -32000 && said.starts_with("Authentication required") {
        return signed_out::error(said);
    }
    io::Error::other(said.chars().take(4096).collect::<String>())
}

/// With what Gemini printed, if it died.
fn explained(error: io::Error, diagnostics: JoinHandle<String>) -> io::Error {
    if error.kind() != io::ErrorKind::UnexpectedEof {
        return error;
    }
    match copilot::printed(diagnostics).trim() {
        "" => error,
        printed => io::Error::new(error.kind(), format!("{error} ({printed})")),
    }
}

/// Ends Gemini with all it started. The process Ruca started only runs the one that works, which
/// would be left.
fn kill(child: &mut Child) {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let tree = TurnTree::below(child.id()).map(|mut tree| {
        tree.look();
        tree
    });
    let _ = child.kill();
    let _ = child.wait();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    drop(tree);
}

fn stays(child: &mut Child, limit: Duration) -> io::Result<bool> {
    let until = Instant::now() + limit;
    while child.try_wait()?.is_none() {
        if Instant::now() >= until {
            return Ok(true);
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(false)
}

/// Waits for Gemini, whose input has ended. One that knows no `session/close` stays if it has an
/// MCP server, but ends itself and that server when asked to.
fn end(mut child: Child, turn: io::Result<()>, diagnostics: JoinHandle<String>) -> io::Result<()> {
    let stayed = stays(&mut child, CLOSING)?;
    if stayed {
        #[cfg(unix)]
        // SAFETY: it is not reaped yet.
        unsafe {
            libc::kill(child.id() as i32, libc::SIGTERM);
        }
        if cfg!(not(unix)) || stays(&mut child, Duration::from_secs(2))? {
            kill(&mut child);
        }
    }
    let (_, cut) = stopped::end(&mut child, &turn)?;
    let Err(error) = turn else {
        return Ok(());
    };
    if cut && !stayed {
        return Err(stopped::died());
    }
    Err(explained(error, diagnostics))
}

fn check_session(update: &Value, thread: &str) -> io::Result<()> {
    if update["sessionId"] != thread {
        return Err(invalid("Gemini ACP event has a different session ID"));
    }
    Ok(())
}

#[test]
fn a_line_that_is_no_frame_is_passed_over() {
    let mut output =
        &b"Loaded cached credentials.\n\n{ a: 1 }\n{\"jsonrpc\":\"2.0\",\"id\":1}\n"[..];
    assert_eq!(read_frame(&mut output).unwrap()["id"], 1);
    assert!(read_frame(&mut output).is_err());
}

#[test]
fn a_gemini_that_waits_to_be_signed_in_is_not_waited_for() {
    let mut output =
        &b"Please visit the following URL:\n\nhttps://accounts.google.com/o/oauth2/v2/auth?x\n"[..];
    let error = read_frame(&mut output).unwrap_err().to_string();
    assert!(error.contains("not signed in"), "{error}");
}

#[test]
fn an_error_is_told_in_its_innermost_words() {
    let said = |error: Value| failure(&error).to_string();
    let service = json!({"error":{"code":429,"message":"No quota left"}}).to_string();
    assert_eq!(said(json!({"code":429,"message":service})), "No quota left");
    let internal =
        json!({"code":-32603,"message":"Internal error","data":{"details":"No session"}});
    assert_eq!(said(internal), "No session");
    let no_way = json!({"code":-32000,"message":"Authentication required"});
    assert!(signed_out::is(&failure(&no_way)));
    assert_eq!(said(json!({"message":"x".repeat(9999)})).len(), 4096);
    assert_eq!(said(json!({"message":7})), "Gemini ACP request failed");
}

#[test]
fn a_gemini_that_does_not_answer_is_not_waited_for_forever() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
    // Held, as by one that reads its input to the end first.
    let (_silent, frames) = mpsc::sync_channel(1);
    let mut peer = Peer {
        input: Box::new(io::sink()),
        asker: None,
        frames,
        priority_frames: Arc::default(),
        chats: &chats,
        chat: Uuid::new_v4(),
        sid: Uuid::new_v4(),
        last: 0,
        busy: false,
        until: Some(Instant::now() + Duration::from_millis(50)),
        fresh: None,
        native: None,
        pending: vec![],
        next_poll: Instant::now(),
        seen: BTreeSet::new(),
    };
    let error = peer
        .request("initialize", json!({}), |_| Ok(()))
        .unwrap_err();
    assert!(error.to_string().contains("in time"), "{error}");
    Ok(())
}

#[cfg(test)]
mod bot_tests {
    use super::*;

    #[test]
    fn an_image_with_bot_tools_requires_permission_and_trust_checks() {
        let mut wanted = Wanted {
            mode: "default",
            pictures: true,
            servers: vec![],
        };
        assert!(wanted.pictures_only());
        wanted.servers.push(json!({"name":"lookup"}));
        assert!(!wanted.pictures_only());
    }
}
