//! The messages of this profile that are not sent yet, with what is attached to them. No connection,
//! tables or migrations are shared with chat history. Versions keep a stale editor from replacing
//! what another window wrote.
//!
//! An earlier Ruca knows the table `drafts` without its last column, and nothing of `attached`. It
//! marks a sent draft by a row without a body. The triggers take what was attached along then, and
//! also when it deletes a row.

use super::{Key, MAX_BYTES, Piece, Uuid};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) const DIRECTORY: &str = "chat-drafts";
pub(super) const FILE: &str = "text.sqlite3";
const DAY: i64 = 24 * 60 * 60;
const KEEP: i64 = 30 * DAY;
pub(super) const MAX_ROWS: i64 = 128;
/// What the attachments of all drafts together may take. Tests fill less.
const MAX_ATTACHED: i64 = if cfg!(test) { 1 << 20 } else { 256 << 20 };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    Unavailable,
    Changed,
    Disabled,
    /// There are as many drafts as are kept.
    Full,
}
type Result<T> = std::result::Result<T, Error>;
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Unavailable
    }
}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Unavailable
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn verify(dir: &Dir, file: &str) -> std::io::Result<()> {
    // Closing an unrelated descriptor can release SQLite's POSIX locks.
    #[cfg(unix)]
    let meta = dir.symlink_metadata(file)?;
    // On Windows link counts are only available via handle metadata.
    #[cfg(windows)]
    let meta = dir
        .open_with(
            file,
            OpenOptions::new().read(true).follow(FollowSymlinks::No),
        )?
        .metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        // SAFETY: geteuid has no arguments or preconditions.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

fn open(profile: &Path) -> Result<Connection> {
    let path = ruca_sessions::owner_directory(&profile.join(DIRECTORY))?;
    let dir = Dir::open_ambient_dir(&path, cap_std::ambient_authority())?;
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if let Err(e) = dir.open_with(FILE, &options)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(Error::Unavailable);
    }
    verify(&dir, FILE)?;
    for suffix in ["-journal", "-wal", "-shm"] {
        if let Err(e) = verify(&dir, &format!("{FILE}{suffix}"))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(Error::Unavailable);
        }
    }
    let db = Connection::open_with_flags(
        path.join(FILE),
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    // Only the worker waits.
    db.busy_timeout(Duration::from_secs(if cfg!(test) { 1 } else { 5 }))?;
    db.execute_batch("PRAGMA trusted_schema=OFF;
        PRAGMA temp_store=MEMORY;
        PRAGMA secure_delete=ON;
        CREATE TABLE IF NOT EXISTS consent(id INTEGER PRIMARY KEY CHECK(id=1), epoch TEXT);
        CREATE TABLE IF NOT EXISTS drafts(
          scope BLOB PRIMARY KEY NOT NULL, version TEXT NOT NULL, modified INTEGER NOT NULL, body TEXT
        );
        CREATE TABLE IF NOT EXISTS attached(
          scope BLOB NOT NULL, id TEXT NOT NULL, place INTEGER NOT NULL, about TEXT NOT NULL, bytes BLOB,
          PRIMARY KEY(scope,id)
        );
        CREATE TRIGGER IF NOT EXISTS attached_sent AFTER INSERT ON drafts WHEN NEW.body IS NULL
        BEGIN DELETE FROM attached WHERE scope=NEW.scope; END;
        CREATE TRIGGER IF NOT EXISTS attached_gone AFTER DELETE ON drafts
        BEGIN DELETE FROM attached WHERE scope=OLD.scope; END;")?;
    let known = "SELECT count(*) FROM pragma_table_info('drafts') WHERE name='draft'";
    if db.query_row(known, [], |r| r.get::<_, i64>(0))? == 0
        && let Err(error) = db.execute_batch("ALTER TABLE drafts ADD COLUMN draft TEXT")
        // Another window was first.
        && db.query_row(known, [], |r| r.get::<_, i64>(0))? == 0
    {
        return Err(error.into());
    }
    Ok(db)
}

pub(super) struct Database {
    db: Connection,
    epoch: String,
}

/// A message that is not sent, as it is kept.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Draft {
    /// What it goes by when it is sent.
    pub id: Uuid,
    pub text: String,
    pub pieces: Vec<Piece>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Snapshot {
    pub version: Option<String>,
    pub draft: Option<Draft>,
}

/// What became of a change: the version it made, and whether there was no room for all that is
/// attached.
#[derive(Debug, PartialEq)]
pub(super) struct Saved {
    pub version: Option<String>,
    pub left_out: bool,
}

/// The file is still on disk. Rebase relative to the verified root and
/// ask how to send it again, without carrying a previous permission.
fn move_references(
    tx: &rusqlite::Transaction<'_>,
    key: &[u8],
    from: &Path,
    to: &Path,
) -> std::io::Result<()> {
    use std::io::Error;
    let rows = tx
        .prepare("SELECT id, about FROM attached WHERE scope=? AND bytes IS NULL")
        .map_err(Error::other)?
        .query_map([key], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(Error::other)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Error::other)?;
    for (id, json) in rows {
        let Ok(super::About::File { path, .. }) = serde_json::from_str(&json) else {
            continue;
        };
        let Ok(relative) = ruca_workspace::simplified_path(Path::new(&path)).strip_prefix(from)
        else {
            continue;
        };
        if relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|p| matches!(p, std::path::Component::Normal(_)))
        {
            return Err(Error::other(
                "Review the file paths attached to the draft before reconnecting.",
            ));
        }
        let new_path = to.join(relative);
        let about = super::About::File {
            path: new_path.display().to_string(),
            way: None,
        };
        if crate::unsaved_files::secret(&new_path) || about.piece(Uuid::nil(), None).tells() {
            return Err(Error::other(
                "A saved attachment would move into a private location. Review the draft first.",
            ));
        }
        tx.execute(
            "UPDATE attached SET about=?1 WHERE scope=?2 AND id=?3",
            params![serde_json::to_string(&about)?, key, id],
        )
        .map_err(Error::other)?;
    }
    Ok(())
}

