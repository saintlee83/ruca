//! A public turn number can be reused after a rewind. Bind the selected
//! original worker and its settlement to the exact current context.
use super::*;
use ring::digest::{Context, SHA256, digest};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const RECENT: usize = 8;
const PAGE: usize = 4096;
const MAX_TEXT: usize = 1024 * 1024;
const CACHE_LIMIT: usize = 2;
const CACHE_TTL: Duration = Duration::from_secs(30);

struct Masked {
    text: Box<str>,
    version: String,
}

struct Entry {
    key: [u8; 32],
    at: Instant,
    body: Arc<Masked>,
}

/// One cache per granting host. A hit still requires a new read of the
/// selected column and validation of the exact current owner and worker.
#[derive(Default)]
pub struct MessageCache(Mutex<VecDeque<Entry>>);

impl MessageCache {
    pub fn snapshot(&self, target: &Target, chats: &Chats, read: Read<'_>) -> io::Result<Snapshot> {
        target.snapshot(chats, read, Some(self))
    }

    pub fn clear(&self) {
        if let Ok(mut entries) = self.0.lock() {
            entries.clear();
        }
    }

    fn get(&self, key: &[u8; 32]) -> Option<Arc<Masked>> {
        let mut entries = self.0.lock().ok()?;
        entries.retain(|entry| entry.at.elapsed() < CACHE_TTL);
        entries
            .iter()
            .find(|entry| entry.key == *key)
            .map(|entry| entry.body.clone())
    }

    /// Call only after confirming the snapshot and the workspace grant.
    pub fn remember(&self, snapshot: &Snapshot) {
        let Some(opened) = &snapshot.opened else {
            return;
        };
        if opened.body.text.len() <= PAGE {
            return;
        }
        if let Ok(mut entries) = self.0.lock() {
            entries.retain(|entry| entry.at.elapsed() < CACHE_TTL && entry.key != opened.key);
            if entries.len() == CACHE_LIMIT {
                entries.pop_front();
            }
            entries.push_back(Entry {
                key: opened.key,
                at: Instant::now(),
                body: opened.body.clone(),
            });
        }
    }
}

pub(super) struct Opened {
    number: u64,
    answer: bool,
    key: [u8; 32],
    body: Arc<Masked>,
}

impl Opened {
    pub(super) fn confirm(&self, chats: &Chats, chat: Uuid, recent: &[Turn]) -> io::Result<()> {
        let row = recent
            .iter()
            .find(|row| row.number == self.number)
            .ok_or_else(denied)?;
        row.with_source(chats, chat, self.answer, |_, key| {
            if key != self.key {
                return Err(denied());
            }
            Ok(())
        })
    }
}

#[derive(PartialEq)]
pub(super) struct Turn {
    number: u64,
    session: String,
    state: String,
    created: u64,
    finished: Option<u64>,
    prompt: bool,
    answer: bool,
    version: Option<String>,
}

impl Turn {
    /// SQLite owns this slice only for the duration of the call. Neither
    /// the full original nor the other part is stored in the cache.
    fn with_source<T>(
        &self,
        chats: &Chats,
        chat: Uuid,
        answer: bool,
        read: impl FnOnce(&str, [u8; 32]) -> io::Result<T>,
    ) -> io::Result<T> {
        let column = if answer { "answer" } else { "prompt" };
        let mut statement = chats
            .db
            .prepare_cached(&format!(
                "SELECT {column} FROM turns WHERE chat=? AND number=? AND session=?
             AND octet_length({column}) BETWEEN 1 AND ?"
            ))
            .map_err(db_err)?;
        let mut rows = statement
            .query(params![
                chat.to_string(),
                self.number,
                self.session,
                MAX_TEXT
            ])
            .map_err(db_err)?;
        let row = rows.next().map_err(db_err)?.ok_or_else(denied)?;
        let raw = row
            .get_ref(0)
            .map_err(db_err)?
            .as_str()
            .map_err(io::Error::other)?;
        let mut hash = Context::new(&SHA256);
        hash.update(b"ruca.chat.source.v1");
        hash.update(self.version.as_deref().ok_or_else(denied)?.as_bytes());
        hash.update(self.session.as_bytes());
        hash.update(&[u8::from(answer)]);
        hash.update(raw.as_bytes());
        read(
            raw,
            hash.finish().as_ref().try_into().expect("SHA-256 length"),
        )
    }
}

