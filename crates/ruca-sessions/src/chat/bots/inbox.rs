//! Public bot activity contains names and lifecycle state, never message text,
//! private workspace paths, handoff senders, worker errors or provider output.
mod tree;
use super::*;
use rusqlite::{OptionalExtension, Transaction};
pub use tree::TreeQuery;

pub enum Filter<'a> {
    All,
    Threads,
    Search(&'a str),
    Unseen,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub session_id: Uuid,
    pub kind: String,
    pub title: String,
    pub created_ms: u64,
    pub turn: Option<u64>,
    pub state: String,
    pub finished_ms: Option<u64>,
    pub version: String,
    pub unseen: bool,
    /// The start of what its running turn asks the owner, as the agent wrote it.
    #[serde(skip)]
    pub asks: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub entries: Vec<Entry>,
    pub next_after: Option<Uuid>,
}

pub(in crate::chat) fn has(db: &Connection, table: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
        [table],
        |r| r.get(0),
    )
    .map_err(db_err)
}

// Each numbered turn is immutable once settled. A running turn gets a new
// version on settlement even when both events fall in the same millisecond.
const ACTIVITY:&str="
WITH entry(chat,kind,title,created,initial) AS (
    SELECT chat,'thread',name,created,'idle' FROM bot_threads WHERE bot=?1
    UNION ALL
    SELECT chat,'task',title,created,CASE WHEN error IS NULL THEN 'pending' ELSE 'failed' END
    FROM bot_work WHERE bot=?1 AND chat NOT IN (SELECT chat FROM ended_unstarted_runs)
), activity AS (
    SELECT e.*,t.number,coalesce(t.state,e.initial) AS state,t.finished,t.created AS started,
           coalesce(t.number,0)||'/'||coalesce(t.state,e.initial)||'/'||coalesce(t.finished,0) AS version
      FROM entry e LEFT JOIN turns t ON t.number=(
          SELECT max(number) FROM turns WHERE chat=e.chat
      )
)";

/// The time a chat's row shows.
const LATEST: &str = "coalesce(a.finished,a.started,a.created)";

const SEEN: &str = "CREATE TABLE IF NOT EXISTS bot_chat_seen(
    bot TEXT NOT NULL,chat TEXT NOT NULL,version TEXT NOT NULL,PRIMARY KEY(bot,chat))";
/// A chat has a result to read once its latest turn is over.
const ENDED: &str = "state NOT IN ('idle','pending','queued','running')";

fn entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    let chat: String = row.get(0)?;
    Ok(Entry {
        session_id: chat.parse().map_err(|_| rusqlite::Error::InvalidQuery)?,
        kind: row.get(1)?,
        title: row.get(2)?,
        created_ms: row.get(3)?,
        turn: row.get(4)?,
        state: row.get(5)?,
        finished_ms: row.get(6)?,
        version: row.get(7)?,
        unseen: row.get(8)?,
        asks: row.get(10)?,
    })
}

impl Chats {
    // A previously seen turn can become unseen when its worker exits.
    // Check only this bot's active turns before applying the unseen filter
    // or pagination. Release the read statement before reconciling writes.
    fn reconcile_bot_activity(&self, bot: Uuid, selected: Option<Uuid>) -> io::Result<()> {
        let chats = {
            let mut stmt = self
                .db
                .prepare_cached(
                    "SELECT t.chat FROM turns t
                 WHERE t.state IN ('queued','running') AND (?2 IS NULL OR t.chat=?2)
                   AND (EXISTS(SELECT 1 FROM bot_threads WHERE bot=?1 AND chat=t.chat)
                     OR EXISTS(SELECT 1 FROM bot_work WHERE bot=?1 AND chat=t.chat))",
                )
                .map_err(db_err)?;
            stmt.query_map(
                params![bot.to_string(), selected.map(|c| c.to_string())],
                |row| {
                    row.get::<_, String>(0)?
                        .parse::<Uuid>()
                        .map_err(|_| rusqlite::Error::InvalidQuery)
                },
            )
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?
        };
        for chat in chats {
            self.reconcile(chat)?;
        }
        Ok(())
    }

    fn activity_query(&self) -> io::Result<String> {
        let seen = if has(&self.db, "bot_chat_seen")? {
            "SELECT chat,version FROM bot_chat_seen WHERE bot=?1"
        } else {
            "SELECT NULL AS chat,NULL AS version WHERE 0"
        };
        Ok(format!(
            "{ACTIVITY}, seen AS ({seen})
            SELECT a.chat,a.kind,a.title,a.created,a.number,a.state,a.finished,a.version,
                   s.version IS NOT a.version AS unseen,{LATEST},
                   (SELECT substr(q.label,1,200) FROM chat_asks q WHERE q.chat=a.chat AND q.state='pending'
                    ORDER BY q.rowid LIMIT 1)
            FROM activity a LEFT JOIN seen s ON s.chat=a.chat"
        ))
    }

