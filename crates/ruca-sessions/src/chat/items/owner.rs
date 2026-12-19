//! Compact owner board pages and conditional changes to a selected set.
//! All item mutations and their replay receipt commit in one transaction.
use super::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn board_revision(db: &Connection, bot: Uuid) -> io::Result<u64> {
    // Revisions start at one and strictly increase for every persisted
    // event. Closed items remain in the table and never recycle numbers.
    db.query_row(
        "SELECT coalesce(sum(revision),0) FROM bot_items WHERE bot=?",
        [bot.to_string()],
        |r| r.get(0),
    )
    .map_err(db_err)
}
fn scope(chats: &Chats, bot: Uuid, ids: &[Uuid]) -> io::Result<Option<String>> {
    if ids.is_empty() {
        return Ok(None);
    }
    if ids.len() > 64 || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(invalid("Select at most 64 different bot chats"));
    }
    for &id in ids {
        chats.require_bot_chat(bot, id)?;
    }
    Ok(Some(serde_json::to_string(ids)?))
}

const FILTER: &str = " FROM bot_items i LEFT JOIN bot_item_snoozes s ON i.number=s.item
 WHERE i.bot=?1 AND (?2 IS NULL OR i.chat IN (SELECT value FROM json_each(?2)))";
impl Chats {
    /// Return summaries only. Full text and the change log need an item read.
    pub fn owner_board(
        &self,
        bot: Uuid,
        ids: &[Uuid],
        closed: bool,
        before: Option<u64>,
        limit: u16,
    ) -> io::Result<Value> {
        let size = page_limit(limit)?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        self.bot(bot)?;
        let ids = scope(self, bot, ids)?;
        let revision = board_revision(&tx, bot)?;
        let seen = if bots::inbox::has(&tx, "bot_board_seen")? {
            tx.query_row(
                "SELECT revision FROM bot_board_seen WHERE bot=?",
                [bot.to_string()],
                |r| r.get::<_, u64>(0),
            )
            .optional()
            .map_err(db_err)?
            .unwrap_or(0)
        } else {
            0
        };
        let at = now();
        let (total, finished, snoozed, attention): (u64, u64, u64, u64) = tx
            .query_row(
                &format!(
                    "SELECT count(*),count(*) FILTER(WHERE status IN ('done','canceled')),
                count(*) FILTER(WHERE status NOT IN ('done','canceled') AND until>?3),
                count(*) FILTER(WHERE status='needs_you' AND (until IS NULL OR until<=?3)){FILTER}"
                ),
                params![bot.to_string(), ids, at],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(db_err)?;
        let mut q = tx
            .prepare(&format!(
                "SELECT number,chat,title,status,revision,updated,until {FILTER}
             AND (status IN ('done','canceled'))=?3 AND (?4 IS NULL OR number<?4)
             ORDER BY number DESC LIMIT ?5"
            ))
            .map_err(db_err)?;
        let mut rows=q.query_map(params![bot.to_string(),ids,closed,before,size+1],|r|{
            let number=r.get::<_,u64>(0)?;
            let revision=r.get::<_,u64>(4)?;
            Ok(json!({"item":number,"chatId":r.get::<_,String>(1)?,"title":r.get::<_,String>(2)?,
              "status":r.get::<_,String>(3)?,"revision":revision,"review":format!("{number}:{revision}"),
              "updatedMs":r.get::<_,u64>(5)?,"snoozedUntilMs":r.get::<_,Option<u64>>(6)?.filter(|t|*t>at)}))
        }).map_err(db_err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)?;
        let next = if rows.len() > size {
            rows.pop();
            rows.last().map(|v| v["item"].clone())
        } else {
            None
        };
        Ok(
            json!({"botId":bot,"boardRevision":revision,"unseen":seen!=revision,"items":rows,"nextBefore":next,
          "counts":{"open":total-finished,"closed":finished,"snoozed":snoozed,"needsYou":attention}}),
        )
    }

    pub fn board_opened(&self, bot: Uuid, expected: u64) -> io::Result<Value> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.bot(bot)?;
        if board_revision(&tx, bot)? != expected {
            return Err(invalid("The board changed since it was displayed"));
        }
        tx.execute_batch("CREATE TABLE IF NOT EXISTS bot_board_seen(bot TEXT PRIMARY KEY,revision INTEGER NOT NULL)").map_err(db_err)?;
        tx.execute("INSERT INTO bot_board_seen(bot,revision) VALUES(?1,?2)
             ON CONFLICT(bot) DO UPDATE SET revision=excluded.revision WHERE revision!=excluded.revision",
             params![bot.to_string(),expected]).map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(json!({"botId":bot,"boardRevision":expected,"unseen":false}))
    }

