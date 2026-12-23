//! The name Claude Code or Codex gave the conversation this pane runs, read from the agent's own
//! history. Only a session ID from the launch command or a verified Continue in CLI link selects
//! the history: a folder's newest file could belong to another pane.
use super::{Terminal, claude_panel, egui};
use crate::{chat::hidden, job::Job};
use ruca_sessions::{
    Uuid,
    chat::{Provider, vault_titles::display_title},
};
use serde::Deserialize;
use std::{
    ffi::OsString,
    fs, io,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

const EVERY: Duration = Duration::from_secs(5);
/// The most of one history file read at a time, the limit imports have.
const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Title records are short. Longer lines hold messages and tool output.
const MAX_LINE: u64 = 64 * 1024;
const MAX_PROJECTS: usize = 4096;

/// The conversation a launch command names, when it names exactly one.
fn launched(argv: &[OsString]) -> Option<(Provider, Uuid)> {
    let program = ruca_terminal::agents::program(argv)?;
    // These point the agent at another history than the one read here.
    const MOVES: [&str; 4] = ["HOME=", "USERPROFILE=", "CLAUDE_CONFIG_DIR=", "CODEX_HOME="];
    let mut set = argv.iter().take_while(|word| *word != program);
    if set.any(|word| {
        MOVES
            .iter()
            .any(|name| word.to_string_lossy().starts_with(name))
    }) {
        return None;
    }
    let words: Vec<&str> = argv
        .iter()
        .skip_while(|word| *word != program)
        .skip(1)
        .map(|word| word.to_str().unwrap_or_default())
        .take_while(|word| *word != "--")
        .collect();
    let after = |flags: &[&str]| -> Option<Uuid> {
        let mut values = words.iter().enumerate().filter_map(|(at, word)| {
            if flags.contains(word) {
                return Some(words.get(at + 1).copied().unwrap_or_default());
            }
            let (flag, value) = word.split_once('=')?;
            flags.contains(&flag).then_some(value)
        });
        let id = values.next()?;
        values.next().is_none().then(|| id.parse().ok())?
    };
    match ruca_terminal::agents::agent_id(program)? {
        // A fork writes a new conversation, not the one it resumes.
        "claude" if words.contains(&"--fork-session") => after(&["--session-id"]),
        "claude" => after(&["--resume", "-r", "--session-id"]),
        "codex" => return Some((Provider::Codex, after(&["resume"])?)),
        _ => None,
    }
    .map(|id| (Provider::Claude, id))
}

/// Where the agent keeps its history.
fn history_root(provider: Provider) -> Option<PathBuf> {
    let (variable, folder) = match provider {
        Provider::Claude => ("CLAUDE_CONFIG_DIR", ".claude"),
        Provider::Codex => ("CODEX_HOME", ".codex"),
        _ => return None,
    };
    home_folder(Some(variable), folder)
}

/// The folder a variable names, or `folder` in the home folder. Tests never read the
/// developer's own.
pub(crate) fn home_folder(variable: Option<&str>, folder: &str) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    variable
        .and_then(std::env::var_os)
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(std::env::home_dir()?.join(folder)))
        .filter(|root| root.is_absolute())
}

/// Transcript text is untrusted: one bounded line without hidden or direction characters.
pub(crate) fn clean(title: &str) -> Option<String> {
    display_title(&hidden::strip(title, None, None).0)
}

#[derive(Deserialize)]
struct Record {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "sessionId")]
    session: Option<String>,
    #[serde(rename = "customTitle")]
    custom: Option<String>,
    #[serde(rename = "aiTitle")]
    generated: Option<String>,
    /// Codex's index has one line for each name a thread was given.
    id: Option<String>,
    thread_name: Option<String>,
}

#[derive(Clone, Default)]
struct Seen {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    /// The end of the last whole line read.
    offset: u64,
    /// A name the user gave the conversation with /rename.
    custom: Option<String>,
    generated: Option<String>,
}

struct History {
    provider: Provider,
    id: String,
    root: PathBuf,
    seen: Seen,
}

impl History {
    fn new(provider: Provider, id: Uuid, root: PathBuf) -> Self {
        Self {
            provider,
            id: id.to_string(),
            root,
            seen: Seen::default(),
        }
    }

    fn title(&self) -> Option<&str> {
        let seen = &self.seen;
        seen.custom.as_deref().or(seen.generated.as_deref())
    }

    /// A failed read keeps the last title and is tried again; a history that is gone has none.
    fn refresh(&mut self) {
        match self.read() {
            Ok(Some(seen)) => self.seen = seen,
            Err(err) if err.kind() == io::ErrorKind::NotFound => self.seen = Seen::default(),
            Ok(None) | Err(_) => {}
        }
    }

