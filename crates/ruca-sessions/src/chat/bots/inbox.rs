//! Public bot activity contains names and lifecycle state, never message text,
//! private workspace paths, handoff senders, worker errors or provider output.
use super::*;
use rusqlite::Transaction;

pub enum Filter<'a> {
    All,
    Threads,
    Search(&'a str),
    Unseen,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub session_id: Uuid,
    pub kind: String,
    pub title: String,
    pub created_ms: u64,
    pub turn: Option<u64>,
    pub state: String,
    pub finished_ms: Option<u64>,
    pub version: String,
    pub unseen: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub entries: Vec<Entry>,
    pub next_after: Option<Uuid>,
}

pub(in crate::chat) fn has(db: &Connection, table: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
        [table],
        |r| r.get(0),
    )
    .map_err(db_err)
}

// Each numbered turn is immutable once settled. A running turn gets a new
// version on settlement even when both events fall in the same millisecond.
const ACTIVITY:&str="
WITH entry(chat,kind,title,created,initial) AS (
    SELECT chat,'thread',name,created,'idle' FROM bot_threads WHERE bot=?1
    UNION ALL
    SELECT chat,'task',title,created,CASE WHEN error IS NULL THEN 'pending' ELSE 'failed' END
    FROM bot_work WHERE bot=?1
), activity AS (
    SELECT e.*,t.number,coalesce(t.state,e.initial) AS state,t.finished,
           coalesce(t.number,0)||'/'||coalesce(t.state,e.initial)||'/'||coalesce(t.finished,0) AS version
      FROM entry e LEFT JOIN turns t ON t.number=(
          SELECT max(number) FROM turns WHERE chat=e.chat
      )
)";
impl Chats {
    pub fn bot_activity(
        &self,
        bot: Uuid,
        filter: Filter<'_>,
        after: Option<Uuid>,
        limit: u16,
    ) -> io::Result<Page> {
        if !(1..=100).contains(&limit) {
            return Err(invalid("Choose a page size of 1 to 100"));
        }
        self.bot(bot)?;
        let query = if let Filter::Search(text) = filter {
            let q = text.trim();
            if q.is_empty() || q.encode_utf16().count() > 200 || q.chars().any(char::is_control) {
                return Err(invalid("Search for up to 200 characters"));
            }
            Some(q)
        } else {
            None
        };
        let seen = if has(&self.db, "bot_chat_seen")? {
            "SELECT chat,version FROM bot_chat_seen WHERE bot=?1"
        } else {
            "SELECT NULL AS chat,NULL AS version WHERE 0"
        };
        let mut stmt = self
            .db
            .prepare(&format!(
                "{ACTIVITY}, seen AS ({seen})
            SELECT a.chat,a.kind,a.title,a.created,a.number,a.state,a.finished,a.version,
                   s.version IS NOT a.version AS unseen
            FROM activity a LEFT JOIN seen s ON s.chat=a.chat
            WHERE (?2 IS NULL OR (a.created,a.chat)<(SELECT created,chat FROM entry WHERE chat=?2))
              AND (?3 IS NULL OR instr(lower(a.title),lower(?3))>0)
              AND (NOT ?4 OR a.kind='thread') AND (NOT ?5 OR s.version IS NOT a.version)
            ORDER BY a.created DESC,a.chat DESC LIMIT ?6"
            ))
            .map_err(db_err)?;
        let mut entries = stmt
            .query_map(
                params![
                    bot.to_string(),
                    after.map(|v| v.to_string()),
                    query,
                    matches!(filter, Filter::Threads),
                    matches!(filter, Filter::Unseen),
                    limit + 1
                ],
                |row| {
                    let chat: String = row.get(0)?;
                    Ok(Entry {
                        session_id: chat.parse().map_err(|_| rusqlite::Error::InvalidQuery)?,
                        kind: row.get(1)?,
                        title: row.get(2)?,
                        created_ms: row.get(3)?,
                        turn: row.get(4)?,
                        state: row.get(5)?,
                        finished_ms: row.get(6)?,
                        version: row.get(7)?,
                        unseen: row.get(8)?,
                    })
                },
            )
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        let next_after = if entries.len() > usize::from(limit) {
            entries.pop();
            entries.last().map(|e| e.session_id)
        } else {
            None
        };
        Ok(Page {
            entries,
            next_after,
        })
    }

    /// Mark only the selected revision. A delayed acknowledgement cannot
    /// clear a newer completion or a different bot's badge.
    pub fn mark_bot_chat_seen(&self, bot: Uuid, chat: Uuid, version: &str) -> io::Result<()> {
        if version.is_empty() || version.len() > 128 {
            return Err(invalid("Specify the observed chat version"));
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.bot(bot)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS bot_chat_seen(
            bot TEXT NOT NULL,chat TEXT NOT NULL,version TEXT NOT NULL,PRIMARY KEY(bot,chat))",
        )
        .map_err(db_err)?;
        let written = tx
            .execute(
                &format!(
                    "{ACTIVITY}
            INSERT INTO bot_chat_seen(bot,chat,version)
            SELECT ?1,chat,version FROM activity WHERE chat=?2 AND version=?3
            ON CONFLICT(bot,chat) DO UPDATE SET version=excluded.version"
                ),
                params![bot.to_string(), chat.to_string(), version],
            )
            .map_err(db_err)?;
        if written != 1 {
            return Err(invalid(
                "Choose a current conversation belonging to this bot",
            ));
        }
        tx.commit().map_err(db_err)
    }
}