    pub fn owner_item(
        &self,
        bot: Uuid,
        item: u64,
        before: Option<u64>,
        limit: u16,
    ) -> io::Result<Value> {
        let page = self.item_window(bot, item, before.unwrap_or(i64::MAX as u64), limit, true)?;
        Ok(
            json!({"item":page.item,"links":page.links,"events":page.events,"nextBefore":page.next_after}),
        )
    }

    pub fn change_item_statuses(
        &self,
        bot: Uuid,
        request: Uuid,
        items: &[String],
        status: Status,
        note: Option<String>,
        reason: Option<String>,
    ) -> io::Result<Value> {
        if request.is_nil()
            || !(1..=200).contains(&items.len())
            || (reason.is_some() != (status == Status::Canceled))
            || (status == Status::Canceled && note.is_some())
        {
            return Err(invalid(
                "Choose up to 200 item revisions. Supply a reason for cancellation.",
            ));
        }
        let bad = || invalid("Specify each item once as NUMBER:REVISION");
        let mut seen = BTreeSet::new();
        let mut selected = Vec::new();
        for key in items {
            let (id, rev) = key.split_once(':').ok_or_else(bad)?;
            let number = id.parse::<u64>().map_err(|_| bad())?;
            let revision = rev.parse::<u64>().map_err(|_| bad())?;
            if number == 0
                || revision == 0
                || number > i64::MAX as u64
                || revision > i64::MAX as u64
                || format!("{number}:{revision}") != *key
                || !seen.insert(number)
            {
                return Err(bad());
            }
            selected.push((number, revision));
        }
        let operation = serde_json::to_vec(&(bot, &selected, status, &note, &reason))?;
        let digest = ring::digest::digest(&ring::digest::SHA256, &operation);
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS bot_item_batches(request TEXT PRIMARY KEY,fingerprint BLOB NOT NULL,receipt TEXT NOT NULL)").map_err(db_err)?;
        let previous: Option<(Vec<u8>, String)> = tx
            .query_row(
                "SELECT fingerprint,receipt FROM bot_item_batches WHERE request=?",
                [request.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some((hash, receipt)) = previous {
            if hash != digest.as_ref() {
                return Err(invalid("The batch request ID is already in use"));
            }
            return Ok(serde_json::from_str(&receipt)?);
        }
        let mut receipts = Vec::new();
        for (number, revision) in selected {
            // Use the batch UUID for the first event to reserve it in the
            // same namespace as single-item mutations.
            let event = if receipts.is_empty() {
                request
            } else {
                Uuid::new_v4()
            };
            let change = Change::Set {
                number,
                title: None,
                description: None,
                done_means: None,
                status: Some(status),
                note: note.clone(),
                reason: reason.clone(),
            };
            receipts.push(self.apply_item(
                &tx,
                bot,
                event,
                Some(revision),
                change,
                Some(request),
            )?);
        }
        let result =
            json!({"requestId":request,"items":receipts,"boardRevision":board_revision(&tx,bot)?});
        tx.execute(
            "INSERT INTO bot_item_batches(request,fingerprint,receipt) VALUES(?,?,?)",
            params![request.to_string(), digest.as_ref(), result.to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
}
