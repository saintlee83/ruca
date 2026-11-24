//! Offline relocation. The source stays fenced. Director and target commit together.
use crate::{
    director::{Director, Role},
    fence, required,
    store::StoreLock,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs::{self, File},
    path::{Path, PathBuf},
};

pub(super) fn command(dir: &Path, args: &[OsString]) -> Result<()> {
    let [source, target, id, key, file] = args else {
        anyhow::bail!(
            "usage: ruca-relay-edge evacuate <stopped-source-dir> <stopped-target-dir> <target-cell-id> <trusted-public-key> <fence-receipt.json>"
        )
    };
    let public_origin = required("RUCA_RELAY_CELL_URL")?;
    let Role::Director(config) = Role::from_env(&public_origin)? else {
        anyhow::bail!("evacuation requires the director inventory")
    };
    let public = B64.decode(fs::read_to_string(key)?.trim())?;
    let receipt = serde_json::from_slice(&fs::read(file)?)?;
    let plan = Evacuation {
        director: dir,
        source: Path::new(source),
        target: Path::new(target),
        target_id: id.to_str().context("invalid target ID")?,
        director_origin: &public_origin,
        config: &config,
    };
    println!("{}", plan.apply(&public, &receipt)?);
    Ok(())
}
pub(super) struct Evacuation<'a> {
    pub director: &'a Path,
    pub source: &'a Path,
    pub target: &'a Path,
    pub target_id: &'a str,
    pub director_origin: &'a str,
    pub config: &'a Director,
}
fn lock(dir: &Path) -> Result<(StoreLock, PathBuf)> {
    let dir = fs::canonicalize(dir)?;
    let lock = File::options()
        .read(true)
        .write(true)
        .open(dir.join("relay.lock"))?;
    let lock = StoreLock::acquire(lock)
        .with_context(|| format!("relay store {} is in use", dir.display()))?;
    let db = fs::canonicalize(dir.join("relay.sqlite3"))?;
    ensure!(
        db.parent() == Some(dir.as_path()),
        "relay database must be in its locked directory"
    );
    Ok((lock, db))
}
fn uri(path: &Path, mode: &str) -> Result<String> {
    let mut url =
        url::Url::from_file_path(path).map_err(|_| anyhow::anyhow!("invalid database path"))?;
    url.query_pairs_mut().append_pair("mode", mode);
    Ok(url.to_string())
}
impl Evacuation<'_> {
    pub fn apply(&self, public: &[u8], receipt: &Value) -> Result<Value> {
        let claims = fence::verified(receipt, public)?;
        let proof = receipt["proof"].as_str().context("missing source proof")?;
        let source = self
            .config
            .evacuation_origin(&claims.source_cell_id, true)?;
        let target = self.config.evacuation_origin(self.target_id, false)?;
        ensure!(
            source == claims.source_origin
                && source != target
                && claims.target_cell_ids.iter().any(|id| id == self.target_id),
            "fence does not authorize this source and target"
        );
        let (_dl, d) = lock(self.director)?;
        let (_sl, s) = lock(self.source)?;
        let (_tl, t) = lock(self.target)?;
        ensure!(d != s && d != t && s != t, "expected three distinct stores");
        let mut db = Connection::open_with_flags(
            d,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI,
        )?;
        // Older local directories predate the routing marker.
        let marked: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='shared_routes')", [], |r|r.get(0))?;
        if marked {
            let shared: bool =
                db.query_row("SELECT EXISTS(SELECT 1 FROM shared_routes)", [], |r| {
                    r.get(0)
                })?;
            ensure!(!shared, "SQLite evacuation cannot update PostgreSQL routes");
        }
        db.execute("ATTACH DATABASE ? AS target", [uri(&t, "rw")?])?;
        db.execute("ATTACH DATABASE ? AS source", [uri(&s, "ro")?])?;
        for (schema, origin, managed) in [
            ("main", self.director_origin, false),
            ("source", source, true),
            ("target", target, true),
        ] {
            let exact:bool=db.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {schema}.cell_identity WHERE origin=? AND managed=?)"),params![origin,managed],|r|r.get(0))?;
            ensure!(exact, "wrong {schema} store origin or mode");
        }
        for (schema, role) in [("main", "director"), ("target", "managed")] {
            let exact: bool = db.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM {schema}.process_role WHERE role=?)"),
                [role],
                |r| r.get(0),
            )?;
            ensure!(exact, "wrong {schema} process role");
            let fenced: bool = db.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM {schema}.source_fence)"),
                [],
                |r| r.get(0),
            )?;
            ensure!(!fenced, "director or target is fenced");
        }
        let stored: String = db
            .query_row(
                "SELECT receipt FROM source.source_fence WHERE singleton=1",
                [],
                |r| r.get(0),
            )
            .context("source is missing its durable fence")?;
        ensure!(
            serde_json::from_str::<Value>(&stored)? == *receipt,
            "provided proof differs from the source's durable fence"
        );
        // SQLite uses a super-journal for the two writable files. WAL only commits each file individually.
        for schema in ["main", "target"] {
            let mode: String =
                db.query_row(&format!("PRAGMA {schema}.journal_mode=DELETE"), [], |r| {
                    r.get(0)
                })?;
            ensure!(
                mode == "delete",
                "cannot enable multi-database atomic commit"
            );
            db.execute_batch(&format!("PRAGMA {schema}.synchronous=EXTRA;"))?;
        }
        let tx = db.transaction()?;
        let ledger = |schema: &str| -> Result<Option<(String, String, i64)>> {
            Ok(tx
                .query_row(
                    &format!("SELECT proof,target,hosts FROM {schema}.evacuations WHERE source=?"),
                    [source],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?)
        };
        let done = ledger("main")?;
        ensure!(
            done == ledger("target")?,
            "director and target migration records disagree"
        );
        if let Some((saved, origin, hosts)) = done {
            ensure!(
                saved == proof && origin == target,
                "conflicting migration receipt"
            );
            return Ok(
                json!({"operationId":claims.operation_id,"source":source,"target":target,"hosts":hosts,"alreadyCompleted":true}),
            );
        }
        let retired: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM main.evacuations WHERE source=?)",
            [target],
            |r| r.get(0),
        )?;
        ensure!(!retired, "destination has already been retired");
        // Fenced cells from the first broker release only had epoch 1.
        let has_epochs:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM source.sqlite_schema WHERE type='table' AND name='assignment_epochs')",[],|r|r.get(0))?;
        if has_epochs {
            tx.execute_batch("CREATE TEMP VIEW original_epochs AS SELECT host,epoch FROM source.assignment_epochs;")?
        } else {
            tx.execute_batch("CREATE TEMP VIEW original_epochs AS SELECT id AS host,1 AS epoch FROM source.hosts;")?
        }
        tx.execute("CREATE TEMP TABLE moving AS SELECT p.host,p.user,coalesce(e.epoch,1) AS epoch FROM main.placements p LEFT JOIN main.assignment_epochs e ON e.host=p.host WHERE p.origin=?",[source])?;
        tx.execute_batch("CREATE UNIQUE INDEX temp.moving_hosts ON moving(host);")?;
        let mismatch:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM source.hosts s LEFT JOIN moving m ON m.host=s.id LEFT JOIN original_epochs e ON e.host=s.id WHERE m.host IS NULL OR s.user<>m.user OR coalesce(e.epoch,1)<>m.epoch)",[],|r|r.get(0))?;
        ensure!(
            !mismatch,
            "source ownership or epoch differs from the director"
        );
        let bad_route:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM moving WHERE host IS NULL OR length(host)<>16 OR host GLOB '*[^a-zA-Z0-9_-]*' OR length(user)=0 OR epoch NOT BETWEEN 1 AND 9007199254740990)",[],|r|r.get(0))?;
        ensure!(!bad_route, "invalid host, owner or epoch in migration");
        let collision:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM target.hosts h JOIN moving m ON m.host=h.id UNION ALL SELECT 1 FROM target.assignment_epochs e JOIN moving m ON m.host=e.host)",[],|r|r.get(0))?;
        ensure!(
            !collision,
            "a migrating host is already registered at the target"
        );
        for table in [
            "controls",
            "invites",
            "devices",
            "receipts",
            "confirmations",
            "used_direct",
        ] {
            let orphan:bool=tx.query_row(&format!("SELECT EXISTS(SELECT 1 FROM source.{table} s LEFT JOIN source.hosts h ON h.id=s.host WHERE h.id IS NULL)"),[],|r|r.get(0))?;
            ensure!(!orphan, "orphaned source {table} records");
            let collision: bool = tx.query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM target.{table} t JOIN moving m ON m.host=t.host)"
                ),
                [],
                |r| r.get(0),
            )?;
            ensure!(!collision, "conflicting {table} records at target");
        }
        let hosts=tx.execute("INSERT INTO target.hosts(id,user,generation) SELECT m.host,m.user,coalesce(s.generation,0) FROM moving m LEFT JOIN source.hosts s ON s.id=m.host",[])?;
        tx.execute_batch("INSERT INTO target.assignment_epochs SELECT host,epoch+1 FROM moving;
            INSERT INTO main.assignment_epochs SELECT host,epoch+1 FROM moving WHERE true ON CONFLICT(host) DO UPDATE SET epoch=excluded.epoch;
            INSERT INTO target.invites(host,device,hash,expires,attempts,available,basis) SELECT host,device,hash,expires,attempts,0,NULL FROM source.invites;")?;
        for (table, columns) in [
            (
                "devices",
                "host,device,hash,version,expires,gracehash,grace",
            ),
            ("receipts", "host,device,req,result,expires"),
            ("confirmations", "host,req,basis,result,expires"),
            ("used_direct", "host,auth,expires"),
        ] {
            tx.execute(
                &format!(
                    "INSERT INTO target.{table}({columns}) SELECT {columns} FROM source.{table}"
                ),
                [],
            )?;
        }
        let routes = tx.execute(
            "UPDATE main.placements SET origin=? WHERE origin=?",
            params![target, source],
        )?;
        ensure!(routes == hosts, "incomplete evacuation");
        for schema in ["main", "target"] {
            tx.execute(
                &format!(
                    "INSERT INTO {schema}.evacuations(source,proof,target,hosts) VALUES(?,?,?,?)"
                ),
                params![source, proof, target, hosts],
            )?;
        }
        tx.commit()?;
        Ok(
            json!({"operationId":claims.operation_id,"source":source,"target":target,"hosts":hosts,"alreadyCompleted":false}),
        )
    }
}