/// Move draft slots and attachments in one transaction, never copying bodies
/// into a request or silently merging them with other writing at the new path.
pub(crate) fn reconnect_drafts<T>(
    profile: &Path,
    paths: &[ruca_workspace::reconnect::WorkspaceMove],
    tabs: &[(usize, Uuid)],
    chats: &[ruca_sessions::chat::reconnect::Chat],
    recovering: bool,
    transfer: impl FnOnce(&[(Vec<u8>, String)]) -> std::io::Result<T>,
) -> std::io::Result<T> {
    use std::io::Error;
    let busy = || Error::other("Close other windows using saved drafts and try again.");
    let file = profile.join(DIRECTORY).join(FILE);
    if !file.try_exists()? {
        return transfer(&[]);
    }
    let mut db = open(profile).map_err(|_| busy())?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| busy())?;
    match Database::epoch(&tx) {
        Err(self::Error::Disabled) => return transfer(&[]),
        Err(_) => return Err(busy()),
        Ok(_) => (),
    }
    // The desktop normally uses the catalog spelling, even when a tab
    // was originally opened from Agents with a Windows verbatim prefix.
    let mut pairs = std::collections::BTreeMap::new();
    let mut record = |index: usize, id, tab, account: Option<&str>| {
        let pair = &paths[index];
        let scope = |dir: &Path| Key::new(dir, id, tab, account).0;
        pairs.insert(
            scope(pair.new_path()),
            (scope(&pair.to), scope(pair.old()), scope(&pair.from)),
        );
    };
    for i in 0..paths.len() {
        record(i, None, None, None);
    }
    for &(i, tab) in tabs {
        record(i, None, Some(tab), None);
    }
    for chat in chats {
        for account in [None, chat.account.as_deref()] {
            record(chat.workspace, Some(chat.id), None, account);
            record(chat.workspace, None, Some(chat.id), account);
        }
    }
    let mut versions = Vec::new();
    let conflict = || Error::other("The destination already has saved chat text.");
    for (new, (other_new, old, other_old)) in pairs {
        let version = |key: &[u8]| {
            tx.query_row("SELECT version FROM drafts WHERE scope=?", [key], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(|_| busy())
        };
        if new != other_new && version(&other_new)?.is_some() {
            return Err(conflict());
        }
        let mut source = version(&old)?.map(|v| (old, v));
        if old != other_old
            && let Some(v) = version(&other_old)?
        {
            if source.is_some() {
                return Err(conflict());
            }
            source = Some((other_old, v));
        }
        if let Some(v) = version(&new)? {
            if source.is_some() || !recovering {
                return Err(conflict());
            }
            versions.push((new.to_vec(), v));
        } else if let Some((old, v)) = source {
            for sql in [
                "UPDATE drafts SET scope=?2 WHERE scope=?1",
                "UPDATE attached SET scope=?2 WHERE scope=?1",
            ] {
                tx.execute(sql, params![old.as_slice(), new.as_slice()])
                    .map_err(|_| busy())?;
            }
            move_references(&tx, &new, paths[0].old(), paths[0].new_path())?;
            versions.push((new.to_vec(), v));
        }
    }
    let result = transfer(&versions)?;
    tx.commit().map_err(|_| busy())?;
    Ok(result)
}

