//! A copy of what was said in the sessions that agents keep in files of their own, for the search.
//! It is there only while the user wants it, and in a file of its own beside the chats: it can be
//! taken off the disk whole, no copy of the chats has it, and no host or earlier Ruca reads it.
use super::*;
// The chat module's own speaks of damaged chats, and offers to set them aside.
use crate::db_err;
use ruca_workspace::redact;
use std::collections::HashMap;
use unicode_normalization::{UnicodeNormalization, is_nfc};

const FILE: &str = "outside-search.sqlite3";
/// Who brings sessions into the copy locks this.
const WORKING: &str = "outside-search.lock";
/// How much text the copy holds: what is older than the newest sessions of this size is left out.
pub const MOST_TEXT: u64 = 256 << 20;
/// A message's row ID is its session's ID, its place in the session and who said it.
const PLACES: u32 = 24;
/// SQLite overwrites the words of so much text at once, which takes 7 seconds for a megabyte.
/// Where more goes, it only marks them, and [`Outside::forget`] has to write the index anew.
const LITTLE: u64 = 64 << 10;
/// Which file of a session counts, as in the list.
const WRITTEN_LAST: &str = "ORDER BY updated_ms DESC,modified_ms DESC,id LIMIT 1";

/// The file as the copy knows it.
pub struct Known {
    id: i64,
    /// Its size and time when it was read.
    pub stamp: (u64, i64),
    pub agent: String,
    pub session: String,
    pub cwd: String,
    /// Ruca has the session itself, so nothing of it is here.
    pub held: bool,
    /// How much text of it is here.
    pub bytes: u64,
}

/// A session's file that was read.
pub struct Session {
    pub path: String,
    pub stamp: (u64, i64),
    pub agent: String,
    pub session: String,
    pub cwd: String,
    pub held: bool,
    pub updated_ms: u64,
    pub modified_ms: u64,
    /// What the list shows of it, as the caller writes and reads it.
    pub about: String,
    /// Whether the user said it, and what. None leaves what is here: the file is damaged now.
    pub said: Option<Vec<(bool, String)>>,
}

/// A session with a match, and its best one.
#[derive(Clone)]
pub struct Match {
    message: i64,
    pub agent: String,
    pub session: String,
    /// The folder it is in, where that really is.
    pub place: String,
}

/// What is shown of a [`Match`].
pub struct Shown {
    pub path: String,
    pub cwd: String,
    pub place: String,
    pub about: String,
    pub user: bool,
    pub excerpt: String,
}

pub struct Outside {
    db: Connection,
    /// Of the consent it was opened with. What it writes ends with that.
    epoch: String,
    only: Option<private::Locked>,
}

fn connect(store: &Store) -> io::Result<Option<Connection>> {
    let path = store.root.join(FILE);
    match path.symlink_metadata() {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let db = crate::connect(&path, false)?;
    // The text of a session that goes is overwritten at once. For its words see `taken_out`.
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-32000;
         PRAGMA secure_delete=ON;
         CREATE TABLE IF NOT EXISTS consent(id INTEGER PRIMARY KEY CHECK(id=1), epoch TEXT,
           changes INTEGER NOT NULL DEFAULT 0);",
    )
    .map_err(db_err)?;
    Ok(Some(db))
}

fn epoch(db: &Connection) -> io::Result<Option<String>> {
    db.query_row("SELECT epoch FROM consent WHERE id=1", [], |r| r.get(0))
        .optional()
        .map(Option::flatten)
        .map_err(db_err)
}

