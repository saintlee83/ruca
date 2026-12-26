//! Orca's Agents list: the sessions of a folder, or of every folder, as the session store's
//! history lists them, newest activity first.

pub(crate) mod keys;
pub(crate) mod open;
mod search;
pub(crate) mod transcripts;
mod view;
use crate::job::Job;
use ruca_sessions::Uuid;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};
pub(crate) use view::View;

/// Native and imported chats both store the canonical working directory.
/// Resolve the desktop's selected folder in the worker before building
/// either vault request. A Windows short name can differ even after the
/// verbatim prefix is removed. Never turn an invalid folder into All.
fn folder_scope(folder: &Path) -> io::Result<String> {
    if !folder.is_absolute() || folder.components().any(|part| part == Component::ParentDir) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Select a workspace folder.",
        ));
    }
    let canonical = folder.canonicalize()?;
    if !canonical.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "The workspace folder is unavailable.",
        ));
    }
    canonical.into_os_string().into_string().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "This workspace path cannot be used for session search.",
        )
    })
}

/// One session of the list.
#[derive(Clone)]
pub struct Row {
    /// The chat it is in the session store; for one with a `log`, only the row's own ID.
    pub chat: Uuid,
    /// The folder the session works in, which with Folder All need not be the one open.
    pub cwd: PathBuf,
    /// Where that folder really is, to compare with a workspace: an agent's own file can
    /// name it through a link.
    pub place: PathBuf,
    pub agent: String,
    /// The agent's own id for the session, as Copy Session ID gives it.
    pub session: String,
    pub title: String,
    pub model: Option<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
    modified_ms: u64,
    pub messages: u64,
    pub queued: u64,
    pub last_prompt: Option<String>,
    /// How the user began it, where that is known.
    pub first_prompt: Option<String>,
    /// The last few messages, oldest first: who said it, and what.
    pub preview: Vec<(String, String)>,
    /// The agent's own file, for a session that is not in the store.
    pub log: Option<PathBuf>,
    /// Only the start and the end of the file were read, or just the start: it holds more messages.
    pub partial: bool,
    /// How many subagents it has that keep files of their own.
    pub subagents: usize,
}

/// The list as last read, the read under way, and Orca's view options.
pub struct AgentList {
    pub rows: Vec<Row>,
    /// Orca's index status: whether search is on, and how many messages it holds.
    pub search: Option<(bool, u64)>,
    read: Option<(Instant, PathBuf, bool)>,
    job: Option<Job<Read>>,
    /// Set with the first read: what a session in an agent's own file must be, to be listed.
    known: Option<Known>,
    scan: transcripts::Scan,
    making: Option<transcripts::resume::Making>,
    pub open: open::Open,
    pub keys: keys::Keys,
    /// The session's file that the user reads.
    pub log: Option<transcripts::log::Log>,
    /// The subagents of the rows that were unfolded, by the row.
    pub families: HashMap<Uuid, transcripts::subagents::Family>,
    /// How many rows are shown; Show more sessions adds a page.
    pub shown: usize,
    pub results: search::Results,
    /// Orca's scope: every folder's sessions instead of the current folder's.
    pub everywhere: bool,
}

pub const PAGE: usize = 25;

/// A read of the list: its rows, and whether search is on with how many messages it holds.
type Read = (Vec<Row>, (bool, u64), Option<u64>, Known);

/// The folder it must be in, unless every folder is listed, and the sessions the store has.
type Known = (Option<PathBuf>, HashSet<(String, String)>);

impl Default for AgentList {
    fn default() -> Self {
        Self {
            rows: vec![],
            search: None,
            read: None,
            job: None,
            known: None,
            scan: Default::default(),
            making: None,
            open: Default::default(),
            keys: Default::default(),
            log: None,
            families: HashMap::new(),
            shown: PAGE,
            results: Default::default(),
            everywhere: false,
        }
    }
}

