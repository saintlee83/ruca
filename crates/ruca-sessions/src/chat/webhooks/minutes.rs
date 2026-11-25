use super::*;

pub(crate) fn schema(tx: &Transaction<'_>) -> io::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS webhook_minutes(
            hook TEXT NOT NULL, minute INTEGER NOT NULL, kind TEXT NOT NULL,
            count INTEGER NOT NULL, PRIMARY KEY(hook,minute,kind)
        );
        CREATE TRIGGER IF NOT EXISTS webhook_minutes_trim AFTER INSERT ON webhook_minutes BEGIN
            DELETE FROM webhook_minutes WHERE rowid IN (
                SELECT rowid FROM webhook_minutes WHERE hook=NEW.hook
                ORDER BY minute DESC,kind DESC LIMIT -1 OFFSET 100
            );
        END;",
    )
    .map_err(db_err)
}

pub(super) fn count(db: &Connection, hook: &str, kind: &str, at: u64) -> io::Result<()> {
    db.execute(
        "INSERT INTO webhook_minutes(hook,minute,kind,count)
         SELECT id,?2,?3,1 FROM user_webhooks WHERE id=?1
         ON CONFLICT(hook,minute,kind) DO UPDATE SET count=count+1",
        params![hook, at - at % 60_000, kind],
    )
    .map_err(db_err)?;
    Ok(())
}

pub(super) fn calls(db: &Connection, hook: &str, limit: u16) -> io::Result<Value> {
    let mut query = db.prepare(
        "SELECT * FROM (
            SELECT 'call' AS kind,h.received AS at,h.serial,h.call_id,h.state,h.chat,h.duplicates AS count,c.event_key LIKE 'sample/%' AS sample
            FROM user_webhook_history h JOIN user_webhook_calls c ON c.call_id=h.call_id
            WHERE h.hook=?1 ORDER BY h.received DESC,h.serial DESC LIMIT ?2
         ) UNION ALL
         SELECT kind,minute,0,NULL,NULL,NULL,count,0 FROM webhook_minutes WHERE hook=?1
         ORDER BY at DESC,serial DESC,kind DESC LIMIT ?2",
    ).map_err(db_err)?;
    let rows = query
        .query_map(params![hook, limit], |r| {
            let kind: String = r.get(0)?;
            let at: u64 = r.get(1)?;
            let count: u64 = r.get(6)?;
            if kind != "call" {
                return Ok(json!({"kind":kind,"minute":at,"count":count}));
            }
            let mut row = json!({"kind":kind,"callId":r.get::<_,String>(3)?,"receivedAt":at,
            "state":r.get::<_,String>(4)?,"localChatId":r.get::<_,String>(5)?,"duplicates":count});
            if r.get::<_, bool>(7)? {
                row["sample"] = true.into();
            }
            Ok(row)
        })
        .map_err(db_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_err)?;
    Ok(json!({"calls":rows}))
}
