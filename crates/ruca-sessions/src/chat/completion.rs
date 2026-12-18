//! Poll completed turns without repeatedly tearing down SQLite's WAL index.
use super::{Conversation, Store, Uuid, db_err};
use std::{collections::HashSet, io, path::PathBuf};

/// One reader for a desktop window's completion notifications.
/// On Unix, even an idle query can recreate and dirty the shared-memory
/// file when it is the only connection. Keep the connection, never a
/// transaction. Windows retains the previous per-poll handle lifetime.
#[derive(Default)]
pub struct CompletionReader {
    #[cfg(unix)]
    cached: Option<Open>,
    recent: Option<Recent>,
}

// The provider worker timestamps a completion before it waits for SQLite's
// writer lock. Overlap successive reads by more than the 3s busy timeout,
// de-duplicating by turn session (two turns can share one millisecond).
const OVERLAP_MS: u64 = 10_000;

struct Recent {
    root: PathBuf,
    after: u64,
    through: u64,
    seen: HashSet<String>,
}

#[cfg(unix)]
struct Open {
    chats: super::Chats,
    file: (u64, u64),
}

#[cfg(unix)]
fn identity(store: &Store) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    // Opening and closing another descriptor here can release SQLite's
    // POSIX locks. Stat the pathname without following a replacement link.
    let meta = std::fs::symlink_metadata(store.root.join(super::DATABASE))?;
    if !meta.is_file() {
        return Err(io::Error::other("Invalid chat database path"));
    }
    Ok((meta.dev(), meta.ino()))
}

impl CompletionReader {
    #[cfg(unix)]
    fn open(&mut self, store: &Store) -> io::Result<Option<Open>> {
        let previous = self.cached.take();
        let before = match identity(store) {
            Ok(id) => id,
            // An unused profile has nothing to report. Never cache a
            // handle without verifying the file both before and after open.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if let Some(open) = previous
            && open.chats.store.root == store.root
            && open.file == before
            && super::current_wal_schema(&open.chats.db)?
        {
            return Ok(Some(open));
        }
        let chats = store.chats()?;
        let file = identity(store)?;
        if before != file {
            return Err(io::Error::other("Chat database changed during open"));
        }
        Ok(Some(Open { chats, file }))
    }

    /// Visit newly finished turns in order and return the next timestamp.
    /// A failed read releases the connection so a later poll can reopen it.
    pub fn poll(
        &mut self,
        store: &Store,
        since: u64,
        mut visit: impl FnMut(Conversation, &str),
    ) -> io::Result<u64> {
        #[cfg(unix)]
        let Some(open) = self.open(store)? else {
            return Ok(since);
        };
        #[cfg(unix)]
        let chats = &open.chats;
        #[cfg(not(unix))]
        let chats = &store.chats()?;
        let prior = self
            .recent
            .as_ref()
            .filter(|r| r.root == store.root && r.through == since);
        let after = prior.map_or(since, |r| r.after);
        // Read all metadata before delivering anything or advancing the
        // cursor, so a failed query can be retried without repeating alerts.
        let (mut latest, mut seen, mut notices) = (since, Vec::new(), Vec::new());
        {
            let mut query = chats
                .db
                .prepare(
                    "SELECT t.session,t.chat,t.state,t.finished
                 FROM turns t JOIN chats c ON c.id=t.chat
                 WHERE t.finished>? ORDER BY t.finished,t.number",
                )
                .map_err(db_err)?;
            let mut rows = query.query([after]).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let id: String = row.get(0).map_err(db_err)?;
                let at: u64 = row.get(3).map_err(db_err)?;
                latest = latest.max(at);
                if !prior.is_some_and(|r| r.seen.contains(&id)) {
                    let chat: String = row.get(1).map_err(db_err)?;
                    let state: String = row.get(2).map_err(db_err)?;
                    if matches!(state.as_str(), "completed" | "failed") {
                        let chat = Uuid::parse_str(&chat).map_err(io::Error::other)?;
                        notices.push((chats.info(chat)?, state));
                    }
                }
                seen.push((id, at));
            }
        }
        let after = after.max(latest.saturating_sub(OVERLAP_MS));
        self.recent = Some(Recent {
            root: store.root.clone(),
            after,
            through: latest,
            seen: seen
                .into_iter()
                .filter_map(|(id, at)| (at > after).then_some(id))
                .collect(),
        });
        #[cfg(unix)]
        {
            self.cached = Some(open);
        }
        for (info, state) in notices {
            visit(info, &state);
        }
        Ok(latest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::Provider;
    #[cfg(unix)]
    use std::fs;
    use std::path::Path;

    fn record(store: &Store, cwd: &Path, at: i64) -> io::Result<Uuid> {
        let writer = store.chats()?;
        let id = writer.create(cwd, Provider::Codex)?;
        writer
            .db
            .execute(
                "INSERT INTO turns(chat,session,state,prompt,created,finished)
             VALUES(?,?,'failed','local',0,?)",
                rusqlite::params![id.to_string(), Uuid::new_v4().to_string(), at],
            )
            .map_err(crate::db_err)?;
        Ok(id)
    }

    fn read(
        reader: &mut CompletionReader,
        store: &Store,
        after: u64,
    ) -> io::Result<(u64, Vec<Uuid>)> {
        let mut ids = Vec::new();
        let latest = reader.poll(store, after, |info, state| {
            assert_eq!(state, "failed");
            ids.push(info.id);
        })?;
        Ok((latest, ids))
    }

    #[test]
    fn polling_uses_the_selected_profile_and_the_next_cursor() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path();
        let a = Store::at(&cwd.join("a"))?;
        let b = Store::at(&cwd.join("b"))?;
        let mut reader = CompletionReader::default();
        assert_eq!(read(&mut reader, &a, 1)?, (1, vec![]));
        let late = record(&a, cwd, 8)?;
        let early = record(&a, cwd, 4)?;
        let other = record(&b, cwd, 16)?;
        assert_eq!(read(&mut reader, &a, 1)?, (8, vec![early, late]));
        assert_eq!(read(&mut reader, &a, 8)?, (8, vec![]));
        assert_eq!(read(&mut reader, &b, 0)?, (16, vec![other]));
        assert_eq!(read(&mut reader, &a, 4)?, (8, vec![late]));
        Ok(())
    }

    #[test]
    fn a_late_commit_with_an_equal_or_earlier_timestamp_is_delivered_once() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path();
        let store = Store::at(&cwd.join("profile"))?;
        let mut reader = CompletionReader::default();
        record(&store, cwd, 9000)?;
        let first = record(&store, cwd, 11000)?;
        assert_eq!(read(&mut reader, &store, 10000)?, (11000, vec![first]));
        let same = record(&store, cwd, 11000)?;
        let late = record(&store, cwd, 10999)?;
        assert_eq!(read(&mut reader, &store, 11000)?, (11000, vec![late, same]));
        assert_eq!(read(&mut reader, &store, 11000)?, (11000, vec![]));
        let next = record(&store, cwd, 50000)?;
        assert_eq!(read(&mut reader, &store, 11000)?, (50000, vec![next]));
        assert_eq!(reader.recent.as_ref().unwrap().seen.len(), 1);
        Ok(())
    }