impl AgentList {
    /// Reads the list again when it is older than a few seconds, for another folder or
    /// scope, or when `now` asks; takes in a read that finished.
    pub fn refresh(
        &mut self,
        ctx: &eframe::egui::Context,
        sessions: &ruca_sessions::Store,
        workspace: &Path,
        now: bool,
    ) -> Option<std::io::Error> {
        // Retire the old request before polling it. A just-completed read of
        // another folder must never populate this folder, even for one frame.
        if now
            || self.read.as_ref().is_some_and(|(_, path, everywhere)| {
                path != workspace || *everywhere != self.everywhere
            })
        {
            self.again();
        }
        if now {
            self.scan.again();
        }
        let mut failed = None;
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            match result {
                Ok((rows, search, generation, known)) => {
                    if !search.0
                        || self.results.generation.is_some()
                            && self.results.generation != generation
                    {
                        self.results = Default::default();
                    }
                    self.rows = rows;
                    self.search = Some(search);
                    self.known = Some(known);
                    self.merge();
                }
                Err(e) => failed = Some(e),
            }
        }
        if self.scan.poll(ctx) {
            self.merge();
        }
        self.families.values_mut().for_each(|family| family.poll());
        let stale = self
            .read
            .as_ref()
            .is_none_or(|(at, _, _)| at.elapsed() >= Duration::from_secs(10));
        if stale && self.job.is_none() {
            self.read = Some((Instant::now(), workspace.to_owned(), self.everywhere));
            let sessions = sessions.clone();
            let scope = (!self.everywhere).then(|| workspace.to_owned());
            self.job = Some(Job::start(ctx, move || {
                let mut within = None;
                let args = match scope {
                    Some(folder) => {
                        let folder = folder_scope(&folder)?;
                        let path = ruca_workspace::simplified_path(Path::new(&folder));
                        within = Some(view::normalize(path));
                        json!({"scopePaths": [folder], "scopeOnly": true, "limit": 2000})
                    }
                    None => json!({"limit": 2000}),
                };
                let chats = sessions.chats()?;
                let status = chats.vault_search_status()?;
                let search = (
                    status["enabled"].as_bool().unwrap_or(false),
                    status["messagesIndexed"].as_u64().unwrap_or(0),
                );
                Ok((
                    rows(&chats.vault_list(args, None)?),
                    search,
                    status["generation"].as_u64(),
                    (within, chats.provider_sessions()?),
                ))
            }));
        }
        ctx.request_repaint_after(Duration::from_secs(10));
        failed
    }

    /// Lists the sessions of the agents' own files beside the store's, each session once.
    fn merge(&mut self) {
        let Some((within, stored)) = &self.known else {
            return;
        };
        self.rows.retain(|row| row.log.is_none());
        let new = self.scan.rows.iter().filter(|row| {
            !stored.contains(&(row.agent.clone(), row.session.clone()))
                && within
                    .as_ref()
                    .is_none_or(|folder| view::normalize(&row.place).starts_with(folder))
        });
        self.rows.extend(new.cloned());
    }

    /// The rows in the order chosen.
    pub fn sorted(&self, view: &View, query: &str) -> Vec<&Row> {
        let needle = query.trim().to_lowercase();
        let mut rows: Vec<&Row> = self
            .rows
            .iter()
            .filter(|row| {
                view.accepts(row)
                    && (needle.is_empty() || row.title.to_lowercase().contains(&needle))
            })
            .collect();
        // Match the vault's ID tie-break before the visible page is cut.
        // A refresh can enumerate concurrent imports in another order.
        rows.sort_by_key(|row| {
            use std::cmp::Reverse;
            if view.by_created {
                (Reverse(row.created_ms), Reverse(row.updated_ms), row.chat)
            } else {
                (Reverse(row.updated_ms), Reverse(row.modified_ms), row.chat)
            }
        });
        rows
    }

    /// Reads the list again on the next look.
    pub fn again(&mut self) {
        *self = Self {
            everywhere: self.everywhere,
            scan: std::mem::take(&mut self.scan),
            making: self.making.take(),
            open: std::mem::take(&mut self.open),
            keys: std::mem::take(&mut self.keys),
            log: self.log.take(),
            families: std::mem::take(&mut self.families),
            ..Default::default()
        };
    }

    pub fn loading(&self) -> bool {
        let asked = self.making.is_some() || self.open.asked();
        asked || self.job.is_some() || self.scan.loading() || self.results.loading()
    }
}

