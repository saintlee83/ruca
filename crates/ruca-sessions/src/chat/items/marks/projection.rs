use super::*;

// Apply the same hide rule as the board to the Needs you list before LIMIT.
// All-items and ordinary board reads keep the underlying work item visible.
pub(in crate::chat::items) fn visible_sql(db: &Connection) -> io::Result<String> {
    if !bots::inbox::has(db, "bot_item_activity_state")? {
        return Ok(String::new());
    }
    Ok(format!("AND NOT EXISTS(
        SELECT 1 FROM bot_item_activity_state a
        LEFT JOIN bot_item_activity_marks m ON m.bot=a.bot AND m.item=bot_items.number
        WHERE a.bot=?1 AND (
            (a.cleared>0 AND coalesce((SELECT max(e.event) FROM bot_item_activity_events e
               WHERE e.bot=a.bot AND e.item=bot_items.number),0)<=a.cleared)
            OR (m.cleared IS NOT NULL AND coalesce((SELECT max(e.event) FROM bot_item_activity_events e
               WHERE e.bot=a.bot AND e.item=bot_items.number AND {}),0)<=m.cleared)
        ))", index::NEWS))
}

pub(in crate::chat::items) fn project(
    db: &Connection,
    bot: Uuid,
    scope: Option<&str>,
    seen: u64,
    at: u64,
    board: &mut Value,
) -> io::Result<()> {
    let saved = index::state(db, bot)?;
    let marks = if saved.is_some() {
        index::load(db, bot)?
    } else {
        Marks::new()
    };
    let through = saved.unwrap_or_default();
    let source = index::events(saved.is_some());
    let positions = board["items"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(pos, row)| (row["item"].as_u64().unwrap(), pos))
        .collect::<BTreeMap<_, _>>();
    let page = serde_json::to_string(&positions.keys().collect::<Vec<_>>())?;
    let mut stmt=db.prepare(&format!(
        "WITH events AS ({source}), facts AS (
            SELECT item,max(event) AS latest,max(event) FILTER(WHERE other) AS recent FROM events GROUP BY item
        )
        SELECT i.number,i.status,s.until,coalesce(f.latest,0),coalesce(f.recent,0)
         FROM bot_items i LEFT JOIN bot_item_snoozes s ON s.item=i.number
         LEFT JOIN facts f ON f.item=i.number
         WHERE i.bot=?1 AND (?2 IS NULL OR i.chat IN (SELECT value FROM json_each(?2)))
           AND (i.status='needs_you' OR i.number IN (SELECT value FROM json_each(?3)))"
    )).map_err(db_err)?;
    let mut rows = stmt
        .query(params![bot.to_string(), scope, page])
        .map_err(db_err)?;
    let mut attention = 0u64;
    let mut unread = 0u64;
    while let Some(row) = rows.next().map_err(db_err)? {
        let item: u64 = row.get(0).map_err(db_err)?;
        let facts = Facts {
            status: row.get(1).map_err(db_err)?,
            until: row.get(2).map_err(db_err)?,
            latest: row.get(3).map_err(db_err)?,
            other: row.get(4).map_err(db_err)?,
        };
        let mark = marks.get(&item).copied().unwrap_or_default();
        let cleared = facts.status == "needs_you" && facts.hidden(mark, through);
        let shown = facts.listed(at) && !cleared;
        let is_unread = shown && facts.unread(mark, seen);
        attention += u64::from(shown);
        unread += u64::from(is_unread);
        if let Some(&pos) = positions.get(&item) {
            let target = &mut board["items"][pos];
            target["uid"] = json!(item.to_string());
            target["lastEventId"] = json!(format!("e{}", facts.latest));
            target["othersLastEventId"] = json!(format!("e{}", facts.other));
            target["unread"] = json!(is_unread);
            target["cleared"] = json!(cleared);
            if facts.status == "needs_you" && mark != Mark::default() {
                target["mark"] = json!(mark);
            }
        }
    }
    board["counts"]["needsYou"] = json!(attention);
    board["counts"]["unreadNeedsYou"] = json!(unread);
    board["seenEventId"] = json!(format!("e{seen}"));
    board["clearedThrough"] = json!(format!("e{through}"));
    Ok(())
}