    fn path(&self) -> io::Result<PathBuf> {
        if self.provider == Provider::Codex {
            return Ok(self.root.join("session_index.jsonl"));
        }
        // Claude moves the file to another project when the conversation changes folders.
        if self.seen.path.is_file() {
            return Ok(self.seen.path.clone());
        }
        let name = format!("{}.jsonl", self.id);
        fs::read_dir(self.root.join("projects"))?
            .take(MAX_PROJECTS)
            .flatten()
            .map(|project| project.path().join(&name))
            .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
            .max()
            .map(|(_, path)| path)
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    /// What the history says now, or nothing when it has not changed since the last read.
    fn read(&self) -> io::Result<Option<Seen>> {
        let path = self.path()?;
        let (mut file, meta) = claude_panel::open_regular(&path)?;
        let (size, modified) = (meta.len(), meta.modified().ok());
        let same = self.seen.path == path;
        if same && self.seen.size == size && self.seen.modified == modified {
            return Ok(None);
        }
        // Claude only appends to a transcript. Codex rewrites its index to remove a thread.
        let appended = same
            && self.provider == Provider::Claude
            && (1..=size).contains(&self.seen.offset)
            && {
                let mut last = [0];
                file.seek(SeekFrom::Start(self.seen.offset - 1))?;
                file.read_exact(&mut last)?;
                last == *b"\n"
            };
        let mut seen = if appended {
            self.seen.clone()
        } else {
            Seen::default()
        };
        // shortcut: a /rename before the last 64 MiB is missed on a first read; read in
        // several passes if transcripts that long become common.
        seen.offset = seen.offset.max(size.saturating_sub(MAX_BYTES));
        (seen.path, seen.size, seen.modified) = (path, size, modified);
        file.seek(SeekFrom::Start(seen.offset))?;
        let mut lines = BufReader::new(file.take(size - seen.offset));
        let mut at = seen.offset;
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = (&mut lines).take(MAX_LINE).read_until(b'\n', &mut line)? as u64;
            if read == 0 {
                break;
            }
            at += read;
            let whole = line.ends_with(b"\n");
            if !whole && read == MAX_LINE {
                at += lines.skip_until(b'\n')? as u64;
            } else {
                self.record(&line, &mut seen);
            }
            // The agent may still be writing the last line: read it again next time.
            if whole || at < size {
                seen.offset = at;
            }
        }
        Ok(Some(seen))
    }

    fn record(&self, line: &[u8], seen: &mut Seen) {
        let Ok(record) = serde_json::from_slice::<Record>(line) else {
            return;
        };
        if self.provider == Provider::Codex {
            if record.id.as_deref() == Some(&self.id)
                && let Some(title) = record.thread_name.as_deref().and_then(clean)
            {
                seen.custom = Some(title);
            }
            return;
        }
        if record.session.is_some_and(|session| session != self.id) {
            return;
        }
        match record.kind.as_deref() {
            // An empty name takes the user's name back.
            Some("custom-title") => seen.custom = record.custom.as_deref().and_then(clean),
            Some("ai-title") => {
                if let Some(title) = record.generated.as_deref().and_then(clean) {
                    seen.generated = Some(title);
                }
            }
            _ => {}
        }
    }
}

/// Commands that leave the conversation for another one in the same process.
const SWITCHES: &[&str] = &[
    "/clear",
    "/new",
    "/reset",
    "/resume",
    "/continue",
    "/fork",
    "/branch",
    // OpenCode and Gemini.
    "/sessions",
    "/chat",
];

/// Whether the submitted line may change the conversation. The agent's menu completes a
/// partly typed command, so the start of one counts.
fn switches(line: &str) -> bool {
    line.split_whitespace().next().is_some_and(|word| {
        word.starts_with('/') && SWITCHES.iter().any(|command| command.starts_with(word))
    })
}