/// The sessions of a history listing.
fn rows(listing: &Value) -> Vec<Row> {
    let Some(sessions) = listing["sessions"].as_array() else {
        return vec![];
    };
    sessions
        .iter()
        .filter_map(|item| {
            let chat = item["filePath"]
                .as_str()?
                .strip_prefix("ruca-session://chat/")?
                .parse()
                .ok()?;
            Some(row(chat, item))
        })
        .collect()
}

fn row(chat: Uuid, item: &Value) -> Row {
    let cwd = PathBuf::from(item["cwd"].as_str().unwrap_or_default());
    let text = |key: &str| item[key].as_str().map(str::to_owned);
    let mut preview: Vec<_> = item["previewMessages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some((
                m["role"].as_str()?.to_owned(),
                m["text"].as_str()?.to_owned(),
            ))
        })
        .collect();
    if let Some(snippet) = item["evidence"]["snippet"].as_str() {
        let role = item["evidence"]["role"].as_str().unwrap_or_default();
        preview.push((role.to_owned(), snippet.to_owned()));
    }
    let session = text("sessionId").unwrap_or_default();
    let title = text("title")
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| {
            if session.is_empty() {
                "Untitled session".into()
            } else {
                session.clone()
            }
        });
    let modified = item["modifiedAt"].as_str().and_then(iso_ms);
    let updated = item["updatedAt"].as_str().and_then(iso_ms);
    Row {
        chat,
        agent: text("agent").unwrap_or_default(),
        session,
        title,
        model: text("model"),
        created_ms: item["createdAt"].as_str().and_then(iso_ms).unwrap_or(0),
        updated_ms: updated.or(modified).unwrap_or(0),
        modified_ms: modified.or(updated).unwrap_or(0),
        messages: item["messageCount"].as_u64().unwrap_or(0),
        queued: item["queuedMessageCount"].as_u64().unwrap_or(0),
        last_prompt: text("lastUserPrompt"),
        first_prompt: None,
        place: ruca_workspace::simplified_path(&cwd).to_owned(),
        cwd,
        preview,
        log: None,
        partial: false,
        subagents: 0,
    }
}

