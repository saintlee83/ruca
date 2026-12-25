//! Gemini accepts inline images via Agent Client Protocol over its own stdio.
use super::{
    Chats, Conversation, Provider, RESULT_LIMIT, Uuid, approvals, asks::acp::Asker,
    codex_server::FRAME_LIMIT, context_usage, db_err, invalid, retries, wire,
};
use rusqlite::params;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::{self, BufRead, BufWriter, Read, Write},
    process::ChildStdin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

mod tools;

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
            return Err(invalid(
                "Gemini CLI ended before its ACP response. An image-capable Gemini CLI is required",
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
                return self.frames.recv().map_err(|_| closed())?;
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

    fn request(
        &mut self,
        id: u8,
        method: &str,
        params: Value,
        mut notify: impl FnMut(&Value) -> io::Result<()>,
    ) -> io::Result<Value> {
        let mut request = json!({"jsonrpc":"2.0","id":id,"method":method});
        request["params"] = params;
        self.send(&request)?;
        drop(request);
        loop {
            let frame = self.receive(&mut notify)?;
            if priority(&frame) {
                self.priority_frames.fetch_sub(1, Ordering::AcqRel);
            }
            if self.asker.as_mut().is_some_and(|asker| asker.takes(&frame)) {
                continue;
            }
            if let Some(method) = frame["method"].as_str() {
                if let Some(server_id) = frame.get("id") {
                    if method == "session/request_permission" {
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
            } else if frame["id"].as_u64() == Some(id.into()) {
                if let Some(error) = frame.get("error") {
                    return Err(io::Error::other(
                        error["message"]
                            .as_str()
                            .unwrap_or("Gemini ACP request failed"),
                    ));
                }
                return frame
                    .get("result")
                    .cloned()
                    .ok_or_else(|| invalid("Missing Gemini ACP result"));
            } else {
                return Err(invalid("Unexpected Gemini ACP response ID"));
            }
        }
    }
}

impl Chats {
    pub(super) fn gemini_image_turn(
        &self,
        chat: &Conversation,
        sid: Uuid,
        previous: Option<&str>,
        blocks: Vec<Value>,
        input: ChildStdin,
        mut output: impl BufRead + Send + 'static,
    ) -> io::Result<()> {
        let (send, frames) = mpsc::sync_channel(1);
        let priority_frames = Arc::new(AtomicUsize::new(0));
        let queued = priority_frames.clone();
        thread::Builder::new()
            .name("gemini-acp".into())
            .spawn(move || {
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
            })?;
        let mut peer = Peer {
            input: Box::new(BufWriter::new(input)),
            asker: None,
            frames,
            priority_frames,
            chats: self,
            chat: chat.id,
            sid,
            native: None,
            pending: vec![],
            next_poll: Instant::now(),
            seen: BTreeSet::new(),
        };
        let init = peer.request(
            1,
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{}}),
            |_| Ok(()),
        )?;
        let capabilities = &init["agentCapabilities"];
        if init["protocolVersion"] != 1 || capabilities["promptCapabilities"]["image"] != true {
            return Err(invalid(
                "The installed Gemini CLI does not support ACP image input",
            ));
        }
        let cwd = chat
            .cwd
            .to_str()
            .ok_or_else(|| invalid("Gemini ACP requires a UTF-8 workspace path"))?;
        let mut session = json!({"cwd":cwd,"mcpServers":[]});
        let thread = if let Some(previous) = previous {
            if capabilities["loadSession"] != true {
                return Err(invalid(
                    "The installed Gemini CLI cannot load the saved image conversation",
                ));
            }
            session["sessionId"] = previous.into();
            // Loading may replay old assistant messages. Only the new prompt contributes to this turn.
            peer.request(2, "session/load", session, |update| {
                check_session(update, previous)
            })?;
            previous.to_owned()
        } else {
            let new = peer.request(2, "session/new", session, |_| Ok(()))?;
            let thread = new["sessionId"]
                .as_str()
                .filter(|id| Provider::Gemini.valid_session(id))
                .ok_or_else(|| invalid("Invalid Gemini ACP session ID"))?;
            self.db
                .execute(
                    "UPDATE chats SET thread=? WHERE id=?",
                    params![thread, chat.id.to_string()],
                )
                .map_err(db_err)?;
            thread.to_owned()
        };
        let mut answer = String::new();
        let mut taken = Vec::new();
        let mut calls = tools::Calls::default();
        let mut waiting = retries::Waiting::default();
        let mut context = context_usage::Tracker::new(&self.db, chat.id);
        let mut last_update: Option<Instant> = None;
        let store = |text: &str| {
            self.db
                .execute(
                    "UPDATE turns SET answer=? WHERE session=?",
                    params![text, sid.to_string()],
                )
                .map_err(db_err)
        };
        let mut prompt = json!({"sessionId":thread});
        prompt["prompt"] = Value::Array(blocks);
        if self.turn_approvals_enabled(sid)? {
            peer.native = Some(thread.clone());
        } else if self.asks_enabled(sid)? {
            let input = std::mem::replace(&mut peer.input, Box::new(io::sink()));
            let turn = (chat.id, sid);
            let store = self.store.clone();
            peer.asker = Some(Asker::start(store, turn, Provider::Gemini, &thread, input));
        }
        let outcome = peer.request(3, "session/prompt", prompt, |event| {
            check_session(event, &thread)?;
            let update = &event["update"];
            context.observe(Provider::Gemini, update);
            waiting.observe(&self.db, sid, Provider::Gemini, update);
            if calls.observe(&mut taken, update, crate::now()) {
                self.store_steps(sid, &mut taken)?;
            }
            if update["sessionUpdate"] == "agent_message_chunk"
                && update["content"]["type"] == "text"
            {
                let text = update["content"]["text"]
                    .as_str()
                    .ok_or_else(|| invalid("Invalid Gemini ACP text"))?;
                if answer.len() + text.len() > RESULT_LIMIT {
                    return Err(invalid("assistant response exceeds 1 MiB"));
                }
                answer.push_str(text);
                if last_update.is_none_or(|at| at.elapsed() >= Duration::from_millis(200)) {
                    store(&answer)?;
                    last_update = Some(Instant::now());
                }
            }
            Ok(())
        });
        store(&answer)?;
        let result = outcome?;
        if result["stopReason"] != "end_turn" {
            return Err(io::Error::other(format!(
                "Gemini image turn stopped: {}",
                result["stopReason"]
            )));
        }
        Ok(())
    }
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
