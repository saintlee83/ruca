//! Owner-initiated inventory of private native chat history. Never reconcile
//! turns, initialize a profile, read messages, or decide what can be deleted.
#[cfg(test)]
mod tests;
mod workers;

use super::{control, db_err, now, private, read_only};
use crate::{Uuid, terminal_recovery::entry_id};
use ruca_workspace::{
    Store,
    reconnect::history::{Claim, Places},
    simplified_path,
};
use rusqlite::Connection;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use workers::Workers;

const HOUR: u64 = 60 * 60 * 1000;
const MAX_CHATS: usize = 4096;
const MAX_TURNS: usize = 16_384;

#[derive(Default, Debug, Serialize, PartialEq, Eq)]
pub struct Counts {
    pub unregistered: usize,
    pub protected: usize,
    pub unknown: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    Unregistered,
    InUse,
    Recent,
    Archived,
    Reserved,
    Sleeping,
    Moved,
    Registered,
    UnverifiedWorker,
    UnverifiedLocation,
}

impl Reason {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unregistered => {
                "No current registration found for an older chat in a managed worktree"
            }
            Self::InUse => {
                "Queued work, an outstanding question or a worker may still use this location"
            }
            Self::Recent => "Activity in the past hour or a future timestamp",
            Self::Archived => "Archived workspace",
            Self::Reserved => "A registration or recovery record still holds this location",
            Self::Sleeping => "Retained sleeping chat",
            Self::Moved => "A saved directory ID now appears at another location",
            Self::Registered => "Registered workspace",
            Self::UnverifiedWorker => "Incomplete or inconsistent worker history",
            Self::UnverifiedLocation => {
                "Location, registration or workspace identity could not be verified"
            }
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Group {
    pub reason: Reason,
    pub chats: usize,
    /// Only a confirmed managed location, relative to the local profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<PathBuf>,
}

#[derive(Default, Debug, Serialize)]
pub struct Inventory {
    pub counts: Counts,
    pub groups: Vec<Group>,
}

impl Inventory {
    pub fn summary(&self) -> String {
        let c = &self.counts;
        format!(
            "{} unregistered, {} protected, {} unknown",
            c.unregistered, c.protected, c.unknown
        )
    }

    fn collect(groups: BTreeMap<(Reason, Option<PathBuf>), usize>) -> Self {
        let mut result = Self::default();
        for ((reason, location), chats) in groups {
            match reason {
                Reason::Unregistered => result.counts.unregistered += chats,
                Reason::UnverifiedWorker | Reason::UnverifiedLocation => {
                    result.counts.unknown += chats
                }
                _ => result.counts.protected += chats,
            }
            result.groups.push(Group {
                reason,
                location,
                chats,
            });
        }
        result
    }
}

fn unavailable() -> io::Error {
    io::Error::other(
        "Could not verify the local chat inventory. Check profile access and try again.",
    )
}

fn remaining(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        return Err(unavailable());
    }
    Ok(())
}

fn directory(bytes: &[u8]) -> io::Result<PathBuf> {
    let cwd = PathBuf::from(serde_json::from_slice::<OsString>(bytes)?);
    Ok(simplified_path(&cwd).to_owned())
}

struct Chat {
    path: PathBuf,
    created: u64,
    pending: bool,
    sleeping: bool,
    recent: bool,
    unknown: bool,
    sessions: Vec<Turn>,
}

struct Turn {
    session: Uuid,
    sent: u64,
    ended: u64,
}

