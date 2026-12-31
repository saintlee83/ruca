//! Point lookups for a paired chat's original send IDs. The host pins the
//! same independent native conversation and active account as for Find.
use super::{Chats, MAX_SEQUENCE, SETTLED, Target, Uuid, db_err, invalid, io, params};

impl Target {
    /// Check admission. A retry after editing, removing or sending
    /// the queue entry still has the same receipt. The agent.send ledger
    /// has a separate runtime binding and is never consulted here.
    pub fn send_recorded(&self, chats: &Chats, request: Uuid) -> io::Result<bool> {
        // Match queue_once exactly, including a nil UUID accepted by old senders.
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        self.validate(chats)?;
        let chat = self.id.to_string();
        let request = request.to_string();
        let recorded = (tx.table_exists(None, "paired_queue_receipts").map_err(db_err)?
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM paired_queue_receipts WHERE chat=? AND request=?)",
                params![chat, request], |row| row.get::<_, bool>(0)
            ).map_err(db_err)?)
            || (tx.table_exists(None, "chat_queue_batches").map_err(db_err)?
                && tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM chat_queue_batches WHERE chat=? AND request=?)",
                    params![chat, request], |row| row.get::<_, bool>(0)
                ).map_err(db_err)?);
        tx.commit().map_err(db_err)?;
        self.validate(chats)?;
        Ok(recorded)
    }

    /// A queue item can identify a turn directly or be one of the cards
    /// combined into a single turn. Resolve both in the current context,
    /// without reading message bodies or returning worker identifiers.
    pub fn earlier_operations(
        &self,
        chats: &Chats,
        operations: &[Uuid],
        before: u64,
        epoch: Option<&str>,
    ) -> io::Result<Option<u64>> {
        if !(1..=128).contains(&operations.len())
            || before > MAX_SEQUENCE
            || epoch.is_some_and(|value| {
                value.is_empty() || value.len() > 128 || value.chars().any(char::is_control)
            })
        {
            return Err(invalid("Check the operation IDs, context and turn number"));
        }
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        self.validate(chats)?;
        let (floor, version, _) = self.position(chats)?;
        if epoch.is_some_and(|expected| expected != version) || before <= floor.saturating_add(1) {
            return Ok(None);
        }
        // These optional tables are created by the first corresponding
        // send. Looking for a missing receipt must not initialize either.
        let admitted = if tx
            .table_exists(None, "paired_queue_receipts")
            .map_err(db_err)?
        {
            "UNION SELECT item FROM paired_queue_receipts WHERE chat=?1 AND request IN ids"
        } else {
            ""
        };
        let batches = if tx
            .table_exists(None, "chat_queue_batches")
            .map_err(db_err)?
        {
            "UNION SELECT b.session FROM chat_queue_batches b
               JOIN turns t ON t.chat=b.chat AND t.number=b.turn AND t.session=b.session
               WHERE b.chat=?1 AND b.request IN (
                 SELECT id FROM ids UNION SELECT request FROM chat_queue_batch_items WHERE item IN cards
               )"
        } else {
            ""
        };
        let earliest = tx
            .query_row(
                &format!(
                    "WITH ids(id) AS (SELECT value FROM json_each(?2)),
                 cards(id) AS (SELECT id FROM ids {admitted}),
                 operations(id) AS (SELECT id FROM cards {batches})
                 SELECT min(number) FROM turns
                 WHERE chat=?1 AND session IN operations AND number>?3 AND number<?4 AND {SETTLED}"
                ),
                params![
                    self.id.to_string(),
                    serde_json::to_string(operations)?,
                    floor,
                    before
                ],
                |row| row.get(0),
            )
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        self.validate(chats)?;
        Ok(if self.position(chats)?.1 == version {
            earliest
        } else {
            None
        })
    }
}