/// Takes the copy off the disk, and ends the work of whoever still writes it.
pub(super) fn erase(store: &Store) -> io::Result<()> {
    let emptied = connect(store).and_then(|db| {
        let Some(db) = db else { return Ok(()) };
        // Cutting the file takes the pages from the disk, so they need not be overwritten first.
        db.execute_batch(
            "PRAGMA secure_delete=OFF;
             BEGIN IMMEDIATE;
             INSERT OR REPLACE INTO consent(id) VALUES(1);
             DROP TABLE IF EXISTS said;
             DROP TABLE IF EXISTS files;
             DROP TABLE IF EXISTS folders;
             PRAGMA user_version=0;
             COMMIT;
             VACUUM;",
        )
        .map_err(db_err)
    });
    match emptied {
        Err(e) if damaged(&e) => {
            for suffix in ["-journal", ""] {
                match fs::remove_file(store.root.join(format!("{FILE}{suffix}"))) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
            Ok(())
        }
        emptied => emptied,
    }
}

/// Whether the error is that of a file that is no sound database.
pub fn damaged(e: &io::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    let sqlite = e
        .get_ref()
        .and_then(|e| e.downcast_ref::<rusqlite::Error>());
    let code = sqlite.and_then(rusqlite::Error::sqlite_error_code);
    matches!(code, Some(DatabaseCorrupt | NotADatabase))
}

impl Chats {
    /// Begins the copy, or takes it off the disk. It is part of the search of the chats, and ends
    /// with that.
    pub fn search_outside(&self, on: bool) -> io::Result<()> {
        if !on {
            erase(&self.store)?;
            return self.announce();
        }
        if search_control::control(&self.db)?.0 != Some(true) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Session indexing is disabled in this profile",
            ));
        }
        // Nothing of one that was here before may stay in the new one.
        self.outside()?;
        let path = self.store.root.join(FILE);
        if path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            // SQLite fills an empty file, which only this user can read.
            private::ownership_file(&path, true)?;
        }
        let mut db = connect(&self.store)?.ok_or(io::ErrorKind::NotFound)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS files(id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL,
               size INTEGER NOT NULL, modified INTEGER NOT NULL, agent TEXT NOT NULL,
               session TEXT NOT NULL, cwd TEXT NOT NULL, held INTEGER NOT NULL,
               updated_ms INTEGER NOT NULL, modified_ms INTEGER NOT NULL, about TEXT NOT NULL,
               bytes INTEGER NOT NULL, messages INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS sessions ON files(agent,session);
             CREATE TABLE IF NOT EXISTS folders(cwd TEXT PRIMARY KEY, place TEXT NOT NULL);
             CREATE VIRTUAL TABLE IF NOT EXISTS said USING fts5(text,tokenize='unicode61');
             INSERT INTO said(said,rank) VALUES('secure-delete',1);
             INSERT OR IGNORE INTO consent(id) VALUES(1);",
        )
        .map_err(db_err)?;
        tx.execute(
            "UPDATE consent SET epoch=? WHERE epoch IS NULL",
            [Uuid::new_v4().to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        self.announce()
    }

    /// Other windows look at the store of the chats for what is searched.
    fn announce(&self) -> io::Result<()> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        search_control::changed(&tx, search_control::control(&tx)?.2)?;
        tx.commit().map_err(db_err)
    }

    /// The copy, if the user wants one. One that outlived the search, as when an earlier Ruca turned
    /// that off, or whose end was interrupted, is taken off the disk.
    pub fn outside(&self) -> io::Result<Option<Outside>> {
        let Some(db) = connect(&self.store)? else {
            return Ok(None);
        };
        let epoch = epoch(&db)?;
        if epoch.is_none() || search_control::control(&self.db)?.0 != Some(true) {
            let pages = "SELECT freelist_count FROM pragma_freelist_count";
            let freed: u64 = db.query_row(pages, [], |r| r.get(0)).map_err(db_err)?;
            drop(db);
            if epoch.is_some() || freed > 0 {
                erase(&self.store)?;
            }
            return Ok(None);
        }
        Ok(epoch.map(|epoch| Outside {
            db,
            epoch,
            only: None,
        }))
    }

    /// How many messages the copy holds; none without one.
    pub fn outside_messages(&self) -> io::Result<Option<u64>> {
        let count = |copy: Outside| {
            let sum = "SELECT coalesce(sum(messages),0) FROM files";
            copy.db.query_row(sum, [], |r| r.get(0)).map_err(db_err)
        };
        self.outside()?.map(count).transpose()
    }
}

