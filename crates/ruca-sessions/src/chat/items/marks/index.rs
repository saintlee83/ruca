//! Each bot has its own append-only event numbers. Before the first mark,
//! project them from the existing event log. Pin that ordering only on a
//! write. The trigger includes future events written by older clients too.
use super::*;

const HISTORY:&str = "
    SELECT item,revision,row_number() OVER(ORDER BY rowid) AS event,
           CASE WHEN json_valid(operation)
                THEN coalesce(json_extract(operation,'$.change.kind'),'') NOT IN ('owner_comment','owner_reassign','snooze')
                ELSE 1 END
           OR lag(revision) OVER(PARTITION BY item ORDER BY revision) IS NOT revision-1 AS other
    FROM bot_item_events WHERE bot=?1";

/// Whether event `e` is news to the owner. The event that brought an item from
/// another bot is: the item's revision before it belongs to that bot. Decided
/// on reading, because an earlier Ruca indexes that event as the owner's own.
pub(super) const NEWS: &str = "(e.other=1 OR NOT EXISTS(SELECT 1 FROM bot_item_activity_events p
    WHERE p.bot=e.bot AND p.item=e.item AND p.revision=e.revision-1))";

pub(super) fn install(db: &Connection, bot: Uuid) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_item_activity_state(
            bot TEXT PRIMARY KEY,cleared INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE IF NOT EXISTS bot_item_activity_events(
            bot TEXT NOT NULL,event INTEGER NOT NULL,item INTEGER NOT NULL,
            revision INTEGER NOT NULL,other INTEGER NOT NULL,
            PRIMARY KEY(bot,event),UNIQUE(bot,item,revision));
         CREATE INDEX IF NOT EXISTS bot_item_activity_lookup
            ON bot_item_activity_events(bot,item,other,event);
         CREATE TABLE IF NOT EXISTS bot_item_activity_marks(
            bot TEXT NOT NULL,item INTEGER NOT NULL,seen INTEGER,cleared INTEGER,unread INTEGER,
            PRIMARY KEY(bot,item));
         CREATE TRIGGER IF NOT EXISTS index_bot_item_activity AFTER INSERT ON bot_item_events
         WHEN EXISTS(SELECT 1 FROM bot_item_activity_state WHERE bot=NEW.bot)
         BEGIN
            INSERT INTO bot_item_activity_events(bot,event,item,revision,other)
            SELECT NEW.bot,coalesce(max(event),0)+1,NEW.item,NEW.revision,
                   CASE WHEN json_valid(NEW.operation)
                        THEN coalesce(json_extract(NEW.operation,'$.change.kind'),'') NOT IN ('owner_comment','owner_reassign','snooze')
                        ELSE 1 END
            FROM bot_item_activity_events WHERE bot=NEW.bot;
         END;"
    ).map_err(db_err)?;
    let bot = bot.to_string();
    if db
        .execute(
            "INSERT OR IGNORE INTO bot_item_activity_state(bot) VALUES(?)",
            [&bot],
        )
        .map_err(db_err)?
        == 1
    {
        db.execute(
            &format!(
                "INSERT INTO bot_item_activity_events(bot,item,revision,event,other)
             SELECT ?1,item,revision,event,other FROM ({HISTORY})"
            ),
            [&bot],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

pub(super) fn state(db: &Connection, bot: Uuid) -> io::Result<Option<u64>> {
    if !bots::inbox::has(db, "bot_item_activity_state")? {
        return Ok(None);
    }
    db.query_row(
        "SELECT cleared FROM bot_item_activity_state WHERE bot=?",
        [bot.to_string()],
        |r| r.get(0),
    )
    .optional()
    .map_err(db_err)
}

pub(super) fn events(indexed: bool) -> String {
    if indexed {
        format!(
            "SELECT item,revision,event,{NEWS} AS other FROM bot_item_activity_events e WHERE bot=?1"
        )
    } else {
        HISTORY.into()
    }
}

pub(super) fn facts(db: &Connection, bot: Uuid, item: u64) -> io::Result<Option<Facts>> {
    db.query_row(
        &format!("SELECT i.status, s.until, coalesce(max(e.event),0),coalesce(max(e.event) FILTER(WHERE {NEWS}),0)
         FROM bot_items i LEFT JOIN bot_item_snoozes s ON s.item=i.number
         LEFT JOIN bot_item_activity_events e ON e.bot=i.bot AND e.item=i.number
         WHERE i.bot=? AND i.number=? GROUP BY i.number"),params![bot.to_string(),item],
        |row|Ok(Facts { status:row.get(0)?, until:row.get(1)?, latest:row.get(2)?, other:row.get(3)? })
    ).optional().map_err(db_err)
}

pub(super) fn load(db: &Connection, bot: Uuid) -> io::Result<Marks> {
    let mut stmt=db.prepare(
        "SELECT item,seen,cleared,unread FROM bot_item_activity_marks WHERE bot=? ORDER BY rowid"
    ).map_err(db_err)?;
    stmt.query_map([bot.to_string()], |r| {
        Ok((
            r.get::<_, u64>(0)?,
            Mark {
                seen: r.get(1)?,
                cleared: r.get(2)?,
                unread: r.get(3)?,
            },
        ))
    })
    .map_err(db_err)?
    .collect::<rusqlite::Result<_>>()
    .map_err(db_err)
}

pub(super) fn save(
    db: &Connection,
    bot: Uuid,
    original: &Marks,
    updated: &Marks,
    through: u64,
) -> io::Result<()> {
    let bot = bot.to_string();
    let mut remove = db
        .prepare("DELETE FROM bot_item_activity_marks WHERE bot=? AND item=?")
        .map_err(db_err)?;
    for key in original.keys().filter(|k| !updated.contains_key(*k)) {
        remove.execute(params![bot, key]).map_err(db_err)?;
    }
    let mut write=db.prepare(
        "INSERT INTO bot_item_activity_marks(bot,item,seen,cleared,unread) VALUES(?,?,?,?,?)
         ON CONFLICT(bot,item) DO UPDATE SET seen=excluded.seen,cleared=excluded.cleared,unread=excluded.unread"
    ).map_err(db_err)?;
    for (item, mark) in updated {
        if original.get(item) != Some(mark) {
            write
                .execute(params![bot, item, mark.seen, mark.cleared, mark.unread])
                .map_err(db_err)?;
        }
    }
    db.execute(
        "UPDATE bot_item_activity_state SET cleared=?1 WHERE bot=?2 AND cleared<?1",
        params![through, bot],
    )
    .map_err(db_err)?;
    Ok(())
}