/// Milliseconds since the epoch of a UTC time as the store writes it,
/// `2026-11-30T12:34:56.789Z`.
pub(crate) fn iso_ms(text: &str) -> Option<u64> {
    let part = |from: usize, to: usize| -> Option<i64> { text.get(from..to)?.parse().ok() };
    let (year, month, day) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
    let (hour, minute, second) = (part(11, 13)?, part(14, 16)?, part(17, 19)?);
    let millis = part(20, 23).unwrap_or(0);
    // Days from the civil date, after Howard Hinnant's algorithm.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    u64::try_from(((days * 24 + hour) * 60 + minute) * 60_000 + second * 1000 + millis).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tied_recent_sessions_keep_their_page_when_the_source_is_reordered() {
        let mut list = AgentList::default();
        for n in 1..=PAGE + 2 {
            let chat = Uuid::from_u128(n as u128);
            list.rows.push(row(
                chat,
                &json!({
                    "title":"공통 thread", "agent":"codex","messageCount":1,
                    "sessionId":"same-provider-id",
                    "createdAt":"2026-12-18T10:20:00.000Z",
                    "updatedAt":"2026-12-18T11:20:00.000Z",
                    "modifiedAt":"2026-12-18T11:20:00.000Z"
                }),
            ));
        }
        let first = |list: &AgentList, view: &View| {
            list.sorted(view, "공통")
                .into_iter()
                .take(PAGE)
                .map(|row| row.chat.as_u128())
                .collect::<Vec<_>>()
        };
        for by_created in [false, true] {
            let view = View {
                by_created,
                ..Default::default()
            };
            list.rows.reverse();
            let expected = (1..=PAGE as u128).collect::<Vec<_>>();
            assert_eq!(first(&list, &view), expected);
            list.rows.rotate_left(3);
            assert_eq!(first(&list, &view), expected);
        }
    }

    #[test]
    fn modification_breaks_activity_ties_and_covers_sessions_without_an_update() {
        let at = |id, modified, updated| {
            row(
                Uuid::from_u128(id),
                &json!({
                    "agent":"claude","createdAt":"2026-12-18T00:00:00.000Z",
                    "modifiedAt":modified,"updatedAt":updated,"messageCount":2
                }),
            )
        };
        let early = "2026-12-18T07:00:00.000Z";
        let late = "2026-12-18T07:00:01.000Z";
        let list = AgentList {
            rows: vec![
                at(1, early, Some(early)),
                at(2, late, Some(early)),
                at(3, late, None),
            ],
            ..Default::default()
        };
        let shown: Vec<_> = list
            .sorted(&View::default(), "")
            .into_iter()
            .map(|row| row.chat.as_u128())
            .collect();
        assert_eq!(shown, [3, 2, 1]);
    }

    #[test]
    fn a_listing_gives_its_sessions_with_their_times() {
        assert_eq!(iso_ms("1970-01-01T00:00:01.500Z"), Some(1_500));
        assert_eq!(
            iso_ms("2026-11-30T00:00:00.000Z"),
            Some(20_787 * 86_400_000)
        );
        assert_eq!(
            iso_ms("2024-02-29T12:00:00.000Z"),
            Some(19_782 * 86_400_000 + 43_200_000)
        );
        let id = Uuid::new_v4();
        let listing = json!({"sessions": [{
            "filePath": format!("ruca-session://chat/{id}"), "agent": "codex", "sessionId": "t-1",
            "title": "Fix the build", "model": null, "createdAt": "1970-01-01T00:00:01.000Z",
            "updatedAt": "1970-01-01T00:00:02.000Z", "messageCount": 4, "lastUserPrompt": "again",
            "previewMessages": [{"role": "user", "text": "again", "timestamp": null}]
        }, {"filePath": "elsewhere"}]});
        let found = rows(&listing);
        assert_eq!(found.len(), 1);
        let row = &found[0];
        assert_eq!(
            (row.chat, row.title.as_str(), row.updated_ms, row.messages),
            (id, "Fix the build", 2_000, 4)
        );
        assert_eq!(row.preview, [("user".to_owned(), "again".to_owned())]);
    }
}

#[cfg(test)]
pub(crate) fn fixture(
    store: &ruca_sessions::Store,
    cwd: &Path,
    provider: ruca_sessions::chat::Provider,
    prompt: &str,
    second: u8,
) -> std::io::Result<Uuid> {
    use ruca_sessions::chat::Provider;
    let uid = Uuid::new_v4();
    let stamp = format!("2026-02-05T20:10:{second:02}Z");
    let rows = match provider {
        Provider::Claude => vec![
            json!({"sessionId":uid, "timestamp":stamp, "type":"user", "message":{"role":"user","content":prompt}}),
        ],
        Provider::Codex => vec![
            json!({"timestamp":stamp, "type":"session_meta", "payload":{"id":uid,"thread_name":format!("Task {second}")}}),
            json!({"timestamp":stamp, "type":"event_msg", "payload":{"type":"user_message","message":prompt}}),
        ],
        _ => unreachable!(),
    };
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("fixture.jsonl");
    std::fs::write(
        &file,
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )?;
    store.chats()?.import(&file, Some(provider), None, cwd)
}

#[cfg(test)]
mod history_tests;
