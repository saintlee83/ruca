//! Only this turn's stdio owns Claude's control request. A database decision
//! cannot reopen a callback after a restart, cancellation or session change.
use super::{
    Chats, Instant, LIFETIME, Offer, POLL, Provider, Uuid, current, denied, invalid, io, params,
    protocol, thread,
};
use crate::chat::{
    Conversation, RESULT_LIMIT, claude_said, codex_server::FRAME_LIMIT, context_usage, decided,
    limits, live, mcp_servers, rewind, signed_out, steps, stopped, usage, wire,
};
use rusqlite::{Transaction, TransactionBehavior};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
};

struct Pending {
    id: String,
    tool: String,
    input: Value,
    offer: Offer,
    deadline: Instant,
    next_poll: Instant,
    choice: Option<String>,
    sent: Option<Value>,
}

struct Turn<'a> {
    chats: &'a Chats,
    chat: Uuid,
    sid: Uuid,
    native: Option<String>,
    /// The chat already has this session.
    saved: bool,
    home: Option<PathBuf>,
    input: ChildStdin,
    frames: Receiver<io::Result<Value>>,
    requests: BTreeSet<String>,
    calls: BTreeSet<String>,
    candidate: Option<(String, Value)>,
    pending: Option<Pending>,
}

fn disconnected() -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "Claude ended before confirming the interactive turn",
    )
}

fn read_frame(reader: &mut impl BufRead) -> io::Result<Value> {
    let mut line = Vec::new();
    loop {
        line.clear();
        reader
            .by_ref()
            .take(FRAME_LIMIT as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if line.is_empty() {
            return Err(disconnected());
        }
        if line.len() > FRAME_LIMIT {
            return Err(invalid("Claude frame exceeds 32 MiB"));
        }
        if !line.iter().all(u8::is_ascii_whitespace) {
            return Ok(wire::parse(&line)?);
        }
    }
}

fn add(answer: &mut String, text: &str, glued: bool) -> io::Result<()> {
    if !(glued || answer.is_empty()) {
        answer.push_str("\n\n");
    }
    answer.push_str(text);
    if answer.len() > RESULT_LIMIT {
        return Err(invalid("Invalid Claude answer"));
    }
    Ok(())
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if let Some(p) = self.pending.take() {
            let _ = self.chats.finish_question(&p.offer, false);
        }
    }
}

