//! What was said in the agents' own files, for the search: brings the copy of it in the profile up
//! to these files, and shows what a search finds there. All of it runs on workers.
use super::{File, Gathered, Root, codex_names, gather, parse, places::Places};
use crate::agent_list::{Row, view};
use ruca_sessions::{
    Store,
    chat::vault::outside::{Known, MOST_TEXT, Match, Outside, Session, Shown, damaged},
};
use ruca_workspace::redact;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, UNIX_EPOCH},
};

/// How much is written at once. A search and the end of the search wait for that.
const STEP: usize = 2 << 20;
const STEP_TIME: Duration = Duration::from_millis(500);

/// How a look at the files ended.
#[derive(Debug, Default, PartialEq)]
pub(in crate::agent_list) struct Swept {
    /// The copy holds what the files say. Not so when another window works on it, or it is gone.
    pub whole: bool,
    /// The copy is another one than before.
    pub changed: bool,
    /// How many messages it holds; none if there is no copy any more.
    pub messages: Option<u64>,
}

/// Brings the copy up to the files under the roots, the newest first, and says in `percent` how far
/// it is.
pub(in crate::agent_list) fn sweep(
    store: &Store,
    roots: &[Root],
    percent: &AtomicU64,
) -> io::Result<Swept> {
    sweep_most(store, roots, percent, MOST_TEXT).map_err(|e| match damaged(&e) {
        true => io::Error::other(format!(
            "The copy of them is damaged ({e}). Choose Clear search data in Settings, then turn this on again."
        )),
        false => e,
    })
}

fn sweep_most(store: &Store, roots: &[Root], percent: &AtomicU64, most: u64) -> io::Result<Swept> {
    let mut swept = Swept::default();
    let chats = store.chats()?;
    let Some(mut copy) = chats.outside()? else {
        return Ok(swept);
    };
    swept.messages = chats.outside_messages()?;
    if !copy.begin(store)? {
        return Ok(swept);
    }
    let known = copy.files()?;
    let found = gather(roots, usize::MAX);
    let gone = gone(&known, &found);
    if !gone.is_empty() {
        swept.changed = true;
        if !remove(&mut copy, &gone)? || !copy.forget()? {
            return Ok(Swept::default());
        }
    }

    let stored = chats.provider_sessions()?;
    let names = codex_names(roots);
    let mut folders = Folders::default();
    let mut room = most;
    let mut step = Step::default();
    let mut files = found.files.iter().enumerate();
    // The last ones can go over the limit a little.
    while room > 0
        && let Some((at, file)) = files.next()
    {
        // shortcut: a path that is no text cannot be kept in the copy; as bytes if one turns up.
        let Some(path) = file.path.to_str() else {
            continue;
        };
        let stamp = stamp(file);
        let old = known.get(path);
        if let Some(old) = old {
            let held = stored.contains(&(old.agent.clone(), old.session.clone()));
            if held == old.held && (held || stamp == old.stamp) {
                folders.add(&old.cwd);
                room = room.saturating_sub(old.bytes);
                continue;
            }
            if held {
                // Ruca has it by now, and the file need not be readable for its copy to go.
                step.sessions.push(Session {
                    agent: old.agent.clone(),
                    session: old.session.clone(),
                    cwd: old.cwd.clone(),
                    held,
                    ..nothing(file, path, stamp, Some(vec![]))
                });
                continue;
            }
        }
        let read = match parse::whole(file) {
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                room = room.saturating_sub(old.map_or(0, |old| old.bytes));
                step.sessions.push(nothing(file, path, stamp, None));
                continue;
            }
            // Gone or unreadable now: tried again on the next look.
            Err(_) => {
                room = room.saturating_sub(old.map_or(0, |old| old.bytes));
                continue;
            }
        };
        let session = match read {
            Some((mut row, said)) => {
                if let Some(name) = names.get(&row.session).filter(|_| file.agent == "codex") {
                    row.title.clone_from(name);
                }
                let held = stored.contains(&(row.agent.clone(), row.session.clone()));
                let (said, title) = match held {
                    true => (vec![], String::new()),
                    false => (said, whole_words(&row.title)),
                };
                Session {
                    held,
                    said: Some(said),
                    ..session(Row { title, ..row }, path, stamp)
                }
            }
            None => nothing(file, path, stamp, Some(vec![])),
        };
        folders.add(&session.cwd);
        step.size += session
            .said
            .iter()
            .flatten()
            .map(|s| s.1.len())
            .sum::<usize>();
        step.sessions.push(session);
        if step.size >= STEP || step.begun.elapsed() >= STEP_TIME {
            swept.changed = true;
            let Some(size) = step.write(&mut copy, &mut folders)? else {
                return Ok(Swept::default());
            };
            room = room.saturating_sub(size);
            percent.store(
                (at as u64 + 1) * 100 / found.files.len() as u64,
                Ordering::Relaxed,
            );
        }
    }
    let older = files.filter_map(|(_, file)| known.get(file.path.to_str()?));
    let older: Vec<_> = older.collect();
    swept.changed |= !step.sessions.is_empty() || !older.is_empty();
    if step.write(&mut copy, &mut folders)?.is_none()
        || !older.is_empty() && !remove(&mut copy, &older)?
    {
        return Ok(Swept::default());
    }
    if !copy.forget()? {
        return Ok(Swept::default());
    }
    swept.whole = true;
    swept.messages = chats.outside_messages()?;
    Ok(swept)
}

