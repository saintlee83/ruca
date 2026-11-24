//! Read work item URLs from a completed answer locally, optionally recording their origin.
use super::{Chats, State, Store, Uuid, db_err, invalid};
use orca_workspace::references::Reference;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::{collections::BTreeSet, io, path::Path, time::Duration};

/// Inspect the newest local worker for an attached conversation without opening its transcript.
pub struct ReferenceWorkers {
    sessions: Store,
    db: Connection,
}

impl ReferenceWorkers {
    pub fn open(profile: &Path) -> io::Result<Self> {
        if !profile.join("sessions/chats.sqlite3").is_file() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let sessions = Store::at(profile)?;
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let db = Connection::open_with_flags(sessions.root.join("chats.sqlite3"), flags)
            .map_err(db_err)?;
        db.busy_timeout(Duration::ZERO).map_err(db_err)?;
        Ok(Self { sessions, db })
    }

    pub fn liveness(&self, cwd: &Path, chat: Uuid, provider: &str) -> &'static str {
        let observe = || -> io::Result<Option<State>> {
            let (sid, turn): (String, String) = self.db.query_row(
                "SELECT session,state FROM turns JOIN chats ON chats.id=turns.chat
                 WHERE chats.id=? AND chats.cwd=? AND chats.provider=? ORDER BY number DESC LIMIT 1",
                params![chat.to_string(), serde_json::to_vec(cwd.as_os_str())?, provider],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).map_err(db_err)?;
            if turn == "imported" {
                return Ok(None);
            }
            let session = self.sessions.open(sid.parse().map_err(io::Error::other)?)?;
            session.db.busy_timeout(Duration::ZERO).map_err(db_err)?;
            let info = session.info()?;
            Ok(
                (info.cwd == cwd && (info.state != State::Running || turn == "running"))
                    .then_some(info.state),
            )
        };
        match observe() {
            Ok(Some(State::Running)) => "live",
            Ok(Some(State::Exited | State::Stopped)) => "exited",
            _ => "unverifiable",
        }
    }
}

fn links(answer: &str) -> io::Result<Vec<Reference>> {
    let mut keys = BTreeSet::new();
    let mut items = Vec::new();
    for word in answer.split(|c: char| {
        c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`' | '(' | ')' | '[' | ']')
    }) {
        let word = word.trim_end_matches(['.', ',', ':', ';', '!', '?', '。', '，']);
        if !(word.starts_with("https://") || word.starts_with("http://")) {
            continue;
        }
        if let Ok(item) = Reference::parse(word)
            && keys.insert(item.key.clone())
        {
            if items.len() == 256 {
                return Err(invalid(
                    "An answer contains more than 256 distinct references",
                ));
            }
            items.push(item);
        }
    }
    Ok(items)
}

impl Chats {
    pub fn turn_references(
        &self,
        chat: Uuid,
        turn: u64,
        attach: bool,
    ) -> io::Result<Vec<Reference>> {
        let info = self.info(chat)?;
        let number = i64::try_from(turn).map_err(|_| invalid("Invalid turn number"))?;
        let answer: String = self.db.query_row(
            "SELECT answer FROM turns WHERE chat=? AND number=? AND state IN ('completed','imported') AND length(CAST(answer AS BLOB))<=?",
            params![chat.to_string(), number, super::RESULT_LIMIT], |r| r.get(0)).optional().map_err(db_err)?.ok_or_else(|| invalid("Choose a completed or imported answer of up to 1 MiB in this conversation"))?;
        let found = links(&answer)?;
        if attach {
            let profile = self
                .store
                .root
                .parent()
                .ok_or_else(|| invalid("Missing chat profile"))?;
            orca_workspace::Store::new(profile.to_owned()).observe_chat_references(
                &info.cwd,
                chat,
                info.provider.name(),
                &found,
            )?;
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recording_one_answer_is_atomic_and_scoped_to_the_chat_and_its_registered_workspace()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("profile");
        let workspace = tmp.path().join("work");
        std::fs::create_dir(&workspace)?;
        let catalog = orca_workspace::Store::new(home.clone());
        let project = catalog.add_as(&workspace, orca_workspace::ProjectKind::Folder)?;
        let chats = crate::Store::at(&home)?.chats()?;
        let chat = chats.create(&workspace, super::super::Provider::Claude)?;
        let other = chats.create(&workspace, super::super::Provider::Gemini)?;
        let answer =
            "PR https://github.com/team/proj/pull/7 and issue https://linear.app/foo/issue/QA-9";
        let prompt = "Private prompt https://github.com/private/repo/issues/55";
        chats.db.execute("INSERT INTO turns(number,chat,session,prompt,answer,state,created) VALUES(1,?,?,?,?,'completed',1)", params![chat.to_string(),Uuid::new_v4().to_string(),prompt,answer]).map_err(db_err)?;
        assert!(chats.turn_references(other, 1, true).is_err());
        assert_eq!(chats.turn_references(chat, 1, false)?.len(), 2);
        assert!(catalog.references(&project.path, &project.path)?.is_empty());
        for _ in 0..2 {
            chats.turn_references(chat, 1, true)?;
        }
        let rows = catalog.references(&project.path, &project.path)?;
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.origins.len() == 1
            && r.origins[0].session_id == chat
            && r.origins[0].agent == "claude"));
        assert!(!serde_json::to_string(&rows)?.contains("private/repo"));
        catalog.set_archived(&project, &project.path, true)?;
        assert!(chats.turn_references(chat, 1, true).is_err());
        Ok(())
    }
    #[test]
    fn extract_only_recognized_urls_and_deduplicate_by_target() {
        let result = links("See [PR](https://github.com/RUCA/test/pull/007/files). <https://github.com/ruca/test/pull/7#x> or https://linear.app/myorg/issue/RC-1/details. https://user:password@github.com/a/b/pull/1 https://unknown.invalid/?url=https://github.com/a/b/pull/1").unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].url, "https://github.com/RUCA/test/pull/7");
        assert_eq!(result[1].identifier.as_deref(), Some("RC-1"));
    }
}