fn chats(db: &Connection, cutoff: u64, deadline: Instant) -> io::Result<Vec<Chat>> {
    let version = db
        .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
        .map_err(db_err)?;
    if version != crate::chat::CHAT_SCHEMA_VERSION {
        return Err(unavailable());
    }
    // Questions from a paired conversation are an optional, lazily created table.
    let questions = if db.table_exists(None, "chat_questions").map_err(db_err)? {
        " OR EXISTS(SELECT 1 FROM chat_questions q WHERE q.chat=c.id AND q.state IN ('pending','selected','sending','unconfirmed'))"
    } else {
        ""
    };
    let sleeping = if db
        .table_exists(None, "workspace_chat_sleep")
        .map_err(db_err)?
    {
        "EXISTS(SELECT 1 FROM workspace_chat_sleep w WHERE w.chat=c.id AND w.slept_ms IS NOT NULL)"
    } else {
        "0"
    };
    let mut native = db.prepare(&format!(
        "SELECT c.id, c.cwd, c.created,
          EXISTS(SELECT 1 FROM chat_prompts p WHERE p.chat=c.id)
          OR EXISTS(SELECT 1 FROM chat_steers s WHERE s.chat=c.id)
          OR EXISTS(SELECT 1 FROM chat_asks a WHERE a.chat=c.id AND a.state IN ('pending','answered')){questions},
          {sleeping}, c.provider
         FROM chats c WHERE NOT EXISTS (
           SELECT 1 FROM chat_imports WHERE chat=c.id
           UNION ALL SELECT 1 FROM bot_work WHERE chat=c.id
           UNION ALL SELECT 1 FROM bot_threads WHERE chat=c.id
           UNION ALL SELECT 1 FROM bot_group_chats WHERE chat=c.id
           UNION ALL SELECT 1 FROM run_workers WHERE chat=c.id
           UNION ALL SELECT 1 FROM scheduled_work WHERE chat=c.id
           UNION ALL SELECT 1 FROM bot_external_work WHERE chat=c.id)"
    )).map_err(db_err)?;
    let mut turns = db
        .prepare("SELECT session,state,created,finished FROM turns WHERE chat=?")
        .map_err(db_err)?;
    let mut rows = native.query([]).map_err(db_err)?;
    let mut total = 0;
    let mut result = Vec::new();
    while let Some(row) = rows.next().map_err(db_err)? {
        remaining(deadline)?;
        if result.len() >= MAX_CHATS {
            return Err(unavailable());
        }
        let id: String = row.get(0).map_err(db_err)?;
        let cwd: Vec<u8> = row.get(1).map_err(db_err)?;
        let created = row.get(2).map_err(db_err)?;
        let provider: String = row.get(5).map_err(db_err)?;
        let mut chat = Chat {
            path: directory(&cwd)?,
            created,
            pending: row.get(3).map_err(db_err)?,
            sleeping: row.get(4).map_err(db_err)?,
            recent: created > cutoff,
            unknown: created == 0
                || !id.parse::<Uuid>().is_ok_and(|key| !key.is_nil())
                || crate::chat::Provider::parse(&provider).is_err(),
            sessions: vec![],
        };
        let mut history = turns.query([id]).map_err(db_err)?;
        while let Some(turn) = history.next().map_err(db_err)? {
            total += 1;
            if total > MAX_TURNS {
                return Err(unavailable());
            }
            let session: String = turn.get(0).map_err(db_err)?;
            let state: String = turn.get(1).map_err(db_err)?;
            let sent: u64 = turn.get(2).map_err(db_err)?;
            let ended: Option<u64> = turn.get(3).map_err(db_err)?;
            chat.pending |= matches!(state.as_str(), "queued" | "running");
            chat.recent |= sent > cutoff || ended.is_some_and(|v| v > cutoff);
            chat.unknown |= !matches!(state.as_str(), "completed" | "failed" | "interrupted")
                || sent < created
                || ended.is_none_or(|v| v < sent);
            match (session.parse::<Uuid>(), ended) {
                (Ok(session), Some(ended)) if !session.is_nil() => chat.sessions.push(Turn {
                    session,
                    sent,
                    ended,
                }),
                _ => chat.unknown = true,
            }
        }
        result.push(chat);
    }
    Ok(result)
}

#[derive(Default, PartialEq, Eq)]
struct Locations {
    places: Places,
    roots: BTreeMap<PathBuf, Vec<u8>>,
    observed: BTreeMap<Vec<u8>, PathBuf>,
}

impl Locations {
    fn read(store: &Store) -> Self {
        let mut roots = BTreeMap::new();
        let places = store
            .history_places(|path, dir| {
                roots.insert(path.to_owned(), control::file_id(dir)?.to_vec());
                Ok(())
            })
            .unwrap_or_default();
        let observed = roots
            .iter()
            .map(|(path, id)| (id.clone(), path.clone()))
            .collect();
        Self {
            places,
            roots,
            observed,
        }
    }

