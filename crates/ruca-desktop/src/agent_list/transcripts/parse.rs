//! What one history file says about its conversation. Agents write these files while they
//! are read, so a line that does not parse is left out rather than failing the file.
use super::{super::iso_ms, File, Row, invalid, text};
use crate::terminal::{clean_title, open_regular};
use ruca_sessions::Uuid;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{self, Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

/// How much of the start and of the end of a file is read; a smaller file is read whole.
pub(super) const END: u64 = 128 * 1024;
// shortcut: a Gemini or OpenCode document is one JSON value and cannot be read in part, so a
// larger one is not listed; stream it when such files turn up.
const DOCUMENT: u64 = 8 * 1024 * 1024;
const NAMES: u64 = 4 * 1024 * 1024;
const PREVIEW: usize = 5;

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

/// The messages of a conversation.
#[derive(Default)]
struct Talk {
    count: u64,
    first: Option<String>,
    preview: VecDeque<(String, String)>,
}

impl Talk {
    fn add(&mut self, user: bool, content: &Value) {
        let said = said(content);
        let start: String = said.trim_start().chars().take(64).collect();
        let start = start.to_lowercase();
        if user && CONTEXT.iter().any(|context| start.starts_with(context)) {
            return;
        }
        let Some(line) = clean_title(if user { request(&said) } else { &said }) else {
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
    let document = file.path.extension().is_some_and(|e| e == "json");
    let (bytes, partial) = read(&file.path, document)?;
    let mut session = Session {
        id: file_id(file),
        ..Default::default()
    };
    if document {
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return Err(invalid());
        };
        if file.agent == "opencode" {
            opencode(&mut session, &value, &file.path);
        } else {
            gemini(&mut session, &value);
            for message in value["messages"].as_array().into_iter().flatten() {
                gemini(&mut session, message);
            }
        }
    } else {
        let records = bytes
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok());
        match file.agent {
            "claude" => claude(&mut session, records, &file.path),
            "codex" => codex(&mut session, records),
            "copilot" => records.for_each(|record| copilot(&mut session, &record)),
            _ => {
                // Gemini writes a message again as its tools run.
                let mut seen = HashSet::new();
                for record in records {
                    if said(&record["content"]).is_empty()
                        || text(&record["id"]).is_none_or(|id| seen.insert(id.to_owned()))
                    {
                        gemini(&mut session, &record);
                    }
                }
            }
        }
    }
    let empty = session.talk.count == 0 && !partial && file.agent != "opencode";
    if session.internal || empty || !plain_id(&session.id) {
        return Ok(None);
    }
    let modified = file
        .modified
        .duration_since(UNIX_EPOCH)
        .map_or(0, |at| at.as_millis() as u64);
    let title = session.name.or(session.talk.first).unwrap_or_else(|| {
        let start: String = session.id.chars().take(8).collect();
        format!("{} {start}", super::super::view::agent_name(file.agent))
    });
    let path = ring::digest::digest(
        &ring::digest::SHA256,
        file.path.as_os_str().as_encoded_bytes(),
    );
    let updated = session.updated.unwrap_or(modified);
    Ok(Some(Row {
        chat: Uuid::from_slice(&path.as_ref()[..16]).map_err(io::Error::other)?,
        cwd: session.cwd.and_then(folder).unwrap_or_default(),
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
        preview: session.talk.preview.into(),
        log: Some(file.path.clone()),
        partial,
    }))
}

/// The file, or for a big one the whole lines of its start and its end, and whether that
/// left something out.
fn read(path: &Path, document: bool) -> io::Result<(Vec<u8>, bool)> {
    let (mut file, meta) = open_regular(path)?;
    let size = meta.len();
    let mut bytes = Vec::new();
    if document && size > DOCUMENT {
        return Err(invalid());
    }
    if document || size <= 2 * END {
        file.take(size).read_to_end(&mut bytes)?;
        return Ok((bytes, false));
    }
    (&mut file).take(END).read_to_end(&mut bytes)?;
    bytes.truncate(
        bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |at| at + 1),
    );
    // From one byte earlier, so that a line starting right at the cut stays whole.
    file.seek(SeekFrom::Start(size - END - 1))?;
    let mut end = Vec::new();
    file.take(END + 1).read_to_end(&mut end)?;
    if let Some(at) = end.iter().position(|b| *b == b'\n') {
        bytes.extend_from_slice(&end[at + 1..]);
    }
    Ok((bytes, true))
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
fn plain_id(id: &str) -> bool {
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
            Some(kind @ ("user" | "assistant")) if record["isMeta"] != true => {
                session
                    .talk
                    .add(kind == "user", &record["message"]["content"]);
                session.model(&record["message"]["model"]);
            }
            _ => {}
        }
    }
    session.name = session.name.take().or(generated);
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
    let mut items = Talk::default();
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

/// A line of Gemini's log, its document's fields, or one of the document's messages.
fn gemini(session: &mut Session, record: &Value) {
    for key in ["startTime", "lastUpdated", "timestamp"] {
        session.at(&record[key]);
    }
    session.at(&record["$set"]["lastUpdated"]);
    if let Some(id) = text(&record["sessionId"]) {
        session.id = id.into();
    }
    match record["type"].as_str() {
        Some("user") => {
            let said = said(&record["content"]);
            if said.starts_with("<session_context>") {
                let listed = said.split_once("**Workspace Directories:**");
                let first = listed.and_then(|(_, list)| {
                    let line = list.lines().find(|line| !line.trim().is_empty())?;
                    line.trim().strip_prefix("- ")
                });
                if session.cwd.is_none() {
                    session.cwd = first.map(str::to_owned);
                }
            } else {
                session.talk.add(true, &record["content"]);
            }
        }
        Some("gemini") => {
            session.talk.add(false, &record["content"]);
            session.model(&record["model"]);
        }
        _ => {}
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
        // One agent can prompt another.
        Some("user.message")
            if text(&data["source"]).is_none_or(|from| !from.starts_with("agent-")) =>
        {
            session.talk.add(true, &data["content"]);
        }
        Some("assistant.message") => session.talk.add(false, &data["content"]),
        _ => {}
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
