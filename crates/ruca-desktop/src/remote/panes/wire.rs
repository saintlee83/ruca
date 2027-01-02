//! Accept metadata for one worktree. Only a recovery receipt can authorize
//! the screen. Neither the command line nor the list preview is displayed.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{collections::BTreeSet, num::NonZeroU16};

const CHUNK: usize = 32 * 1024;
const SCREEN: usize = 32 * 1024;

pub(super) fn listing(worktree: &str) -> RuntimeRequest {
    RuntimeRequest::Terminals {
        worktree: Some(worktree.to_owned()),
        limit: Some(MAX_ROWS),
        preview: false,
    }
}

pub(super) fn result<'a>(data: &'a Value, runtime: &str) -> Result<&'a Value> {
    if data["ok"] != true {
        return Err(DENIED);
    }
    if data.get("streaming").is_some() || inspect::runtime_id(data) != Some(runtime) {
        return Err(CHANGED);
    }
    Ok(&data["result"])
}

fn plain(text: &str) -> String {
    text.chars().filter(|c| {
        (!c.is_control() || matches!(*c,'\n'|'\t')) &&
        !matches!(*c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    }).collect()
}

fn identity(row: &Value, handle: Uuid) -> Result<State> {
    let id = handle.to_string();
    let state = match row["state"].as_str() {
        Some("starting") => State::Starting,
        Some("running") => State::Running,
        Some("exited") => State::Exited,
        Some("stopped") => State::Stopped,
        Some("failed") => State::Failed,
        Some("lost") => State::Lost,
        _ => return Err(CHANGED),
    };
    let live = state == State::Running;
    if handle.is_nil()
        || ["handle", "tabId", "leafId", "incarnationId"]
            .iter()
            .any(|name| row[*name] != id)
        || row["executionHostId"] != "local"
        || row["connected"] != live
        || !row
            .get("ptyId")
            .is_some_and(|v| if live { *v == id } else { v.is_null() })
        || row["scrollbackRef"] != format!("v1-{}", handle.simple())
    {
        return Err(CHANGED);
    }
    Ok(state)
}

pub(super) fn list(
    request: &Request,
    data: &Value,
    binding: [u8; 32],
    checked: Checked,
) -> Result<List> {
    let response = result(data, &request.runtime).map_err(|why| {
        if why == DENIED {
            "The host must share terminal output for this worktree."
        } else {
            why
        }
    })?;
    let terminals = response["terminals"]
        .as_array()
        .filter(|a| a.len() <= usize::from(MAX_ROWS))
        .ok_or(CHANGED)?;
    let total = response["totalCount"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or(CHANGED)?;
    if terminals.len() != total.min(usize::from(MAX_ROWS))
        || response["truncated"] != (terminals.len() < total)
    {
        return Err(CHANGED);
    }
    let mut rows = Vec::with_capacity(terminals.len());
    let mut handles = BTreeSet::new();
    for value in terminals {
        let id = value["handle"]
            .as_str()
            .and_then(|s| s.parse::<Uuid>().ok())
            .ok_or(CHANGED)?;
        let worktree_id = value["worktreeId"].as_str().ok_or(CHANGED)?;
        let (project, path) = worktree_id.split_once("::").ok_or(CHANGED)?;
        if !handles.insert(id)
            || path != request.worktree
            || value["worktreePath"] != request.worktree
            || project.len() != 32
            || !project
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || value.get("preview").is_some()
            || !value["writable"].is_boolean()
            || rows
                .first()
                .is_some_and(|row: &Terminal| row.worktree_id != worktree_id)
        {
            return Err(CHANGED);
        }
        let state = identity(value, id)?;
        let title = value["title"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
            .unwrap_or("Terminal");
        rows.push(Terminal {
            id,
            state,
            worktree_id: worktree_id.to_owned(),
            title: plain(title),
            binding,
        });
    }
    checked.remaining()?;
    Ok(List {
        rows,
        total,
        checked,
    })
}

pub(super) fn observe(data: &Value, row: &Terminal) -> Result<Observation> {
    let value = &data["terminal"];
    let state = identity(value, row.id)?;
    let history = &value["history"];
    let first = history["firstByte"].as_u64().ok_or(CHANGED)?;
    let end = history["endByte"].as_u64().ok_or(CHANGED)?;
    if value["worktreeId"] != row.worktree_id
        || value["writable"] != false
        || state == State::Starting
        || (row.state != State::Running && state != row.state)
        || first > end
        || end > i64::MAX as u64
        || end - first > 5 * 1024 * 1024
        || !matches!(history["status"].as_str(), Some("available" | "empty"))
        || !history["truncated"].is_boolean()
    {
        return Err(CHANGED);
    }
    Ok(Observation { state, first, end })
}

impl Observation {
    pub(super) fn accepts(self, next: Self) -> bool {
        if self.state == State::Running {
            next.first >= self.first && next.end >= self.end
        } else {
            self == next
        }
    }
}

/// The parser has no device or callbacks. Only plain screen cells reach
/// egui, even when a control sequence spans two messages.
#[derive(Default)]
pub(super) struct Screen {
    parser: Option<ruca_terminal::Parser>,
    position: Option<u64>,
    clipped: bool,
}

impl Screen {
    pub(super) fn update(&mut self, event: &Value) -> Result<(Arc<str>, bool, u64)> {
        // A resize or clear can replace the screen at the same offset.
        let next = event["nextOffset"]
            .as_u64()
            .filter(|n| *n <= i64::MAX as u64 && self.position.is_none_or(|p| *n >= p))
            .ok_or(CHANGED)?;
        match event["type"].as_str() {
            Some("scrollback") => {
                let size = |name: &str, max| {
                    event[name]
                        .as_u64()
                        .and_then(|v| u16::try_from(v).ok())
                        .filter(|v| *v <= max)
                        .and_then(NonZeroU16::new)
                        .ok_or(CHANGED)
                };
                let rows = size("rows", 200)?;
                let mut parser = ruca_terminal::Parser::new(rows, size("cols", 400)?, 0);
                let lines = event["lines"]
                    .as_array()
                    .filter(|v| v.len() <= 120)
                    .ok_or(CHANGED)?;
                self.clipped = event["truncated"].as_bool().ok_or(CHANGED)?;
                let mut budget = 3 * CHUNK;
                for line in lines {
                    let line = line.as_str().ok_or(CHANGED)?;
                    budget = budget.checked_sub(line.len()).ok_or(CHANGED)?;
                }
                if let Some(serialized) = event.get("serialized") {
                    let data = serialized
                        .as_str()
                        .filter(|s| s.len() <= CHUNK)
                        .ok_or(CHANGED)?;
                    parser.process(data.as_bytes());
                } else {
                    self.clipped |= lines.len() > usize::from(rows.get());
                    for (i, line) in lines.iter().enumerate() {
                        if i > 0 {
                            parser.process(b"\r\n");
                        }
                        let text = plain(line.as_str().ok_or(CHANGED)?);
                        parser.process(text.as_bytes());
                    }
                }
                // The serialized screen cannot contain the pending bytes
                // of an incomplete UTF-8 character. Restore just that parser
                // state without displaying text from before a clear.
                if let Some(prefix) = event.get("utf8Prefix") {
                    let encoded = prefix.as_str().filter(|s| s.len() == 4).ok_or(CHANGED)?;
                    let bytes = STANDARD.decode(encoded).map_err(|_| CHANGED)?;
                    if bytes.len() as u64 > next
                        || !std::str::from_utf8(&bytes)
                            .is_err_and(|e| e.valid_up_to() == 0 && e.error_len().is_none())
                    {
                        return Err(CHANGED);
                    }
                    parser.process(&bytes);
                }
                self.parser = Some(parser);
            }
            Some("data") => {
                let after = self.position.ok_or(CHANGED)?;
                let (_, bytes) =
                    ruca_remote::terminal_follow::decode_page(event, after).map_err(|_| CHANGED)?;
                self.parser.as_mut().ok_or(CHANGED)?.process(&bytes);
            }
            _ => return Err(CHANGED),
        }
        let screen = self.parser.as_ref().ok_or(CHANGED)?.screen();
        let text = plain(&screen.contents());
        let cut = text.ceil_char_boundary(text.len().saturating_sub(SCREEN));
        self.position = Some(next);
        Ok((Arc::from(&text[cut..]), self.clipped || cut > 0, next))
    }
}
