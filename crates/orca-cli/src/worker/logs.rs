//! Persist declarations and outcomes only. Console lines, arguments, return values and error
//! text can all contain secrets, so none are accepted as log input.
use super::{database, invalid};
use orca_workspace::Store;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    io,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) fn initialize(db: &Connection) -> io::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS worker_log_identity (slot INTEGER PRIMARY KEY CHECK(slot=1), nonce TEXT NOT NULL);
        INSERT OR IGNORE INTO worker_log_identity VALUES(1,lower(hex(randomblob(12))));
        CREATE TABLE IF NOT EXISTS worker_logs(seq INTEGER PRIMARY KEY AUTOINCREMENT, worker_id TEXT NOT NULL REFERENCES workers(id) ON DELETE CASCADE,
            ts INTEGER NOT NULL, level TEXT NOT NULL, line TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS worker_logs_by_id ON worker_logs(worker_id,seq);").map_err(io::Error::other)
}
pub(super) fn record(
    db: &Connection,
    plugin: &str,
    kind: &str,
    name: &str,
    reply: &io::Result<Value>,
) -> io::Result<()> {
    let (collection, field, label) = match kind {
        "command" => ("$.contributes.commands", "$.id", "command"),
        "workspace-event" => ("$.contributes.events", "$.on", "workspace event"),
        "event" => ("$.contributes.events", "$.on", "event"),
        _ => return Err(invalid("Unknown worker invocation type")),
    };
    let declared = db.query_row("SELECT EXISTS(SELECT 1 FROM json_each(w.manifest,?2) AS d WHERE json_extract(d.value,?3)=?4) FROM workers w WHERE w.id=?1",
        params![plugin,collection,field,name],|r|r.get::<_,bool>(0)).optional().map_err(io::Error::other)?;
    let Some(declared) = declared else {
        return Ok(());
    };
    let (level, result) = match reply {
        Ok(_) => ("info", "completed"),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => ("warn", "disabled"),
        Err(_) => ("error", "failed"),
    };
    let line = if declared && super::check_items(std::iter::once(name)) {
        format!("{label} {name} {result}")
    } else {
        format!("{label} {result}")
    };
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    db.execute(
        "INSERT INTO worker_logs(worker_id,ts,level,line) VALUES(?1,?2,?3,?4)",
        params![plugin, ts, level, line],
    )
    .map_err(io::Error::other)?;
    db.execute("DELETE FROM worker_logs WHERE worker_id=?1 AND seq <= (SELECT seq FROM worker_logs WHERE worker_id=?1 ORDER BY seq DESC LIMIT 1 OFFSET 200)",[plugin]).map_err(io::Error::other)?;
    Ok(())
}

pub fn owner_logs(
    store: &Store,
    plugin: &str,
    after: Option<&str>,
    clear: bool,
    json_output: bool,
) -> io::Result<()> {
    if after.is_some_and(|cursor| cursor.len() > 64) {
        return Err(invalid("Worker log cursors may contain at most 64 bytes"));
    }
    let mut db = database(store.profile_dir())?;
    let tx = db
        .transaction_with_behavior(if clear {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        })
        .map_err(io::Error::other)?;
    super::saved_manifest(&tx, plugin)?;
    if clear {
        tx.execute("DELETE FROM worker_logs WHERE worker_id=?1", [plugin])
            .map_err(io::Error::other)?;
    }
    let (nonce, last):(String,i64)=tx.query_row("SELECT nonce,coalesce((SELECT seq FROM sqlite_sequence WHERE name='worker_logs'),0) FROM worker_log_identity WHERE slot=1",[],|r|Ok((r.get(0)?,r.get(1)?))).map_err(io::Error::other)?;
    let after = after
        .and_then(|s| s.split_once(':'))
        .and_then(|(key, num)| (key == nonce).then_some(num))
        .and_then(|n| n.parse::<i64>().ok())
        .filter(|n| (0..=last).contains(n))
        .unwrap_or(0);
    let lines = {
        let mut query = tx
            .prepare(
                "SELECT ts,level,line FROM worker_logs WHERE worker_id=?1 AND seq>?2 ORDER BY seq",
            )
            .map_err(io::Error::other)?;
        query.query_map(params![plugin,after],|r| Ok(json!({"ts":r.get::<_,i64>(0)?,"level":r.get::<_,String>(1)?,"line":r.get::<_,String>(2)?}))).map_err(io::Error::other)?
            .collect::<rusqlite::Result<Vec<_>>>().map_err(io::Error::other)?
    };
    tx.commit().map_err(io::Error::other)?;
    let value = json!({"pluginKey":plugin,"lines":lines,"cursor":format!("{nonce}:{last}")});
    super::super::print(
        json_output,
        "logs",
        &value,
        [serde_json::to_string_pretty(&value)?],
    )
}
