//! The same read marks as Activity, with owner-directed handoffs placed
//! below their originating task. Never match by bot name or workspace path.
use super::*;
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

pub struct TreeQuery {
    pub chat_id: Option<Uuid>,
    pub after: Option<Uuid>,
    pub limit: u16,
    pub finished_after: Option<(u64, Uuid)>,
    pub running_after: Option<Uuid>,
}

// A target's later messages are not the result of the original handoff.
// On a paired connection require both bots' grants and the same live edge.
const WORKERS: &str = "
WITH workers AS (
    SELECT h.id AS key,w.title,w.chat,t.state,t.created,t.finished,
           t.state IN ('queued','running') AS active,
           coalesce(t.finished,t.created) AS stamp
      FROM bot_handoffs h
      JOIN bot_work parent ON parent.chat=h.parent AND parent.bot=h.sender
      JOIN bot_work w ON w.chat=h.child AND w.bot=h.target
      JOIN turns t ON t.chat=h.child AND t.number=h.turn
     WHERE h.sender=?1 AND (?2 IS NULL OR h.parent=?2)
       AND NOT EXISTS(SELECT 1 FROM bot_group_chats c WHERE c.chat IN (h.parent,h.child))
       AND (?3 IS NULL OR (h.target IN (SELECT value FROM json_each(?3))
            AND EXISTS(SELECT 1 FROM bot_handoff_grants g WHERE g.sender=h.sender
                 AND g.target=h.target AND g.generation=h.grant_generation)))
)";

struct Workers<'a> {
    bot: String,
    parent: String,
    scope: Option<&'a str>,
}

