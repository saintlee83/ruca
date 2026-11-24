use crate::auth::{Claims, hash, millis, token};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::Path,
};
const DAY: i64 = 86_400_000;
pub struct Store {
    db: Connection,
    _lock: StoreLock,
}

pub(crate) struct StoreLock(File);

impl StoreLock {
    pub(crate) fn acquire(file: File) -> Result<Self, fs::TryLockError> {
        file.try_lock()?;
        Ok(Self(file))
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        // A concurrently spawning child can briefly share this file description after close.
        let _ = self.0.unlock();
    }
}
#[derive(Clone)]
pub struct Reservation {
    pub device: String,
    pub hash: String,
    pub lease: i64,
    pub resume: Option<Resume>,
}
#[derive(Clone)]
pub struct Resume {
    pub version: i64,
    pub current: i64,
    pub grace: Option<i64>,
    pub accepted: &'static str,
}
pub fn with_grace(mut v: Value, g: Option<i64>) -> Value {
    if let Some(t) = g {
        v["graceExpiresAt"] = json!(t)
    }
    v
}
impl Reservation {
    pub fn hello(&self) -> Value {
        let mut v = json!({"type":"relay-hello","ok":true,"credentialKind":"invite","leaseExpiresAt":self.lease});
        if let Some(r) = &self.resume {
            v["credentialKind"] = json!("resume");
            v["acceptedCredentialVersion"] = json!(r.version);
            v["resumeExpiresAt"] = json!(r.current);
            v["acceptedAs"] = json!(r.accepted);
            v = with_grace(v, r.grace)
        }
        v
    }
}
impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("relay.lock"))?;
        let lock = StoreLock::acquire(lock)?;
        let db = Connection::open(dir.join("relay.sqlite3"))?;
        db.execute_batch("PRAGMA journal_mode=WAL;
        CREATE TABLE IF NOT EXISTS hosts(id TEXT PRIMARY KEY,user TEXT NOT NULL,generation INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS draining_hosts(host TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS shared_routes(singleton INTEGER PRIMARY KEY CHECK(singleton=1), cluster TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS placements(host TEXT PRIMARY KEY,user TEXT NOT NULL,origin TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS cell_identity(singleton INTEGER PRIMARY KEY CHECK(singleton=1),origin TEXT NOT NULL,managed INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS source_fence(singleton INTEGER PRIMARY KEY CHECK(singleton=1),request TEXT NOT NULL,receipt TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS process_role(singleton INTEGER PRIMARY KEY CHECK(singleton=1),role TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS assignment_epochs(host TEXT PRIMARY KEY,epoch INTEGER NOT NULL CHECK(epoch BETWEEN 1 AND 9007199254740991));
        CREATE TABLE IF NOT EXISTS evacuations(source TEXT PRIMARY KEY,proof TEXT NOT NULL,target TEXT NOT NULL,hosts INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS controls(host TEXT PRIMARY KEY,user TEXT NOT NULL,prof TEXT NOT NULL,org TEXT NOT NULL,generation INTEGER NOT NULL,hash TEXT NOT NULL,orphaned INTEGER);
        CREATE TABLE IF NOT EXISTS invites(host TEXT,device TEXT,hash TEXT NOT NULL UNIQUE,expires INTEGER NOT NULL,attempts INTEGER NOT NULL DEFAULT 0,available INTEGER NOT NULL DEFAULT 0,basis TEXT, PRIMARY KEY(host,device));
        CREATE TABLE IF NOT EXISTS devices(host TEXT,device TEXT,hash TEXT NOT NULL UNIQUE,version INTEGER NOT NULL,expires INTEGER NOT NULL,gracehash TEXT,grace INTEGER, PRIMARY KEY(host,device));
        CREATE INDEX IF NOT EXISTS previous_tokens ON devices(host,gracehash);
        CREATE TABLE IF NOT EXISTS receipts(host TEXT,device TEXT,req TEXT,result TEXT NOT NULL,expires INTEGER NOT NULL,PRIMARY KEY(host,device,req));
        CREATE TABLE IF NOT EXISTS used_direct(host TEXT,auth TEXT,expires INTEGER NOT NULL,PRIMARY KEY(host,auth));
        CREATE TABLE IF NOT EXISTS confirmations(host TEXT,req TEXT,basis TEXT NOT NULL,result TEXT NOT NULL,expires INTEGER NOT NULL,PRIMARY KEY(host,req));")?;
        Ok(Self { db, _lock: lock })
    }
    pub fn ensure_unfenced(&self) -> Result<()> {
        let fenced: bool =
            self.db
                .query_row("SELECT EXISTS(SELECT 1 FROM source_fence)", [], |r| {
                    r.get(0)
                })?;
        ensure!(!fenced, "source relay cell is durably fenced");
        Ok(())
    }
    pub fn record_identity(&mut self, origin: &str, role: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO cell_identity VALUES (1,?,?)",
            params![origin, role == "managed"],
        )?;
        tx.execute("INSERT OR REPLACE INTO process_role VALUES (1,?)", [role])?;
        tx.commit()?;
        Ok(())
    }
    pub fn epoch(&self, host: &str) -> Result<i64> {
        Ok(self
            .db
            .query_row(
                "SELECT epoch FROM assignment_epochs WHERE host=?",
                [host],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(1))
    }
    pub fn retired(&self) -> Result<std::collections::HashSet<String>> {
        let mut q = self.db.prepare("SELECT source FROM evacuations")?;
        Ok(q.query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn ready(&self) -> bool {
        self.db
            .query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
            .is_ok()
    }
    pub fn clean(&self) -> Result<()> {
        for t in ["invites", "receipts", "used_direct", "confirmations"] {
            self.db
                .execute(&format!("DELETE FROM {t} WHERE expires <= ?"), [millis()])?;
        }
        self.db.execute(
            "DELETE FROM devices WHERE expires<=? AND coalesce(grace,0)<=?",
            [millis(); 2],
        )?;
        Ok(())
    }
    pub fn select_routes(&self, cluster: Option<uuid::Uuid>) -> Result<()> {
        let saved: Option<String> = self
            .db
            .query_row(
                "SELECT cluster FROM shared_routes WHERE singleton=1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(saved) = saved {
            ensure!(
                Some(uuid::Uuid::parse_str(&saved)?) == cluster,
                "This directory requires its original PostgreSQL routing cluster"
            );
        } else if let Some(id) = cluster {
            let used: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM placements) OR EXISTS(SELECT 1 FROM evacuations) OR EXISTS(SELECT 1 FROM assignment_epochs)",[],|r|r.get(0))?;
            ensure!(
                !used,
                "Existing SQLite routes require an explicit migration"
            );
            self.db.execute(
                "INSERT INTO shared_routes(singleton,cluster) VALUES(1,?)",
                [id.to_string()],
            )?;
        }
        Ok(())
    }
    pub fn placement(&self, host: &str) -> Result<Option<(String, String)>> {
        Ok(self
            .db
            .query_row(
                "SELECT user,origin FROM placements WHERE host=?",
                [host],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }
    pub fn place(&self, host: &str, user: &str, origin: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO placements(host,user,origin) VALUES(?,?,?)",
            params![host, user, origin],
        )?;
        Ok(())
    }
    pub fn import_placements(&mut self, source: &Path, origin: &str) -> Result<usize> {
        ensure!(
            !self.retired()?.contains(origin),
            "cannot import routes onto a retired cell"
        );
        self.select_routes(None)?;
        // Releasing a single-cell installation requires an offline snapshot of all owners.
        let lock = File::open(source.join("relay.lock"))?;
        let _source_lock = StoreLock::acquire(lock)?;
        let source = Connection::open_with_flags(
            source.join("relay.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let mut hosts = source.prepare("SELECT id,user FROM hosts")?;
        let mut rows = hosts.query([])?;
        let tx = self.db.transaction()?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            let host: String = row.get(0)?;
            let user: String = row.get(1)?;
            ensure!(
                crate::auth::host_id(&host) && !user.is_empty(),
                "invalid host in source database"
            );
            tx.execute(
                "INSERT OR IGNORE INTO placements(host,user,origin) VALUES(?,?,?)",
                params![host, user, origin],
            )?;
            let consistent: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM placements WHERE host=? AND user=? AND origin=?)",
                params![host, user, origin],
                |r| r.get(0),
            )?;
            ensure!(consistent, "conflicting assignment in director database");
            count += 1;
        }
        tx.commit()?;
        Ok(count)
    }
    pub fn assign(&self, host: &str, user: &str) -> Result<bool> {
        self.db.execute(
            "INSERT OR IGNORE INTO hosts(id,user) VALUES(?,?)",
            [host, user],
        )?;
        self.assigned(host, user)
    }
    pub fn assigned(&self, host: &str, user: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM hosts WHERE id=? AND user=?)",
            [host, user],
            |r| r.get(0),
        )?)
    }
    pub fn remembered(
        &self,
        c: &Claims,
        previous: Option<i64>,
        secret: Option<&str>,
        boot: i64,
    ) -> Result<bool> {
        let (Some(generation), Some(secret)) = (previous, secret) else {
            return Ok(false);
        };
        let saved:Option<(String,Option<i64>)>=self.db.query_row(
            "SELECT hash,orphaned FROM controls WHERE host=? AND user=? AND prof=? AND org=? AND generation=?",
            params![c.host,c.sub,c.prof,c.org,generation],|row|Ok((row.get(0)?,row.get(1)?))).optional()?;
        Ok(saved.is_some_and(|(h, orphan)| {
            millis() - orphan.unwrap_or(boot) <= 30_000
                && libsodium_rs::utils::memcmp(h.as_bytes(), hash(secret.as_bytes()).as_bytes())
        }))
    }
    pub fn disconnect(&self, host: &str, generation: i64) -> Result<()> {
        self.db.execute(
            "UPDATE controls SET orphaned=? WHERE host=? AND generation=?",
            params![millis(), host, generation],
        )?;
        Ok(())
    }
    pub fn activate(&mut self, c: &Claims, secret: &str, rebind: bool) -> Result<i64> {
        let tx = self.db.transaction()?;
        let generation = tx.query_row(
            "UPDATE hosts SET generation=generation+? WHERE id=? AND user=? RETURNING generation",
            params![i64::from(!rebind), c.host, c.sub],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO controls VALUES(?,?,?,?,?,?,NULL)",
            params![
                c.host,
                c.sub,
                c.prof,
                c.org,
                generation,
                hash(secret.as_bytes())
            ],
        )?;
        tx.commit()?;
        Ok(generation)
    }
    pub fn invite(&self, host: &str, device: &str, req: &str) -> Result<Value> {
        let raw = token();
        let expires = millis() + 570_000;
        self.db.execute(
            "INSERT OR REPLACE INTO invites(host,device,hash,expires) VALUES(?,?,?,?)",
            params![host, device, hash(raw.as_bytes()), expires],
        )?;
        Ok(
            json!({"type":"invite-created","reqId":req,"inviteToken":raw,"expiresAt":expires,"maxAttempts":5}),
        )
    }
    pub fn resume(&self, host: &str, h: &str) -> Result<Option<Reservation>> {
        let now = millis();
        Ok(self.db.query_row("SELECT device,hash,version,expires,grace FROM devices WHERE host=? AND ((hash=? AND expires>?) OR (gracehash=? AND grace>?))",params![host,h,now,h,now],|r|{
            let current=r.get::<_,String>(1)?==h;let version:i64=r.get(2)?;
            Ok(Reservation{device:r.get(0)?,hash:h.into(),lease:now+10_000,resume:Some(Resume{version:if current{version}else{version-1},current:r.get(3)?,grace:r.get(4)?,accepted:if current{"current"}else{"grace"}})})
        }).optional()?)
    }
    pub fn valid_invite(&self, host: &str, h: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM invites WHERE host=? AND hash=? AND expires>? AND attempts<5)",params![host,h,millis()],|r|r.get(0))?)
    }
    pub fn reserve(&self, host: &str, h: &str, id: &str) -> Result<Option<Reservation>> {
        if let Some(r) = self.resume(host, h)? {
            return Ok(Some(r));
        }
        let now = millis();
        Ok(self.db.query_row("UPDATE invites SET attempts=attempts+1,basis=?,available=min(expires,?)+2000 WHERE host=? AND hash=? AND expires>? AND available<=? AND attempts<5 RETURNING device,min(expires,?)",params![id,now+15000,host,h,now,now,now+15000],|row|Ok(Reservation{device:row.get(0)?,hash:h.into(),lease:row.get(1)?,resume:None})).optional()?)
    }
    pub fn release(&self, id: &str) -> Result<()> {
        self.db.execute(
            "UPDATE invites SET basis=NULL,available=? WHERE basis=?",
            params![millis() + 2000, id],
        )?;
        Ok(())
    }
    pub fn status(&self, host: &str, device: &str, req: &str) -> Result<Option<Value>> {
        let out: Option<String> = self
            .db
            .query_row(
                "SELECT result FROM receipts WHERE host=? AND device=? AND req=? AND expires>?",
                params![host, device, req, millis()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(out.map(|s| serde_json::from_str(&s)).transpose()?)
    }
    pub fn install(&mut self, host: &str, i: Install<'_>) -> Result<Value> {
        if let Some(v) = self.status(host, i.device, i.req)? {
            return Ok(v);
        }
        let now = millis();
        let tx = self.db.transaction()?;
        if i.mode == "relay-basis" {
            let n=tx.execute("DELETE FROM invites WHERE host=? AND device=? AND basis=? AND expires>? AND available-2000>=?",params![host,i.device,i.basis,now,now])?;
            ensure!(n == 1, "invalid_relay_basis");
        } else {
            ensure!(
                tx.execute(
                    "INSERT OR IGNORE INTO used_direct VALUES(?,?,?)",
                    params![host, i.basis, now + 30 * DAY]
                )? == 1,
                "invalid_direct_authorization"
            );
            tx.execute(
                "DELETE FROM invites WHERE host=? AND device=?",
                [host, i.device],
            )?;
        }
        let old: Option<(String, i64)> = tx
            .query_row(
                "SELECT hash,version FROM devices WHERE host=? AND device=?",
                [host, i.device],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        ensure!(
            i.expected
                .is_none_or(|v| old.as_ref().is_some_and(|(h, _)| h == v)),
            "current_hash_mismatch"
        );
        let version = old.as_ref().map_or(1, |(_, v)| v + 1);
        let grace = old.as_ref().map(|_| now + DAY);
        let expires = now + 30 * DAY;
        tx.execute("INSERT INTO devices VALUES(?,?,?,?,?,?,?) ON CONFLICT(host,device) DO UPDATE SET hash=excluded.hash,version=excluded.version,expires=excluded.expires,gracehash=excluded.gracehash,grace=excluded.grace",params![host,i.device,i.new_hash,version,expires,old.map(|v|v.0),grace])?;
        let value = with_grace(
            json!({"v":1,"reqId":i.req,"authorizationMode":i.mode,"currentVersion":version,"resumeExpiresAt":expires}),
            grace,
        );
        tx.execute(
            "INSERT INTO receipts VALUES(?,?,?,?,?)",
            params![host, i.device, i.req, value.to_string(), expires],
        )?;
        tx.commit()?;
        Ok(value)
    }
    pub fn previous_confirmation(
        &self,
        host: &str,
        req: &str,
        basis: &str,
    ) -> Result<Option<Value>> {
        let prior: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT basis,result FROM confirmations WHERE host=? AND req=? AND expires>?",
                params![host, req, millis()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match prior {
            Some((id, result)) => {
                ensure!(id == basis, "confirmation_tuple_mismatch");
                Ok(Some(serde_json::from_str(&result)?))
            }
            None => Ok(None),
        }
    }
    pub fn confirm(
        &mut self,
        host: &str,
        req: &str,
        basis: &str,
        r: &Reservation,
    ) -> Result<Value> {
        let now = millis();
        let current = self
            .resume(host, &r.hash)?
            .and_then(|u| u.resume)
            .ok_or_else(|| anyhow::anyhow!("confirmation_not_active"))?;
        let accepted = r
            .resume
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("confirmation_not_active"))?;
        ensure!(
            current.version == accepted.version,
            "confirmation_not_active"
        );
        let renew = current.accepted == "current" && current.current <= now + 29 * DAY;
        let expires = if renew {
            now + 30 * DAY
        } else {
            current.current
        };
        let tx = self.db.transaction()?;
        if renew {
            tx.execute(
                "UPDATE devices SET expires=? WHERE host=? AND hash=?",
                params![expires, host, r.hash],
            )?;
        }
        let value = with_grace(
            json!({"type":"device-resume-confirmed","v":1,"reqId":req,"currentVersion":if current.accepted=="current"{current.version}else{current.version+1},"acceptedAs":accepted.accepted,"renewed":renew,"resumeExpiresAt":expires}),
            current.grace,
        );
        tx.execute(
            "INSERT INTO confirmations VALUES(?,?,?,?,?)",
            params![host, req, basis, value.to_string(), now + DAY],
        )?;
        tx.commit()?;
        Ok(value)
    }
    pub fn revoke(&mut self, host: &str, device: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        for t in ["devices", "invites", "receipts"] {
            tx.execute(
                &format!("DELETE FROM {t} WHERE host=? AND device=?"),
                [host, device],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}
pub struct Install<'a> {
    pub req: &'a str,
    pub device: &'a str,
    pub new_hash: &'a str,
    pub expected: Option<&'a str>,
    pub mode: &'a str,
    pub basis: &'a str,
}

impl Store {
    pub(super) fn draining(&self, host: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM draining_hosts WHERE host=?1)",
            [host],
            |r| r.get(0),
        )?)
    }

    pub(super) fn update_drain(&self, req: &crate::drain::Request) -> Result<Option<Vec<bool>>> {
        use crate::drain::Action;
        let tx = self.db.unchecked_transaction()?;
        let mut result = Vec::with_capacity(req.relay_host_ids.len());
        for host in &req.relay_host_ids {
            if !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM hosts WHERE id=?1)",
                [host],
                |r| r.get::<_, bool>(0),
            )? {
                return Ok(None);
            }
            match req.action {
                Action::Start => {
                    tx.execute(
                        "INSERT OR IGNORE INTO draining_hosts(host) VALUES(?1)",
                        params![host],
                    )?;
                }
                Action::Cancel => {
                    tx.execute("DELETE FROM draining_hosts WHERE host=?1", params![host])?;
                }
                Action::Status => {}
            }
            result.push(self.draining(host)?);
        }
        tx.commit()?;
        Ok(Some(result))
    }
}
