//! Conversations that agents wrote on their own, in any terminal, read from the agents' own
//! history files. Read only, bounded, and never copied into the profile, a log or an API.
mod opencode;
mod parse;
pub(crate) use parse::exchanges;
mod places;
pub(crate) mod resume;
#[cfg(test)]
mod store_tests;
#[cfg(test)]
mod tests;

use super::Row;
use crate::{job::Job, terminal::home_folder};
use eframe::egui::Context;
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};

/// How often the files are looked at while the tab is open.
const EVERY: Duration = Duration::from_secs(60);
/// The longest one pass reads new files. The list shows what it found and the next pass goes on.
const PASS: Duration = Duration::from_secs(2);
// shortcut: older conversations than an agent's newest 2000 are not listed, the limit the
// session store's list has; page the scan when someone needs them.
const MAX_FILES: usize = 2000;
/// The most folder entries looked at for one agent.
const MAX_ENTRIES: usize = 100_000;

/// An agent and the folder its history files are in.
type Root = (&'static str, PathBuf);

struct File {
    agent: &'static str,
    path: PathBuf,
    size: u64,
    modified: SystemTime,
    /// Set for a session of OpenCode's database, whose path is the database's and its ID.
    stored: Option<opencode::Stored>,
}

/// What a file held at a size and time; no row for one that is not a conversation of the user's.
#[derive(Default)]
struct Cache(
    HashMap<PathBuf, (u64, SystemTime, Option<Row>)>,
    places::Places,
);

pub(super) struct Scan {
    pub(super) roots: Vec<Root>,
    cache: Arc<Mutex<Cache>>,
    job: Option<Job<(Vec<Row>, bool)>>,
    at: Option<Instant>,
    /// Every folder's conversations, as last read.
    pub(super) rows: Vec<Row>,
}

impl Default for Scan {
    fn default() -> Self {
        Self {
            roots: roots(),
            cache: Default::default(),
            job: None,
            at: None,
            rows: vec![],
        }
    }
}

/// Where the agents keep their history. `home_folder` finds none in a test.
fn roots() -> Vec<Root> {
    let mut roots: Vec<Root> = [
        ("claude", Some("CLAUDE_CONFIG_DIR"), ".claude", "projects"),
        ("codex", Some("CODEX_HOME"), ".codex", "sessions"),
        ("gemini", None, ".gemini", "tmp"),
        ("copilot", Some("COPILOT_HOME"), ".copilot", "session-state"),
        (
            "opencode",
            Some("XDG_DATA_HOME"),
            ".local/share",
            "opencode/storage/session",
        ),
        // Newer releases keep the sessions in a database instead.
        (
            "opencode",
            Some("XDG_DATA_HOME"),
            ".local/share",
            "opencode/opencode.db",
        ),
    ]
    .into_iter()
    .filter_map(|(agent, variable, folder, history)| {
        Some((agent, home_folder(variable, folder)?.join(history)))
    })
    .collect();
    if let Some(name) = std::env::var_os("OPENCODE_DB").filter(|name| !name.is_empty())
        && let Some((_, database)) = roots.last_mut()
    {
        // As OpenCode reads it: a name in its folder, or a path.
        *database = database.with_file_name("").join(name);
    }
    roots
}

impl Scan {
    /// Reads the files again on the next look.
    pub(super) fn again(&mut self) {
        self.at = None;
    }

    pub(super) fn loading(&self) -> bool {
        self.job.is_some()
    }

    /// Starts a pass when one is due and takes in one that finished; says whether it did.
    pub(super) fn poll(&mut self, ctx: &Context) -> bool {
        let mut read = false;
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            if let Ok((rows, more)) = result {
                self.rows = rows;
                read = true;
                if more {
                    self.again();
                }
            }
        }
        if self.job.is_none()
            && !self.roots.is_empty()
            && self.at.is_none_or(|at| at.elapsed() >= EVERY)
        {
            self.at = Some(Instant::now());
            let (roots, cache) = (self.roots.clone(), self.cache.clone());
            self.job = Some(Job::start(ctx, move || {
                let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
                Ok(cache.scan(&roots, PASS))
            }));
        }
        read
    }
}