impl Database {
    pub fn start(profile: &Path, explicit: bool) -> Result<Self> {
        let mut db = open(profile)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let token = Uuid::new_v4().to_string();
        tx.execute("INSERT OR IGNORE INTO consent VALUES(1,?)", [&token])?;
        if explicit {
            tx.execute(
                "UPDATE consent SET epoch=? WHERE id=1 AND epoch IS NULL",
                [&token],
            )?;
        }
        let epoch = Self::epoch(&tx)?;
        let at = now();
        // A clock that was set back must not make a draft old.
        tx.execute("UPDATE drafts SET modified=?1 WHERE modified>?1", [at])?;
        tx.execute(
            "DELETE FROM drafts WHERE modified<? OR body IS NULL",
            [at - KEEP],
        )?;
        tx.execute(
            "DELETE FROM attached WHERE scope NOT IN (SELECT scope FROM drafts)",
            [],
        )?;
        tx.commit()?;
        // What was deleted is overwritten, but the file keeps its size.
        let free = "SELECT freelist_count*page_size FROM pragma_freelist_count,pragma_page_size";
        if db.query_row(free, [], |r| r.get::<_, i64>(0))? > MAX_ATTACHED / 8 {
            let _ = db.execute_batch("VACUUM");
        }
        Ok(Self { db, epoch })
    }

    fn epoch(db: &Connection) -> Result<String> {
        db.query_row("SELECT epoch FROM consent WHERE id=1", [], |r| {
            r.get::<_, Option<String>>(0)
        })?
        .ok_or(Error::Disabled)
    }

    /// The draft of `key`, which from now on is kept for as long as one written today.
    pub fn read(&mut self, key: Key) -> Result<Snapshot> {
        let tx = self.db.transaction()?;
        if Self::epoch(&tx)? != self.epoch {
            return Err(Error::Disabled);
        }
        let scope = key.0.as_slice();
        let row: Option<(String, Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT version,body,draft FROM drafts WHERE scope=?",
                [scope],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let (version, body, id) = match row {
            Some((version, body, id)) => (Some(version), body, id),
            None => (None, None, None),
        };
        let draft = match body {
            Some(text) => {
                let mut pieces =
                    tx.prepare("SELECT id,about,bytes FROM attached WHERE scope=? ORDER BY place")?;
                let pieces = pieces.query_map([scope], |r| {
                    let id: String = r.get(0)?;
                    Ok(Piece {
                        id: id.parse().map_err(|_| rusqlite::Error::InvalidQuery)?,
                        about: r.get(1)?,
                        bytes: r.get::<_, Option<Vec<u8>>>(2)?.map(Into::into),
                    })
                })?;
                // An earlier Ruca gives none, and a version is as good a name.
                let id = id.or(version.clone()).and_then(|id| id.parse().ok());
                Some(Draft {
                    id: id.unwrap_or_else(Uuid::new_v4),
                    text,
                    pieces: pieces.collect::<rusqlite::Result<_>>()?,
                })
            }
            None => None,
        };
        tx.commit()?;
        if draft.is_some() {
            // It is there to be read also where nothing can be written.
            let _ = self.stays([key]);
        }
        Ok(Snapshot { version, draft })
    }

    /// Drafts that are in use do not get old. Written at most once a day.
    pub fn stays(&mut self, keys: impl IntoIterator<Item = Key>) -> Result<()> {
        let tx = self.db.transaction()?;
        let at = now();
        for key in keys {
            tx.execute(
                "UPDATE drafts SET modified=? WHERE scope=? AND modified<?",
                params![at, key.0.as_slice(), at - DAY],
            )?;
        }
        Ok(tx.commit()?)
    }

    /// Deletes the draft of a chat that is gone.
    pub fn forget(&self, key: Key) -> Result<()> {
        let scope = key.0.as_slice();
        self.db
            .execute("DELETE FROM drafts WHERE scope=?", [scope])?;
        Ok(())
    }

    /// Replaces what `expected` is the version of. Where nothing is kept any more, because another
    /// editor sent or emptied it, there is nothing to replace.
    pub fn change(
        &mut self,
        key: Key,
        expected: Option<&str>,
        draft: Option<&Draft>,
    ) -> Result<Saved> {
        self.change_from(key, expected, draft, &[])
    }

    /// The same for words that were kept in other places until now, each with its version. What is
    /// attached comes along, so that it needs no room for a second copy.
    pub fn change_from(
        &mut self,
        key: Key,
        expected: Option<&str>,
        draft: Option<&Draft>,
        places: &[(Key, Option<String>)],
    ) -> Result<Saved> {
        if draft.is_some_and(|draft| draft.text.len() > MAX_BYTES) {
            return Err(Error::Unavailable);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if Self::epoch(&tx)? != self.epoch {
            return Err(Error::Disabled);
        }
        let scope = key.0.as_slice();
        let there: Option<String> = tx
            .query_row(
                "SELECT version FROM drafts WHERE scope=? AND body IS NOT NULL",
                [scope],
                |r| r.get(0),
            )
            .optional()?;
        if there.is_some() && there.as_deref() != expected {
            return Err(Error::Changed);
        }
        for (from, version) in places {
            let from = from.0.as_slice();
            let own =
                "SELECT count(*) FROM drafts WHERE scope=? AND version=? AND body IS NOT NULL";
            if tx.query_row(own, params![from, version], |r| r.get::<_, i64>(0))? == 0 {
                continue;
            }
            if draft.is_some() {
                let along = "UPDATE OR IGNORE attached SET scope=? WHERE scope=?";
                tx.execute(along, [scope, from])?;
            }
            tx.execute("DELETE FROM drafts WHERE scope=?", [from])?;
        }
        let Some(draft) = draft else {
            tx.execute("DELETE FROM drafts WHERE scope=?", [scope])?;
            tx.commit()?;
            return Ok(Saved {
                version: None,
                left_out: false,
            });
        };
        // New chats without words never take the room of words.
        const OTHERS: &str =
            "SELECT count(*) FROM drafts d WHERE body IS NOT NULL AND (?1 OR body<>''
             OR EXISTS(SELECT 1 FROM attached WHERE scope=d.scope AND about<>?2 AND id<>?3))";
        let others = params![
            super::wordless(&draft.text, &draft.pieces),
            super::BOT,
            Uuid::nil().to_string()
        ];
        if there.is_none() && tx.query_row(OTHERS, others, |r| r.get::<_, i64>(0))? >= MAX_ROWS {
            return Err(Error::Full);
        }
        let version = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT OR REPLACE INTO drafts(scope,version,modified,body,draft) VALUES(?,?,?,?,?)",
            params![scope, &version, now(), &draft.text, draft.id.to_string()],
        )?;
        let left_out = Self::attach(&tx, scope, &draft.pieces)?;
        tx.commit()?;
        Ok(Saved {
            version: Some(version),
            left_out,
        })
    }

