//! The turns of the conversation an agent says it has open here, read from the history it keeps
//! itself. They are only shown: nothing of them is kept in the profile.
use super::{Arc, Instant, Provider, Turn, egui, io};
use crate::{
    agent_list::transcripts::{self, opencode},
    job::Job,
    terminal::{open_regular, session_title},
};
use ruca_sessions::chat::rewind::CliTurns;
use std::{
    fs::{File, Metadata},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    mem,
    path::PathBuf,
    time::{Duration, SystemTime},
};

/// How often the file is looked at while the chat is shown.
const EVERY: Duration = Duration::from_secs(2);
/// The most of a file that is read at first, and the longest line. Of a longer file only the end
/// counts, and such a line is passed over.
const MOST: u64 = 16 * 1024 * 1024;
/// The prompts of OpenCode's that are read: one more than are shown, to know that there are more.
const PROMPTS: usize = 26;

#[derive(Default)]
pub(super) struct History {
    /// Away while a job reads with it.
    reader: Option<Reader>,
    job: Option<Job<(Reader, io::Result<Option<Shown>>)>>,
    looked: Option<Instant>,
    working: bool,
    /// It has been read once.
    found: bool,
    problem: Option<String>,
}

pub(super) struct Shown {
    pub turns: Arc<Vec<Turn>>,
    /// The conversation has more before these.
    pub earlier: bool,
}

impl History {
    /// Why what is shown can be out of date, or nothing is.
    pub(super) fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Takes in what a look found, and looks again when it is time, or at once when the agent set
    /// to work or stopped. Hands over the turns when they have changed. The next look comes by
    /// itself only while the agent is `busy` or just was.
    pub(super) fn follow(
        &mut self,
        ctx: &egui::Context,
        provider: Provider,
        id: &str,
        working: bool,
        busy: bool,
    ) -> Option<Shown> {
        let mut shown = None;
        let mut again = working || busy;
        if let Some(job) = &self.job {
            let result = job.poll()?;
            self.job = None;
            let read = result.and_then(|(reader, read)| {
                self.reader = Some(reader);
                read
            });
            match read {
                // OpenCode was writing: the next look finds all of it.
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => again = true,
                Ok(read) => {
                    (self.found, self.problem) = (true, None);
                    shown = read;
                }
                Err(e) => {
                    self.problem = Some(match (e.kind(), self.found) {
                        (io::ErrorKind::NotFound, false) => {
                            "The agent has not saved this conversation yet.".into()
                        }
                        (io::ErrorKind::NotFound, true) => {
                            "The agent no longer has this conversation.".into()
                        }
                        _ => format!("The agent’s history could not be read: {e}"),
                    });
                }
            }
        }
        if working == self.working
            && let Some(at) = self.looked.filter(|at| at.elapsed() < EVERY)
        {
            if again {
                ctx.request_repaint_after(EVERY.saturating_sub(at.elapsed()));
            }
            return shown;
        }
        (self.looked, self.working) = (Some(Instant::now()), working);
        let reader = self.reader.take();
        let mut reader = reader.unwrap_or_else(|| Reader::new(provider, id));
        self.job = Some(Job::start(ctx, move || {
            let read = reader.read(working);
            Ok((reader, read))
        }));
        shown
    }
}

struct Reader {
    provider: Provider,
    id: String,
    root: Option<PathBuf>,
    turns: CliTurns,
    file: Tail,
    /// The size and time of OpenCode's database as last read.
    seen: Option<(u64, Option<SystemTime>)>,
    working: bool,
}

impl Reader {
    fn new(provider: Provider, id: &str) -> Self {
        Self {
            provider,
            id: id.to_owned(),
            root: match provider {
                // Not a folder but the one file with all its sessions.
                Provider::OpenCode => opencode::database(),
                Provider::Copilot => session_title::home_folder(Some("COPILOT_HOME"), ".copilot"),
                Provider::Codex => session_title::home_folder(Some("CODEX_HOME"), ".codex")
                    .map(|home| home.join("sessions")),
                Provider::Gemini => session_title::home_folder(Some("GEMINI_CLI_HOME"), "")
                    .map(|home| home.join(".gemini/tmp")),
                _ => session_title::home_folder(Some("CLAUDE_CONFIG_DIR"), ".claude"),
            },
            turns: CliTurns::new(provider),
            file: Tail::default(),
            seen: None,
            working: false,
        }
    }

    /// The turns as they are now, or nothing when they have not changed since the last look.
    fn read(&mut self, working: bool) -> io::Result<Option<Shown>> {
        let changed = match self.provider {
            Provider::OpenCode => self.database()?,
            Provider::Gemini => self.gemini()?,
            _ => self.file.read(self.path()?, &mut self.turns)?,
        };
        let turned = mem::replace(&mut self.working, working) != working;
        Ok((changed || turned).then(|| Shown {
            turns: Arc::new(self.turns.turns(working)),
            earlier: self.turns.earlier(),
        }))
    }