impl Turn<'_> {
    fn send(&mut self, frame: &Value) -> io::Result<()> {
        serde_json::to_writer(&mut self.input, frame)?;
        self.input.write_all(b"\n")?;
        self.input.flush()
    }

    fn observe(&mut self, frame: &Value) -> io::Result<()> {
        if !frame["parent_tool_use_id"].is_null() || !frame["agent_id"].is_null() {
            return Ok(());
        }
        if frame["message"]["role"] != "assistant" {
            return Ok(());
        }
        for block in frame["message"]["content"].as_array().into_iter().flatten() {
            if block["type"] != "tool_use" {
                continue;
            }
            let id = protocol::identifier(&block["id"]).ok_or_else(denied)?;
            if self.calls.len() >= 64 || !self.calls.insert(id.to_owned()) {
                return Err(invalid("Ambiguous Claude tool call"));
            }
            self.candidate = None;
            if self.pending.is_none()
                && block["name"] == "AskUserQuestion"
                && protocol::card(&block["input"]).is_some()
            {
                self.candidate = Some((id.to_owned(), block["input"].clone()));
            }
        }
        Ok(())
    }

    fn request(&mut self, frame: &Value) -> io::Result<()> {
        let id = protocol::identifier(&frame["request_id"]).ok_or_else(denied)?;
        if self.requests.len() >= 64 || !self.requests.insert(id.to_owned()) {
            return Err(invalid("Ambiguous Claude request"));
        }
        let request = &frame["request"];
        let Some(tool) = protocol::identifier(&request["tool_use_id"]) else {
            return self.send(&protocol::deny(id, None));
        };
        if self.pending.is_none()
            && self.native.is_some()
            && protocol::allowed_request(frame)
            && let Some((call, input)) = self.candidate.take()
            && call == tool
            && input == request["input"]
            && let Some(card) = protocol::card(&input)
        {
            let deadline = Instant::now() + LIFETIME;
            let offer = self.chats.offer_question(self.chat, self.sid, card)?;
            self.pending = Some(Pending {
                id: id.to_owned(),
                tool: call,
                input,
                offer,
                deadline,
                next_poll: Instant::now() + POLL,
                choice: None,
                sent: None,
            });
            return Ok(());
        }
        self.send(&protocol::deny(id, Some(tool)))
    }

    // Keep reading withdrawals, tool results and final messages while a card
    // is visible. A selection is not written over a queued withdrawal or EOF.
    fn next(&mut self) -> io::Result<Value> {
        loop {
            let Some(pending) = &mut self.pending else {
                return self.frames.recv().map_err(|_| disconnected())?;
            };
            let now = Instant::now();
            if now >= pending.deadline || !current(pending.offer.expires_ms) {
                let old = self.pending.take().unwrap();
                self.chats.finish_question(&old.offer, false)?;
                if old.sent.is_none() {
                    self.send(&protocol::deny(&old.id, Some(&old.tool)))?;
                }
                continue;
            }
            // Progress can arrive more often than POLL. Only checking the
            // decision advances this clock. Once sent, wait for Claude's
            // result, cancellation or expiry without polling the database.
            let wake = if pending.sent.is_some() {
                pending.deadline
            } else {
                pending.next_poll.min(pending.deadline)
            };
            if wake > now {
                match self.frames.recv_timeout(wake - now) {
                    Ok(frame) => return frame,
                    Err(RecvTimeoutError::Disconnected) => return Err(disconnected()),
                    Err(RecvTimeoutError::Timeout) => continue,
                }
            }
            if pending.choice.is_none() {
                pending.next_poll = now + POLL;
                pending.choice = self.chats.claim_question(&pending.offer)?;
            }
            let Some(choice) = pending.choice.as_ref() else {
                continue;
            };
            let reply = protocol::reply(
                &pending.id,
                &pending.tool,
                pending.input.clone(),
                &pending.offer,
                choice,
            )
            .ok_or_else(denied)?;
            let number = self.chats.check_question_owner(self.chat, self.sid)?;
            loop {
                match self.frames.try_recv() {
                    // A progress update can arrive during every ownership
                    // check. Drain these no-op frames without another DB read.
                    Ok(Ok(frame))
                        if frame["type"] == "system"
                            && frame["subtype"] == "task_progress"
                            && frame["compact_result"].is_null()
                            && frame["session_id"].as_str() == self.native.as_deref()
                            && Instant::now() < pending.deadline =>
                    {
                        continue;
                    }
                    Ok(frame) => {
                        pending.next_poll = now;
                        return frame;
                    }
                    Err(TryRecvError::Disconnected) => return Err(disconnected()),
                    Err(TryRecvError::Empty) => break,
                }
            }
            if pending.offer.turn != number
                || Instant::now() >= pending.deadline
                || !current(pending.offer.expires_ms)
            {
                return Err(denied());
            }
            self.send(&reply)?;
            self.pending.as_mut().unwrap().sent =
                Some(reply["response"]["response"]["updatedInput"]["answers"].clone());
        }
    }

    fn result(&mut self, frame: &Value) -> io::Result<()> {
        if let Some(p) = &self.pending {
            let result =
                protocol::confirmation(frame, &p.tool, p.sent.as_ref().unwrap_or(&Value::Null));
            if let Some(success) = result {
                let confirmed = p.sent.is_some() && success && Instant::now() < p.deadline;
                self.chats.finish_question(&p.offer, confirmed)?;
                self.pending = None;
            }
        }
        Ok(())
    }

    /// Publish the first response and its session in the same transaction.
    /// An interrupted worker must never leave only the new session visible.
    fn save_response(&mut self, answer: &str) -> io::Result<()> {
        // Retry a busy database or full disk from the beginning. In particular,
        // never retry just one statement after SQLite rolled a transaction back.
        crate::outlast(|| {
            let tx = Transaction::new_unchecked(&self.chats.db, TransactionBehavior::Immediate)?;
            if let Err(error) = self.chats.check_question_owner(self.chat, self.sid) {
                return Ok(Err(error));
            }
            if !self.saved {
                tx.execute(
                    "UPDATE chats SET thread=? WHERE id=?",
                    params![self.native, self.chat.to_string()],
                )?;
                // Future ownership checks must refer to that same thread.
                tx.execute(
                    "UPDATE chat_question_turns SET previous=? WHERE session=?",
                    params![self.native, self.sid.to_string()],
                )?;
            }
            tx.execute(
                "UPDATE turns SET answer=? WHERE session=?",
                params![answer, self.sid.to_string()],
            )?;
            tx.commit()?;
            Ok(Ok(()))
        })??;
        self.saved = true;
        Ok(())
    }

    fn run(&mut self, previous: Option<&str>, said: Vec<Value>) -> io::Result<usage::Capture> {
        self.send(&json!({"type":"user","parent_tool_use_id":null,
            "message":{"role":"user","content":said}}))?;
        let mut capture = usage::Capture::default();
        let mut context = context_usage::Tracker::new(&self.chats.db, self.chat);
        let mut limit = limits::Detector::default();
        let mut signed_out = signed_out::Detector::default();
        let mut taken = Vec::new();
        let decided = decided::Tracker {
            db: &self.chats.db,
            turn: self.sid,
        };
        let mut answer = String::new();
        let mut live = live::Writer::new(&self.chats.store, self.sid, Provider::Claude);
        loop {
            let frame = self.next()?;
            live.hears(&frame);
            let kind = frame["type"].as_str().ok_or_else(disconnected)?;
            if kind == "system" && frame["subtype"] == "init" {
                let session = frame["session_id"].as_str().ok_or_else(denied)?;
                if self.native.is_some()
                    || previous.is_some_and(|id| id != session)
                    || !session.parse::<Uuid>().is_ok_and(|id| !id.is_nil())
                {
                    return Err(invalid("Claude returned a different session"));
                }
                self.native = Some(session.to_owned());
                context.observe(Provider::Claude, &frame);
                mcp_servers::Tracker::new(&self.chats.db, self.chat, self.sid)
                    .observe(Provider::Claude, &frame);
                continue;
            }
            // Hooks run before the session is told.
            let hook = frame["subtype"].as_str().filter(|_| kind == "system");
            let hook = hook.is_some_and(|told| told.starts_with("hook_"));
            if (matches!(kind, "assistant" | "user" | "result")
                || frame.get("session_id").is_some() && !hook)
                && (self.native.is_none() || frame["session_id"].as_str() != self.native.as_deref())
            {
                return Err(invalid("Claude frame belongs to another session"));
            }
            context.observe(Provider::Claude, &frame);
            limit.observe(Provider::Claude, &frame);
            signed_out.observe(Provider::Claude, &frame);
            self.chats
                .turn_reached(self.sid, &frame, self.home.as_deref())?;
            match kind {
                "control_request" => self.request(&frame)?,
                "control_cancel_request"
                    if self
                        .pending
                        .as_ref()
                        .is_some_and(|p| frame["request_id"] == p.id) =>
                {
                    let p = self.pending.take().unwrap();
                    self.chats.finish_question(&p.offer, false)?;
                }
                "assistant" | "user" => {
                    let said = if kind == "user" {
                        self.result(&frame)?;
                        live.left(&frame)
                    } else {
                        self.observe(&frame)?;
                        claude_said(&frame)
                    };
                    if let Some(text) = &said {
                        add(&mut answer, text, live.glued())?;
                    }
                    if kind == "assistant" && !self.saved {
                        self.save_response(&answer)?;
                    } else if said.is_some() {
                        self.chats.keep(
                            "UPDATE turns SET answer=? WHERE session=?",
                            params![answer, self.sid.to_string()],
                        )?;
                    }
                }
                "result" => {
                    // An older Claude tells only here that a hook kept the message from it.
                    if decided.observe(&mut taken, Provider::Claude, &frame, answer.len()) {
                        steps::long::place(&mut taken, answer.len());
                        self.chats.store_steps(self.sid, &mut taken)?;
                    }
                    if frame["is_error"] != false || frame["subtype"] != "success" {
                        let text = frame["result"].as_str().unwrap_or("");
                        limit.record(self.chats, Provider::Claude, self.sid, text);
                        let failed = "Claude did not complete the interactive turn";
                        // The words of any other failure stay out of this one.
                        return Err(match signed_out.explain(io::Error::other(text)) {
                            error if signed_out::is(&error) => error,
                            _ => io::Error::other(failed),
                        });
                    }
                    let result = frame["result"]
                        .as_str()
                        .ok_or_else(|| invalid("Invalid Claude answer"))?;
                    // It repeats the last message.
                    if !decided::is_held(&frame) && !decided::repeats(&answer, result) {
                        add(&mut answer, result, false)?;
                    }
                    capture.observe(Provider::Claude, &frame);
                    // A result can come without any response before it.
                    self.save_response(&answer)?;
                    if let Some(why) = decided::refused(&taken, &answer) {
                        return Err(io::Error::other(why));
                    }
                    return Ok(capture);
                }
                _ => {}
            }
            let mut changed = decided.observe(&mut taken, Provider::Claude, &frame, answer.len());
            changed |= steps::observe(&mut taken, Provider::Claude, &frame, crate::now());
            if changed {
                steps::long::place(&mut taken, answer.len());
                self.chats.store_steps(self.sid, &mut taken)?;
            }
            live.settle(answer.len(), &taken);
        }
    }
}

