//! What one history file says about its conversation. Agents write these files while they
//! are read, so a line that does not parse is left out rather than failing the file.
use super::{
    super::iso_ms,
    File, Row, invalid,
    opencode::{self, Stored},
    text,
};
use crate::terminal::{clean_title, open_regular};
use ruca_sessions::{Uuid, chat::import::opencode_text};
use ruzstd::decoding::StreamingDecoder;
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

/// How much of the start and of the end of a file is read; a smaller file is read whole.
pub(super) const END: u64 = 128 * 1024;
// shortcut: a Gemini or OpenCode document is one JSON value and cannot be read in part, so a
// larger one is not listed; stream it when such files turn up.
const DOCUMENT: u64 = 8 * 1024 * 1024;
/// The most memory a packed file can ask for. Codex packs with 2 MiB.
pub(super) const WINDOW: u64 = 8 * 1024 * 1024;
const NAMES: u64 = 4 * 1024 * 1024;
pub(super) const PREVIEW: usize = 5;
// shortcut: of a longer log only the end is read for what was said, once more after each change;
// read on from where the last look ended when agents write such files.
const LOG: u64 = 64 * 1024 * 1024;
/// A packed log has to be read from its start, and does not change any more. One that unpacks to
/// more than this is left out, as its newest messages would be missing.
const UNPACKED: u64 = 1024 * 1024 * 1024;
/// The most text of one session, the newest, and of one message.
pub(super) const SAID: usize = 4 * 1024 * 1024;
const MESSAGE: usize = 256 * 1024;
/// The most messages in files of their own, the newest.
const MESSAGES: usize = 10_000;

/// How turns start that carry the agent's own context instead of what the user typed.
const CONTEXT: &[&str] = &[
    "<command-",
    "<local-command-",
    "<bash-",
    "<task-notification",
    "<teammate-message",
    "<agent-message",
    "<user-prompt-submit-hook",
    "<environment_context",
    "<user_instructions",
    "<permissions",
    "<turn_aborted",
    "[request interrupted",
    "caveat: the messages below were generated",
    "this session is being continued from a previous conversation",
];

/// What programs put into the user's messages, from tag to tag.
const TAGS: &[(&str, &str)] = &[
    ("<system-reminder>", "</system-reminder>"),
    ("<ide_selection>", "</ide_selection>"),
    ("<ide_opened_file>", "</ide_opened_file>"),
    ("<ide_diagnostics>", "</ide_diagnostics>"),
    ("<codex_internal_context", "</codex_internal_context>"),
    ("<goal_context", "</goal_context>"),
    ("<current_datetime>", "</current_datetime>"),
    ("<INSTRUCTIONS>", "</INSTRUCTIONS>"),
];
/// Gemini puts the files that a message names below it, between these lines.
const FILES: (&str, &str) = (
    "--- Content from referenced files ---",
    "--- End of content ---",
);
/// How messages start that hold instructions for the agent.
const INSTRUCTIONS: &[&str] = &["# AGENTS.md instructions", "<skill>\n<name>"];

/// A message of the user's without what programs added to it.
fn typed(said: &str) -> String {
    if INSTRUCTIONS.iter().any(|start| said.starts_with(start)) {
        return String::new();
    }
    let mut text = said.to_owned();
    if let Some(from) = text.find(FILES.0) {
        let to = text.rfind(FILES.1).filter(|to| *to > from);
        text.replace_range(from..to.map_or(text.len(), |to| to + FILES.1.len()), "");
    }
    for (open, close) in TAGS {
        let mut rest = text.as_str();
        let mut kept = String::new();
        while let Some(from) = rest.find(open)
            && let Some(to) = rest[from..].find(close)
        {
            kept += &rest[..from];
            rest = &rest[from + to + close.len()..];
        }
        if rest.len() < text.len() {
            kept += rest;
            text = kept;
        }
    }
    text
}

/// All that was said: whether by the user, and what.
pub(super) type Said = Vec<(bool, String)>;

/// The newest of it, up to what is searched of a session.
#[derive(Default)]
struct Whole {
    said: VecDeque<(bool, String)>,
    size: usize,
}