impl Workers<'_> {
    fn add(&self, db: &Connection, node: &mut Value, query: &TreeQuery) -> io::Result<()> {
        let (running, finished, failed): (u64, u64, u64) = db
            .query_row(
                &format!(
                    "{WORKERS}
            SELECT count(*) FILTER(WHERE active),count(*) FILTER(WHERE NOT active),
                count(*) FILTER(WHERE NOT active AND state!='completed') FROM workers"
                ),
                params![self.bot, self.parent, self.scope],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(db_err)?;
        node["runningTotal"] = json!(running);
        node["finishedTotal"] = json!(finished);
        node["failedTotal"] = json!(failed);
        for active in [true, false] {
            let (kind, next, limit, cursor) = if active {
                (
                    "running",
                    "nextRunningAfter",
                    if query.chat_id.is_some() { 8 } else { 5 },
                    query.running_after.map(|key| (None, key)),
                )
            } else {
                (
                    "finished",
                    "nextFinishedAfter",
                    if query.chat_id.is_some() { 8 } else { 2 },
                    query.finished_after.map(|(at, key)| (Some(at), key)),
                )
            };
            node[kind] = json!([]);
            if let Some((at, key)) = cursor {
                let matches:bool = db.query_row(&format!("{WORKERS}
                    SELECT EXISTS(SELECT 1 FROM workers WHERE active=?4 AND key=?5 AND (?6 IS NULL OR stamp=?6))"),
                    params![self.bot,self.parent,self.scope,active,key.to_string(),at],
                    |r|r.get(0)).map_err(db_err)?;
                if !matches {
                    return Err(invalid("Choose a worker on the current chat page"));
                }
            }
            if (active && running == 0) || (!active && finished == 0) {
                continue;
            }
            let mut stmt=db.prepare_cached(&format!("{WORKERS}
                SELECT key,title,state,created,finished,stamp FROM workers
                 WHERE active=?4 AND (?5 IS NULL OR (stamp,key)<(SELECT stamp,key FROM workers WHERE key=?5))
                 ORDER BY stamp DESC,key DESC LIMIT ?6")).map_err(db_err)?;
            let mut rows = stmt
                .query(params![
                    self.bot,
                    self.parent,
                    self.scope,
                    active,
                    cursor.map(|(_, id)| id.to_string()),
                    limit + 1
                ])
                .map_err(db_err)?;
            let mut values = Vec::new();
            let mut last = Value::Null;
            while let Some(row) = rows.next().map_err(db_err)? {
                if values.len() == limit {
                    node[next] = last;
                    break;
                }
                let key: String = row.get(0).map_err(db_err)?;
                let state: String = row.get(2).map_err(db_err)?;
                let status = if active {
                    "running"
                } else if state == "completed" {
                    "done"
                } else {
                    "failed"
                };
                let mut worker = json!({"key":key,"title":row.get::<_,String>(1).map_err(db_err)?,
                    "state":status,"startedAt":row.get::<_,u64>(3).map_err(db_err)?,"host":"local"});
                last = if active {
                    json!(key)
                } else {
                    let stamp: u64 = row.get(5).map_err(db_err)?;
                    worker["settledAt"] = json!(stamp);
                    if row.get::<_, Option<u64>>(4).map_err(db_err)?.is_none() {
                        worker["settledUndated"] = json!(true);
                    }
                    json!({"at":stamp,"key":key})
                };
                values.push(worker);
            }
            node[kind] = Value::Array(values);
        }
        Ok(())
    }
}

impl Chats {
    /// None is a local owner read. A paired reader supplies its exact list
    /// of bot-tree grants. Neither case returns any message or tool text.
    pub fn bot_chat_tree(
        &self,
        bot: Uuid,
        query: TreeQuery,
        granted: Option<&[Uuid]>,
    ) -> io::Result<Value> {
        if !(1..=50).contains(&query.limit)
            || (query.chat_id.is_some() && query.after.is_some())
            || query
                .finished_after
                .is_some_and(|(at, key)| at > i64::MAX as u64 || key.is_nil())
            || query.running_after.is_some_and(|key| key.is_nil())
            || (query.chat_id.is_none()
                && (query.finished_after.is_some() || query.running_after.is_some()))
        {
            return Err(invalid(
                "Choose a chat page of 1 to 50, or one chat and its worker cursors",
            ));
        }
        if granted.is_some_and(|ids| !ids.contains(&bot) || ids.len() > 128) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.bot(bot)?;
        self.reconcile_bot_activity(bot, query.chat_id)?;
        let scope = granted.map(serde_json::to_string).transpose()?;
        let selected = query.chat_id.map(|v| v.to_string());
        let id = bot.to_string();
        let children = {
            let mut stmt = self
                .db
                .prepare_cached(&format!("{WORKERS} SELECT chat FROM workers WHERE active"))
                .map_err(db_err)?;
            stmt.query_map(params![id, selected, scope], |row| row.get::<_, String>(0))
                .map_err(db_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(db_err)?
        };
        for chat in children {
            self.reconcile(chat.parse().map_err(io::Error::other)?)?;
        }
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let seen = if has(&tx, "bot_chat_seen")? {
            "SELECT chat,version FROM bot_chat_seen WHERE bot=?1"
        } else {
            "SELECT NULL AS chat,NULL AS version WHERE 0"
        };
        let mut stmt=tx.prepare(&format!(
            "{ACTIVITY}, seen AS ({seen}), facts AS (
                SELECT a.*,s.version IS NOT a.version AS unread,
                       coalesce(a.finished,t.created,a.created) AS latest,
                       CASE WHEN a.kind='thread' AND a.title='home' THEN 'home'
                            WHEN EXISTS(SELECT 1 FROM scheduled_work sw WHERE sw.chat=a.chat)
                              OR EXISTS(SELECT 1 FROM bot_events e WHERE e.chat=a.chat) THEN 'automation'
                            ELSE 'side' END AS origin,
                       CASE WHEN EXISTS(SELECT 1 FROM bot_items i WHERE i.bot=?1 AND i.chat=a.chat AND i.status='needs_you')
                                THEN 'needs-you'
                            WHEN a.state IN ('running','queued') THEN 'replying'
                            ELSE 'idle' END AS live
                FROM activity a LEFT JOIN seen s ON s.chat=a.chat LEFT JOIN turns t ON t.number=a.number
               WHERE NOT EXISTS(SELECT 1 FROM bot_group_chats c WHERE c.chat=a.chat)
            ), ranked AS (
                SELECT *,CASE WHEN origin='home' THEN 3 WHEN live='needs-you' THEN 2
                             WHEN live='replying' THEN 1 ELSE 0 END AS priority FROM facts
            )
            SELECT chat,title,origin,live,latest,unread,version,state FROM ranked
             WHERE (?2 IS NULL OR chat=?2)
               AND (?3 IS NULL OR (priority,latest,chat)<(SELECT priority,latest,chat FROM ranked WHERE chat=?3))
             ORDER BY priority DESC,latest DESC,chat DESC LIMIT ?4"
        )).map_err(db_err)?;
        let mut rows = stmt
            .query(params![
                id,
                selected,
                query.after.map(|v| v.to_string()),
                query.limit + 1
            ])
            .map_err(db_err)?;
        let mut chats = Vec::<Value>::new();
        let mut next = Value::Null;
        while let Some(row) = rows.next().map_err(db_err)? {
            if chats.len() == usize::from(query.limit) {
                next = chats.last().unwrap()["chatId"].clone();
                break;
            }
            let chat: String = row.get(0).map_err(db_err)?;
            let mut node = json!({"chatId":chat,"title":row.get::<_,String>(1).map_err(db_err)?,
                "origin":row.get::<_,String>(2).map_err(db_err)?,"live":row.get::<_,String>(3).map_err(db_err)?,
                "lastActiveAt":row.get::<_,u64>(4).map_err(db_err)?,"unread":row.get::<_,bool>(5).map_err(db_err)?,
                "version":row.get::<_,String>(6).map_err(db_err)?,"state":row.get::<_,String>(7).map_err(db_err)?,
                "closed":false});
            Workers {
                bot: id.clone(),
                parent: chat,
                scope: scope.as_deref(),
            }
            .add(&tx, &mut node, &query)?;
            chats.push(node);
        }
        if selected.is_some() && chats.is_empty() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut result = json!({"chats":chats,"workspaceChats":{}});
        if !next.is_null() {
            result["nextAfter"] = next;
        }
        Ok(result)
    }
}
