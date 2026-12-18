//! Installation sources are chosen by the owner, with explicit consent for
//! their exact contents. The client never supplies paths or program bytes.
use super::{Worker, denied};
use crate::{Kind, Store, database, install, invalid, lifecycle};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};

pub struct Candidate {
    path: PathBuf,
    catalog: Option<crate::catalogs::Pin>,
    key: String,
    expected: String,
    installed: Option<Worker>,
    metadata: Value,
    applied: std::sync::Mutex<bool>,
}
impl Candidate {
    pub fn new_install(path: &Path, expected: &str) -> io::Result<Self> {
        Self::open(path, expected, None)
    }
    pub fn from_catalog(
        store: &Store,
        alias: &str,
        folder: &Path,
        expected: &str,
    ) -> io::Result<Self> {
        let pin = crate::catalogs::Pin::capture(store, alias)?;
        let package = pin.worker(store, folder)?;
        if package["approvalFingerprint"] != expected {
            return Err(denied());
        }
        let mut candidate = Self::new_install(folder, expected)?;
        candidate.metadata["catalog"] = alias.into();
        candidate.metadata["contentHash"] = package["contentHash"].clone();
        candidate.catalog = Some(pin);
        Ok(candidate)
    }
    pub fn update(store: &Store, key: &str, installed: &str, expected: &str) -> io::Result<Self> {
        let current = Worker::capture(store, key)?;
        if current.fingerprint() != installed || installed == expected {
            return Err(denied());
        }
        let db = database(store.profile_dir())?;
        let origin: String = db
            .query_row("SELECT origin FROM workers WHERE id=?", [key], |r| r.get(0))
            .map_err(io::Error::other)?;
        Self::open(Path::new(&origin), expected, Some(current))
    }
    fn open(path: &Path, expected: &str, installed: Option<Worker>) -> io::Result<Self> {
        let (path, _) = ruca_workspace::plugin::PluginFolder::open_worker(path)?;
        let meta = lifecycle::inspect_folder(&path, Some(Kind::Worker))?;
        let key = meta["pluginKey"].as_str().ok_or_else(denied)?.to_owned();
        if meta["approvalFingerprint"] != expected
            || installed.as_ref().is_some_and(|pin| pin.id != key)
        {
            return Err(denied());
        }
        let metadata = json!({"pluginKey":key,"name":meta["name"],"version":meta["version"],
            "approvalFingerprint":expected,"update":installed.is_some(),"enabledAfterInstall":false});
        Ok(Self {
            catalog: None,
            path,
            key,
            expected: expected.into(),
            installed,
            metadata,
            applied: Default::default(),
        })
    }
    pub fn id(&self) -> &str {
        &self.key
    }
    pub fn metadata(&self) -> Option<&Value> {
        self.applied
            .lock()
            .ok()
            .and_then(|applied| (!*applied).then_some(&self.metadata))
    }
    pub fn refresh(&self, store: &Store) -> io::Result<Value> {
        let used = self.applied.lock().map_err(|_| denied())?;
        if *used {
            return Err(denied());
        }
        let meta = lifecycle::inspect_folder(&self.path, Some(Kind::Worker))?;
        let db = database(store.profile_dir())?;
        let tx = db.unchecked_transaction().map_err(io::Error::other)?;
        self.verify(
            &tx,
            &self.path,
            meta["pluginKey"].as_str().ok_or_else(denied)?,
            meta["approvalFingerprint"].as_str().ok_or_else(denied)?,
        )?;
        Ok(self.metadata.clone())
    }
    pub fn apply(&self, store: &Store, update: bool, approval: &str) -> io::Result<Value> {
        if self.installed.is_some() != update || approval != self.expected {
            return Err(denied());
        }
        let mut used = self.applied.lock().map_err(|_| denied())?;
        if *used {
            return Err(denied());
        }
        let mut db = database(store.profile_dir())?;
        let mut reply = install(&mut db, &self.path, None, true, Some(self))?;
        *used = true;
        reply["enabled"] = false.into();
        Ok(reply)
    }
    pub(crate) fn verify(
        &self,
        db: &Connection,
        path: &Path,
        id: &str,
        snapshot: &str,
    ) -> io::Result<()> {
        if self.path != path || self.key != id || self.expected != snapshot {
            return Err(denied());
        }
        if let Some(pin) = &self.catalog {
            pin.verify_worker(db, path, id, snapshot)?;
        }
        let previous: Option<String> = db
            .query_row("SELECT origin FROM workers WHERE id=?", [id], |r| r.get(0))
            .optional()
            .map_err(io::Error::other)?;
        match (&self.installed, previous) {
            (None, None) => Ok(()),
            (Some(pin), Some(origin)) if Path::new(&origin) == path => {
                pin.verify(db)?;
                Ok(())
            }
            (None, Some(_)) => Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Review the installed worker",
            )),
            _ => Err(invalid("The original worker is unavailable")),
        }
    }
}