impl Whole {
    fn add(&mut self, user: bool, said: &str) {
        let mut text = if user { typed(said) } else { said.to_owned() };
        if text.len() > MESSAGE {
            // Between two words: half a credential would not be recognized as one.
            let start = &text[..text.floor_char_boundary(MESSAGE)];
            text.truncate(start.rfind(char::is_whitespace).unwrap_or_default());
        }
        if text.trim().is_empty() {
            return;
        }
        self.size += text.len();
        self.said.push_back((user, text));
        while self.size > SAID
            && let Some((_, first)) = self.said.pop_front()
        {
            self.size -= first.len();
        }
    }
}

/// The messages of a conversation.
#[derive(Default)]
struct Talk {
    count: u64,
    first: Option<String>,
    preview: VecDeque<(String, String)>,
    /// Only where all of it is wanted.
    whole: Option<Whole>,
}

impl Talk {
    fn add(&mut self, user: bool, content: &Value) {
        let said = said(content);
        if user && is_context(&said) {
            return;
        }
        let said = if user { request(&said) } else { &said };
        if let Some(whole) = &mut self.whole {
            whole.add(user, said);
        }
        let Some(line) = clean_title(said) else {
            return;
        };
        self.count += 1;
        if user && self.first.is_none() {
            self.first = Some(line.clone());
        }
        if self.preview.len() == PREVIEW {
            self.preview.pop_front();
        }
        let role = if user { "user" } else { "assistant" };
        self.preview.push_back((role.into(), line));
    }
}

fn is_context(said: &str) -> bool {
    let start: String = said.trim_start().chars().take(64).collect();
    let start = start.to_lowercase();
    CONTEXT.iter().any(|context| start.starts_with(context))
}

