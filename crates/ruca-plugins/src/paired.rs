//! Operator-selected, installed workers. Check identity and code within the
//! same SQLite transaction as invocation and lifecycle operations.
mod candidate;
use super::*;
pub use candidate::Candidate;
use sha2::{Digest, Sha256};

pub struct Worker {
    id: String,
    epoch: String,
    snapshot: String,
}
pub struct Call<'a> {
    pub event: bool,
    pub name: &'a str,
    pub payload: Value,
    pub request_id: &'a str,
    pub allow_catalog: bool,
}
fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

pub(super) fn package_info(
    db: &Connection,
    id: &str,
) -> io::Result<(Manifest, String, package::Sources)> {
    let (manifest, source): (String, String) = db
        .query_row(
            "SELECT manifest,source FROM workers WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(io::Error::other)?
        .ok_or_else(denied)?;
    let raw: Value = serde_json::from_str(&manifest)?;
    if plugin_key(&raw)? != id {
        return Err(denied());
    }
    let parsed = Manifest::parse(&raw)?;
    let (_, sources, sha) = bundle(db, id, &manifest, &parsed, source)?;
    Ok((parsed, sha, sources))
}
impl Worker {
    pub fn capture(store: &Store, id: &str) -> io::Result<Self> {
        if !store
            .profile_dir()
            .join("plugin-workers.sqlite3")
            .try_exists()?
        {
            return Err(denied());
        }
        let mut db = database(store.profile_dir())?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        let (_, snapshot, _) = package_info(&tx, id)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS paired_workers(
             worker_id TEXT PRIMARY KEY REFERENCES workers(id) ON DELETE CASCADE,
             epoch TEXT NOT NULL UNIQUE);
            CREATE TABLE IF NOT EXISTS paired_worker_receipts(
             epoch TEXT NOT NULL REFERENCES paired_workers(epoch) ON DELETE CASCADE,
             request TEXT NOT NULL, hash BLOB NOT NULL, PRIMARY KEY(epoch,request));
            CREATE TRIGGER IF NOT EXISTS invalidate_paired_worker_source
            AFTER UPDATE OF manifest,source,origin ON workers
            WHEN old.manifest IS NOT new.manifest OR old.source IS NOT new.source OR old.origin IS NOT new.origin
            BEGIN DELETE FROM paired_workers WHERE worker_id=old.id; END;
            CREATE TRIGGER IF NOT EXISTS invalidate_paired_worker_modules
            AFTER UPDATE OF snapshot_id ON worker_packages WHEN old.snapshot_id IS NOT new.snapshot_id
            BEGIN DELETE FROM paired_workers WHERE worker_id=old.worker_id; END;",
        )
        .map_err(io::Error::other)?;
        tx.execute("INSERT OR IGNORE INTO paired_workers(worker_id,epoch) VALUES(?,lower(hex(randomblob(16))))",[id]).map_err(io::Error::other)?;
        let epoch: String = tx
            .query_row(
                "SELECT epoch FROM paired_workers WHERE worker_id=?",
                [id],
                |row| row.get(0),
            )
            .map_err(io::Error::other)?;
        tx.commit().map_err(io::Error::other)?;
        Ok(Self {
            id: id.to_string(),
            epoch,
            snapshot,
        })
    }
    pub fn fingerprint(&self) -> &str {
        &self.snapshot
    }
    fn verify(&self, db: &Connection) -> io::Result<(Manifest, package::Sources)> {
        let matches: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM paired_workers WHERE worker_id=? AND epoch=?)",
                params![self.id, self.epoch],
                |row| row.get(0),
            )
            .map_err(io::Error::other)?;
        if !matches {
            return Err(denied());
        }
        let (info, hash, sources) = package_info(db, &self.id)?;
        if hash != self.snapshot {
            return Err(denied());
        }
        Ok((info, sources))
    }
    /// Read a panel under the same installation and package checks as a
    /// worker command. Nothing is imported or evaluated.
    pub fn panel(&self, store: &Store, panel_id: &str) -> io::Result<panels::Panel> {
        store.with_plugins_enabled(|| {
            let db = database(store.profile_dir())?;
            let tx = db.unchecked_transaction().map_err(io::Error::other)?;
            let (manifest, sources) = self.verify(&tx)?;
            if lifecycle::disabled(&tx, &self.id)? {
                return Err(denied());
            }
            panels::read(&manifest, &sources, panel_id)
        })
    }
    pub fn inspect(&self, store: &Store) -> io::Result<Value> {
        let db = database(store.profile_dir())?;
        let tx = db.unchecked_transaction().map_err(io::Error::other)?;
        let (m, sources) = self.verify(&tx)?;
        let enabled = !lifecycle::disabled(&tx, &self.id)?;
        // Do not forward raw manifest properties, paths, state, settings or source.
        Ok(
            json!({"pluginKey":self.id,"name":m.name,"version":m.version,"enabled":enabled,
            "approvalFingerprint":self.snapshot,"moduleCount":sources.len(),
            "capabilities":m.capabilities.iter().map(|cap|&cap.kind).collect::<Vec<_>>(),
            "commands":m.contributes.commands.iter().map(|c|json!({"id":c.id,"title":c.title})).collect::<Vec<_>>(),
            "events":m.contributes.events.iter().map(|event|&event.on).collect::<Vec<_>>() }),
        )
    }
    pub fn logs(&self, store: &Store, after: Option<&str>) -> io::Result<Value> {
        if after.is_some_and(|v| v.len() > 64) {
            return Err(invalid("Invalid plugin log cursor"));
        }
        let db = database(store.profile_dir())?;
        let tx = db.unchecked_transaction().map_err(io::Error::other)?;
        self.verify(&tx)?;
        logs::read(&tx, &self.id, after)
    }
    pub fn set_enabled(&self, store: &Store, enabled: bool, approval: &str) -> io::Result<Value> {
        if approval != self.snapshot {
            return Err(denied());
        }
        let mut db = database(store.profile_dir())?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        self.verify(&tx)?;
        if enabled {
            tx.execute("DELETE FROM disabled_workers WHERE worker_id=?", [&self.id])
                .map_err(io::Error::other)?;
        } else {
            lifecycle::turn_off(&tx, &self.id)?;
        }
        tx.commit().map_err(io::Error::other)?;
        Ok(json!({"pluginKey":self.id,"enabled":enabled,"approvalFingerprint":self.snapshot}))
    }
    pub fn uninstall(&self, store: &Store, approval: &str) -> io::Result<Value> {
        if approval != self.snapshot {
            return Err(denied());
        }
        let mut db = database(store.profile_dir())?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        self.verify(&tx)?;
        tx.execute("DELETE FROM workers WHERE id=?", [&self.id])
            .map_err(io::Error::other)?;
        tx.commit().map_err(io::Error::other)?;
        Ok(json!({"removed":self.id}))
    }
    pub fn invoke(&self, store: &Store, call: Call<'_>) -> io::Result<Value> {
        let kind = if call.event { "event" } else { "command" };
        let args = serde_json::to_string(&call.payload)?;
        if args.len() > 256 * 1024 || call.request_id.is_empty() || call.request_id.len() > 64 {
            return Err(invalid("Invalid worker request"));
        }
        let hash = Sha256::digest(serde_json::to_vec(&(
            &self.snapshot,
            kind,
            call.name,
            &call.payload,
        ))?);
        let mut db = database(store.profile_dir())?;
        store.with_plugins_enabled(||{
            let mut tx=db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(io::Error::other)?;
            let (m,_)=self.verify(&tx)?;
            if lifecycle::disabled(&tx,&self.id)?||!call.allow_catalog&&m.capabilities.iter().any(|cap|cap.kind=="workspace:read"){
                return Err(denied());
            }
            let previous:Option<Vec<u8>>=tx.query_row(
                "SELECT hash FROM paired_worker_receipts WHERE epoch=? AND request=?",
                params![self.epoch,call.request_id],|r|r.get(0)).optional().map_err(io::Error::other)?;
            if let Some(old)=previous{
                if old!=hash.as_slice(){return Err(io::ErrorKind::AlreadyExists.into());}
                return Ok(json!({"completed":true,"requestId":call.request_id,"replayed":true}));
            }
            let outcome={
                let guard=tx.savepoint().map_err(io::Error::other)?;
                let result=activate(&guard,store,&self.id,kind,call.name,&args);
                if result.is_ok(){guard.commit().map_err(io::Error::other)?;}
                result
            };
            logs::record(&tx,&self.id,kind,call.name,&outcome)?;
            if outcome.is_ok(){
                tx.execute("INSERT INTO paired_worker_receipts(epoch,request,hash) VALUES(?,?,?)",
                    params![self.epoch,call.request_id,hash.as_slice()]).map_err(io::Error::other)?;
            }
            tx.commit().map_err(io::Error::other)?;
            let mut result=outcome?;
            Ok(json!({"requestId":call.request_id,"completed":true,"replayed":false,"value":result["value"].take()}))
        })
    }
}
