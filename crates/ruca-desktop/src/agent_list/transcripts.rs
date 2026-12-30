//! Conversations that agents wrote on their own, in any terminal, read from the agents' own
//! history files. Read only, bounded, and never copied into a log or an API, nor into the profile
//! unless the user asks for a chat that goes on with one, or for the search of what was said.
pub(crate) mod log;
pub(crate) mod opencode;
pub(super) mod outside;
mod parse;
mod places;
pub(crate) mod removal;
pub(crate) mod resume;
#[cfg(test)]
mod store_tests;
pub(crate) mod subagents;
#[cfg(test)]
pub(super) mod tests;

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
pub(super) const EVERY: Duration = Duration::from_secs(60);
/// The longest one pass reads new files. The list shows what it found and the next pass goes on.
const PASS: Duration = Duration::from_secs(2);
/// How many of an agent's files are read, the newest first, until the user looks for a title.
const MAX_FILES: usize = 2000;
/// The most folder entries looked at for one agent.
const MAX_ENTRIES: usize = 100_000;

/// An agent and the folder its history files are in.
pub(super) type Root = (&'static str, PathBuf);

struct File {
    agent: &'static str,
    path: PathBuf,
    size: u64,
    modified: SystemTime,
    /// Set for a session of OpenCode's database, whose path is the database's and its ID.
    stored: Option<opencode::Stored>,
}

/// What the list of the agents' own files leaves out, by the agent.
#[derive(Clone, Default)]
pub(super) struct LeftOut {
    /// There are older files than the newest that were read.
    older: Vec<&'static str>,
    /// Its folder has more entries than are looked at.
    unseen: Vec<&'static str>,
}

struct Cache {
    /// What a file held at a size and time; no row for one that is not a conversation of the user's.
    files: HashMap<PathBuf, (u64, SystemTime, Option<Row>)>,
    places: places::Places,
    /// How many files of each agent are read.
    limit: usize,
    left: LeftOut,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            files: HashMap::new(),
            places: Default::default(),
            limit: MAX_FILES,
            left: LeftOut::default(),
        }
    }
}

/// The conversations of a pass, whether files are left to read, and what stays left out.
type Pass = (Vec<Row>, bool, LeftOut);

pub(super) struct Scan {
    pub(super) roots: Vec<Root>,
    cache: Arc<Mutex<Cache>>,
    job: Option<Job<Pass>>,
    at: Option<Instant>,
    /// All files are read, however old, since the user looked for a title.
    all: bool,
    /// The last pass read all it was to read.
    done: bool,
    left: LeftOut,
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
            all: false,
            done: false,
            left: LeftOut::default(),
            rows: vec![],
        }
    }
}

/// Where the agents keep their history. `home_folder` finds none in a test.
fn roots() -> Vec<Root> {
    [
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
    ]
    .into_iter()
    .filter_map(|(agent, variable, folder, history)| {
        Some((agent, home_folder(variable, folder)?.join(history)))
    })
    // Newer releases keep the sessions in a database instead.
    .chain(opencode::database().map(|path| ("opencode", path)))
    .collect()
}

impl Scan {
    /// Reads the files again on the next look.
    pub(super) fn again(&mut self) {
        self.at = None;
    }

    pub(super) fn loading(&self) -> bool {
        self.job.is_some()
    }

    /// Goes on to the files older than the newest, where there are any.
    pub(super) fn look_further(&mut self) {
        if !self.all && !self.left.older.is_empty() {
            self.all = true;
            self.done = false;
            self.again();
        }
    }

    /// Whether older files are still being read.
    pub(super) fn looks_further(&self) -> bool {
        self.all && !self.done
    }

    /// What the list has to say of the agents' files that are not in it. A title that is looked
    /// for has the older ones read.
    pub(super) fn left_out(&self, searching: bool) -> Vec<String> {
        let named = |agents: &[&str]| {
            let names: Vec<_> = agents.iter().map(|a| super::view::agent_name(a)).collect();
            names.join(", ")
        };
        let mut lines = vec![];
        if !searching && !self.left.older.is_empty() {
            lines.push(format!(
                "Of the sessions from outside Ruca, only the newest {} files are read ({}). Type a title to find an older one.",
                super::thousands(MAX_FILES),
                named(&self.left.older)
            ));
        }
        if !self.left.unseen.is_empty() {
            lines.push(format!(
                "Some sessions from outside Ruca are not listed: there are more than {} files and folders to look through ({}).",
                super::thousands(MAX_ENTRIES),
                named(&self.left.unseen)
            ));
        }
        lines
    }

    /// Starts a pass when one is due and takes in one that finished; says whether it did.
    pub(super) fn poll(&mut self, ctx: &Context) -> bool {
        let mut read = false;
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            if let Ok((rows, more, left)) = result {
                self.rows = rows;
                // A pass that began before the older files were asked for says nothing of them.
                self.done = !more && (!self.all || left.older.is_empty());
                self.left = left;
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
            let (roots, cache, all) = (self.roots.clone(), self.cache.clone(), self.all);
            self.job = Some(Job::start(ctx, move || {
                let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
                if all {
                    cache.limit = usize::MAX;
                }
                let (rows, more) = cache.scan(&roots, PASS);
                Ok((rows, more, cache.left.clone()))
            }));
        }
        read
    }
}