/// The text of a message, without its tools, pictures and thoughts.
fn said(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    let parts = content.as_array().into_iter().flatten();
    parts
        .filter(|part| {
            matches!(
                part["type"].as_str(),
                None | Some("text" | "Text" | "input_text" | "output_text")
            ) && part["thought"] != true
        })
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// What the user typed, which Codex can put after files and pages under a heading of its own.
fn request(said: &str) -> &str {
    let start = said.trim_start();
    if !start.starts_with(['#', '<']) || start.starts_with("# AGENTS.md") {
        return said;
    }
    ["\n## My request:\n", "\n## My request for Codex:\n"]
        .iter()
        .filter_map(|heading| said.rfind(heading).map(|at| at + heading.len()))
        .max()
        .map(|at| said[at..].trim())
        .filter(|typed| !typed.is_empty())
        .unwrap_or(said)
}

#[derive(Default)]
struct Session {
    id: String,
    cwd: Option<String>,
    /// The name the user or the agent gave it.
    name: Option<String>,
    model: Option<String>,
    created: Option<u64>,
    updated: Option<u64>,
    talk: Talk,
    /// Not a conversation of the user's, but one an agent had with another.
    internal: bool,
}

impl Session {
    fn at(&mut self, time: &Value) {
        let Some(ms) = time.as_u64().or_else(|| time.as_str().and_then(iso_ms)) else {
            return;
        };
        self.created = Some(self.created.map_or(ms, |at| at.min(ms)));
        self.updated = Some(self.updated.map_or(ms, |at| at.max(ms)));
    }

    fn model(&mut self, model: &Value) {
        if let Some(model) = text(model).filter(|model| *model != "<synthetic>") {
            self.model = clean_title(model);
        }
    }
}

/// The list's row for a file; none when it holds no conversation of the user's.
pub(super) fn row(file: &File) -> io::Result<Option<Row>> {
    if let Some(stored) = &file.stored {
        return database(file, stored);
    }
    let is_document = is_document(file);
    let (bytes, end) = read(&file.path, is_document)?;
    let partial = end.is_some();
    // Nothing of the end was read, so nothing says how the conversation stands now.
    let cut = end.as_ref().is_some_and(Vec::is_empty);
    let mut session = Session {
        id: file_id(file),
        ..Default::default()
    };
    if is_document {
        document(&mut session, file, &bytes)?;
    } else {
        let end = end.unwrap_or_default();
        log(&mut session, file, records(&bytes), records(&end));
    }
    if cut {
        session.updated = None;
        session.talk.preview.clear();
    }
    listed(file, session, partial)
}

fn is_document(file: &File) -> bool {
    file.path.extension().is_some_and(|e| e == "json")
}

fn document(session: &mut Session, file: &File, bytes: &[u8]) -> io::Result<()> {
    let value = serde_json::from_slice::<Value>(bytes).map_err(|_| invalid())?;
    if file.agent == "opencode" {
        opencode(session, &value, &file.path);
    } else {
        gemini_session(session, &value);
        for message in value["messages"].as_array().into_iter().flatten() {
            gemini_session(session, message);
            gemini_message(session, message);
        }
    }
    Ok(())
}

fn log(
    session: &mut Session,
    file: &File,
    start: impl Iterator<Item = Value>,
    end: impl Iterator<Item = Value>,
) {
    match file.agent {
        "claude" => claude(session, start.chain(end), &file.path),
        "codex" => codex(session, start.chain(end)),
        "copilot" => start
            .chain(end)
            .for_each(|record| copilot(session, &record)),
        _ => gemini_log(session, start, end),
    }
}

/// The list's row for a file, and what the user and the agent said in all of it, without tools,
/// thoughts and what programs added.
pub(super) fn whole(file: &File) -> io::Result<Option<(Row, Said)>> {
    let mut session = Session {
        id: file_id(file),
        ..Default::default()
    };
    session.talk.whole = Some(Whole::default());
    let mut partial = false;
    if let Some(stored) = &file.stored {
        for (user, text) in stored.whole()? {
            session.talk.add(user, &text.into());
        }
        let said = session.talk.whole.take().unwrap_or_default().said;
        return Ok(database(file, stored)?.map(|row| (row, said.into())));
    }
    if is_document(file) {
        document(&mut session, file, &read(&file.path, true)?.0)?;
        if file.agent == "opencode" {
            opencode_messages(&mut session, &file.path);
        }
    } else {
        let (mut from, meta) = open_regular(&file.path)?;
        let failed = std::cell::Cell::new(None);
        if file.path.extension().is_some_and(|e| e == "zst") {
            let unpacked =
                StreamingDecoder::new_with_max_window_size(from, WINDOW).map_err(|_| invalid())?;
            let mut from = BufReader::new(unpacked.take(UNPACKED));
            log(
                &mut session,
                file,
                stream(&mut from, &failed),
                std::iter::empty(),
            );
            // What cannot be unpacked is damaged, and is so at the next look too.
            if failed.take().is_some() || from.get_ref().limit() == 0 {
                return Err(invalid());
            }
        } else {
            let mut start = Vec::new();
            partial = meta.len() > LOG + END;
            if partial {
                (&mut from).take(END).read_to_end(&mut start)?;
                whole_lines(&mut start);
                from.seek(SeekFrom::Start(meta.len() - LOG - 1))?;
            }
            // It can grow meanwhile, and then there is another look.
            let mut from = BufReader::new(from.take(LOG + END));
            if partial {
                from.skip_until(b'\n')?;
            }
            let end = stream(from, &failed);
            if partial {
                log(&mut session, file, records(&start), end);
            } else {
                log(&mut session, file, end, std::iter::empty());
            }
            if let Some(error) = failed.take() {
                return Err(error);
            }
        }
    }
    let said = session.talk.whole.take().unwrap_or_default().said;
    Ok(listed(file, session, partial)?.map(|row| (row, said.into())))
}

/// The records of a log, one in memory at a time. One longer than a document may be is passed over.
fn stream(
    mut from: impl BufRead,
    failed: &std::cell::Cell<Option<io::Error>>,
) -> impl Iterator<Item = Value> {
    let mut next = move || -> io::Result<Option<Value>> {
        let mut line = Vec::new();
        loop {
            line.clear();
            if (&mut from).take(DOCUMENT).read_until(b'\n', &mut line)? == 0 {
                return Ok(None);
            }
            if line.len() as u64 == DOCUMENT && !line.ends_with(b"\n") {
                from.skip_until(b'\n')?;
            } else if let Ok(record) = serde_json::from_slice(&line) {
                return Ok(Some(record));
            }
        }
    };
    std::iter::from_fn(move || {
        next().unwrap_or_else(|error| {
            failed.set(Some(error));
            None
        })
    })
}

/// The row for a session of OpenCode's database.
fn database(file: &File, stored: &Stored) -> io::Result<Option<Row>> {
    let mut session = Session {
        id: stored.id.clone(),
        cwd: stored.directory.clone(),
        name: stored.title.as_deref().and_then(clean_title),
        model: stored.model.as_deref().and_then(clean_title),
        created: Some(stored.created),
        updated: Some(stored.updated),
        ..Default::default()
    };
    if session.name.is_none() {
        let mut start = Talk::default();
        for (user, text) in stored.said(true)? {
            start.add(user, &text.into());
        }
        session.name = start.first;
    }
    for (user, text) in stored.said(false)?.into_iter().rev() {
        session.talk.add(user, &text.into());
    }
    session.talk.count = file.size;
    let row = listed(file, session, false)?;
    Ok(row.map(|row| Row {
        log: Some(stored.database().to_owned()),
        ..row
    }))
}

/// The ID that the row of a file has in the list.
pub(super) fn row_id(path: &Path) -> Uuid {
    let path = path.as_os_str().as_encoded_bytes();
    let digest = ring::digest::digest(&ring::digest::SHA256, path);
    let mut id = [0; 16];
    id.copy_from_slice(&digest.as_ref()[..16]);
    Uuid::from_bytes(id)
}

fn listed(file: &File, session: Session, partial: bool) -> io::Result<Option<Row>> {
    let empty = session.talk.count == 0 && !partial && file.agent != "opencode";
    if session.internal || empty || !plain_id(&session.id) {
        return Ok(None);
    }
    let modified = file
        .modified
        .duration_since(UNIX_EPOCH)
        .map_or(0, |at| at.as_millis() as u64);
    let first_prompt = session.talk.first.clone();
    let title = session.name.or(session.talk.first).unwrap_or_else(|| {
        let start: String = session.id.chars().take(8).collect();
        format!("{} {start}", super::super::view::agent_name(file.agent))
    });
    let updated = session.updated.unwrap_or(modified);
    Ok(Some(Row {
        chat: row_id(&file.path),
        cwd: session.cwd.and_then(folder).unwrap_or_default(),
        // Looked up for all the files together.
        place: PathBuf::new(),
        agent: file.agent.into(),
        session: session.id,
        title,
        model: session.model,
        created_ms: session.created.unwrap_or(updated),
        updated_ms: updated,
        modified_ms: modified,
        messages: session.talk.count,
        queued: 0,
        last_prompt: None,
        first_prompt,
        preview: session.talk.preview.into(),
        log: Some(file.path.clone()),
        partial,
        // Counted for all the files together.
        subagents: 0,
    }))
}

fn records(bytes: &[u8]) -> impl Iterator<Item = Value> + '_ {
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
}