impl Outside {
    /// Whether this one may bring sessions in now: one does at a time.
    pub fn begin(&mut self, store: &Store) -> io::Result<bool> {
        self.only = private::try_lock(&store.root.join(WORKING), true)?;
        Ok(self.only.is_some())
    }

    /// Another one after each change, whichever window made that.
    pub fn state(&self) -> io::Result<(String, u64)> {
        let sql = "SELECT changes FROM consent WHERE id=1";
        let changes = self.db.query_row(sql, [], |r| r.get(0)).map_err(db_err)?;
        Ok((self.epoch.clone(), changes))
    }

    /// The files it knows, by their paths.
    pub fn files(&self) -> io::Result<HashMap<String, Known>> {
        let sql = "SELECT path,id,size,modified,agent,session,cwd,held,bytes FROM files";
        self.db
            .prepare(sql)
            .and_then(|mut files| {
                let known = |r: &rusqlite::Row<'_>| {
                    let known = Known {
                        id: r.get(1)?,
                        stamp: (r.get(2)?, r.get(3)?),
                        agent: r.get(4)?,
                        session: r.get(5)?,
                        cwd: r.get(6)?,
                        held: r.get(7)?,
                        bytes: r.get(8)?,
                    };
                    Ok((r.get(0)?, known))
                };
                files.query_map([], known)?.collect()
            })
            .map_err(db_err)
    }

    fn write(
        &mut self,
        change: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<()>,
    ) -> io::Result<bool> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if epoch(&tx)?.as_ref() != Some(&self.epoch) {
            return Ok(false);
        }
        change(&tx)
            .and_then(|()| tx.execute("UPDATE consent SET changes=changes+1", []))
            .and_then(|_| tx.commit())
            .map_err(db_err)?;
        Ok(true)
    }

    /// Takes out these files. False if the user does not want the copy any more.
    pub fn remove<'a>(&mut self, files: impl IntoIterator<Item = &'a Known>) -> io::Result<bool> {
        self.write(|tx| {
            let mut size = 0;
            for file in files {
                size += file.bytes;
                taken_out(tx, size)?;
                let (from, to) = (file.id << PLACES, (file.id + 1) << PLACES);
                tx.execute("DELETE FROM said WHERE rowid>=? AND rowid<?", [from, to])?;
                tx.execute("DELETE FROM files WHERE id=?", [file.id])?;
            }
            let unused = "DELETE FROM folders WHERE cwd NOT IN (SELECT cwd FROM files)";
            tx.execute(unused, []).map(|_| ())
        })
    }

    /// Takes off the disk what is left of the words of all that went, in short steps, also after
    /// Ruca was closed before the end of that. False if the user does not want the copy any more.
    pub fn forget(&mut self) -> io::Result<bool> {
        if !marked(&self.db).map_err(db_err)? {
            return Ok(true);
        }
        // As SQLite's documentation has it: a negative number begins to write all of it anew, and
        // a step that changes less than two rows had nothing left to do.
        let mut pages = -500;
        loop {
            let mut done = false;
            let wanted = self.write(|tx| {
                let before = tx.total_changes();
                tx.execute("INSERT INTO said(said,rank) VALUES('merge',?)", [pages])?;
                done = tx.total_changes() - before < 2;
                if done {
                    tx.execute_batch(
                        "INSERT INTO said(said,rank) VALUES('secure-delete',1);
                         PRAGMA user_version=0;",
                    )?;
                }
                Ok(())
            })?;
            if !wanted || done {
                return Ok(wanted);
            }
            pages = 500;
        }
    }

    /// Takes in these sessions without their credentials, and gives how much text each has here.
    /// None if the user does not want the copy any more.
    pub fn add(&mut self, sessions: Vec<Session>) -> io::Result<Option<Vec<u64>>> {
        let mut sessions = sessions;
        for session in &mut sessions {
            for (_, text) in session.said.iter_mut().flatten() {
                *text = composed(redact::shown(text));
            }
        }
        let mut sizes = vec![];
        let mut gone = 0;
        let wanted = self.write(|tx| {
            for session in &sessions {
                sizes.push(add(tx, session, &mut gone)?);
            }
            Ok(())
        })?;
        Ok(wanted.then_some(sizes))
    }

    /// Where the folders of the sessions really are.
    pub fn place<'a>(
        &mut self,
        folders: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> io::Result<bool> {
        let known: HashMap<String, String> = self
            .db
            .prepare("SELECT cwd,place FROM folders")
            .and_then(|mut all| all.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .map_err(db_err)?;
        let new: Vec<_> = folders
            .into_iter()
            .filter(|(cwd, place)| known.get(*cwd).is_none_or(|known| known != place))
            .collect();
        if new.is_empty() {
            return Ok(true);
        }
        self.write(|tx| {
            let mut put = tx.prepare("INSERT OR REPLACE INTO folders VALUES(?,?)")?;
            new.iter().try_for_each(|new| put.execute(*new).map(|_| ()))
        })
    }

    /// The sessions in which `query` was said, the best or the newest first. Of two files of one
    /// session only the one written last counts, as in the list, also where it lacks the words.
    pub fn find(&self, query: &str, newest: bool) -> io::Result<Vec<Match>> {
        let order = if newest {
            "updated_ms DESC,score"
        } else {
            "score,updated_ms DESC"
        };
        let sql = format!(
            "WITH hits AS MATERIALIZED
               (SELECT rowid message,rank score FROM said WHERE said MATCH ?),
             best AS (SELECT message,min(score) score FROM hits GROUP BY message>>{PLACES})
             SELECT message,agent,session,coalesce(place,f.cwd)
               FROM best JOIN files f ON id=message>>{PLACES}
               LEFT JOIN folders ON folders.cwd=f.cwd
             WHERE id=(SELECT id FROM files WHERE agent=f.agent AND session=f.session {WRITTEN_LAST})
             ORDER BY {order},id"
        );
        self.db
            .prepare(&sql)
            .and_then(|mut found| {
                let hit = |r: &rusqlite::Row<'_>| {
                    Ok(Match {
                        message: r.get(0)?,
                        agent: r.get(1)?,
                        session: r.get(2)?,
                        place: r.get(3)?,
                    })
                };
                found.query_map([phrase(query)], hit)?.collect()
            })
            .map_err(db_err)
    }

    /// The session of a match with the place of `query` in it, as it is now: none if it went or
    /// lost these words since it was found.
    pub fn show(&self, found: &Match, query: &str) -> io::Result<Option<Shown>> {
        let file = format!(
            "SELECT id,path,cwd,about FROM files WHERE agent=? AND session=? {WRITTEN_LAST}"
        );
        let file: Option<(i64, String, String, String)> = self
            .db
            .query_row(&file, [&found.agent, &found.session], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()
            .map_err(db_err)?;
        let Some((id, path, cwd, about)) = file else {
            return Ok(None);
        };
        let phrase = phrase(query);
        let place = |from: i64, to: i64| -> io::Result<Option<(i64, String)>> {
            let sql = "SELECT rowid,substr(snippet(said,0,'','','…',18),1,1024) FROM said
                       WHERE said MATCH ? AND rowid>=? AND rowid<? LIMIT 1";
            let place = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?));
            (self.db.query_row(sql, params![phrase, from, to], place))
                .optional()
                .map_err(db_err)
        };
        let mut said = None;
        if found.message >> PLACES == id {
            said = place(found.message, found.message + 1)?;
        }
        if said.is_none() {
            said = place(id << PLACES, (id + 1) << PLACES)?;
        }
        Ok(said.map(|(message, text)| {
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            Shown {
                path,
                cwd,
                place: found.place.clone(),
                about,
                user: message & 1 == 1,
                excerpt: text.chars().take(320).collect(),
            }
        }))
    }
}