impl Chats {
    pub(in crate::chat) fn claude_question_turn(
        &self,
        chat: &Conversation,
        sid: Uuid,
        previous: Option<&str>,
        said: Vec<Value>,
        mut cmd: Command,
    ) -> io::Result<()> {
        self.check_question_owner(chat.id, sid)?;
        if chat.provider != Provider::Claude
            || chat.account.is_some()
            || self.thread(chat.id)?.as_deref() != previous
        {
            return Err(denied());
        }
        cmd.args([
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-mode",
            "default",
            "--permission-prompt-tool",
            "stdio",
            "--tools",
            "AskUserQuestion",
        ]);
        if let Some(model) = self.stored_options(chat.id)?.model {
            cmd.arg("--model").arg(model);
        }
        cmd.args(self.claude_resume(chat.id, previous)?);
        let home = rewind::claude_home(&cmd, &chat.cwd);
        let mut child = cmd.stderr(Stdio::null()).spawn()?;
        let outcome = (|| {
            let input = child.stdin.take().ok_or_else(disconnected)?;
            let mut output = BufReader::new(child.stdout.take().ok_or_else(disconnected)?);
            let (sender, frames) = mpsc::sync_channel(1);
            thread::Builder::new()
                .name("claude-questions".into())
                .spawn(move || {
                    loop {
                        let frame = read_frame(&mut output);
                        let failed = frame.is_err();
                        if sender.send(frame).is_err() || failed {
                            break;
                        }
                    }
                })?;
            let mut turn = Turn {
                chats: self,
                chat: chat.id,
                sid,
                native: None,
                saved: previous.is_some(),
                home,
                input,
                frames,
                requests: BTreeSet::new(),
                calls: BTreeSet::new(),
                candidate: None,
                pending: None,
            };
            turn.run(previous, said)
        })();
        let (status, cut) = stopped::end(&mut child, &outcome)?;
        if cut {
            return Err(stopped::died());
        }
        let usage = outcome?;
        if !status.success() {
            return Err(io::Error::other("Claude exited before the turn finished"));
        }
        let _ = usage.save(&self.db, sid);
        Ok(())
    }
}