/// The file, or for a big one the whole lines of its start, and those of its end.
fn read(path: &Path, document: bool) -> io::Result<(Vec<u8>, Option<Vec<u8>>)> {
    let (mut file, meta) = open_regular(path)?;
    let size = meta.len();
    let mut bytes = Vec::new();
    if path.extension().is_some_and(|e| e == "zst") {
        return unpack(file);
    }
    if document && size > DOCUMENT {
        return Err(invalid());
    }
    if document || size <= 2 * END {
        file.take(size).read_to_end(&mut bytes)?;
        return Ok((bytes, None));
    }
    (&mut file).take(END).read_to_end(&mut bytes)?;
    whole_lines(&mut bytes);
    // From one byte earlier, so that a line starting right at the cut stays whole.
    file.seek(SeekFrom::Start(size - END - 1))?;
    let mut end = Vec::new();
    file.take(END + 1).read_to_end(&mut end)?;
    let first = end
        .iter()
        .position(|b| *b == b'\n')
        .map_or(end.len(), |at| at + 1);
    end.drain(..first);
    Ok((bytes, Some(end)))
}

/// Leaves out a last line that is not whole.
fn whole_lines(bytes: &mut Vec<u8>) {
    let end = bytes.iter().rposition(|b| *b == b'\n');
    bytes.truncate(end.map_or(0, |at| at + 1));
}