    /// Stream one metadata snapshot for a local activity summary. The
    /// second argument is the latest turn's finish or start, falling back
    /// to conversation creation. No ordering or transcript reads are needed.
    pub fn visit_bot_activity(
        &self,
        bot: Uuid,
        mut visit: impl FnMut(Entry, u64),
    ) -> io::Result<()> {
        self.bot(bot)?;
        self.reconcile_bot_activity(bot, None)?;
        let mut statement = self
            .db
            .prepare_cached(&self.activity_query()?)
            .map_err(db_err)?;
        let mut rows = statement.query([bot.to_string()]).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            visit(entry(row).map_err(db_err)?, row.get(9).map_err(db_err)?);
        }
        Ok(())
    }

    pub fn bot_activity(
        &self,
        bot: Uuid,
        filter: Filter<'_>,
        after: Option<Uuid>,
        limit: u16,
    ) -> io::Result<Page> {
        if !(1..=100).contains(&limit) {
            return Err(invalid("Choose a page size of 1 to 100"));
        }
        self.bot(bot)?;
        let query = if let Filter::Search(text) = filter {
            let q = text.trim();
            if q.is_empty() || q.encode_utf16().count() > 200 || q.chars().any(char::is_control) {
                return Err(invalid("Search for up to 200 characters"));
            }
            Some(q)
        } else {
            None
        };
        self.reconcile_bot_activity(bot, None)?;
        let activity = self.activity_query()?;
        let mut stmt = self
            .db
            .prepare(&format!(
                "{activity}
            WHERE (?2 IS NULL OR ({LATEST},a.chat)<(SELECT {LATEST},a.chat FROM activity a WHERE a.chat=?2))
              AND (?3 IS NULL OR instr(lower(a.title),lower(?3))>0)
              AND (NOT ?4 OR a.kind='thread') AND (NOT ?5 OR s.version IS NOT a.version)
            ORDER BY {LATEST} DESC,a.chat DESC LIMIT ?6"
            ))
            .map_err(db_err)?;
        let mut entries = stmt
            .query_map(
                params![
                    bot.to_string(),
                    after.map(|v| v.to_string()),
                    query,
                    matches!(filter, Filter::Threads),
                    matches!(filter, Filter::Unseen),
                    limit + 1
                ],
                entry,
            )
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        let next_after = if entries.len() > usize::from(limit) {
            entries.pop();
            entries.last().map(|e| e.session_id)
        } else {
            None
        };
        Ok(Page {
            entries,
            next_after,
        })
    }

    /// Resolve one Activity link without scanning pages or marking it seen.
    /// The same bot and visibility predicates apply as in the list.
    pub fn bot_activity_entry(&self, bot: Uuid, chat: Uuid) -> io::Result<Entry> {
        self.bot(bot)?;
        self.reconcile_bot_activity(bot, Some(chat))?;
        let sql = format!("{} WHERE a.chat=?2", self.activity_query()?);
        self.db
            .query_row(&sql, params![bot.to_string(), chat.to_string()], entry)
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    /// Mark only the selected revision. A delayed acknowledgement cannot
    /// clear a newer completion or a different bot's badge.
    pub fn mark_bot_chat_seen(&self, bot: Uuid, chat: Uuid, version: &str) -> io::Result<()> {
        if version.is_empty() || version.len() > 128 {
            return Err(invalid("Specify the observed chat version"));
        }
        self.reconcile_bot_activity(bot, Some(chat))?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.bot(bot)?;
        tx.execute_batch(SEEN).map_err(db_err)?;
        let written = tx
            .execute(
                &format!(
                    "{ACTIVITY}
            INSERT INTO bot_chat_seen(bot,chat,version)
            SELECT ?1,chat,version FROM activity WHERE chat=?2 AND version=?3
            ON CONFLICT(bot,chat) DO UPDATE SET version=excluded.version"
                ),
                params![bot.to_string(), chat.to_string(), version],
            )
            .map_err(db_err)?;
        if written != 1 {
            return Err(invalid(
                "Choose a current conversation belonging to this bot",
            ));
        }
        tx.commit().map_err(db_err)
    }

    /// Marks the results that were shown of these chats as read or unread for the bots they belong
    /// to. One that is no longer its chat's latest is left alone, and so is a chat of no bot.
    pub fn mark_results(&self, shown: &[(Uuid, String)], read: bool) -> io::Result<()> {
        for (chat, version) in shown {
            let Some(bot) = self.bot_of_chat(*chat)? else {
                continue;
            };
            if read {
                match self.mark_bot_chat_seen(bot, *chat, version) {
                    Err(error) if error.kind() == io::ErrorKind::InvalidInput => {}
                    marked => marked?,
                }
            } else if has(&self.db, "bot_chat_seen")? {
                let sql = "DELETE FROM bot_chat_seen WHERE bot=? AND chat=? AND version=?";
                self.db
                    .execute(sql, params![bot.to_string(), chat.to_string(), version])
                    .map_err(db_err)?;
            }
        }
        Ok(())
    }

    /// Marks what a bot finished up to `latest` as read, the time `visit_bot_activity` gave
    /// last. What ended since the owner looked stays unread, also in the chats that were `open`
    /// then: a turn whose worker died and a run that never started have no time of their end.
    pub fn mark_bot_read(&self, bot: Uuid, latest: u64, open: &[Uuid]) -> io::Result<()> {
        self.reconcile_bot_activity(bot, None)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.bot(bot)?;
        tx.execute_batch(SEEN).map_err(db_err)?;
        tx.execute(
            &format!(
                "{ACTIVITY}
            INSERT INTO bot_chat_seen(bot,chat,version)
            SELECT ?1,chat,version FROM activity
            WHERE {ENDED} AND coalesce(finished,started,created)<=?2
              AND chat NOT IN (SELECT value FROM json_each(?3))
            ON CONFLICT(bot,chat) DO UPDATE SET version=excluded.version"
            ),
            params![bot.to_string(), latest, serde_json::to_string(open)?],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }

    /// Marks the chat a bot ended work in last as not read yet.
    pub fn mark_bot_unread(&self, bot: Uuid) -> io::Result<()> {
        self.reconcile_bot_activity(bot, None)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.bot(bot)?;
        tx.execute_batch(SEEN).map_err(db_err)?;
        let last: Option<String> = tx
            .query_row(
                &format!(
                    "{ACTIVITY}
            SELECT chat FROM activity WHERE {ENDED}
            ORDER BY coalesce(finished,started,created) DESC,created DESC,chat DESC LIMIT 1"
                ),
                [bot.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let last = last.ok_or_else(|| invalid("This bot has nothing to mark as unread yet."))?;
        tx.execute(
            "DELETE FROM bot_chat_seen WHERE bot=? AND chat=?",
            [bot.to_string(), last],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_is_marked_read_up_to_what_was_shown_and_unread_again_in_its_last_chat()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        let register = |name: &str| {
            let role = Role {
                name: name.into(),
                purpose: "Review".into(),
                watches: None,
                does: None,
                reports: None,
            };
            chats.register_bot(root.path(), Provider::Codex, role)
        };
        let (bot, other) = (register("One")?, register("Two")?);
        let turn = |bot: Uuid, name: &str, state: &str, at: u64| -> io::Result<()> {
            let chat = chats.open_bot_thread(bot, name)?;
            chats
                .db
                .execute(
                    "INSERT INTO turns(chat,session,prompt,state,created,finished)
                     VALUES(?,?,'private',?,?,?)",
                    params![chat.to_string(), Uuid::new_v4().to_string(), state, at, at],
                )
                .map_err(db_err)?;
            Ok(())
        };
        let unread = |bot| -> io::Result<Vec<String>> {
            let mut names = vec![];
            chats.visit_bot_activity(bot, |entry, _| {
                if entry.unseen && entry.state != "idle" {
                    names.push(entry.title);
                }
            })?;
            names.sort();
            Ok(names)
        };
        // Nothing has ended yet, and nothing to mark is said.
        chats.open_bot_thread(bot, "Empty")?;
        chats.mark_bot_read(bot, 9, &[])?;
        assert!(chats.mark_bot_unread(bot).is_err());
        turn(bot, "Old", "completed", 3)?;
        turn(bot, "Failed", "failed", 5)?;
        turn(bot, "Late", "completed", 8)?;
        turn(other, "Theirs", "completed", 3)?;
        chats.mark_bot_read(bot, 5, &[])?;
        assert_eq!(unread(bot)?, ["Late"]);
        assert_eq!(unread(other)?, ["Theirs"]);
        chats.mark_bot_read(bot, 8, &[])?;
        assert!(unread(bot)?.is_empty());
        chats.mark_bot_read(other, 8, &[])?;
        chats.mark_bot_unread(bot)?;
        assert_eq!(unread(bot)?, ["Late"]);
        assert!(unread(other)?.is_empty());
        // A chat that goes on after it was read is unread again by itself.
        chats.mark_bot_read(bot, 8, &[])?;
        turn(bot, "Old", "completed", 9)?;
        assert_eq!(unread(bot)?, ["Old"]);
        assert!(chats.mark_bot_read(Uuid::new_v4(), 9, &[]).is_err());
        // It was shown at work, and its worker was gone before the owner answered.
        chats.mark_bot_read(bot, 9, &[])?;
        turn(bot, "Old", "running", 10)?;
        let old = chats.open_bot_thread(bot, "Old")?;
        chats.mark_bot_read(bot, 10, &[old])?;
        assert_eq!(unread(bot)?, ["Old"]);
        Ok(())
    }

    #[test]
    fn only_the_result_that_was_shown_is_marked_for_the_bot_of_a_chat() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().canonicalize()?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        let role = Role {
            name: "One".into(),
            purpose: "Review".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let bot = chats.register_bot(&folder, Provider::Codex, role)?;
        let chat = chats.open_bot_thread(bot, "Daily")?;
        let of_nobody = chats.create(&folder, Provider::Codex)?;
        let turn = |state: &str, at: u64| {
            let sql = "INSERT INTO turns(chat,session,prompt,state,created,finished)
                VALUES(?,?,'private',?,?,?)";
            let session = Uuid::new_v4().to_string();
            let values = params![chat.to_string(), session, state, at, at];
            chats.db.execute(sql, values).map_err(db_err)
        };
        let shown = || -> io::Result<Option<String>> {
            Ok(chats
                .activity_snapshot(chat, &folder)?
                .and_then(|row| row.result()))
        };
        let unread = || -> io::Result<bool> {
            let mut unread = false;
            chats.visit_bot_activity(bot, |entry, _| unread |= entry.unseen)?;
            Ok(unread)
        };
        assert_eq!(shown()?, None);
        turn("completed", 3)?;
        let first = (chat, shown()?.unwrap());
        turn("failed", 5)?;
        let second = (chat, shown()?.unwrap());
        // It ended after the first one was shown.
        chats.mark_results(&[first, (of_nobody, "1/completed/3".into())], true)?;
        assert!(unread()?);
        chats.mark_results(std::slice::from_ref(&second), true)?;
        assert!(!unread()?);
        chats.mark_results(std::slice::from_ref(&second), false)?;
        assert!(unread()?);
        let mut row = chats.activity_snapshot(chat, &folder)?.unwrap();
        row.state = "running".into();
        assert_eq!(row.result(), None);
        Ok(())
    }

    #[test]
    fn activity_visit_includes_old_threads_without_changing_history_cursors_or_seen_state()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        let bot = chats.register_bot(
            root.path(),
            Provider::Codex,
            Role {
                name: "Reviewer".into(),
                purpose: "Review".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        let home = chats.open_bot_thread(bot, "home")?;
        let owner = chats.bot(bot)?;
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        for n in 0..103 {
            chats.insert_task(&owner, &format!("Run {n}"))?;
        }
        tx.execute(
            "UPDATE bot_threads SET created=1 WHERE chat=?",
            [home.to_string()],
        )
        .map_err(db_err)?;
        tx.execute(
            "INSERT INTO turns(chat,session,prompt,state,created,finished)
            VALUES(?,?,'private','completed',2,3)",
            [home.to_string(), Uuid::new_v4().to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        let first = chats.bot_activity(bot, Filter::All, None, 100)?;
        assert_eq!(first.entries.len(), 100);
        assert!(!first.entries.iter().any(|e| e.session_id == home));
        let mut count = 0;
        let mut found = None;
        chats.visit_bot_activity(bot, |entry, at| {
            count += 1;
            if entry.session_id == home {
                found = Some((entry.created_ms, at, entry.version, entry.unseen));
            }
        })?;
        assert_eq!(count, 104);
        let (created, latest, version, unseen) = found.unwrap();
        assert_eq!((created, latest, unseen), (1, 3, true));
        let page = chats.bot_activity(bot, Filter::All, first.next_after, 100)?;
        assert_eq!(page.entries.len(), 4);
        let last = page.entries.last().unwrap();
        assert_eq!(last.session_id, home);
        assert_eq!(last.created_ms, 1);
        assert!(last.unseen);
        chats.mark_bot_chat_seen(bot, home, &version)?;
        let mut seen = false;
        chats.visit_bot_activity(bot, |entry, _| {
            if entry.session_id == home {
                seen = !entry.unseen;
            }
        })?;
        assert!(seen);
        Ok(())
    }

    #[test]
    fn the_chat_with_the_latest_answer_comes_first_on_every_page() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        let role = Role {
            name: "Scout".into(),
            purpose: "fixture".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let bot = chats.register_bot(root.path(), Provider::Codex, role)?;
        let [old, quiet, new] =
            ["old", "quiet", "new"].map(|name| chats.open_bot_thread(bot, name).unwrap());
        for (created, chat) in [(1, old), (2, quiet), (3, new)] {
            let set = "UPDATE bot_threads SET created=? WHERE chat=?";
            let values = params![created, chat.to_string()];
            chats.db.execute(set, values).map_err(db_err)?;
        }
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,state,prompt,created,finished) VALUES(?,?,'completed','Go',4,5)",
                params![old.to_string(), Uuid::new_v4().to_string()],
            )
            .map_err(db_err)?;
        let (mut order, mut after) = (vec![], None);
        loop {
            let page = chats.bot_activity(bot, Filter::All, after, 1)?;
            order.extend(page.entries.iter().map(|entry| entry.session_id));
            after = page.next_after;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(order, [old, new, quiet]);
        Ok(())
    }

    #[test]
    fn vanished_workers_restore_unseen_state_without_touching_another_bot() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        let register = |name: &str| {
            chats.register_bot(
                root.path(),
                Provider::Codex,
                Role {
                    name: name.into(),
                    purpose: "fixture".into(),
                    watches: None,
                    does: None,
                    reports: None,
                },
            )
        };
        let bot = register("selected")?;
        let other = register("other")?;
        let thread = chats.open_bot_thread(bot, "thread")?;
        let task = chats.insert_task(&chats.bot(bot)?, "task")?;
        let foreign = chats.open_bot_thread(other, "private")?;
        for (chat, owner) in [
            (thread, Some(bot)),
            (task, Some(bot)),
            (foreign, Some(other)),
            (Uuid::new_v4(), None),
        ] {
            assert_eq!(chats.bot_of_chat(chat)?, owner);
        }
        for (chat, state) in [(thread, "running"), (task, "queued"), (foreign, "running")] {
            chats.db.execute("INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,?,'private',?)",
                params![chat.to_string(),Uuid::new_v4().to_string(),state,now()]).map_err(db_err)?;
        }
        let foreign_version = chats
            .bot_activity(other, Filter::All, None, 10)?
            .entries
            .remove(0)
            .version;
        let prior = chats.bot_activity(bot, Filter::All, None, 10)?.entries;
        assert_eq!(prior.len(), 2);
        for row in &prior {
            assert!(matches!(row.state.as_str(), "running" | "queued"));
            chats.mark_bot_chat_seen(bot, row.session_id, &row.version)?;
        }
        assert!(
            chats
                .bot_activity(bot, Filter::Unseen, None, 10)?
                .entries
                .is_empty()
        );
        // Simulate both workers disappearing past their startup grace period.
        chats
            .db
            .execute("UPDATE turns SET created=0", [])
            .map_err(db_err)?;
        let late = prior.iter().find(|r| r.session_id == thread).unwrap();
        assert!(
            chats
                .mark_bot_chat_seen(bot, thread, &late.version)
                .is_err()
        );
        let page = chats.bot_activity(bot, Filter::Unseen, None, 1)?;
        assert_eq!(page.entries.len(), 1);
        let next = chats.bot_activity(bot, Filter::Unseen, page.next_after, 1)?;
        assert_eq!(next.entries.len(), 1);
        assert_ne!(page.entries[0].session_id, next.entries[0].session_id);
        assert!(next.next_after.is_none());
        for entry in page.entries.into_iter().chain(next.entries) {
            assert_eq!(entry.state, "interrupted");
            assert!(entry.unseen);
            let old = prior
                .iter()
                .find(|r| r.session_id == entry.session_id)
                .unwrap();
            assert_ne!(old.version, entry.version);
            assert!(
                chats
                    .mark_bot_chat_seen(bot, entry.session_id, &old.version)
                    .is_err()
            );
            chats.mark_bot_chat_seen(bot, entry.session_id, &entry.version)?;
        }
        assert!(
            chats
                .bot_activity(bot, Filter::Unseen, None, 10)?
                .entries
                .is_empty()
        );
        assert!(
            chats
                .mark_bot_chat_seen(bot, foreign, &foreign_version)
                .is_err()
        );
        let state: String = chats
            .db
            .query_row(
                "SELECT state FROM turns WHERE chat=?",
                [foreign.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        assert_eq!(state, "running");
        Ok(())
    }
}
