//! What the agent of a turn is writing right now: the messages and the thought it has not finished,
//! and what its running commands have printed so far.
//!
//! None of it goes into the turn. Whatever reads answers takes those for what the agent said, and
//! every write to the chats has every window read its chat again. It goes to a file of the turn's
//! own session instead, which a window follows: a line that tells the file from the one before it,
//! then one `Op` a line. The turn's worker adds to it at a steady pace. Once a message is whole it
//! goes into the turn, and only then out of here, so that it is always in one of the two.
//!
//! Gemini and Copilot do not tell where a message ends. Once their turn is over, all they wrote is
//! its answer, however it ended.
use super::{
    Chats, Provider, RESULT_LIMIT, Store, claude_said, db_err, outputs, params,
    steps::{self, Step},
    timing::{THOUGHT, wordless},
};
use crate::Uuid;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
    time::Duration,
};

const FILE: &str = "live";
/// Before the number of the file. A Ruca that writes it otherwise has another word here.
const FORM: &[u8] = b"ruca-live-1 ";
/// The least time between two writes.
const PACE: Duration = Duration::from_millis(100);
/// The time to the next try after a write that failed, as on a full disk.
const AGAIN: Duration = Duration::from_secs(1);
/// So much of what a command prints is kept, and only the end of it once there is more.
const PRINTED: usize = 32 * 1024;
const PRINTED_END: usize = 16 * 1024;
/// More than what is kept of a thought in the end.
const THOUGHTS: usize = 40 * 1024;
/// More of one kind than any agent has open at a time.
const MANY: usize = 64;
/// The file starts anew when it is longer than this and four times what it stands for.
const LONG: u64 = 256 * 1024;
/// Claude has one thought at a time.
const CLAUDES: &str = "thought";
/// The message of an agent that does not number them.
pub(super) const REPLY: &str = "reply";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Live {
    /// Moves when something of this is in the turn now, or void. Whoever shows both reads the turn
    /// again before it takes this over.
    pub kept: u64,
    /// The length of the turn's answer that the messages go on from.
    after: usize,
    /// What stands between two messages.
    gap: String,
    /// The first message goes on where the answer broke off.
    glued: bool,
    /// By the agent's own ids, in the order they began.
    messages: Vec<(String, String)>,
    thought: Option<Thought>,
    printed: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Thought {
    id: String,
    /// How many steps the turn had before it.
    after: usize,
    started_ms: u64,
    words: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Op {
    /// Everything, at the start of a file or in place of what came before.
    All(Live),
    Message(String, String),
    Thought(Thought),
    Printed {
        id: String,
        text: String,
        /// In place of what it had printed.
        anew: bool,
    },
    /// These are over, and the turn's answer has this length.
    Kept {
        gone: Vec<String>,
        after: usize,
        glued: bool,
    },
}

fn grow(texts: &mut Vec<(String, String)>, id: &str, more: &str) {
    if let Some((_, text)) = texts.iter_mut().find(|(known, _)| known == id) {
        text.push_str(more);
    } else if texts.len() < MANY {
        texts.push((id.to_owned(), more.to_owned()));
    }
}

fn start(text: &str, most: usize) -> &str {
    &text[..text.floor_char_boundary(most)]
}

/// The end of a long output, from the start of a line if there is one. The first line tells that
/// more came before it.
fn end(text: &str) -> String {
    let text = &text[text.ceil_char_boundary(text.len().saturating_sub(PRINTED_END))..];
    let lines = text.split_once('\n').map(|(_, lines)| lines);
    let lines = lines.filter(|lines| !lines.is_empty()).unwrap_or(text);
    format!("…\n{lines}")
}

impl Live {
    fn apply(&mut self, op: &Op) {
        match op {
            Op::All(all) => *self = all.clone(),
            Op::Message(id, more) => {
                let long: usize = self.messages.iter().map(|(_, text)| text.len()).sum();
                let room = RESULT_LIMIT.saturating_sub(self.after + long);
                grow(&mut self.messages, id, start(more, room));
            }
            Op::Thought(more) => match &mut self.thought {
                Some(thought) if thought.id == more.id => {
                    let room = THOUGHTS.saturating_sub(thought.words.len());
                    thought.words.push_str(start(&more.words, room));
                }
                thought => {
                    *thought = Some(Thought {
                        words: start(&more.words, THOUGHTS).to_owned(),
                        id: more.id.clone(),
                        after: more.after,
                        started_ms: more.started_ms,
                    });
                }
            },
            Op::Printed { id, text, anew } => {
                self.printed.retain(|(known, _)| !anew || known != id);
                grow(&mut self.printed, id, text);
                let printed = self.printed.iter_mut().find(|(known, _)| known == id);
                if let Some((_, text)) = printed.filter(|(_, text)| text.len() > PRINTED) {
                    *text = end(text);
                }
            }
            Op::Kept { gone, after, glued } => {
                let stays = |(id, _): &(String, String)| !gone.contains(id);
                self.messages.retain(stays);
                self.printed.retain(stays);
                self.thought.take_if(|thought| gone.contains(&thought.id));
                (self.after, self.glued) = (*after, *glued);
                self.kept += 1;
            }
        }
    }

    /// The bytes of its texts.
    fn size(&self) -> usize {
        let texts = self.messages.iter().chain(&self.printed);
        let thought = self
            .thought
            .as_ref()
            .map_or(0, |thought| thought.words.len());
        thought + texts.map(|(_, text)| text.len()).sum::<usize>()
    }

    fn has(&self, id: &String) -> bool {
        let mut texts = self.messages.iter().chain(&self.printed);
        texts.any(|(known, _)| known == id) || self.thought.as_ref().is_some_and(|t| t.id == *id)
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty() && self.thought.is_none() && self.printed.is_empty()
    }

    /// `answer`, as the turn has it, with what the agent is adding. None when that is nothing, or
    /// when the turn is ahead of this.
    pub fn reply(&self, answer: &str) -> Option<String> {
        let mut said = answer.to_owned();
        let mut messages = self.messages.iter().map(|(_, text)| text);
        if self.after != answer.len() || messages.all(|text| text.trim().is_empty()) {
            return None;
        }
        let messages = self.messages.iter().map(|(_, text)| text);
        for (index, text) in messages.filter(|text| !text.trim().is_empty()).enumerate() {
            if !(said.is_empty() || index == 0 && self.glued) {
                said.push_str(&self.gap);
            }
            said.push_str(text);
        }
        Some(said)
    }

    /// The unfinished message of an agent that does not tell where one ends. Once its turn is over
    /// that is a part of the answer.
    fn endless(&self) -> Option<&str> {
        match &*self.messages {
            [(id, text)] if id == REPLY && !text.trim().is_empty() => Some(text),
            _ => None,
        }
    }

    /// Whether `answer` ends in such a message.
    pub fn cut(&self, answer: &str) -> bool {
        self.endless()
            .is_some_and(|text| answer.get(self.after..) == Some(text))
    }

    /// A step the agent is still at, with what is known of its words or its output by now.
    pub fn step(&self, step: &Step) -> Option<Step> {
        if step.ended_ms.is_some() || step.failed {
            return None;
        }
        if wordless(step) {
            let thought = self.thought.as_ref()?;
            return thought.shown(step);
        }
        let id = step.id.as_ref().filter(|_| step.output.is_none())?;
        let (_, printed) = self.printed.iter().find(|(known, _)| known == id)?;
        let printed = outputs::plain(printed);
        (!printed.trim().is_empty()).then(|| Step {
            output: Some(printed.trim_end().to_owned()),
            ..step.clone()
        })
    }

    /// The thought the agent is at, if none of the turn's steps stands for it.
    pub fn thinking(&self, steps: &[Step]) -> Option<Step> {
        let thought = self.thought.as_ref()?;
        let told = done(steps) > thought.after || steps.iter().any(open);
        (!told)
            .then(|| {
                thought.shown(&Step {
                    started_ms: Some(thought.started_ms),
                    ..steps::step(THOUGHT, "")
                })
            })
            .flatten()
    }
}

/// How many steps the agent took. A notice can come while it thinks.
fn done(steps: &[Step]) -> usize {
    steps.iter().filter(|step| step.notice.is_none()).count()
}

/// Whether the step stands for a thought that goes on.
fn open(step: &Step) -> bool {
    wordless(step) && step.ended_ms.is_none()
}

impl Thought {
    /// As the step has it once it is whole.
    fn shown(&self, step: &Step) -> Option<Step> {
        (!self.words.trim().is_empty()).then(|| Step {
            detail: steps::thought(&self.words).detail,
            ..step.clone()
        })
    }
}

/// Follows one turn's file.
pub struct Reader {
    path: PathBuf,
    first: Vec<u8>,
    at: u64,
    live: Live,
}

impl Reader {
    pub fn new(store: &Store, turn: Uuid) -> Self {
        Self::at(&store.root.join(turn.to_string()))
    }

    fn at(session: &Path) -> Self {
        Self {
            path: session.join(FILE),
            first: vec![],
            at: 0,
            live: Live::default(),
        }
    }

    pub fn live(&self) -> &Live {
        &self.live
    }

    /// The bytes that are free on the disk the turn is written to, if it can tell.
    pub fn room(&self) -> Option<u64> {
        let disk = ruca_workspace::diagnostics::disk_space_at(self.path.parent()?)?;
        Some(disk.available)
    }

    /// Reads what was added since. Tells whether that changed anything. A turn without the file, one
    /// it cannot read and one of a Ruca that writes it otherwise have nothing live.
    pub fn read(&mut self) -> bool {
        self.more().unwrap_or_else(|_| self.forget_preview())
    }

    fn more(&mut self) -> io::Result<bool> {
        self.read_file(File::open(&self.path)?, None)
    }

    fn read_file(&mut self, mut file: File, expected: Option<Uuid>) -> io::Result<bool> {
        let mut first = Vec::new();
        (&mut file).take(64).read_to_end(&mut first)?;
        let first = first.split_inclusive(|byte| *byte == b'\n').next();
        let first = first.unwrap_or_default();
        if !first.starts_with(FORM) || !first.ends_with(b"\n") {
            return Err(super::invalid("Nothing is written there"));
        }
        if let Some(session) = expected {
            let mark = &first[FORM.len()..first.len() - 1];
            if mark.len() == 32 && mark.iter().all(u8::is_ascii_hexdigit) {
                // Older workers did not include the session in their header.
                return Ok(self.forget_preview());
            }
            let prefix = format!("{}.", URL_SAFE_NO_PAD.encode(session.as_bytes()));
            if mark.len() != prefix.len() + 22 || !mark.starts_with(prefix.as_bytes()) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        let mut changed = false;
        if first != self.first {
            if expected.is_some() {
                changed = self.forget_preview();
            }
            (self.first, self.at) = (first.to_owned(), first.len() as u64);
        }
        file.seek(SeekFrom::Start(self.at))?;
        let mut added = Vec::new();
        if expected.is_some() {
            const LIMIT: u64 = 16 * 1024 * 1024;
            if file.metadata()?.len() < self.at {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            file.take(LIMIT + 1).read_to_end(&mut added)?;
            if added.len() as u64 > LIMIT {
                return Err(io::Error::other("Live turn exceeds the read limit"));
            }
        } else {
            file.read_to_end(&mut added)?;
        }
        // A worker that died can have left half a line.
        let whole = added.iter().rposition(|byte| *byte == b'\n');
        let added = &added[..whole.map_or(0, |at| at + 1)];
        self.at += added.len() as u64;
        let lines = added.split(|byte| *byte == b'\n');
        let ops = lines.filter_map(|line| serde_json::from_slice(line).ok());
        for mut op in ops {
            if expected.is_some() {
                // A peer reader retains assistant text only.
                match &mut op {
                    Op::Thought(_) | Op::Printed { .. } => continue,
                    Op::All(all) => {
                        all.thought = None;
                        all.printed.clear();
                    }
                    _ => {}
                }
            }
            self.live.apply(&op);
            changed = true;
        }
        Ok(changed)
    }
}

/// The desktop treats the whole first line as an opaque file revision. Include
/// the session ID so another worker's live file cannot supply a peer's reply.
/// Two unpadded UUIDs plus framing still fit the 64-byte header read.
fn header(path: &Path) -> Vec<u8> {
    let revision = Uuid::new_v4();
    let session = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str()?.parse::<Uuid>().ok());
    let mark = match session {
        Some(id) => format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(id.as_bytes()),
            URL_SAFE_NO_PAD.encode(revision.as_bytes())
        ),
        None => revision.simple().to_string(),
    };
    [FORM, mark.as_bytes(), b"\n"].concat()
}

impl Reader {
    fn forget_preview(&mut self) -> bool {
        (self.first, self.at) = (vec![], 0);
        std::mem::take(&mut self.live) != Live::default()
    }

    /// Verify each file before reusing an earlier prefix. The writer appends
    /// complete operations or publishes a new file with a different header.
    pub(super) fn read_peer(&mut self, turn: Uuid) -> io::Result<bool> {
        let file = match crate::private::ownership_file(&self.path, false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(self.forget_preview()),
            file => file?,
        };
        self.read_file(file, Some(turn))
    }
}

/// Nothing of the turn is left to show: all of it is in its answer, or it is gone. `sessions` is
/// the folder with the chat database.
pub(super) fn forget(sessions: &Path, turn: &str) {
    let _ = fs::remove_file(sessions.join(turn).join(FILE));
}

/// Gives a turn whose worker died what its agent wrote, as the worker does at the end.
pub(super) fn rescue(chats: &Chats, turn: &str) -> io::Result<()> {
    let mut reader = Reader::at(&chats.store.root.join(turn));
    reader.read();
    if let Some(text) = reader.live.endless() {
        let sql =
            "UPDATE turns SET answer=answer||? WHERE session=? AND length(CAST(answer AS BLOB))=?";
        chats
            .db
            .execute(sql, params![text, turn, reader.live.after as u64])
            .map_err(db_err)?;
    }
    Ok(())
}

/// Whether a turn failed because its Claude has no partial messages, as before 1.0.109. It says so
/// before all else, and before it reads the prompt, so nothing has happened yet.
pub(super) fn unknown(failed: &io::Error) -> bool {
    let said = failed.to_string();
    let said = said.strip_prefix(Provider::Claude.name());
    let said = said.and_then(|said| said.strip_prefix(" exited with exit "));
    // Windows calls the status a code.
    let said = said.and_then(|said| said.split_once(": 1: "));
    said.is_some_and(|(word, said)| {
        ["status", "code"].contains(&word)
            && said.starts_with("error: unknown option '--include-partial-messages'")
    })
}

#[derive(Default)]
struct State {
    live: Live,
    new: Vec<Op>,
    queued: usize,
    /// Everything has to be written again.
    whole: bool,
    over: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell(&self, op: Op) {
        let mut state = self.state();
        state.live.apply(&op);
        // A busy writer can miss several beats. Bound all pending text, including
        // messages and thoughts that have already filled their live previews.
        // The snapshot includes this entire batch even on the final write.
        let bytes = match &op {
            Op::Message(id, text) | Op::Printed { id, text, .. } => id.len() + text.len(),
            Op::Thought(thought) => thought.id.len() + thought.words.len(),
            Op::Kept { gone, .. } => gone.iter().map(String::len).sum(),
            Op::All(_) => PRINTED + 1,
        };
        state.queued = state.queued.saturating_add(bytes);
        if state.whole || state.queued > PRINTED || state.new.len() >= 1024 {
            state.new.clear();
            state.whole = true;
            drop(state);
            self.changed.notify_all();
            return;
        }
        match (state.new.last_mut(), op) {
            (Some(Op::Message(id, text)), Op::Message(same, more)) if *id == same => {
                text.push_str(&more);
            }
            (
                Some(Op::Printed { id, text, .. }),
                Op::Printed {
                    id: same,
                    text: more,
                    anew: false,
                },
            ) if *id == same => {
                text.push_str(&more);
            }
            (Some(Op::Thought(thought)), Op::Thought(more)) if thought.id == more.id => {
                thought.words.push_str(&more.words);
            }
            (_, op) => state.new.push(op),
        }
        drop(state);
        self.changed.notify_all();
    }
}

/// Starts the file anew, with everything.
fn begin(path: &Path, live: &Live) -> io::Result<(File, u64)> {
    let next = path.with_extension("next");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&next)?;
    let mut text = header(path);
    line(&mut text, &Op::All(live.clone()))?;
    file.write_all(&text)?;
    fs::rename(&next, path)?;
    Ok((file, text.len() as u64))
}

fn line(text: &mut Vec<u8>, op: &Op) -> io::Result<()> {
    serde_json::to_writer(&mut *text, op)?;
    text.push(b'\n');
    Ok(())
}

/// Writes what is told, at its pace, until the turn is over. Waits without end when nothing is.
fn write(shared: &Shared, path: &Path) {
    let mut file: Option<(File, u64)> = None;
    loop {
        let waits = |state: &mut State| state.new.is_empty() && !state.whole && !state.over;
        let state = shared.changed.wait_while(shared.state(), waits);
        let mut state = state.unwrap_or_else(PoisonError::into_inner);
        if state.new.is_empty() && !state.whole {
            return;
        }
        let new = std::mem::take(&mut state.new);
        state.queued = 0;
        let whole = std::mem::take(&mut state.whole);
        let most = LONG.max(4 * state.live.size() as u64);
        let known = file.take().filter(|(_, long)| !whole && *long < most);
        let live = known.is_none().then(|| state.live.clone());
        let over = state.over;
        drop(state);
        let written = match (known, live) {
            (Some((mut known, long)), _) => (|| {
                let mut text = Vec::new();
                for op in &new {
                    line(&mut text, op)?;
                }
                known.write_all(&text)?;
                Ok((known, long + text.len() as u64))
            })(),
            (None, live) => begin(path, &live.unwrap_or_default()),
        };
        if over {
            return;
        }
        // The turn goes on without it. What is missing then comes with the next one that works.
        let pause = if written.is_ok() { PACE } else { AGAIN };
        file = written.ok();
        let mut state = shared.state();
        state.whole |= file.is_none();
        drop((shared.changed).wait_timeout_while(state, pause, |state| !state.over));
    }
}

/// The worker's side: takes in what the agent sends, and what became of it.
pub(super) struct Writer {
    provider: Provider,
    /// The thread the turn is in, where others report too.
    pub thread: String,
    shared: Arc<Shared>,
    writing: Option<JoinHandle<()>>,
    /// What the event at hand finishes.
    done: Vec<String>,
    steps: usize,
    /// Whether the next message goes on in the middle of the last one, and whether the one after
    /// the event at hand does.
    glued: [bool; 2],
    /// Claude's message that streams, and the block of it that is text.
    message: String,
    block: Option<String>,
    /// OpenCode's parts that are text or an output, with what was told of them.
    told: HashMap<String, String>,
}

impl Writer {
    pub fn new(store: &Store, turn: Uuid, provider: Provider) -> Self {
        Self::at(&store.root.join(turn.to_string()), provider)
    }

    fn at(session: &Path, provider: Provider) -> Self {
        let shared = Arc::new(Shared::default());
        shared.state().live.gap = match provider {
            Provider::Claude | Provider::Codex => "\n\n",
            Provider::OpenCode => "\n",
            _ => "",
        }
        .to_owned();
        let (path, writes) = (session.join(FILE), shared.clone());
        let writing = thread::Builder::new()
            .name("live-turn".into())
            .spawn(move || write(&writes, &path));
        Self {
            provider,
            thread: String::new(),
            shared,
            // Without it the turn goes ahead, and shows each message once it is whole.
            writing: writing.ok(),
            done: vec![],
            steps: 0,
            glued: [false; 2],
            message: String::new(),
            block: None,
            told: HashMap::new(),
        }
    }

    pub fn message(&self, id: &str, more: &str) {
        if !more.is_empty() {
            self.shared
                .tell(Op::Message(id.to_owned(), more.to_owned()));
        }
    }

    fn think(&self, id: &str, more: &str) {
        self.shared.tell(Op::Thought(Thought {
            id: id.to_owned(),
            after: self.steps,
            started_ms: crate::now(),
            words: more.to_owned(),
        }));
    }

    fn print(&self, id: &str, more: &str, anew: bool) {
        // Agents cut the bytes anywhere, and put this for the halves of a character.
        let more = more.trim_matches('\u{fffd}');
        if more.is_empty() {
            return;
        }
        let long = more.len() > PRINTED;
        self.shared.tell(Op::Printed {
            id: id.to_owned(),
            text: if long { end(more) } else { more.to_owned() },
            anew: anew || long,
        });
    }

    /// The messages the agent has not finished and the thought it is at, by their ids.
    fn unfinished(&self) -> Vec<String> {
        let state = self.shared.state();
        let messages = state.live.messages.iter().map(|(id, _)| id);
        let thought = state.live.thought.iter().map(|thought| &thought.id);
        messages.chain(thought).cloned().collect()
    }

    /// The request to the model broke off: it says all of this again.
    fn again(&self) {
        let gone = self.unfinished();
        if !gone.is_empty() {
            let state = self.shared.state();
            let (after, glued) = (state.live.after, state.live.glued);
            drop(state);
            self.shared.tell(Op::Kept { gone, after, glued });
        }
    }

    /// Takes in one line of the agent, before anything is made of it. Tells whether it is for
    /// nothing else, as the parts of OpenCode's messages are.
    pub fn hears(&mut self, event: &Value) -> bool {
        match self.provider {
            Provider::Claude => self.claude(event),
            Provider::Codex => self.codex(event),
            Provider::OpenCode => self.open_code(event),
            Provider::Gemini if event["type"] != "message" => self.done.push(REPLY.to_owned()),
            Provider::Gemini if event["role"] == "assistant" => {
                self.message(REPLY, event["content"].as_str().unwrap_or(""));
            }
            Provider::Gemini | Provider::Copilot | Provider::Unsupported => {}
        }
        let kind = event["type"].as_str().unwrap_or("");
        ["text_part", "text_delta", "tool_output"].contains(&kind)
    }

    /// The same as `settle`, for an agent whose messages have no end of their own.
    pub fn settle_reply(&mut self, after: usize, steps: &[Step]) {
        self.done.push(REPLY.to_owned());
        self.settle(after, steps);
    }

    /// What the last event finished is in the turn now, whose answer has this length.
    pub fn settle(&mut self, after: usize, steps: &[Step]) {
        self.steps = done(steps) - usize::from(steps.iter().any(open));
        let mut gone = std::mem::take(&mut self.done);
        let glued = self.glued[0];
        let state = self.shared.state();
        gone.retain(|id| state.live.has(id));
        let same = gone.is_empty() && (state.live.after, state.live.glued) == (after, glued);
        drop(state);
        if !same {
            self.shared.tell(Op::Kept { gone, after, glued });
        }
    }

    /// Whether the message at hand goes on in the middle of the one before it.
    pub fn glued(&mut self) -> bool {
        let [this, next] = self.glued;
        self.glued = [next, false];
        this
    }

    fn claude(&mut self, event: &Value) {
        if event["parent_tool_use_id"].is_string() {
            return;
        }
        let part = &event["event"];
        match (event["type"].as_str(), part["type"].as_str()) {
            (Some("stream_event"), Some("message_start")) => {
                self.again();
                self.message = part["message"]["id"].as_str().unwrap_or("").to_owned();
            }
            (Some("stream_event"), Some("content_block_start")) => {
                let block = &part["content_block"];
                let id = format!("{}:{}", self.message, part["index"]);
                self.block = (block["type"] == "text").then_some(id);
                self.said(&block["text"]);
            }
            (Some("stream_event"), Some("content_block_delta")) => {
                self.said(&part["delta"]["text"]);
                if let Some(words) = part["delta"]["thinking"].as_str() {
                    self.think(CLAUDES, words);
                }
            }
            (Some("assistant"), _) => {
                let message = &event["message"];
                let blocks = || message["content"].as_array().into_iter().flatten();
                if blocks().any(|block| block["type"] == "thinking") {
                    self.done.push(CLAUDES.to_owned());
                }
                if blocks().any(|block| block["type"] == "tool_use") {
                    self.glued[0] = false;
                }
                if claude_said(event).is_some() {
                    let texts = blocks().filter_map(|block| block["text"].as_str());
                    let texts = texts.filter(|text| !text.trim().is_empty()).count();
                    let of = format!("{}:", message["id"].as_str().unwrap_or(&self.message));
                    let state = self.shared.state();
                    let own = state.live.messages.iter();
                    let own = own.filter(|(id, _)| id.starts_with(&of));
                    // An empty one never comes whole.
                    let own = own.filter(|(_, text)| !text.trim().is_empty());
                    let own: Vec<_> = own.take(texts).map(|(id, _)| id.clone()).collect();
                    drop(state);
                    // One that did not stream comes in place of what broke off before it.
                    self.done.extend(if own.is_empty() {
                        self.unfinished()
                    } else {
                        own
                    });
                }
            }
            _ => {}
        }
    }

    fn said(&self, more: &Value) {
        if let (Some(more), Some(id)) = (more.as_str(), &self.block) {
            self.message(id, more);
        }
    }

    /// What Claude had said when a request broke off, if it goes on from there with another. It
    /// tells of that message no more, and the next one starts in the middle of a sentence.
    pub fn left(&mut self, event: &Value) -> Option<String> {
        if event["isSynthetic"] != true || event["parent_tool_use_id"].is_string() {
            return None;
        }
        let state = self.shared.state();
        let texts = state.live.messages.iter().map(|(_, text)| text.as_str());
        let texts: Vec<_> = texts.filter(|text| !text.trim().is_empty()).collect();
        let left = (!texts.is_empty()).then(|| texts.join(&state.live.gap));
        drop(state);
        if left.is_some() {
            self.done = self.unfinished();
            self.glued[1] = true;
        }
        left
    }

    fn codex(&mut self, frame: &Value) {
        let told = &frame["params"];
        // Subagents have threads of their own, but no id twice.
        let own = told["threadId"] == *self.thread;
        let (id, more) = (told["itemId"].as_str(), told["delta"].as_str());
        let (id, more) = (id.unwrap_or(""), more.unwrap_or(""));
        match frame["method"].as_str() {
            Some("item/agentMessage/delta") if own => self.message(id, more),
            Some("item/reasoning/summaryTextDelta") if own => self.think(id, more),
            Some("item/reasoning/summaryPartAdded")
                if own && told["summaryIndex"].as_u64().is_some_and(|index| index > 0) =>
            {
                self.think(id, "\n");
            }
            Some("item/commandExecution/outputDelta") => self.print(id, more, false),
            Some("item/completed") => {
                self.done
                    .extend(told["item"]["id"].as_str().map(str::to_owned));
            }
            Some("error") if own && told["willRetry"] == true => self.again(),
            _ => {}
        }
    }

    fn open_code(&mut self, event: &Value) {
        let part = &event["part"];
        let id = part["id"].as_str().unwrap_or("");
        match event["type"].as_str() {
            Some("text_part") if part["synthetic"] != true && part["ignored"] != true => {
                let text = part["text"].as_str().unwrap_or("");
                let told = self.told.entry(id.to_owned()).or_default();
                // It has all of it so far, which can have come in pieces already.
                let more = text.strip_prefix(told.as_str()).unwrap_or("");
                told.push_str(more);
                self.message(id, more);
            }
            Some("text_delta") => {
                let more = part["delta"].as_str().unwrap_or("");
                // Its thoughts come in the same way, and are not shown.
                if let Some(told) = self.told.get_mut(id) {
                    told.push_str(more);
                    self.message(id, more);
                }
            }
            Some("tool_output") => {
                let all = part["state"]["metadata"]["output"].as_str().unwrap_or("");
                let told = self.told.insert(id.to_owned(), all.to_owned());
                // All of it comes each time, and of a long one only the end.
                match all.strip_prefix(told.as_deref().unwrap_or("")) {
                    Some(more) => self.print(id, more, false),
                    None => self.print(id, all, true),
                }
            }
            Some("session_status") if event["status"]["type"] == "retry" => self.again(),
            _ => {
                self.told.remove(id);
                self.done.push(id.to_owned());
            }
        }
    }
}

impl Drop for Writer {
    /// The rest is written before the turn ends. What the agent never finished stays to be shown.
    fn drop(&mut self) {
        self.shared.state().over = true;
        self.shared.changed.notify_all();
        if let Some(writing) = self.writing.take() {
            let _ = writing.join();
        }
    }
}

#[cfg(test)]
mod tests;