/// What `read` gives of a packed file. A small one can unpack to gigabytes, so one that holds
/// more than a document's limit gives only its start, and an empty end.
fn unpack(file: impl Read) -> io::Result<(Vec<u8>, Option<Vec<u8>>)> {
    let unpacked =
        StreamingDecoder::new_with_max_window_size(file, WINDOW).map_err(io::Error::other)?;
    let mut bytes = Vec::new();
    unpacked.take(DOCUMENT + 1).read_to_end(&mut bytes)?;
    let whole = bytes.len() as u64 <= DOCUMENT;
    let side = END as usize;
    if whole && bytes.len() <= 2 * side {
        return Ok((bytes, None));
    }
    let mut end = Vec::new();
    if whole {
        let tail = &bytes[bytes.len() - side - 1..];
        if let Some(at) = tail.iter().position(|b| *b == b'\n') {
            end.extend_from_slice(&tail[at + 1..]);
        }
    }
    bytes.truncate(side);
    whole_lines(&mut bytes);
    Ok((bytes, Some(end)))
}

/// The session ID a file's name gives; most agents also write it inside.
fn file_id(file: &File) -> String {
    let named = if file.path.ends_with("events.jsonl") {
        file.path.parent().and_then(Path::file_name)
    } else {
        file.path.file_stem()
    };
    let name = named.unwrap_or_default().to_string_lossy();
    name.into_owned()
}

