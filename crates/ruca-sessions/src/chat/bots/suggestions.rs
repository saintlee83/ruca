//! On-demand suggestions from the bot's existing board. Starting a suggestion
//! produces an unsent draft. It does not create a worker or send a prompt.
use super::*;
use rusqlite::Transaction;
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub suggestion_id: u64,
    pub item: u64,
    pub revision: u64,
    pub title: String,
    pub why: String,
    pub created_ms: u64,
    pub unseen: bool,
}

const ACTIVE: &str = "
    FROM bot_next n JOIN bot_items b ON b.number=n.item AND b.bot=n.bot AND b.revision=n.revision
    WHERE n.bot=?1 AND n.outcome IS NULL AND b.status IN ('planned','waiting','needs_you')
      AND NOT EXISTS (SELECT 1 FROM bot_item_snoozes WHERE item=b.number AND until>?2)";
fn schema(tx: &Transaction<'_>) -> io::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_next(
      id INTEGER PRIMARY KEY, bot TEXT NOT NULL, item INTEGER NOT NULL, revision INTEGER NOT NULL,
      created INTEGER NOT NULL, seen INTEGER NOT NULL DEFAULT 0, outcome TEXT,
      UNIQUE(bot,item,revision));
      CREATE INDEX IF NOT EXISTS bot_next_active ON bot_next(bot,outcome,id);",
    )
    .map_err(db_err)
}
impl Chats {
    /// Offer at most 20 active items. Dismissed suggestions stay dismissed
    /// until the owner changes that item. Running again is safe after reply loss.
    pub fn suggest_board_items(&self, bot: Uuid) -> io::Result<Vec<Suggestion>> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.bot(bot)?;
        schema(&tx)?;
        let assigned = items::suggestion_filter(&tx)?;
        let time = now();
        let active: u64 = tx
            .query_row(
                &format!("SELECT count(*) {ACTIVE} {assigned}"),
                params![bot.to_string(), time],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        tx.execute(&format!("INSERT INTO bot_next(bot,item,revision,created)
            SELECT b.bot,b.number,b.revision,?2 FROM bot_items b
             WHERE b.bot=?1 AND b.status IN ('planned','waiting','needs_you')
               AND NOT EXISTS(SELECT 1 FROM bot_item_snoozes WHERE item=b.number AND until>?2)
               AND NOT EXISTS(SELECT 1 FROM bot_next n WHERE n.bot=b.bot AND n.item=b.number AND n.revision=b.revision)
               {assigned}
             ORDER BY CASE b.status WHEN 'needs_you' THEN 0 WHEN 'waiting' THEN 1 ELSE 2 END, b.updated DESC,b.number DESC LIMIT ?3"),
            params![bot.to_string(),time,20u64.saturating_sub(active)]).map_err(db_err)?;
        let rows = self.bot_suggestions(bot)?;
        tx.commit().map_err(db_err)?;
        Ok(rows)
    }

    pub fn bot_suggestions(&self, bot: Uuid) -> io::Result<Vec<Suggestion>> {
        self.bot(bot)?;
        if !inbox::has(&self.db, "bot_next")? {
            return Ok(vec![]);
        }
        let assigned = items::suggestion_filter(&self.db)?;
        let mut stmt=self.db.prepare(&format!(
            "SELECT n.id,n.item,n.revision,b.title,b.status,n.created,NOT n.seen {ACTIVE} {assigned} ORDER BY n.id LIMIT 20"
        )).map_err(db_err)?;
        stmt.query_map(params![bot.to_string(), now()], |r| {
            let state: String = r.get(4)?;
            Ok(Suggestion {
                suggestion_id: r.get(0)?,
                item: r.get(1)?,
                revision: r.get(2)?,
                title: r.get(3)?,
                why: match state.as_str() {
                    "needs_you" => "This item needs your input.",
                    "waiting" => "Check whether the blocker is resolved.",
                    _ => "This item is planned and ready for review.",
                }
                .into(),
                created_ms: r.get(5)?,
                unseen: r.get(6)?,
            })
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)
    }

    pub fn mark_suggestions_seen(&self, bot: Uuid, through: u64) -> io::Result<usize> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let rows = self.bot_suggestions(bot)?;
        if !rows.iter().any(|e| e.suggestion_id == through) {
            return Err(invalid("Choose the last visible suggestion"));
        }
        let mut count = 0;
        for row in rows
            .iter()
            .filter(|e| e.unseen && e.suggestion_id <= through)
        {
            count += tx
                .execute(
                    "UPDATE bot_next SET seen=1 WHERE bot=? AND id=?",
                    params![bot.to_string(), row.suggestion_id],
                )
                .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        Ok(count)
    }

    pub fn resolve_suggestion(
        &self,
        bot: Uuid,
        id: u64,
        start: bool,
    ) -> io::Result<Option<String>> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.bot(bot)?;
        schema(&tx)?;
        let outcome = if start { "started" } else { "dismissed" };
        let assigned = items::suggestion_filter(&tx)?;
        let selected: Option<(String, String, String)> = tx
            .query_row(
                &format!("SELECT b.title,b.description,b.done_means FROM bot_next n
             JOIN bot_items b ON b.number=n.item AND b.bot=n.bot AND b.revision=n.revision
             WHERE n.bot=?1 AND n.id=?2 AND (n.outcome IS NULL OR n.outcome=?3)
             AND b.status IN ('planned','waiting','needs_you')
             AND NOT EXISTS (SELECT 1 FROM bot_item_snoozes WHERE item=b.number AND until>?4) {assigned}"),
                params![bot.to_string(), id, outcome, now()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        let (title, description, done) =
            selected.ok_or_else(|| invalid("Review the current suggestion and item revision"))?;
        tx.execute(
            "UPDATE bot_next SET seen=1,outcome=? WHERE id=? AND bot=? AND outcome IS NULL",
            params![outcome, id, bot.to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(start.then(|| {
            [title, description, done]
                .into_iter()
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n\n")
        }))
    }
}