    fn classify(&self, row: &Chat, workers: &Workers, cutoff: u64) -> (Reason, Option<PathBuf>) {
        let protected = |reason| (reason, None);
        if row.pending || workers.busy.contains(&row.path) {
            return protected(Reason::InUse);
        }
        let claim = self.places.claim(&row.path);
        if claim == Some(Claim::Archived) {
            return protected(Reason::Archived);
        }
        if row.sleeping {
            return protected(Reason::Sleeping);
        }
        if row
            .sessions
            .iter()
            .filter_map(|turn| workers.ended.get(&turn.session))
            .any(|worker| {
                self.observed
                    .get(&worker.identity)
                    .is_some_and(|path| path != &worker.path)
            })
        {
            return protected(Reason::Moved);
        }
        if claim == Some(Claim::Reserved) {
            return protected(Reason::Reserved);
        }
        let registered = claim == Some(Claim::Registered);
        let unknown = if registered {
            Reason::Registered
        } else {
            Reason::UnverifiedWorker
        };
        if row.recent {
            return protected(Reason::Recent);
        }
        if row.unknown || row.sessions.is_empty() {
            return protected(unknown);
        }
        let mut original = None;
        for turn in &row.sessions {
            let Some(worker) = workers.ended.get(&turn.session) else {
                return protected(unknown);
            };
            if workers.active.contains(&worker.identity) {
                return protected(Reason::InUse);
            }
            if worker.updated > cutoff {
                return protected(Reason::Recent);
            }
            if !(turn.sent..=turn.ended).contains(&worker.created)
                || worker.path != row.path
                || original
                    .replace(&worker.identity)
                    .is_some_and(|old| old != &worker.identity)
            {
                return protected(unknown);
            }
        }
        if registered {
            return protected(Reason::Registered);
        }
        if !workers.complete {
            return protected(Reason::UnverifiedWorker);
        }
        if let Some(location) = self.places.missing_child(&row.path, row.created)
            && let Some(parent) = row.path.parent().and_then(|p| self.roots.get(p))
            && original.is_some_and(|root| root[..8] == parent[..8])
        {
            return (
                Reason::Unregistered,
                Some(Path::new("worktrees").join(location)),
            );
        }
        protected(Reason::UnverifiedLocation)
    }
}

fn chat_db(root: &Path) -> io::Result<Option<crate::terminal_recovery::FileId>> {
    private::existing_directory(root)?;
    for suffix in ["-journal", "-wal", "-shm"] {
        if let Err(e) = entry_id(&root.join(format!("chats.sqlite3{suffix}")))
            && e.kind() != ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    match entry_id(&root.join("chats.sqlite3")) {
        Ok(id) => Ok(Some(id)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn read(store: &Store, clock: u64) -> io::Result<Inventory> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let cutoff = clock.saturating_sub(HOUR);
    if !store.profile_dir().try_exists()? {
        return Ok(Inventory::default());
    }
    #[cfg(unix)]
    let profile = private::existing_profile(store.profile_dir())?;
    #[cfg(windows)]
    let profile = store.profile_dir().canonicalize()?;
    let root = profile.join("sessions");
    if !root.try_exists()? {
        return Ok(Inventory::default());
    }
    let Some(database) = chat_db(&root)? else {
        return Ok(Inventory::default());
    };
    let db = read_only(&root.join("chats.sqlite3"))?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")
        .map_err(db_err)?;
    let version = || {
        db.pragma_query_value(None, "data_version", |r| r.get::<_, u64>(0))
            .map_err(db_err)
    };
    let before = version()?;
    let rows = {
        let snapshot = db.unchecked_transaction().map_err(db_err)?;
        chats(&snapshot, cutoff, deadline)?
    };
    let mut groups = BTreeMap::new();
    if !rows.is_empty() {
        let locations = Locations::read(store);
        let mut workers = Workers::default();
        for row in &rows {
            if row.pending {
                workers.busy.insert(row.path.clone());
            }
        }
        let wanted: BTreeSet<_> = rows
            .iter()
            .filter(|row| {
                !row.pending
                    && !row.sleeping
                    && !row.recent
                    && !row.unknown
                    && locations.places.claim(&row.path) != Some(Claim::Archived)
            })
            .flat_map(|row| row.sessions.iter().map(|turn| turn.session))
            .collect();
        if !wanted.is_empty() {
            workers.read(&root, &wanted, deadline)?;
        }
        let mut candidates = Vec::new();
        for row in &rows {
            remaining(deadline)?;
            let group = locations.classify(row, &workers, cutoff);
            if group.0 == Reason::Unregistered {
                candidates.push(row);
            }
            *groups.entry(group).or_default() += 1;
        }
        if !candidates.is_empty() {
            let after = Locations::read(store);
            if locations != after
                || candidates
                    .into_iter()
                    .any(|row| after.places.missing_child(&row.path, row.created).is_none())
            {
                return Err(unavailable());
            }
        }
    }
    if version()? != before || chat_db(&root)? != Some(database) {
        return Err(unavailable());
    }
    Ok(Inventory::collect(groups))
}

/// A bounded snapshot. Do not forward groups or local errors to remote clients.
pub fn inventory(store: &Store) -> io::Result<Inventory> {
    read(store, now()).map_err(|_| unavailable())
}