    #[test]
    fn retry_metadata_when_a_notification_cannot_be_loaded() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path();
        let store = Store::at(&cwd.join("profile"))?;
        let mut reader = CompletionReader::default();
        let id = record(&store, cwd, 42)?;
        let writer = store.chats()?;
        writer
            .db
            .execute_batch("ALTER TABLE chat_imports RENAME TO temporary_imports")
            .map_err(crate::db_err)?;
        assert!(read(&mut reader, &store, 0).is_err());
        writer
            .db
            .execute_batch("ALTER TABLE temporary_imports RENAME TO chat_imports")
            .map_err(crate::db_err)?;
        assert_eq!(read(&mut reader, &store, 0)?, (42, vec![id]));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn polling_an_unused_profile_does_not_create_a_chat_database() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::at(temp.path())?;
        let path = store.root.join(super::super::DATABASE);
        assert!(!path.exists());
        let mut reader = CompletionReader::default();
        assert_eq!(read(&mut reader, &store, 5)?, (5, vec![]));
        assert!(!path.exists() && reader.cached.is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn replacement_and_read_errors_retire_the_previous_reader() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path();
        let a = Store::at(&cwd.join("a"))?;
        let b = Store::at(&cwd.join("b"))?;
        let mut reader = CompletionReader::default();
        let one = record(&a, cwd, 2)?;
        let two = record(&b, cwd, 8)?;
        assert_eq!(read(&mut reader, &a, 0)?, (2, vec![one]));
        fs::rename(&a.root, cwd.join("previous"))?;
        fs::rename(&b.root, &a.root)?;
        assert_eq!(read(&mut reader, &a, 0)?, (8, vec![two]));
        let writer = a.chats()?;
        writer
            .db
            .execute_batch("ALTER TABLE turns RENAME TO missing_turns")
            .map_err(crate::db_err)?;
        assert!(read(&mut reader, &a, 0).is_err());
        assert!(reader.cached.is_none());
        writer
            .db
            .execute_batch("ALTER TABLE missing_turns RENAME TO turns")
            .map_err(crate::db_err)?;
        assert_eq!(read(&mut reader, &a, 0)?, (8, vec![two]));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_replacement_symlink_cannot_serve_another_profiles_completions() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path();
        let a = Store::at(&cwd.join("a"))?;
        let b = Store::at(&cwd.join("b"))?;
        let mut reader = CompletionReader::default();
        let one = record(&a, cwd, 2)?;
        let two = record(&b, cwd, 8)?;
        assert_eq!(read(&mut reader, &a, 0)?, (2, vec![one]));
        fs::rename(&a.root, cwd.join("previous"))?;
        fs::create_dir(&a.root)?;
        std::os::unix::fs::symlink(
            b.root.join(super::super::DATABASE),
            a.root.join(super::super::DATABASE),
        )?;
        assert!(read(&mut reader, &a, 0).is_err());
        assert!(reader.cached.is_none());
        assert_eq!(read(&mut reader, &b, 0)?, (8, vec![two]));
        Ok(())
    }
}