impl Cache {
    /// Every conversation under the roots, newest first, and whether files are left to read.
    fn scan(&mut self, roots: &[Root], pass: Duration) -> (Vec<Row>, bool) {
        let Gathered {
            mut files,
            unseen,
            unread,
        } = gather(roots, self.limit);
        self.left = LeftOut {
            older: vec![],
            unseen,
        };
        let mut counts: HashMap<&str, usize> = HashMap::new();
        files.retain(|file| {
            let count = counts.entry(file.agent).or_default();
            *count += 1;
            if *count == self.limit.saturating_add(1) {
                self.left.older.push(file.agent);
            }
            *count <= self.limit
        });
        let deadline = Instant::now() + pass;
        let mut read = 0;
        let mut more = false;
        let mut seen = HashMap::with_capacity(files.len());
        for file in files {
            let old = self.files.remove(&file.path);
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
        self.files
            .retain(|path, _| unread.iter().any(|database| path.starts_with(database)));
        self.files.extend(seen);

        let names = codex_names(roots);
        let mut rows: Vec<Row> = self
            .files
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
        more |= self.places.look(folders);
        for row in &mut rows {
            row.place = self.places.of(&row.cwd);
            // At each scan: a subagent starts without a word in the file of its session.
            if row.agent == "claude"
                && let Some(log) = &row.log
            {
                row.subagents = subagents::count(log);
            }
        }
        (rows, more)
    }
}

/// The agents' files, and what could not be looked at.
struct Gathered {
    /// The one written last comes first.
    files: Vec<File>,
    /// The agents whose folder has more entries than are looked at.
    unseen: Vec<&'static str>,
    /// The databases that could not be read.
    unread: Vec<PathBuf>,
}

/// All files under the roots, and one more of a database's sessions than the `limit`.
fn gather(roots: &[Root], limit: usize) -> Gathered {
    let mut files = Vec::new();
    let mut unseen = Vec::new();
    for (agent, root) in roots {
        let (found, all) = find(agent, root);
        files.extend(found);
        if !all {
            unseen.push(*agent);
        }
    }
    let mut unread = Vec::new();
    for (_, root) in roots
        .iter()
        .filter(|(agent, root)| *agent == "opencode" && root.is_file())
    {
        match opencode::sessions(root, limit) {
            Ok((held, sessions)) => {
                // OpenCode leaves the files it took into the database behind, even those
                // of sessions archived since.
                files.retain(|file| {
                    let id = file.path.file_stem().and_then(|id| id.to_str());
                    file.agent != "opencode" || !id.is_some_and(|id| held.contains(id))
                });
                files.extend(sessions);
            }
            Err(_) => unread.push(root.clone()),
        }
    }
    files.sort_by(|a, b| (b.modified, &a.path).cmp(&(a.modified, &b.path)));
    Gathered {
        files,
        unseen,
        unread,
    }
}

/// The names Codex keeps beside its files, by the session.
fn codex_names(roots: &[Root]) -> HashMap<String, String> {
    roots
        .iter()
        .find(|(agent, _)| *agent == "codex")
        .and_then(|(_, sessions)| {
            parse::codex_names(&sessions.with_file_name("session_index.jsonl")).ok()
        })
        .unwrap_or_default()
}

/// The agent's history files, and whether all of its folder was looked at. A folder that cannot be
/// read has none.
fn find(agent: &'static str, root: &Path) -> (Vec<File>, bool) {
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
    (files, entries <= MAX_ENTRIES)
}

/// Resolves an ID from a terminal hook to the agent's history. A file
/// name alone can be ambiguous (Gemini only uses the first eight digits).
/// Verify the full ID in the log and never substitute a folder's latest file.
pub(crate) fn reported_log(agent: &'static str, root: &Path, id: &str) -> io::Result<PathBuf> {
    let uuid = id
        .parse::<ruca_sessions::Uuid>()
        .map_err(io::Error::other)?;
    let id = uuid.to_string();
    let part = if agent == "gemini" { &id[..8] } else { &id };
    let (files, _) = find(agent, root);
    let mut candidates: Vec<_> = files
        .into_iter()
        .filter(|file| {
            file.path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains(part) && !name.ends_with(".zst"))
        })
        .collect();
    candidates.sort_by_key(|file| std::cmp::Reverse(file.modified));
    candidates
        .into_iter()
        .take(32)
        .find_map(|file| {
            let row = parse::row(&file).ok()??;
            (row.session == id).then_some(file.path)
        })
        .ok_or_else(|| io::ErrorKind::NotFound.into())
}

/// Gemini rewrites previous messages with patches. Read the resulting text
/// using the same parser as session search, without making a search copy.
pub(crate) fn gemini_messages(path: &Path, id: &str) -> io::Result<(parse::Said, bool)> {
    let meta = path.symlink_metadata()?;
    let file = File {
        agent: "gemini",
        path: path.to_owned(),
        size: meta.len(),
        modified: meta.modified()?,
        stored: None,
    };
    let (row, words) = parse::whole(&file)?
        .filter(|(row, _)| row.session == id)
        .ok_or(io::ErrorKind::NotFound)?;
    let cut = row.partial || row.messages > words.len() as u64;
    Ok((words, cut))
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