/// What a Kitty key report types: text, Enter, Backspace, Ctrl+C or Ctrl+U.
fn reported(report: &str) -> Option<String> {
    let character = |code: &str| code.parse().ok().and_then(char::from_u32);
    let mut fields = report.strip_suffix('u')?.split(';');
    let mut codes = fields.next()?.split(':').map(character);
    let mut state = fields.next().unwrap_or_default().split(':');
    let modifiers = state.next()?.parse::<u32>().unwrap_or(1).saturating_sub(1) & 0b1111;
    if state.next() == Some("3") {
        return None; // The key was let go.
    }
    let text: String = fields
        .next()
        .unwrap_or_default()
        .split(':')
        .filter_map(character)
        .collect();
    if !text.is_empty() {
        return Some(text);
    }
    let (key, shifted) = (codes.next()??, codes.next().flatten());
    let typed = match (key, modifiers) {
        ('c', 4) => '\u{3}',
        ('u', 4) => '\u{15}',
        ('\r' | '\u{7f}', 0) => key,
        // Kitty numbers keys without a character from U+E000.
        _ if modifiers > 1 || key.is_control() || ('\u{e000}'..='\u{f8ff}').contains(&key) => {
            return None;
        }
        (_, 1) => shifted.unwrap_or(key),
        _ => key,
    };
    Some(typed.into())
}

pub(super) struct Follow {
    /// Away while a job reads it.
    history: Option<History>,
    job: Option<Job<History>>,
    checked: Option<Instant>,
    title: Option<String>,
    typed: Typed,
}

/// The line being typed, to notice a command that changes the conversation.
#[derive(Default)]
pub(super) struct Typed(String);

impl Follow {
    pub(super) fn launched(argv: &[OsString]) -> Option<Box<Self>> {
        let (provider, id) = launched(argv)?;
        Self::new(provider, id)
    }

    pub(super) fn new(provider: Provider, id: Uuid) -> Option<Box<Self>> {
        Some(Self::at(provider, id, history_root(provider)?))
    }

    pub(super) fn at(provider: Provider, id: Uuid, root: PathBuf) -> Box<Self> {
        Box::new(Self {
            history: Some(History::new(provider, id, root)),
            job: None,
            checked: None,
            title: None,
            typed: Typed::default(),
        })
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.job {
            let Some(result) = job.poll() else { return };
            self.job = None;
            self.history = result.ok();
            self.title = self
                .history
                .as_ref()
                .and_then(|history| history.title().map(str::to_owned));
        }
        if self.checked.is_some_and(|at| at.elapsed() < EVERY) {
            return;
        }
        if let Some(mut history) = self.history.take() {
            self.checked = Some(Instant::now());
            self.job = Some(Job::start(ctx, move || {
                history.refresh();
                Ok(history)
            }));
        }
    }
}

impl Typed {
    /// Follows what this window sends; true once the pane may show another conversation.
    // shortcut: a command recalled with the arrow keys or typed in another client is not seen;
    // read the session ID from an agent status hook once Ruca has one.
    fn left(&mut self, bytes: &[u8]) -> bool {
        let sent = String::from_utf8_lossy(bytes);
        let mut chars = sent.chars();
        let mut text = String::new();
        let mut pasted = false;
        while let Some(c) = chars.next() {
            if c != '\u{1b}' {
                // A pasted line break submits nothing.
                text.push(if pasted && c.is_control() { ' ' } else { c });
                continue;
            }
            let Some(rest) = chars.as_str().strip_prefix('[') else {
                chars.next();
                continue;
            };
            let end = rest
                .find(|c: char| ('\u{40}'..='\u{7e}').contains(&c))
                .map_or(rest.len(), |end| end + 1);
            match &rest[..end] {
                "200~" => pasted = true,
                "201~" => pasted = false,
                report => text.extend(reported(report)),
            }
            chars = rest[end..].chars();
        }
        for c in text.chars() {
            match c {
                '\r' | '\n' => {
                    let line = std::mem::take(&mut self.0);
                    if switches(&line) {
                        return true;
                    }
                }
                '\u{3}' | '\u{15}' => self.0.clear(),
                '\u{7f}' | '\u{8}' => {
                    self.0.pop();
                }
                c if !c.is_control() => self.0.push(c),
                _ => {}
            }
        }
        false
    }
}

impl Terminal {
    /// Looks for a new title now and then, off the UI thread, while the agent runs.
    pub(crate) fn follow_title(&mut self, ctx: &egui::Context) {
        if !self.ended
            && let Some(follow) = &mut self.session_title
        {
            follow.poll(ctx);
        }
    }

    pub(super) fn session_title(&self) -> Option<&str> {
        let follow = self.session_title.as_ref().filter(|_| !self.ended)?;
        follow.title.as_deref()
    }

    pub(crate) fn note_input(&mut self, bytes: &[u8]) {
        if self
            .session_title
            .as_mut()
            .is_some_and(|follow| follow.typed.left(bytes))
        {
            self.session_title = None;
        }
        if self
            .conversation
            .as_mut()
            .is_some_and(|typed| typed.left(bytes))
        {
            self.conversation = None;
        }
    }
}

#[cfg(test)]
mod tests;