    /// Writes only what is new: what a piece has as bytes never changes. True if one is left out.
    fn attach(tx: &Connection, scope: &[u8], pieces: &[Piece]) -> Result<bool> {
        let ids: Vec<_> = pieces.iter().map(|piece| piece.id.to_string()).collect();
        tx.execute(
            "DELETE FROM attached WHERE scope=? AND id NOT IN (SELECT value FROM json_each(?))",
            params![scope, serde_json::to_string(&ids).unwrap_or_default()],
        )?;
        let taken = "SELECT coalesce(sum(length(bytes)),0) FROM attached";
        let mut room = MAX_ATTACHED - tx.query_row(taken, [], |r| r.get::<_, i64>(0))?;
        let mut left_out = false;
        for (place, (piece, id)) in pieces.iter().zip(&ids).enumerate() {
            if piece.tells() {
                tx.execute(
                    "DELETE FROM attached WHERE scope=? AND id=?",
                    params![scope, id],
                )?;
                left_out = true;
                continue;
            }
            let known = tx.execute(
                "UPDATE attached SET place=?,about=? WHERE scope=? AND id=?",
                params![place as i64, piece.about, scope, id],
            )?;
            if known == 1 {
                continue;
            }
            let bytes = piece.bytes.as_deref();
            let size = bytes.map_or(0, <[u8]>::len) as i64;
            if size > room || piece.private() {
                left_out = true;
                continue;
            }
            room -= size;
            tx.execute(
                "INSERT INTO attached(scope,id,place,about,bytes) VALUES(?,?,?,?,?)",
                params![scope, id, place as i64, piece.about, bytes],
            )?;
        }
        Ok(left_out)
    }

    /// Turning this setting off also revokes every older writer's epoch.
    pub fn erase(profile: &Path) -> Result<()> {
        let mut db = open(profile)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("DELETE FROM drafts; DELETE FROM attached;")?;
        tx.execute("INSERT OR REPLACE INTO consent VALUES(1,NULL)", [])?;
        tx.commit()?;
        let _ = db.execute_batch("VACUUM");
        Ok(())
    }
}

#[cfg(test)]
mod tests;