/// Whether words of what went are still on the disk, which only [`Outside::forget`] takes off.
fn marked(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row("PRAGMA user_version", [], |r| r.get(0))
}

/// Before text goes in this transaction, `size` with what went in it already: sees to its words.
fn taken_out(tx: &Transaction<'_>, size: u64) -> rusqlite::Result<()> {
    if size > LITTLE && !marked(tx)? {
        tx.execute_batch(
            "INSERT INTO said(said,rank) VALUES('secure-delete',0); PRAGMA user_version=1;",
        )?;
    }
    Ok(())
}

/// Hangul and accents in one character each, as they are typed. A name from a Mac's disk can have
/// them in parts, which are other letters to SQLite.
fn composed(text: String) -> String {
    if is_nfc(&text) {
        return text;
    }
    text.nfc().collect()
}

/// The user's words as FTS5 takes them, so that none of them is an operator. As long as the search
/// of the chats takes them.
fn phrase(query: &str) -> String {
    let query = composed(query.trim().chars().take(512).collect());
    format!("\"{}\"", query.replace('"', "\"\""))
}

/// `gone` counts the text that went.
fn add(tx: &Transaction<'_>, new: &Session, gone: &mut u64) -> rusqlite::Result<u64> {
    tx.execute(
        "INSERT INTO files(path,size,modified,agent,session,cwd,held,updated_ms,modified_ms,about,
           bytes,messages) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,0,0)
         ON CONFLICT(path) DO UPDATE SET size=?2,modified=?3",
        params![
            new.path,
            new.stamp.0,
            new.stamp.1,
            new.agent,
            new.session,
            new.cwd,
            new.held,
            new.updated_ms,
            new.modified_ms,
            new.about
        ],
    )?;
    let (id, bytes): (i64, u64) = tx.query_row(
        "SELECT id,bytes FROM files WHERE path=?",
        [&new.path],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let Some(said) = &new.said else {
        return Ok(bytes);
    };
    let base = id << PLACES;
    let said: Vec<(i64, &str)> = (said.iter().filter(|(_, text)| !text.is_empty()))
        .enumerate()
        .map(|(n, (user, text))| (base | (n as i64) << 1 | i64::from(*user), text.as_str()))
        .take(1 << (PLACES - 1))
        .collect();
    // An agent mostly adds to its files: what is here already stays.
    let mut same = 0;
    let mut kept = 0;
    let mut here = tx.prepare_cached("SELECT rowid,text FROM said WHERE rowid>=? AND rowid<?")?;
    let mut rows = here.query([base, base + (1 << PLACES)])?;
    while let Some(row) = rows.next()?
        && let Some((id, text)) = said.get(same)
        && row.get::<_, i64>(0)? == *id
        && row.get_ref(1)?.as_str()? == *text
    {
        same += 1;
        kept += text.len() as u64;
    }
    drop(rows);
    *gone += bytes - kept;
    taken_out(tx, *gone)?;
    tx.execute(
        "DELETE FROM said WHERE rowid>=? AND rowid<?",
        [base + ((same as i64) << 1), base + (1 << PLACES)],
    )?;
    let mut put = tx.prepare_cached("INSERT INTO said(rowid,text) VALUES(?,?)")?;
    for (id, text) in &said[same..] {
        put.execute(params![id, text])?;
    }
    let bytes = said.iter().map(|(_, text)| text.len() as u64).sum();
    tx.execute(
        "UPDATE files SET agent=?,session=?,cwd=?,held=?,updated_ms=?,modified_ms=?,about=?,
           bytes=?,messages=? WHERE id=?",
        params![
            new.agent,
            new.session,
            new.cwd,
            new.held,
            new.updated_ms,
            new.modified_ms,
            new.about,
            bytes,
            said.len(),
            id
        ],
    )?;
    Ok(bytes)
}

#[cfg(test)]
mod tests;