/// In steps, as a search and the end of the search wait for each.
fn remove(copy: &mut Outside, files: &[&Known]) -> io::Result<bool> {
    for some in files.chunks(50) {
        if !copy.remove(some.iter().copied())? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// What the copy has of files that are no longer there. What only cannot be looked at stays.
fn gone<'a>(known: &'a HashMap<String, Known>, found: &Gathered) -> Vec<&'a Known> {
    let there: HashSet<_> = found.files.iter().filter_map(|f| f.path.to_str()).collect();
    known
        .iter()
        .filter(|(path, _)| !there.contains(path.as_str()))
        .filter(|(path, file)| {
            let path = Path::new(path);
            if found
                .unread
                .iter()
                .any(|database| path.starts_with(database))
            {
                return false;
            }
            match path.symlink_metadata() {
                Ok(_) => !found.unseen.contains(&file.agent.as_str()),
                Err(e) => matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ),
            }
        })
        .map(|(_, file)| file)
        .collect()
}

/// What is written together.
struct Step {
    sessions: Vec<Session>,
    size: usize,
    begun: Instant,
}

impl Default for Step {
    fn default() -> Self {
        Self {
            sessions: vec![],
            size: 0,
            begun: Instant::now(),
        }
    }
}

impl Step {
    /// The size of the text that was new, or none if the user does not want the copy any more.
    fn write(&mut self, copy: &mut Outside, folders: &mut Folders) -> io::Result<Option<u64>> {
        let step = std::mem::take(self);
        folders.places.look(folders.all.clone());
        let places: Vec<_> = (folders.all.iter())
            .map(|folder| (folder, folders.places.of(folder)))
            .collect();
        let texts = places
            .iter()
            .filter_map(|(folder, place)| Some((folder.to_str()?, place.to_str()?)));
        if !copy.place(texts)? {
            return Ok(None);
        }
        if step.sessions.is_empty() {
            return Ok(Some(0));
        }
        let sizes = copy.add(step.sessions)?;
        Ok(sizes.map(|sizes| sizes.into_iter().sum()))
    }
}

/// The folders of the sessions, and where they really are.
#[derive(Default)]
struct Folders {
    all: HashSet<PathBuf>,
    places: Places,
}

impl Folders {
    fn add(&mut self, folder: &str) {
        if !folder.is_empty() && !self.all.contains(Path::new(folder)) {
            self.all.insert(folder.into());
        }
    }
}

fn stamp(file: &File) -> (u64, i64) {
    let at = file.modified.duration_since(UNIX_EPOCH);
    let at = at.map_or(0, |at| i64::try_from(at.as_nanos()).unwrap_or(i64::MAX));
    (file.size.min(i64::MAX as u64), at)
}

