//! Orca's Agents list: the sessions of a folder, or of every folder, as the session store's
//! history lists them, newest activity first.

use crate::job::Job;
use ruca_sessions::Uuid;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// One session of the list.
#[derive(Clone)]
pub struct Row {
    pub chat: Uuid,
    /// The folder the session works in, which with Folder All need not be the one open.
    pub cwd: PathBuf,
    pub agent: String,
    /// The agent's own id for the session, as Copy Session ID gives it.
    pub session: String,
    pub title: String,
    pub model: Option<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub messages: u64,
    pub last_prompt: Option<String>,
    /// The last few messages, oldest first: who said it, and what.
    pub preview: Vec<(String, String)>,
}

/// The list as last read, the read under way, and Orca's view options.
pub struct AgentList {
    pub rows: Vec<Row>,
    /// Orca's index status: whether search is on, and how many messages it holds.
    pub search: Option<(bool, u64)>,
    read: Option<(Instant, PathBuf, bool)>,
    job: Option<Job<Read>>,
    /// How many rows are shown; Show more sessions adds a page.
    pub shown: usize,
    /// Orca's Sort sessions: by creation instead of last activity.
    pub by_created: bool,
    /// Orca's scope: every folder's sessions instead of the current folder's.
    pub everywhere: bool,
}

pub const PAGE: usize = 25;

/// A read of the list: its rows, and whether search is on with how many messages it holds.
type Read = (Vec<Row>, (bool, u64));

impl Default for AgentList {
    fn default() -> Self {
        Self {
            rows: vec![],
            search: None,
            read: None,
            job: None,
            shown: PAGE,
            by_created: false,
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
        let mut failed = None;
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            match result {
                Ok((rows, search)) => {
                    self.rows = rows;
                    self.search = Some(search);
                }
                Err(e) => failed = Some(e),
            }
        }
        let stale = self.read.as_ref().is_none_or(|(at, path, everywhere)| {
            at.elapsed() >= Duration::from_secs(10)
                || path != workspace
                || *everywhere != self.everywhere
        });
        if (stale || now) && self.job.is_none() {
            if self
                .read
                .as_ref()
                .is_some_and(|(_, path, _)| path != workspace)
            {
                self.rows.clear();
                self.shown = PAGE;
            }
            self.read = Some((Instant::now(), workspace.to_owned(), self.everywhere));
            let sessions = sessions.clone();
            let scope = (!self.everywhere).then(|| workspace.to_string_lossy().into_owned());
            self.job = Some(Job::start(ctx, move || {
                let args = match scope {
                    Some(folder) => {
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
                Ok((rows(&chats.vault_list(args, None)?), search))
            }));
        }
        ctx.request_repaint_after(Duration::from_secs(10));
        failed
    }

    /// The rows in the order chosen.
    pub fn sorted(&self) -> Vec<&Row> {
        let mut rows: Vec<&Row> = self.rows.iter().collect();
        if self.by_created {
            rows.sort_by_key(|row| std::cmp::Reverse(row.created_ms));
        } else {
            rows.sort_by_key(|row| std::cmp::Reverse(row.updated_ms));
        }
        rows
    }

    /// Reads the list again on the next look.
    pub fn again(&mut self) {
        self.read = None;
    }

    pub fn loading(&self) -> bool {
        self.job.is_some()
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
            let text = |key: &str| item[key].as_str().map(str::to_owned);
            let preview = item["previewMessages"]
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
            Some(Row {
                chat,
                agent: text("agent").unwrap_or_default(),
                session: text("sessionId").unwrap_or_default(),
                title: text("title").unwrap_or_else(|| "Untitled session".to_owned()),
                model: text("model"),
                created_ms: item["createdAt"].as_str().and_then(iso_ms).unwrap_or(0),
                updated_ms: item["updatedAt"].as_str().and_then(iso_ms).unwrap_or(0),
                messages: item["messageCount"].as_u64().unwrap_or(0),
                last_prompt: text("lastUserPrompt"),
                cwd: PathBuf::from(text("cwd").unwrap_or_default()),
                preview,
            })
        })
        .collect()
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
