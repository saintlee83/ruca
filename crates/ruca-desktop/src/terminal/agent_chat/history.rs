//! The turns of an agent that was started by hand, read from the history it keeps itself. They
//! are only shown: nothing of them is kept in the profile.
use super::{Instant, PAGE, Provider, Turn, egui, io};
use crate::{
    agent_list::transcripts::{exchanges, opencode},
    job::Job,
    terminal::{open_regular, session_title},
};
use std::{
    path::PathBuf,
    time::{Duration, SystemTime},
};

/// How often the file is looked at while the chat is shown.
const EVERY: Duration = Duration::from_secs(2);

/// The size and time of the file as last read.
type Stamp = (u64, Option<SystemTime>);
/// `None` when the file has not changed.
type Read = Option<(Stamp, Vec<Turn>)>;

#[derive(Default)]
pub(super) struct History {
    job: Option<Job<Read>>,
    looked: Option<Instant>,
    seen: Option<Stamp>,
    problem: Option<String>,
}

impl History {
    pub(super) fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Takes in what a look found, and looks again when it is time.
    pub(super) fn follow(
        &mut self,
        ctx: &egui::Context,
        provider: Provider,
        id: &str,
        turns: &mut Vec<Turn>,
    ) {
        if let Some(job) = &self.job {
            let Some(result) = job.poll() else { return };
            self.job = None;
            self.problem = None;
            match result {
                Ok(Some((seen, read))) => {
                    self.seen = Some(seen);
                    *turns = read;
                }
                Ok(None) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    self.problem = Some("The agent has not saved this conversation yet.".into());
                }
                Err(e) => {
                    self.problem = Some(format!("The agent’s history could not be read: {e}"));
                }
            }
        }
        if self.looked.is_some_and(|at| at.elapsed() < EVERY) {
            return;
        }
        self.looked = Some(Instant::now());
        let (id, root) = (id.to_owned(), root(provider));
        let seen = self.seen;
        self.job = Some(Job::start(ctx, move || read(provider, id, root, seen)));
    }
}

fn root(provider: Provider) -> Option<PathBuf> {
    match provider {
        // Not a folder but the one file with all its sessions.
        Provider::OpenCode => opencode::database(),
        Provider::Copilot => session_title::home_folder(Some("COPILOT_HOME"), ".copilot"),
        _ => session_title::home_folder(Some("CLAUDE_CONFIG_DIR"), ".claude"),
    }
}

fn read(
    provider: Provider,
    id: String,
    root: Option<PathBuf>,
    seen: Option<Stamp>,
) -> io::Result<Read> {
    let root = root.ok_or(io::ErrorKind::NotFound)?;
    let count = usize::from(PAGE);
    let (now, turns) = if provider == Provider::OpenCode {
        let now = opencode::written(&root)?;
        if seen == Some(now) {
            return Ok(None);
        }
        (now, opencode::exchanges(&root, id, count)?)
    } else {
        let path = match provider {
            Provider::Copilot => root.join("session-state").join(id).join("events.jsonl"),
            _ => session_title::claude_file(id.parse().map_err(io::Error::other)?, root)?,
        };
        let (file, meta) = open_regular(&path)?;
        let now = (meta.len(), meta.modified().ok());
        if seen == Some(now) {
            return Ok(None);
        }
        (now, exchanges(provider, file, count)?)
    };
    let turns = turns.into_iter().map(|(prompt, answer)| Turn {
        prompt,
        answer,
        error: None,
    });
    Ok(Some((now, turns.collect())))
}