    fn root(&self) -> io::Result<&PathBuf> {
        let missing = || io::ErrorKind::NotFound.into();
        self.root.as_ref().ok_or_else(missing)
    }

    fn path(&self) -> io::Result<PathBuf> {
        let root = self.root()?;
        if self.provider == Provider::Copilot {
            return Ok(root
                .join("session-state")
                .join(&self.id)
                .join("events.jsonl"));
        }
        // Claude moves the file to another project when the conversation changes folders.
        if self.file.path.is_file() {
            return Ok(self.file.path.clone());
        }
        if matches!(self.provider, Provider::Gemini | Provider::Codex) {
            let agent = if self.provider == Provider::Gemini {
                "gemini"
            } else {
                "codex"
            };
            return transcripts::reported_log(agent, root, &self.id);
        }
        let id = self.id.parse().map_err(io::Error::other)?;
        session_title::claude_file(id, root.clone())
    }

    fn gemini(&mut self) -> io::Result<bool> {
        let path = self.path()?;
        let (_, meta) = open_regular(&path)?;
        let seen = Some((meta.len(), meta.modified().ok()));
        if self.file.path == path && seen == self.seen && self.file.file == identity(&meta) {
            return Ok(false);
        }
        let (words, cut) = transcripts::gemini_messages(&path, &self.id)?;
        self.turns.restart();
        if cut {
            self.turns.skip();
        }
        for (user, text) in words {
            let kind = if user { "user" } else { "gemini" };
            self.turns
                .record(serde_json::json!({"type":kind,"content":text}));
        }
        self.file.path = path;
        self.file.file = identity(&meta);
        self.seen = seen;
        Ok(true)
    }

    fn database(&mut self) -> io::Result<bool> {
        let root = self.root()?;
        let now = opencode::written(root)?;
        if self.seen == Some(now) {
            return Ok(false);
        }
        let (messages, cut) = opencode::messages(root, self.id.clone(), PROMPTS)?;
        self.turns.restart();
        if cut {
            self.turns.skip();
        }
        for message in messages {
            self.turns.record(message);
        }
        self.seen = Some(now);
        Ok(true)
    }
}

/// Reads what was added to a file, line by line.
#[derive(Default)]
struct Tail {
    path: PathBuf,
    /// The size and time of the file as last read.
    seen: Option<(u64, Option<SystemTime>)>,
    file: Option<(u64, u64)>,
    /// The end of the last whole line that was read, and that line's own end.
    at: u64,
    end: Vec<u8>,
    /// Within a line that is passed over.
    passing: bool,
}

/// Tells a file from another one put in its place.
fn identity(meta: &Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

impl Tail {
    /// Hands the new lines to `turns`, or starts over with them when it is not the file that was
    /// read, or was cut or written anew. Reports whether there was anything new.
    fn read(&mut self, path: PathBuf, turns: &mut CliTurns) -> io::Result<bool> {
        let (mut file, meta) = open_regular(&path)?;
        let (size, id) = (meta.len(), identity(&meta));
        let seen = Some((size, meta.modified().ok()));
        let same = self.seen.is_some() && self.file == id && self.at <= size;
        if same && self.path == path && self.seen == seen {
            return Ok(false);
        }
        if !same || !self.goes_on(&mut file)? {
            turns.restart();
            let at = size.saturating_sub(MOST);
            if at > 0 {
                turns.skip();
            }
            *self = Self {
                file: id,
                at,
                // Where it starts then is hardly ever the start of a line.
                passing: at > 0,
                ..Self::default()
            };
        }
        self.path = path;
        file.seek(SeekFrom::Start(self.at))?;
        let mut lines = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            (&mut lines).take(MOST).read_until(b'\n', &mut line)?;
            let whole = line.ends_with(b"\n");
            if !whole && (line.len() as u64) < MOST {
                // The agent may still be writing it: it is read again next time.
                break;
            }
            self.at += line.len() as u64;
            self.end = line[line.len().saturating_sub(1024)..].to_vec();
            if !mem::replace(&mut self.passing, !whole) && whole {
                turns.line(&line);
            }
        }
        self.seen = seen;
        Ok(true)
    }

    /// Whether what was read last still stands where it was.
    fn goes_on(&self, file: &mut File) -> io::Result<bool> {
        let mut end = vec![0; self.end.len()];
        file.seek(SeekFrom::Start(self.at - end.len() as u64))?;
        file.read_exact(&mut end)?;
        Ok(end == self.end)
    }
}

#[cfg(test)]
mod tests;