/// The ID becomes a command's argument: it must not read as an option or hold a shell's signs.
pub(super) fn plain_id(id: &str) -> bool {
    id.len() <= 128
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn folder(cwd: String) -> Option<PathBuf> {
    let path = PathBuf::from(&cwd);
    (path.is_absolute()
        && !cwd.chars().any(char::is_control)
        && !path.components().any(|part| part == Component::ParentDir))
    .then_some(path)
}

/// Whether Claude keeps the conversations of `cwd` in the project folder `bucket`.
fn in_bucket(cwd: &str, bucket: &str) -> bool {
    let name: String = cwd
        .encode_utf16()
        .map(|unit| match u8::try_from(unit) {
            Ok(b) if b.is_ascii_alphanumeric() => b as char,
            _ => '-',
        })
        .collect();
    // A longer name is cut there and ends in a hash.
    bucket == name || (name.len() > 200 && bucket.starts_with(&name[..200]))
}

fn claude(session: &mut Session, records: impl Iterator<Item = Value>, path: &Path) {
    let bucket = path
        .parent()
        .and_then(Path::file_name)
        .unwrap_or_default()
        .to_string_lossy();
    let mut placed = false;
    let mut generated = None;
    for record in records {
        if record["isSidechain"] == true {
            continue;
        }
        session.at(&record["timestamp"]);
        // Claude resumes only from the folder the file is kept for. That is the first one,
        // unless /cd moved the conversation; a shell's cd is recorded too but moves nothing.
        if !placed && let Some(cwd) = text(&record["cwd"]) {
            placed = in_bucket(cwd, &bucket);
            if placed || session.cwd.is_none() {
                session.cwd = Some(cwd.into());
            }
        }
        match record["type"].as_str() {
            // An empty name takes the user's name back.
            Some("custom-title") => {
                session.name = record["customTitle"].as_str().and_then(clean_title);
            }
            Some("ai-title") => {
                if let Some(title) = record["aiTitle"].as_str().and_then(clean_title) {
                    generated = Some(title);
                }
            }
            _ => {
                if let Some((user, content)) = claude_message(&record) {
                    session.talk.add(user, content);
                    session.model(&record["message"]["model"]);
                }
            }
        }
    }
    session.name = session.name.take().or(generated);
}

/// Whether the user said it, and what was said, in a record that holds a message.
fn claude_message(record: &Value) -> Option<(bool, &Value)> {
    claude_said(record).filter(|_| record["isSidechain"] != true)
}

/// The same for a record of a subagent too, to which its session's agent is the user.
fn claude_said(record: &Value) -> Option<(bool, &Value)> {
    let kind = record["type"].as_str()?;
    (matches!(kind, "user" | "assistant") && record["isMeta"] != true)
        .then(|| (kind == "user", &record["message"]["content"]))
}

/// What a subagent of Claude was asked first, by its own file, and how many messages that
/// holds, or whether it holds more than these.
pub(super) fn subagent(path: &Path) -> io::Result<(Option<String>, u64, bool)> {
    let (start, end) = read(path, false)?;
    let mut talk = Talk::default();
    for record in records(&start).chain(records(end.as_deref().unwrap_or_default())) {
        if let Some((user, content)) = claude_said(&record) {
            talk.add(user, content);
        }
    }
    Ok((talk.first, talk.count, end.is_some()))
}

/// The same for Copilot.
fn copilot_message(record: &Value) -> Option<(bool, &Value)> {
    let data = &record["data"];
    // A subagent's records are in its parent's file.
    if text(&record["agentId"]).is_some() || text(&data["parentToolCallId"]).is_some() {
        return None;
    }
    // One agent can prompt another.
    let sent = text(&data["source"]).is_some_and(|from| from.starts_with("agent-"));
    match record["type"].as_str()? {
        "user.message" if !sent => Some((true, &data["content"])),
        "assistant.message" => Some((false, &data["content"])),
        _ => None,
    }
}

/// The one key of a tagged value, or the value itself when it is text.
fn tag(value: &Value) -> Option<&str> {
    value.as_str().or_else(|| {
        let fields = value.as_object().filter(|fields| fields.len() == 1)?;
        fields.keys().next().map(String::as_str)
    })
}

fn codex(session: &mut Session, records: impl Iterator<Item = Value>) {
    // Codex can write a message both as an item and as an event. Items also hold context.
    let mut items = Talk {
        whole: session.talk.whole.as_ref().map(|_| Whole::default()),
        ..Default::default()
    };
    let mut found = false;
    for record in records {
        session.at(&record["timestamp"]);
        let payload = &record["payload"];
        match (record["type"].as_str(), payload["type"].as_str()) {
            // A fork repeats its parent's metadata later.
            (Some("session_meta"), _) if !found => {
                found = true;
                let thread = text(&payload["thread_source"]).unwrap_or_default();
                session.internal = thread != "user"
                    && (matches!(tag(&payload["source"]), Some("subagent" | "internal"))
                        || matches!(
                            thread,
                            "subagent" | "guardian_review" | "memory_consolidation"
                        ));
                if let Some(id) = text(&payload["id"]) {
                    session.id = id.into();
                }
                session.cwd = text(&payload["cwd"]).map(str::to_owned);
                session.name = ["title", "thread_name", "threadName"]
                    .iter()
                    .find_map(|key| payload[key].as_str().and_then(clean_title));
            }
            (Some("turn_context"), _) => session.model(&payload["model"]),
            (Some("event_msg"), Some(kind @ ("user_message" | "agent_message"))) => {
                session
                    .talk
                    .add(kind == "user_message", &payload["message"]);
            }
            (Some("event_msg"), Some("item_completed")) => {
                let item = &payload["item"];
                match item["type"].as_str() {
                    Some("UserMessage" | "user_message") => {
                        session.talk.add(true, &item["content"])
                    }
                    Some("AgentMessage" | "agent_message") => {
                        session.talk.add(false, &item["content"]);
                    }
                    Some("Plan" | "plan") => session.talk.add(false, &item["text"]),
                    _ => {}
                }
            }
            (Some("response_item"), Some("message")) => match payload["role"].as_str() {
                Some("user") => items.add(true, &payload["content"]),
                Some("assistant") => items.add(false, &payload["content"]),
                _ => {}
            },
            _ => {}
        }
    }
    if session.talk.count == 0 {
        session.talk = items;
    }
    // Without its metadata nothing says whose conversation it is.
    session.internal |= !found;
}

/// What a record of Gemini's says about the session itself.
fn gemini_session(session: &mut Session, record: &Value) {
    for key in ["startTime", "lastUpdated", "timestamp"] {
        session.at(&record[key]);
        session.at(&record["$set"][key]);
    }
    if let Some(id) = text(&record["sessionId"]).or_else(|| text(&record["$set"]["sessionId"])) {
        session.id = id.into();
    }
    if session.cwd.is_none()
        && record["type"] == "user"
        && let Some(context) = gemini_context(&said(&record["content"]))
        && let Some((_, list)) = context.split_once("**Workspace Directories:**")
    {
        let line = list.lines().find(|line| !line.trim().is_empty());
        session.cwd = line
            .and_then(|line| line.trim().strip_prefix("- "))
            .map(str::to_owned);
    }
}

/// The context Gemini opens a session with, as if the user had said it.
fn gemini_context(said: &str) -> Option<&str> {
    said.starts_with("<session_context>").then_some(said)
}

fn gemini_message(session: &mut Session, message: &Value) {
    match message["type"].as_str() {
        Some("user") if gemini_context(&said(&message["content"])).is_none() => {
            session.talk.add(true, &message["content"]);
        }
        Some("gemini") => {
            session.talk.add(false, &message["content"]);
            session.model(&message["model"]);
        }
        _ => {}
    }
}

/// Gemini's log changes messages it already wrote. This gives the ones that are left, as the
/// session store's import does, but goes on past a record it cannot use. A record of the
/// `end` can name a message in the part of a big file that was not read.
fn gemini_log(
    session: &mut Session,
    start: impl Iterator<Item = Value>,
    end: impl Iterator<Item = Value>,
) {
    let mut messages: Vec<Value> = Vec::new();
    for record in start {
        gemini_record(session, &mut messages, 0, record);
    }
    let mut start = messages.len();
    for record in end {
        gemini_record(session, &mut messages, start, record);
        start = start.min(messages.len());
    }
    for message in &messages {
        gemini_message(session, message);
    }
}

fn gemini_record(session: &mut Session, messages: &mut Vec<Value>, start: usize, record: Value) {
    gemini_session(session, &record);
    let find = |messages: &[Value], id: &Value| {
        let id = text(id)?;
        messages.iter().position(|message| message["id"] == id)
    };
    if record.get("$set").is_some() {
        return;
    }
    if let Some(id) = record.get("$rewindTo") {
        // An unknown one is before all that came after the start.
        let at = find(messages, id).unwrap_or(start);
        messages.truncate(at);
    } else if let Some(patch) = record.get("$patch") {
        for update in
            std::iter::once(patch).chain(patch["updates"].as_array().into_iter().flatten())
        {
            if let Some(content) = update.get("content")
                && let Some(at) = find(messages, &update["id"])
            {
                messages[at]["content"] = content.clone();
            }
        }
        if let Some(removed) = patch["removeIds"].as_array() {
            messages.retain(|message| !removed.contains(&message["id"]));
        }
        if let Some(order) = patch["orderIds"].as_array() {
            messages.sort_by_key(|message| order.iter().position(|id| *id == message["id"]));
        }
    } else if record.get("type").is_some() || record.get("id").is_some() {
        match find(messages, &record["id"]) {
            Some(at) => messages[at] = record,
            None => messages.push(record),
        }
    }
}

fn copilot(session: &mut Session, record: &Value) {
    session.at(&record["timestamp"]);
    let data = &record["data"];
    // A subagent's records are in its parent's file.
    if text(&record["agentId"]).is_some() || text(&data["parentToolCallId"]).is_some() {
        return;
    }
    match record["type"].as_str() {
        Some("session.start") => {
            if let Some(id) = text(&data["sessionId"]) {
                session.id = id.into();
            }
            session.at(&data["startTime"]);
            let context = &data["context"];
            session.cwd = text(&context["cwd"])
                .or_else(|| text(&context["gitRoot"]))
                .map(str::to_owned);
        }
        Some("session.model_change") => session.model(&data["newModel"]),
        _ => {
            if let Some((user, content)) = copilot_message(record) {
                session.talk.add(user, content);
            }
        }
    }
}

fn opencode(session: &mut Session, record: &Value, path: &Path) {
    session.internal = text(&record["parentID"]).is_some();
    if let Some(id) = text(&record["id"]) {
        session.id = id.into();
    }
    session.cwd = text(&record["directory"]).map(str::to_owned);
    session.name = record["title"].as_str().and_then(clean_title);
    session.at(&record["time"]["created"]);
    session.at(&record["time"]["updated"]);
    // storage/session/<project>/<id>.json, and a file for each message in storage/message/<id>.
    if plain_id(&session.id)
        && let Some(storage) = path.ancestors().nth(3)
        && let Ok(messages) = storage.join("message").join(&session.id).read_dir()
    {
        session.talk.count = messages.take(10_000).count() as u64;
    }
}

/// The last `most` of the paths, in order: the IDs of messages and parts begin with their time.
pub(super) fn newest(paths: impl Iterator<Item = PathBuf>, most: usize) -> Vec<PathBuf> {
    let mut last = BTreeSet::new();
    for path in paths {
        last.insert(path);
        if last.len() > most {
            last.pop_first();
        }
    }
    last.into_iter().collect()
}

/// What was said in a session that OpenCode keeps in files:
/// `storage/message/<session>/<message>.json`, and its texts in `storage/part/<message>`.
fn opencode_messages(session: &mut Session, path: &Path) {
    let Some(storage) = path.ancestors().nth(3) else {
        return;
    };
    let documents = |kind: &str, id: &str| {
        let folder = storage.join(kind);
        let is_folder = |path: &Path| path.symlink_metadata().is_ok_and(|meta| meta.is_dir());
        // No link is followed, as in the rest of the history.
        if !plain_id(id) || !is_folder(&folder) || !is_folder(&folder.join(id)) {
            return vec![];
        }
        let entries = folder.join(id).read_dir().into_iter().flatten().flatten();
        newest(entries.map(|entry| entry.path()), MESSAGES)
    };
    let read = |path: &Path| {
        let (file, meta) = open_regular(path).ok()?;
        let mut bytes = Vec::new();
        let small = meta.len() <= opencode::PART as u64;
        file.take(small.then_some(meta.len())?)
            .read_to_end(&mut bytes)
            .ok()?;
        Some((serde_json::from_slice::<Value>(&bytes).ok()?, bytes.len()))
    };
    // The newest first, until there is as much as is searched: older ones need not be read.
    let mut said = vec![];
    let mut size = 0;
    for path in documents("message", &session.id).iter().rev() {
        if size >= SAID {
            break;
        }
        let Some((mut message, _)) = read(path) else {
            continue;
        };
        let user = match message["role"].as_str() {
            Some("user") => true,
            Some("assistant") => false,
            _ => continue,
        };
        let id = path.file_stem().and_then(|id| id.to_str());
        // As many as of a message in the database.
        let mut parts = vec![];
        let mut taken = 0;
        for path in documents("part", id.unwrap_or_default()) {
            if taken >= opencode::PART {
                break;
            }
            if let Some((part, bytes)) = read(&path)
                && part["type"] == "text"
            {
                taken += bytes;
                parts.push(part);
            }
        }
        message["content"] = parts.into();
        // The rule of the import, which refuses what it does not know.
        let text = opencode_text(&message, usize::MAX).unwrap_or_default();
        size += text.len();
        said.push((user, text));
    }
    if let Some(whole) = &mut session.talk.whole {
        for (user, text) in said.iter().rev() {
            whole.add(*user, text);
        }
    }
}

/// The names Codex keeps apart from its files; the last one given to a session counts.
pub(super) fn codex_names(path: &Path) -> io::Result<HashMap<String, String>> {
    let (mut file, meta) = open_regular(path)?;
    file.seek(SeekFrom::Start(meta.len().saturating_sub(NAMES)))?;
    let mut bytes = Vec::new();
    file.take(NAMES).read_to_end(&mut bytes)?;
    Ok(bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let record: Value = serde_json::from_slice(line).ok()?;
            let name = record["thread_name"].as_str().and_then(clean_title)?;
            Some((record["id"].as_str()?.to_owned(), name))
        })
        .collect())
}
