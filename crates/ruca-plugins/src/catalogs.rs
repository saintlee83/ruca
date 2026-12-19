//! Offline Orca v2 catalogs. Only the operator chooses the catalog directory
//! or worker package. Catalog declarations grant no execution rights.
use super::*;
use std::sync::Mutex;
mod document;
use document::{Document, slug};

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}
fn selected(alias: &str) -> io::Result<()> {
    if !slug(alias) {
        return Err(invalid("Choose a lowercase plugin catalog alias"));
    }
    Ok(())
}
fn storage(store: &Store) -> io::Result<Connection> {
    let db = database(store.profile_dir())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS worker_catalogs(
        alias TEXT PRIMARY KEY,epoch TEXT NOT NULL UNIQUE,digest TEXT NOT NULL,
        document BLOB NOT NULL CHECK(length(document)<=1048576))",
    )
    .map_err(io::Error::other)?;
    Ok(db)
}
fn source(folder: &Path) -> io::Result<(PathBuf, Vec<u8>, Document)> {
    let (path, folder) = PluginFolder::open_worker(folder)?;
    let bytes = folder.catalog_bytes()?;
    let document = Document::parse(&bytes)?;
    Ok((path, bytes, document))
}

pub fn inspect(folder: &Path, offset: usize, limit: usize) -> io::Result<Value> {
    source(folder)?.2.page(offset, limit)
}

pub struct Offer {
    alias: String,
    path: PathBuf,
    digest: String,
    summary: Value,
    consumed: Mutex<bool>,
}
impl Offer {
    pub fn capture(alias: &str, folder: &Path, expected: &str) -> io::Result<Self> {
        selected(alias)?;
        let (path, _, doc) = source(folder)?;
        if doc.digest != expected {
            return Err(denied());
        }
        let mut summary = doc.summary();
        summary["catalog"] = alias.into();
        Ok(Self {
            alias: alias.to_owned(),
            path,
            digest: doc.digest,
            summary,
            consumed: Mutex::default(),
        })
    }
    pub fn summary(&self) -> Option<Value> {
        self.consumed
            .lock()
            .ok()
            .and_then(|used| (!*used).then(|| self.summary.clone()))
    }
    pub fn add(&self, store: &Store, approval: &str) -> io::Result<Pin> {
        let mut used = self.consumed.lock().map_err(|_| denied())?;
        if *used || approval != self.digest {
            return Err(denied());
        }
        let (path, raw, doc) = source(&self.path)?;
        if path != self.path || doc.digest != approval {
            return Err(denied());
        }
        let mut db = storage(store)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        let count=tx.execute("INSERT OR IGNORE INTO worker_catalogs(alias,epoch,digest,document)
            SELECT ?1,lower(hex(randomblob(16))),?2,?3 WHERE (SELECT count(*) FROM worker_catalogs)<64",
            params![self.alias,self.digest,raw]).map_err(io::Error::other)?;
        if count != 1 {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Catalog already exists or the profile has 64 catalogs",
            ));
        }
        let pin = Pin::read(&tx, &self.alias)?;
        tx.commit().map_err(io::Error::other)?;
        *used = true;
        Ok(pin)
    }
}

