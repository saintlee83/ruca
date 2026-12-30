//! The name Claude Code or Codex gave the conversation this pane runs, read from the agent's own
//! history. Only a session ID from the launch command, a verified Continue in CLI link or the
//! agent's own hooks selects the history: a folder's newest file could belong to another pane.
use super::{Terminal, claude_panel, egui, prompt_title};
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

/// Claude's options that leave a new conversation to this terminal, and whether a value follows.
const PLAIN: &[(&str, bool)] = &[
    ("--dangerously-skip-permissions", false),
    ("--allow-dangerously-skip-permissions", false),
    ("--permission-mode", true),
    ("--model", true),
    ("--effort", true),
    ("--verbose", false),
    ("--ide", false),
    ("--chrome", false),
    ("--no-chrome", false),
];

/// The command with a session ID of Ruca's choice, for an agent that takes one and is started
/// on a new conversation. A command with any other argument stays as the user wrote it.
// Codex names a new thread via its optional hook instead.
pub(super) fn with_id(argv: &[OsString]) -> Option<Vec<OsString>> {
    let program = ruca_terminal::agents::program(argv)?;
    if ruca_terminal::agents::agent_id(program) != Some("claude") {
        return None;
    }
    let at = argv.iter().position(|word| word == program)? + 1;
    let mut words = argv[at..].iter().map(|word| word.to_str());
    while let Some(word) = words.next() {
        let word = word?;
        if word == "--" {
            break;
        }
        let (flag, value) = word
            .split_once('=')
            .map_or((word, None), |(flag, value)| (flag, Some(value)));
        let (_, takes) = PLAIN.iter().find(|(name, _)| *name == flag)?;
        match (takes, value) {
            (true, None) => {
                words.next()?.filter(|value| !value.starts_with('-'))?;
            }
            (false, Some(_)) => return None,
            _ => {}
        }
    }
    let mut with = argv.to_vec();
    with.splice(
        at..at,
        ["--session-id".into(), Uuid::new_v4().to_string().into()],
    );
    // An ID is of no use when the history is kept where it is not read.
    launched(&with).is_some().then_some(with)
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

#[cfg(test)]
thread_local! {
    /// The home folder of the test on this thread, when it has one.
    pub(crate) static TEST_HOME: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    /// The panes of the test on this thread have no program, and stand for agents at their prompt.
    pub(crate) static TEST_PROMPT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The folder a variable names, or `folder` in the home folder. Tests never read the
/// developer's own.
pub(crate) fn home_folder(variable: Option<&str>, folder: &str) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(home) = TEST_HOME.with_borrow(Clone::clone) {
        return Some(home.join(folder));
    }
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

/// The file Claude keeps this conversation in.
pub(super) fn claude_file(id: Uuid, root: PathBuf) -> io::Result<PathBuf> {
    History::new(Provider::Claude, id, root).path()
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
    id: Uuid,
    /// Away while a job reads it.
    history: Option<History>,
    job: Option<Job<History>>,
    checked: Option<Instant>,
    title: Option<String>,
}

/// The line being typed, to notice a prompt and a command that changes the conversation.
#[derive(Default)]
pub(super) struct Typed {
    pub(super) line: String,
    /// A key moved the cursor or let the agent complete the line, so that it may read
    /// differently, or a part of it went elsewhere.
    unsure: bool,
}

/// Whether a key report other than text moves in or changes the line.
fn edits(report: &str) -> bool {
    let Some(key) = report.strip_suffix('u') else {
        return report.ends_with(['A', 'B', 'C', 'D', 'F', 'H', 'Z', '~']);
    };
    let mut fields = key.split(';');
    let code = fields.next().and_then(|code| code.split(':').next());
    // Kitty numbers Shift and the other modifier keys, with the locks, from 57358 and 57441.
    let alone = code
        .and_then(|code| code.parse::<u32>().ok())
        .is_some_and(|code| matches!(code, 57358..=57360 | 57441..=57454));
    let released = fields.next().is_some_and(|state| state.ends_with(":3"));
    !alone && !released
}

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
            id,
            history: Some(History::new(provider, id, root)),
            job: None,
            checked: None,
            title: None,
        })
    }

    pub(super) fn id(&self) -> Uuid {
        self.id
    }

    /// When to look for a new title next. What was `printed` last can be of a turn whose title
    /// the agent still thinks about.
    pub(super) fn next(&self, printed: Instant) -> Option<Instant> {
        let looked = self.checked?;
        (looked < printed + 2 * EVERY).then_some(looked + EVERY)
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

/// Stands for a key that edits the line in the agent. Tab completes there.
const EDITED: char = '\t';

impl Typed {
    /// Follows what this window sends: the lines submitted, and whether each is sure to be what
    /// the agent received.
    // shortcut: what a line recalled with the arrow keys says, and one typed in another client,
    // is not seen where the agent does not say which conversation it has open.
    fn submitted(&mut self, bytes: &[u8]) -> Vec<(String, bool)> {
        let sent = String::from_utf8_lossy(bytes);
        let mut chars = sent.chars();
        let mut text = String::new();
        let mut pasted = false;
        while let Some(c) = chars.next() {
            if c != '\u{1b}' {
                text.push(match c {
                    // A pasted line break submits nothing.
                    '\r' | '\n' if pasted => '\u{2028}',
                    c if pasted && c.is_control() => ' ',
                    c => c,
                });
                continue;
            }
            let Some(rest) = chars.as_str().strip_prefix('[') else {
                // Alt with a key, or a key such as an arrow as ESC O and a letter.
                if chars.next() == Some('O') {
                    chars.next();
                }
                text.push(EDITED);
                continue;
            };
            let end = rest
                .find(|c: char| ('\u{40}'..='\u{7e}').contains(&c))
                .map_or(rest.len(), |end| end + 1);
            match &rest[..end] {
                "200~" => pasted = true,
                "201~" => pasted = false,
                // Shift+Enter.
                "13;2u" | "13;2:1u" => text.push('\u{2028}'),
                report => match reported(report) {
                    Some(typed) => text.push_str(&typed),
                    None if edits(report) => text.push(EDITED),
                    None => {}
                },
            }
            chars = rest[end..].chars();
        }
        let mut lines = Vec::new();
        for c in text.chars() {
            match c {
                '\r' | '\n' => {
                    let Self { line, unsure } = std::mem::take(self);
                    lines.push((line, !unsure));
                }
                '\u{3}' | '\u{15}' => *self = Self::default(),
                '\u{7f}' | '\u{8}' => {
                    self.line.pop();
                }
                c if !c.is_control() => self.line.push(c),
                _ => self.unsure = true,
            }
        }
        lines
    }
}

impl Terminal {
    /// Looks for a new title now and then, off the UI thread, while the agent runs.
    pub(crate) fn follow_title(&mut self, ctx: &egui::Context) {
        let provider = self.told_chat().map(|(agent, ..)| agent);
        self.go_to_told(provider.and_then(history_root));
        if !self.ended
            && let Some(follow) = &mut self.session_title
        {
            follow.poll(ctx);
        }
    }

    /// Goes over to the conversation the agent says it has open now, whatever was typed. Its
    /// folder is not compared: the user can have gone to another one in the shell, and the
    /// title is the conversation's all the same.
    pub(super) fn go_to_told(&mut self, root: Option<PathBuf>) {
        let told = self.told_conversation();
        if told == self.told {
            return;
        }
        let followed = self.session_title.as_ref().map(|follow| follow.id);
        let before = std::mem::replace(&mut self.told, told).or(followed);
        let Some(id) = told else {
            // It ended, and its shell goes on without a conversation.
            if self.agent().is_none() {
                self.session_title = None;
            }
            return;
        };
        if before.is_some_and(|before| before != id) {
            self.conversation = false;
            self.prompt = None;
        }
        if followed != Some(id)
            && let Some((provider, ..)) = self.told_chat()
        {
            self.session_title = root.map(|root| Follow::at(provider, id, root));
        }
    }

    pub(super) fn session_title(&self) -> Option<&str> {
        let follow = self.session_title.as_ref().filter(|_| !self.ended)?;
        follow.title.as_deref()
    }

    /// Whether the keys go to the prompt of the program this pane was opened for, and not to a
    /// setup script, a shell or what asks for a password.
    fn keys_reach_a_prompt(&self) -> bool {
        #[cfg(test)]
        if TEST_PROMPT.get() {
            return true;
        }
        // shortcut: Windows cannot tell; it needs the console mode of the program there.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        return self
            .session
            .with(|session| Ok(ruca_sessions::resources::reads_keys(session)))
            .unwrap_or(false);
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        true
    }

    pub(crate) fn note_input(&mut self, bytes: &[u8]) {
        let agent = self.agent().is_some();
        // A shell's lines are not followed: they can hold a password.
        let titled = self.session_title.is_some() && self.told.is_none();
        if !agent && !self.conversation && !titled {
            return;
        }
        let read = self.keys_reach_a_prompt();
        for (line, followed) in self.typed.submitted(bytes) {
            let sure = followed && read;
            if agent {
                self.typed_work(&line, sure);
            }
            if switches(&line) {
                // One that says where it went is still there until then.
                if self.told.is_none() {
                    self.session_title = None;
                }
                self.conversation = false;
                self.prompt = None;
            } else if read && !followed && line.trim().is_empty() && self.may_take_a_prompt() {
                // An earlier line that the arrows brought back, or a pick in a menu: it can be
                // one of these commands as well.
                self.conversation = false;
            } else if agent && sure && self.prompt.is_none() && self.may_take_a_prompt() {
                self.prompt = prompt_title::typed(&line);
            }
        }
        if !read && !self.typed.line.is_empty() {
            // Not even until Enter is a password kept.
            self.typed = Typed {
                line: String::new(),
                unsure: true,
            };
        }
    }
}

#[cfg(test)]
mod tests;
