//! Administrator-published local snapshots, scoped to the name and identity of one worktree.
mod document;
pub mod preview;
mod publisher;
pub use publisher::{Publication, PublicationAction, PublicationView};
mod public;
use base64::{Engine, engine::general_purpose::STANDARD};
pub use document::read_document;
pub use public::{LinkSelection, PublicDocument, PublicLink, PublicOrigin};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};
use uuid::Uuid;
pub const MAX_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_CHUNK: u32 = 64 * 1024;
const QUOTA: i64 = 128 * 1024 * 1024;
const COLS: &str = "slug,revision,filename,title,mime,bytes,created,updated";
fn bad(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
fn missing() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "No published artifact matches this selector",
    )
}
fn conflict() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Artifact revision or publication conflicts with the current version",
    )
}
fn sql(e: rusqlite::Error) -> io::Error {
    io::Error::other(e)
}
fn has_table(c: &Connection, name: &str) -> io::Result<bool> {
    let query = "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)";
    c.query_row(query, [name], |r| r.get(0)).map_err(sql)
}
#[cfg(unix)]
fn identity(f: &File) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let m = f.metadata()?;
    Ok(format!("{}:{}", m.dev(), m.ino()))
}
#[cfg(windows)]
fn identity(f: &File) -> io::Result<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(f.as_raw_handle() as _, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(format!(
        "{}:{}:{}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}
/// When the folder and its `.git` were made, in nanoseconds. Some disks do not say, or name a day
/// of 1970 or 1980. The folder alone could be the one of a copied disk, with another project in it.
fn born(folder: &File, worktree: &Path) -> Option<String> {
    let year_2000 = Duration::from_secs(946_684_800);
    let at = |entry: io::Result<std::fs::Metadata>| {
        let made = entry.and_then(|m| m.created()).ok()?;
        let at = made.duration_since(UNIX_EPOCH).ok()?;
        (at > year_2000).then_some(at.as_nanos())
    };
    let git = worktree.join(".git").symlink_metadata();
    Some(format!("{} {}", at(folder.metadata())?, at(git)?))
}
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    pub slug: String,
    pub revision: u64,
    pub file_name: String,
    pub title: Option<String>,
    pub content_type: String,
    pub byte_size: u64,
    pub created_at: String,
    pub updated_at: String,
}
fn metadata(row: &rusqlite::Row<'_>) -> rusqlite::Result<Metadata> {
    Ok(Metadata {
        slug: row.get(0)?,
        revision: row.get(1)?,
        file_name: row.get(2)?,
        title: row.get(3)?,
        content_type: row.get(4)?,
        byte_size: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub artifacts: Vec<Metadata>,
    pub next_cursor: Option<String>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Chunk {
    pub slug: String,
    pub revision: u64,
    pub offset: u64,
    pub byte_size: u64,
    pub data_base64: String,
    pub next_offset: Option<u64>,
}
pub struct Document<'a> {
    pub filename: &'a str,
    pub title: Option<&'a str>,
    pub mime: &'a str,
    pub content: &'a str,
}
impl Document<'_> {
    fn validate(&self) -> io::Result<()> {
        if self.content.is_empty() || self.content.len() > MAX_BYTES || self.content.contains('\0')
        {
            return Err(bad(
                "Expected nonempty UTF-8 HTML or Markdown of at most 10 MiB without NUL bytes",
            ));
        }
        if !matches!(self.mime, "text/html" | "text/markdown")
            || self.filename.is_empty()
            || self.filename.len() > 512
            || self
                .filename
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\'))
            || matches!(self.filename, "." | "..")
            || self
                .title
                .is_some_and(|s| s.len() > 512 || s.chars().any(char::is_control))
        {
            return Err(bad("Invalid document type, filename or title"));
        }
        Ok(())
    }
}
fn source_key(s: &str) -> io::Result<&str> {
    if s.trim().is_empty() || s.len() > 32768 || s.chars().any(char::is_control) {
        Err(bad("Invalid artifact source key"))
    } else {
        Ok(s)
    }
}
fn slug(s: &str) -> io::Result<&str> {
    if Uuid::parse_str(s).is_ok_and(|u| u.to_string() == s) {
        Ok(s)
    } else {
        Err(bad("Expected a canonical artifact UUID"))
    }
}
pub struct Artifacts {
    database: PathBuf,
    scope: Vec<u8>,
    directory: File,
    /// See [`born`].
    born: Option<String>,
    worktree: PathBuf,
}
impl Artifacts {
    pub fn at(profile: &Path, worktree: &Path) -> io::Result<Self> {
        let worktree = std::fs::canonicalize(worktree)?;
        let handle = same_file::Handle::from_path(&worktree)?;
        Self::with_directory(profile, &worktree, handle.as_file())
    }
    pub fn with_directory(profile: &Path, worktree: &Path, handle: &File) -> io::Result<Self> {
        // The path and object ID both participate so moving or replacing a worktree cannot inherit a share.
        let mut scope = identity(handle)?.into_bytes();
        scope.push(0);
        // CLI and host may use different Windows display prefixes. Both canonicalize before encoding.
        let worktree = std::fs::canonicalize(worktree)?;
        scope.extend_from_slice(worktree.as_os_str().as_encoded_bytes());
        let artifacts = Self {
            database: std::fs::canonicalize(profile)?.join("published-artifacts.sqlite3"),
            scope,
            directory: handle.try_clone()?,
            born: born(handle, &worktree),
            worktree,
        };
        artifacts.follow_disk()?;
        Ok(artifacts)
    }
    /// The number of a disk can change with each start of the computer, and the scope with it. What was
    /// published under another number belongs to this folder if its path, its own number and the
    /// times it and its `.git` were made are the same. Else nobody can tell, and it stays as it is.
    fn follow_disk(&self) -> io::Result<()> {
        // A database that cannot be read says so with the first request.
        let Ok((unknown, earlier)) = self.earlier() else {
            return Ok(());
        };
        if unknown {
            // An earlier Ruca kept no times. The next look tries again if this one cannot.
            let _ = self.writer();
        }
        if earlier.is_empty() {
            return Ok(());
        }
        let mut c = self.writer()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        for scope in earlier {
            // An earlier Ruca can have published the same source again since. The old one stays stored.
            for table in [
                "artifacts",
                "artifact_publish_items",
                "artifact_publish_history",
            ] {
                if has_table(&tx, table)? {
                    let set = format!("UPDATE OR IGNORE {table} SET scope=?1 WHERE scope=?2");
                    tx.execute(&set, params![self.scope, scope]).map_err(sql)?;
                }
            }
            tx.execute("DELETE FROM artifact_folders WHERE scope=?1", [scope])
                .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }
    /// Whether this folder has artifacts but its times are not kept, and the scopes it had before.
    fn earlier(&self) -> io::Result<(bool, Vec<Vec<u8>>)> {
        let (Some(born), Some(c)) = (&self.born, self.reader()?) else {
            return Ok((false, vec![]));
        };
        let ask = |query: &str| -> io::Result<bool> {
            c.query_row(query, [&self.scope], |r| r.get(0)).map_err(sql)
        };
        let published = "SELECT EXISTS(SELECT 1 FROM artifacts WHERE scope=?1)";
        if !has_table(&c, "artifact_folders")? {
            return Ok((ask(published)?, vec![]));
        }
        let kept = "SELECT born FROM artifact_folders WHERE scope=?1";
        let kept: Option<String> = c
            .query_row(kept, [&self.scope], |r| r.get(0))
            .optional()
            .map_err(sql)?;
        if kept.as_ref().is_some_and(|kept| kept != born) {
            // Another folder had this scope: it would get what is this one's when it comes back.
            return Ok((false, vec![]));
        }
        let unknown = kept.is_none() && ask(published)?;
        // All but the number of the disk, which comes first.
        let own = |scope: &[u8]| {
            let at = scope.iter().position(|b| *b == b':');
            at.map(|at| scope[at..].to_owned())
        };
        let mut earlier = c
            .prepare("SELECT scope FROM artifact_folders WHERE born=?1 AND scope<>?2")
            .map_err(sql)?
            .query_map(params![born, self.scope], |r| r.get(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<Vec<u8>>>>()
            .map_err(sql)?;
        earlier.retain(|scope| own(scope) == own(&self.scope));
        Ok((unknown, earlier))
    }
    fn reader(&self) -> io::Result<Option<Connection>> {
        self.reader_with_timeout(Duration::from_secs(5))
    }
    fn reader_with_timeout(&self, wait: Duration) -> io::Result<Option<Connection>> {
        if !self.database.try_exists()? {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(
            &self.database,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(sql)?;
        conn.busy_timeout(wait).map_err(sql)?;
        let ready = has_table(&conn, "artifacts")?;
        Ok(ready.then_some(conn))
    }
    fn writer(&self) -> io::Result<Connection> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&self.database) {
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        let conn = Connection::open_with_flags(
            &self.database,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(sql)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(sql)?;
        conn.execute_batch("PRAGMA trusted_schema=OFF;CREATE TABLE IF NOT EXISTS artifacts(scope BLOB NOT NULL,slug TEXT NOT NULL PRIMARY KEY,source TEXT,revision INTEGER NOT NULL,filename TEXT NOT NULL,title TEXT,mime TEXT NOT NULL,content BLOB,bytes INTEGER NOT NULL,created TEXT NOT NULL,updated TEXT NOT NULL,UNIQUE(scope,source));CREATE INDEX IF NOT EXISTS artifact_listing ON artifacts(scope,slug) WHERE source IS NOT NULL;").map_err(sql)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS artifact_public_links (
            slug TEXT PRIMARY KEY, token TEXT NOT NULL UNIQUE, origin TEXT NOT NULL,
            registration TEXT NOT NULL, expires_ms INTEGER NOT NULL
        );
            CREATE TABLE IF NOT EXISTS artifact_folders(scope BLOB PRIMARY KEY,born TEXT NOT NULL)",
        )
        .map_err(sql)?;
        // Nothing is found again from a scope that two folders had, or one whose times nobody knows.
        conn.execute(
            "INSERT INTO artifact_folders VALUES(?1,COALESCE(?2,''))
             ON CONFLICT(scope) DO UPDATE SET born='' WHERE born<>excluded.born",
            params![self.scope, self.born],
        )
        .map_err(sql)?;
        Ok(conn)
    }
    fn get(&self, c: &Connection, id: &str) -> io::Result<Metadata> {
        c.query_row(
            &format!(
                "SELECT {COLS} FROM artifacts WHERE scope=?1 AND slug=?2 AND source IS NOT NULL"
            ),
            params![self.scope, slug(id)?],
            metadata,
        )
        .optional()
        .map_err(sql)?
        .ok_or_else(missing)
    }
    /// Recheck published revisions after the host has finished its workspace
    /// checks. Never queue behind a writer while holding the project catalog.
    pub fn confirm_revisions<'a>(
        &self,
        expected: impl IntoIterator<Item = (&'a str, u64)>,
    ) -> io::Result<()> {
        let mut expected = expected.into_iter().peekable();
        if expected.peek().is_none() {
            return Ok(());
        }
        let mut db = self
            .reader_with_timeout(Duration::ZERO)?
            .ok_or_else(missing)?;
        let tx = db.transaction().map_err(sql)?;
        let mut query = tx
            .prepare(
                "SELECT revision FROM artifacts WHERE scope=?1 AND slug=?2 AND source IS NOT NULL",
            )
            .map_err(sql)?;
        for (id, revision) in expected {
            let found: u64 = query
                .query_row(params![self.scope, slug(id)?], |r| r.get(0))
                .optional()
                .map_err(sql)?
                .ok_or_else(missing)?;
            if found != revision {
                return Err(conflict());
            }
        }
        Ok(())
    }
    pub fn show(&self, id: &str) -> io::Result<Metadata> {
        self.get(&self.reader()?.ok_or_else(missing)?, id)
    }
    pub fn lookup(&self, key: &str) -> io::Result<Metadata> {
        let c = self.reader()?.ok_or_else(missing)?;
        c.query_row(
            &format!("SELECT {COLS} FROM artifacts WHERE scope=?1 AND source=?2"),
            params![self.scope, source_key(key)?],
            metadata,
        )
        .optional()
        .map_err(sql)?
        .ok_or_else(missing)
    }
    pub fn list(&self, cursor: Option<&str>, limit: u32) -> io::Result<Page> {
        if !(1..=100).contains(&limit) {
            return Err(bad("Page size must be 1 to 100"));
        }
        let after = cursor.map(slug).transpose()?.unwrap_or("");
        let mut page = Page {
            artifacts: Vec::new(),
            next_cursor: None,
        };
        let Some(c) = self.reader()? else {
            return Ok(page);
        };
        let mut q=c.prepare(&format!("SELECT {COLS} FROM artifacts WHERE scope=?1 AND slug>?2 AND source IS NOT NULL ORDER BY slug LIMIT ?3")).map_err(sql)?;
        page.artifacts = q
            .query_map(params![self.scope, after, limit + 1], metadata)
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        if page.artifacts.len() > limit as usize {
            page.artifacts.pop();
            page.next_cursor = page.artifacts.last().map(|r| r.slug.clone());
        }
        Ok(page)
    }
    fn equal(&self, c: &Connection, id: &str, doc: &Document<'_>) -> io::Result<bool> {
        c.query_row("SELECT filename=?3 AND title IS ?4 AND mime=?5 AND content=?6 FROM artifacts WHERE scope=?1 AND slug=?2 AND source IS NOT NULL",params![self.scope,id,doc.filename,doc.title,doc.mime,doc.content.as_bytes()],|r|r.get(0)).map_err(sql)
    }
    fn quota(&self, c: &Connection, size: usize, old: Option<u64>) -> io::Result<()> {
        let (n,total):(i64,i64)=c.query_row("SELECT COUNT(*),COALESCE(SUM(bytes),0) FROM artifacts WHERE scope=?1 AND source IS NOT NULL",[&self.scope],|r|Ok((r.get(0)?,r.get(1)?))).map_err(sql)?;
        if old.is_none() && n >= 256 || total - old.unwrap_or(0) as i64 + size as i64 > QUOTA {
            return Err(bad(
                "This worktree exceeds its 256-document or 128 MiB publication limit",
            ));
        }
        Ok(())
    }
    pub fn publish(&self, key: &str, doc: &Document<'_>) -> io::Result<Metadata> {
        let mut c = self.writer()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let result = self.publish_in(&tx, key, doc)?;
        tx.commit().map_err(sql)?;
        Ok(result)
    }
    fn publish_in(&self, tx: &Connection, key: &str, doc: &Document<'_>) -> io::Result<Metadata> {
        let key = source_key(key)?;
        doc.validate()?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT slug FROM artifacts WHERE scope=?1 AND source=?2",
                params![self.scope, key],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        let id = if let Some(id) = existing {
            if !self.equal(tx, &id, doc)? {
                return Err(conflict());
            }
            id
        } else {
            self.quota(tx, doc.content.len(), None)?;
            let id = Uuid::new_v4().to_string();
            tx.execute("INSERT INTO artifacts(scope,slug,source,revision,filename,title,mime,content,bytes,created,updated) VALUES(?1,?2,?3,1,?4,?5,?6,?7,?8,strftime('%Y-%m-%dT%H:%M:%fZ','now'),strftime('%Y-%m-%dT%H:%M:%fZ','now'))",params![self.scope,id,key,doc.filename,doc.title,doc.mime,doc.content.as_bytes(),doc.content.len()]).map_err(sql)?;
            id
        };
        self.get(tx, &id)
    }
    pub fn update(&self, id: &str, expected: u64, doc: &Document<'_>) -> io::Result<Metadata> {
        let mut c = self.writer()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let result = self.update_in(&tx, id, expected, doc)?;
        tx.commit().map_err(sql)?;
        Ok(result)
    }
    fn update_in(
        &self,
        tx: &Connection,
        id: &str,
        expected: u64,
        doc: &Document<'_>,
    ) -> io::Result<Metadata> {
        if expected == 0 {
            return Err(bad("Expected a positive artifact revision"));
        }
        doc.validate()?;
        let old = self.get(tx, id)?;
        let doc = Document {
            title: doc.title.or(old.title.as_deref()),
            ..*doc
        };
        let equal = self.equal(tx, id, &doc)?;
        if old.revision != expected && !(equal && old.revision.checked_sub(1) == Some(expected)) {
            return Err(conflict());
        }
        if !equal {
            self.quota(tx, doc.content.len(), Some(old.byte_size))?;
            tx.execute("UPDATE artifacts SET revision=revision+1,filename=?3,title=?4,mime=?5,content=?6,bytes=?7,updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE scope=?1 AND slug=?2",params![self.scope,id,doc.filename,doc.title,doc.mime,doc.content.as_bytes(),doc.content.len()]).map_err(sql)?;
        }
        self.get(tx, id)
    }
    pub fn unpublish(&self, id: &str, expected: u64) -> io::Result<()> {
        let mut c = self.writer()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        self.unpublish_in(&tx, id, expected)?;
        tx.commit().map_err(sql)
    }
    fn unpublish_in(&self, tx: &Connection, id: &str, expected: u64) -> io::Result<()> {
        if expected == 0 {
            return Err(bad("Expected a positive artifact revision"));
        }
        slug(id)?;
        let state: Option<(u64, bool)> = tx
            .query_row(
                "SELECT revision,source IS NULL FROM artifacts WHERE scope=?1 AND slug=?2",
                params![self.scope, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        match state {
            Some((rev, false)) if rev == expected => {
                tx.execute("UPDATE artifacts SET source=NULL,revision=revision+1,filename='',title=NULL,mime='',content=NULL,bytes=0,updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE scope=?1 AND slug=?2",params![self.scope,id]).map_err(sql)?;
            }
            Some((rev, true)) if rev.checked_sub(1) == Some(expected) => (),
            Some(_) => return Err(conflict()),
            None => return Err(missing()),
        }
        tx.execute("DELETE FROM artifact_public_links WHERE slug=?1", [id])
            .map_err(sql)?;
        Ok(())
    }
    pub fn read(&self, id: &str, revision: u64, offset: u64, limit: u32) -> io::Result<Chunk> {
        if revision == 0 || offset > MAX_BYTES as u64 || !(1..=MAX_CHUNK).contains(&limit) {
            return Err(bad(
                "Supply a positive revision and a byte range up to 64 KiB",
            ));
        }
        let c = self.reader()?.ok_or_else(missing)?;
        // Version, live membership and bytes are read in one SQLite statement.
        let (actual,size,data):(u64,u64,Vec<u8>)=c.query_row("SELECT revision,bytes,substr(content,?3,?4) FROM artifacts WHERE scope=?1 AND slug=?2 AND source IS NOT NULL",params![self.scope,slug(id)?,offset+1,limit],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(sql)?.ok_or_else(missing)?;
        if actual != revision {
            return Err(conflict());
        }
        if offset > size {
            return Err(bad("Artifact offset exceeds its length"));
        }
        let end = offset + data.len() as u64;
        Ok(Chunk {
            slug: id.to_owned(),
            revision,
            offset,
            byte_size: size,
            data_base64: STANDARD.encode(data),
            next_offset: (end < size).then_some(end),
        })
    }
}