#[derive(Clone)]
pub struct Pin {
    alias: String,
    digest: String,
    epoch: String,
}
impl Pin {
    pub fn capture(store: &Store, alias: &str) -> io::Result<Self> {
        selected(alias)?;
        Self::read(&storage(store)?, alias)
    }
    fn read(db: &Connection, alias: &str) -> io::Result<Self> {
        db.query_row(
            "SELECT digest,epoch FROM worker_catalogs WHERE alias=?",
            [alias],
            |r| {
                Ok(Self {
                    alias: alias.to_owned(),
                    digest: r.get(0)?,
                    epoch: r.get(1)?,
                })
            },
        )
        .optional()
        .map_err(io::Error::other)?
        .ok_or_else(denied)
    }
    pub fn alias(&self) -> &str {
        &self.alias
    }
    pub fn fingerprint(&self) -> &str {
        &self.digest
    }
    fn verify(&self, db: &Connection) -> io::Result<Document> {
        let raw: Vec<u8> = db
            .query_row(
                "SELECT document FROM worker_catalogs WHERE alias=? AND digest=? AND epoch=?",
                params![self.alias, self.digest, self.epoch],
                |r| r.get(0),
            )
            .optional()
            .map_err(io::Error::other)?
            .ok_or_else(denied)?;
        let doc = Document::parse(&raw)?;
        if doc.digest != self.digest {
            return Err(denied());
        }
        Ok(doc)
    }
    pub fn page(&self, store: &Store, offset: usize, limit: usize) -> io::Result<Value> {
        let mut reply = self.verify(&storage(store)?)?.page(offset, limit)?;
        reply["catalog"] = self.alias.clone().into();
        Ok(reply)
    }
    pub fn summary(&self, store: &Store) -> io::Result<Value> {
        let mut reply = self.verify(&storage(store)?)?.summary();
        reply["catalog"] = self.alias.clone().into();
        Ok(reply)
    }
    pub fn remove(&self, store: &Store, approval: &str) -> io::Result<Value> {
        if approval != self.digest {
            return Err(denied());
        }
        let db = storage(store)?;
        if db
            .execute(
                "DELETE FROM worker_catalogs WHERE alias=? AND digest=? AND epoch=?",
                params![self.alias, self.digest, self.epoch],
            )
            .map_err(io::Error::other)?
            != 1
        {
            return Err(denied());
        }
        Ok(json!({"removed":self.alias}))
    }
}

pub fn list(store: &Store) -> io::Result<Value> {
    let db = storage(store)?;
    let tx = db.unchecked_transaction().map_err(io::Error::other)?;
    let mut q = tx
        .prepare("SELECT alias FROM worker_catalogs ORDER BY alias LIMIT 64")
        .map_err(io::Error::other)?;
    let mut out = Vec::new();
    for alias in q
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(io::Error::other)?
    {
        let alias = alias.map_err(io::Error::other)?;
        let mut row = Pin::read(&tx, &alias)?.verify(&tx)?.summary();
        row["catalog"] = alias.into();
        out.push(row);
    }
    Ok(json!({"catalogs":out}))
}

fn package_record(path: &Path) -> io::Result<Value> {
    let (_, folder) = PluginFolder::open_worker(path)?;
    let tree = folder.catalog_tree()?;
    let manifest = Manifest::parse(&tree.manifest)?;
    let id = plugin_key(&tree.manifest)?;
    let main = package::entry(&manifest.main, &tree.sources)?;
    engine::validate(main, &tree.sources)?;
    let fingerprint = package::snapshot_id(&tree.manifest.to_string(), &tree.sources);
    Ok(
        json!({"pluginKey":id,"version":manifest.version,"name":manifest.name,
        "contentHash":tree.hash,"approvalFingerprint":fingerprint,
        "files":tree.files,"bytes":tree.bytes}),
    )
}

/// Compute the identity of an unpacked package without importing it.
pub fn inspect_package(path: &Path) -> io::Result<Value> {
    package_record(path)
}

impl Pin {
    pub fn worker(&self, store: &Store, path: &Path) -> io::Result<Value> {
        let package = package_record(path)?;
        self.match_worker(&storage(store)?, &package)?;
        Ok(package)
    }
    fn match_worker(&self, db: &Connection, package: &Value) -> io::Result<()> {
        let doc = self.verify(db)?;
        let listed = doc
            .entries
            .iter()
            .find(|v| v["id"] == package["pluginKey"])
            .ok_or_else(denied)?;
        if !listed["releases"].as_array().is_some_and(|releases| {
            releases.iter().any(|r| {
                r["execution"] == "trusted-worker"
                    && r["version"] == package["version"]
                    && r["contentHash"] == package["contentHash"]
            })
        }) {
            return Err(denied());
        }
        Ok(())
    }
    pub(crate) fn verify_worker(
        &self,
        db: &Connection,
        path: &Path,
        id: &str,
        snapshot: &str,
    ) -> io::Result<()> {
        // Re-read all files, including non-code resources, and bind the same
        // catalog registration in the transaction that saves these modules.
        let package = package_record(path)?;
        if package["pluginKey"] != id || package["approvalFingerprint"] != snapshot {
            return Err(denied());
        }
        self.match_worker(db, &package)
    }
}