impl Masked {
    fn render(raw: &str, key: &[u8; 32], answer: bool) -> io::Result<Self> {
        // Generated mention commands and attachment paths are private.
        // They and credentials can straddle any UTF-8 page boundary.
        let text = if answer {
            ruca_workspace::redact::message(raw)
        } else {
            ruca_workspace::redact::message(&mentions::shown(raw))
        };
        if text.len() > MAX_TEXT {
            return Err(invalid("The displayed message exceeds 1 MiB"));
        }
        let mut hash = Context::new(&SHA256);
        hash.update(b"ruca.chat.display.v1");
        hash.update(key);
        hash.update(text.as_bytes());
        Ok(Self {
            text: text.into_boxed_str(),
            version: hex::encode(hash.finish()),
        })
    }
}

fn valid_version(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

pub(super) fn outline(recent: &[Turn], result: &mut Value) {
    result["more"] = json!(recent.len() > RECENT);
    result["turns"] = json!(recent.iter().take(RECENT).rev().map(|row| json!({
        "turn":row.number,"state":row.state,"createdMs":row.created,"finishedMs":row.finished,
        "prompt":row.prompt,"answer":row.answer,"version":row.version
    })).collect::<Vec<_>>());
}

impl Target {
    pub(super) fn recent(&self, chats: &Chats, head: &Head) -> io::Result<Vec<Turn>> {
        // A row has only metadata. In particular this is not history(), which
        // reconciles worker state and also loads errors, images and steps.
        if head.latest.is_none() {
            return Ok(Vec::new());
        }
        let account = self.account.as_ref().map(|a| a.binding()).transpose()?;
        let mut statement = chats
            .db
            .prepare_cached(&format!(
                "SELECT number,session,{STATE},created,finished,
             octet_length(prompt),octet_length(answer)
             FROM turns t WHERE chat=?2 AND number>?3 AND NOT {COPIED}
             ORDER BY number DESC LIMIT ?4"
            ))
            .map_err(db_err)?;
        let mut rows = statement
            .query(params![
                OWNER_STOPPED,
                self.id.to_string(),
                head.floor,
                RECENT + 1
            ])
            .map_err(db_err)?;
        let mut recent = Vec::with_capacity(RECENT + 1);
        while let Some(row) = rows.next().map_err(db_err)? {
            let number: u64 = row.get(0).map_err(db_err)?;
            let session: String = row.get(1).map_err(db_err)?;
            let state: String = row.get(2).map_err(db_err)?;
            let created: u64 = row.get(3).map_err(db_err)?;
            let finished: Option<u64> = row.get(4).map_err(db_err)?;
            let prompt: usize = row.get(5).map_err(db_err)?;
            let answer: usize = row.get(6).map_err(db_err)?;
            worker(&session)?;
            if !(1..=MAX_SEQUENCE).contains(&number)
                || created > MAX_SEQUENCE
                || finished.is_some_and(|n| n > MAX_SEQUENCE)
                || !valid_state(&state)
            {
                return Err(denied());
            }
            let settled = !matches!(state.as_str(), "queued" | "running");
            let version = if settled {
                let key = serde_json::to_vec(&(
                    self.id,
                    self.created,
                    self.provider,
                    self.cwd.as_os_str(),
                    &account,
                    &head.epoch,
                    number,
                    &session,
                    &state,
                    created,
                    finished,
                    prompt,
                    answer,
                ))?;
                Some(hex::encode(digest(&SHA256, &key)))
            } else {
                None
            };
            recent.push(Turn {
                number,
                session,
                state,
                created,
                finished,
                version,
                prompt: settled && (1..=MAX_TEXT).contains(&prompt),
                answer: settled && (1..=MAX_TEXT).contains(&answer),
            });
        }
        Ok(recent)
    }

    pub(super) fn selected_text(
        &self,
        chats: &Chats,
        recent: &[Turn],
        selection: Message<'_>,
        cache: Option<&MessageCache>,
        result: &mut Value,
    ) -> io::Result<Opened> {
        let Message {
            turn,
            answer,
            version,
            content_version,
            offset,
        } = selection;
        if !(1..=MAX_SEQUENCE).contains(&turn)
            || offset > MAX_TEXT
            || !valid_version(version)
            || content_version.is_some_and(|v| !valid_version(v))
            || offset > 0 && content_version.is_none()
        {
            return Err(invalid(
                "Use the turn version, displayed content version and UTF-8 byte position",
            ));
        }
        let row = recent
            .iter()
            .take(RECENT)
            .find(|t| {
                t.number == turn
                    && t.version.as_deref() == Some(version)
                    && if answer { t.answer } else { t.prompt }
            })
            .ok_or_else(denied)?;
        let column = if answer { "answer" } else { "prompt" };
        let opened = row.with_source(chats, self.id, answer, |raw, key| {
            let body = match cache.and_then(|c| c.get(&key)) {
                Some(body) => body,
                None => Arc::new(Masked::render(raw, &key, answer)?),
            };
            if content_version.is_some_and(|v| v != body.version) {
                return Err(denied());
            }
            Ok(Opened {
                number: turn,
                answer,
                key,
                body,
            })
        })?;
        let full = &opened.body.text;
        if !full.is_char_boundary(offset) || offset > 0 && offset >= full.len() {
            return Err(invalid("Choose a valid UTF-8 byte position"));
        }
        let next = full.floor_char_boundary(offset + PAGE);
        let text = &full[offset..next];
        let more = next < full.len();
        result["turn"] = json!(turn);
        result["state"] = json!(row.state);
        result["part"] = json!(column);
        result["version"] = json!(version);
        result["contentVersion"] = json!(opened.body.version);
        result["page"] = json!({"offset":offset,"text":text,"next":next,"more":more});
        Ok(opened)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_two_recently_confirmed_multi_page_parts_are_reused() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        let id = chats.create(root.path(), Provider::Codex)?;
        let target = Target::capture(&chats, id)?;
        let cache = MessageCache::default();
        for index in 0..3 {
            let suffix = format!(" TOKEN=sample-secret-{index}");
            let length = if index == 0 { MAX_TEXT } else { PAGE + 32 };
            let answer = format!("{}{suffix}", "a".repeat(length - suffix.len()));
            chats
                .db
                .execute(
                    "INSERT INTO turns(chat,session,state,created,prompt,answer)
                VALUES(?,?,'completed',1,'short',?)",
                    params![id.to_string(), Uuid::new_v4().to_string(), answer],
                )
                .map_err(db_err)?;
        }
        chats
            .db
            .execute(
                "UPDATE turns SET prompt=hex(zeroblob(524289)) WHERE number=3",
                [],
            )
            .map_err(db_err)?;
        let summary = cache.snapshot(&target, &chats, Read::Status)?;
        cache.remember(&summary);
        let rows = summary.value["turns"].as_array().unwrap();
        let read = |i: usize, answer: bool| -> io::Result<Snapshot> {
            cache.snapshot(
                &target,
                &chats,
                Read::Message(Message {
                    turn: rows[i]["turn"].as_u64().unwrap(),
                    version: rows[i]["version"].as_str().unwrap(),
                    content_version: None,
                    answer,
                    offset: 0,
                }),
            )
        };
        assert_eq!(rows[2]["prompt"], false);
        assert!(read(2, false).is_err());
        let short = read(0, false)?;
        target.confirm_snapshot(&chats, &short)?;
        cache.remember(&short);
        let first = read(0, true)?;
        let opened = first.opened.as_ref().unwrap();
        assert!(cache.0.lock().unwrap().is_empty());
        assert!(!opened.body.text.contains("sample-secret-0"));
        target.confirm_snapshot(&chats, &first)?;
        cache.remember(&first);
        let next = read(0, true)?;
        assert!(Arc::ptr_eq(&opened.body, &next.opened.unwrap().body));
        for index in 1..3 {
            let page = read(index, true)?;
            target.confirm_snapshot(&chats, &page)?;
            cache.remember(&page);
        }
        assert_eq!(cache.0.lock().unwrap().len(), 2);
        assert!(cache.get(&opened.key).is_none());
        {
            let mut entries = cache.0.lock().unwrap();
            entries[0].at -= CACHE_TTL;
        }
        assert!(cache.get(&opened.key).is_none());
        assert_eq!(cache.0.lock().unwrap().len(), 1);
        cache.clear();
        assert!(cache.0.lock().unwrap().is_empty());
        Ok(())
    }
}