/// A file without a conversation of the user's, or a damaged one, which is not read again before
/// it changes.
fn nothing(
    file: &File,
    path: &str,
    stamp: (u64, i64),
    said: Option<Vec<(bool, String)>>,
) -> Session {
    Session {
        path: path.into(),
        stamp,
        agent: file.agent.into(),
        session: String::new(),
        cwd: String::new(),
        held: false,
        updated_ms: 0,
        modified_ms: 0,
        about: String::new(),
        said,
    }
}

/// A title without the word that was cut at its end: half a credential would not be recognized.
fn whole_words(title: &str) -> String {
    match title.strip_suffix("...") {
        Some(cut) => format!("{}...", cut.rsplit_once(' ').map_or("", |(words, _)| words)),
        None => title.into(),
    }
}

fn session(row: Row, path: &str, stamp: (u64, i64)) -> Session {
    let about = json!({
        "title": redact::shown(&row.title), "model": row.model, "created": row.created_ms,
        "updated": row.updated_ms, "modified": row.modified_ms, "messages": row.messages,
        // A session of a database, whose path is the database's and its ID.
        "log": row.log.as_ref().and_then(|log| log.to_str()),
    });
    Session {
        path: path.into(),
        stamp,
        agent: row.agent,
        session: row.session,
        cwd: row.cwd.into_os_string().into_string().unwrap_or_default(),
        held: false,
        updated_ms: row.updated_ms,
        modified_ms: row.modified_ms,
        about: about.to_string(),
        said: None,
    }
}

/// The sessions in which `query` was said, without those that Ruca has itself. `within` is the
/// folder they are in, unless every folder is searched.
pub(in crate::agent_list) fn find(
    store: &Store,
    query: &str,
    agents: &[String],
    within: Option<&str>,
    newest: bool,
) -> io::Result<Vec<Match>> {
    let chats = store.chats()?;
    let Some(copy) = chats.outside()? else {
        return Ok(vec![]);
    };
    let within =
        within.map(|folder| view::normalize(ruca_workspace::simplified_path(Path::new(folder))));
    let stored = chats.provider_sessions()?;
    let mut found = copy.find(query, newest)?;
    found.retain(|session| {
        agents.contains(&session.agent)
            && !stored.contains(&(session.agent.clone(), session.session.clone()))
            && within
                .as_ref()
                .is_none_or(|folder| view::normalize(Path::new(&session.place)).starts_with(folder))
    });
    Ok(found)
}

/// The rows of what was found, with the place of `query` in each. One whose file is gone by now
/// has none.
pub(in crate::agent_list) fn rows(
    store: &Store,
    found: &[Match],
    query: &str,
) -> io::Result<Vec<Row>> {
    let Some(copy) = store.chats()?.outside()? else {
        return Ok(vec![]);
    };
    let mut rows = vec![];
    for session in found {
        let Some(shown) = copy.show(session, query)? else {
            continue;
        };
        let Some(row) = row(session, shown) else {
            continue;
        };
        let there = |log: &PathBuf| {
            !log.symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        };
        if row.log.as_ref().is_some_and(there) {
            rows.push(row);
        }
    }
    Ok(rows)
}

fn row(found: &Match, shown: Shown) -> Option<Row> {
    let about: Value = serde_json::from_str(&shown.about).ok()?;
    let text = |key: &str| about[key].as_str().map(str::to_owned);
    let number = |key: &str| about[key].as_u64().unwrap_or(0);
    let role = if shown.user { "user" } else { "assistant" };
    Some(Row {
        chat: parse::row_id(Path::new(&shown.path)),
        cwd: shown.cwd.into(),
        place: shown.place.into(),
        agent: found.agent.clone(),
        session: found.session.clone(),
        title: text("title")?,
        model: text("model"),
        created_ms: number("created"),
        updated_ms: number("updated"),
        modified_ms: number("modified"),
        messages: number("messages"),
        queued: 0,
        last_prompt: None,
        first_prompt: None,
        preview: (shown.excerpt.into_iter())
            .map(|text| (role.into(), text))
            .collect(),
        log: Some(text("log")?.into()),
        partial: false,
        subagents: 0,
    })
}

#[cfg(test)]
mod tests;