impl Cache {
    /// Every conversation under the roots, newest first, and whether files are left to read.
    fn scan(&mut self, roots: &[Root], pass: Duration) -> (Vec<Row>, bool) {
        let mut files = Vec::new();
        for (agent, root) in roots {
            files.extend(find(agent, root));
        }
        let mut unread = Vec::new();
        for (_, root) in roots
            .iter()
            .filter(|(agent, root)| *agent == "opencode" && root.is_file())
        {
            match opencode::sessions(root) {
                Ok((held, sessions)) => {
                    // OpenCode leaves the files it took into the database behind, even those
                    // of sessions archived since.
                    files.retain(|file| {
                        let id = file.path.file_stem().and_then(|id| id.to_str());
                        file.agent != "opencode" || !id.is_some_and(|id| held.contains(id))
                    });
                    files.extend(sessions);
                }
                Err(_) => unread.push(root),
            }
        }
        files.sort_by(|a, b| (b.modified, &a.path).cmp(&(a.modified, &b.path)));
        let mut counts: HashMap<&str, usize> = HashMap::new();
        files.retain(|file| {
            let count = counts.entry(file.agent).or_default();
            *count += 1;
            *count <= MAX_FILES
        });
        let deadline = Instant::now() + pass;
        let mut read = 0;
        let mut more = false;
        let mut seen = HashMap::with_capacity(files.len());
        for file in files {
            let old = self.0.remove(&file.path);
            let row = match old {
                Some((size, modified, row)) if (size, modified) == (file.size, file.modified) => {
                    row
                }
                // Always read one, so that every pass gets further.
                _ if read > 0 && Instant::now() >= deadline => {
                    more = true;
                    continue;
                }
                old => {
                    read += 1;
                    match parse::row(&file) {
                        Ok(row) => row,
                        // Gone or unreadable now: tried again on the next look.
                        Err(_) => {
                            // A database can be busy: its session is still there.
                            if let Some(old) = old.filter(|_| file.stored.is_some()) {
                                seen.insert(file.path, old);
                            }
                            continue;
                        }
                    }
                }
            };
            seen.insert(file.path, (file.size, file.modified, row));
        }
        // What a database held stays listed while it cannot be read.
        self.0
            .retain(|path, _| unread.iter().any(|database| path.starts_with(database)));
        self.0.extend(seen);

        let names = roots
            .iter()
            .find(|(agent, _)| *agent == "codex")
            .and_then(|(_, sessions)| {
                parse::codex_names(&sessions.with_file_name("session_index.jsonl")).ok()
            })
            .unwrap_or_default();
        let mut rows: Vec<Row> = self
            .0
            .values()
            .filter_map(|(_, _, row)| row.clone())
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse((row.updated_ms, row.modified_ms, row.chat)));
        // An agent can leave two files of one conversation: the one written last counts.
        let mut ids = HashSet::new();
        rows.retain(|row| ids.insert((row.agent.clone(), row.session.clone())));
        for row in rows.iter_mut().filter(|row| row.agent == "codex") {
            if let Some(name) = names.get(&row.session) {
                row.title.clone_from(name);
            }
        }
        let folders = rows
            .iter()
            .filter(|row| !row.cwd.as_os_str().is_empty())
            .map(|row| row.cwd.clone())
            .collect();
        more |= self.1.look(folders);
        for row in &mut rows {
            row.place = self.1.of(&row.cwd);
        }
        (rows, more)
    }
}

/// The agent's history files. A folder that cannot be read has none.
fn find(agent: &'static str, root: &Path) -> Vec<File> {
    let mut files = Vec::new();
    // The root itself may be a link, as people keep their settings elsewhere. None is
    // followed below it.
    let mut folders: Vec<(PathBuf, Vec<String>)> = root
        .canonicalize()
        .map(|root| (root, vec![]))
        .into_iter()
        .collect();
    let mut entries = 0;
    while let Some((folder, names)) = folders.pop() {
        let Ok(list) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in list.flatten() {
            entries += 1;
            if entries > MAX_ENTRIES {
                folders.clear();
                break;
            }
            let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
                continue;
            };
            let mut names = names.clone();
            names.push(name);
            if (!kind.is_dir() && !kind.is_file()) || !wanted(agent, &names, kind.is_dir()) {
                continue;
            }
            if kind.is_dir() {
                folders.push((entry.path(), names));
            } else if let Ok(meta) = entry.metadata()
                && let Ok(modified) = meta.modified()
            {
                files.push(File {
                    agent,
                    path: entry.path(),
                    size: meta.len(),
                    modified,
                    stored: None,
                });
            }
        }
    }
    // Codex can leave both forms of a file for a moment, and goes by the plain one.
    let paths: HashSet<PathBuf> = files.iter().map(|file| file.path.clone()).collect();
    files.retain(|file| {
        file.path.extension().is_none_or(|e| e != "zst")
            || !paths.contains(&file.path.with_extension(""))
    });
    files
}

/// Whether a folder below an agent's root can hold conversations, or a file can be one, by
/// the layout each agent uses.
fn wanted(agent: &str, names: &[String], folder: bool) -> bool {
    let depth = names.len();
    let name = names[depth - 1].as_str();
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    match (agent, folder) {
        // Codex files are in a folder for each day.
        ("codex", true) => depth <= 3,
        // Codex packs files that were idle for a week as .jsonl.zst.
        ("codex", false) => {
            name.starts_with("rollout-") && (extension == "jsonl" || name.ends_with(".jsonl.zst"))
        }
        ("gemini", true) => depth == 1 || (depth == 2 && name == "chats"),
        ("gemini", false) => depth == 3 && matches!(extension, "json" | "jsonl"),
        ("copilot", false) if depth == 2 => name == "events.jsonl",
        ("copilot", false) => extension == "jsonl",
        ("opencode", false) => depth == 2 && extension == "json",
        // Subagents have files of other names, or in deeper folders.
        ("claude", false) => {
            depth == 2 && extension == "jsonl" && stem.parse::<ruca_sessions::Uuid>().is_ok()
        }
        (_, true) => depth == 1,
        _ => false,
    }
}

/// A field's text, when it has any.
fn text(value: &serde_json::Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// The error of a file that is not what it should be.
fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
