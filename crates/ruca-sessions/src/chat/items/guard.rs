//! An item stays open while work linked to it is still going: a running worker,
//! an enabled automation, or a pull request Ruca last saw open. No request is
//! sent to decide it.
use super::*;

#[cfg(test)]
mod tests;

/// How long a pull request counts as open after Ruca last saw it open. A project
/// that is never read again must not keep its items open for good.
const PULL_KNOWN_MS: u64 = 24 * 60 * 60 * 1000;

/// The trigger also refuses a close from an earlier Ruca on the same database.
pub(in crate::chat) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS bot_item_open_pulls(reference TEXT PRIMARY KEY,seen INTEGER NOT NULL);
         CREATE TRIGGER IF NOT EXISTS bot_item_close_guard BEFORE UPDATE OF status ON bot_items
            WHEN NEW.status IN ('done','canceled') AND OLD.status NOT IN ('done','canceled')
            BEGIN
                SELECT RAISE(ABORT,'This item still has a live worker. Stop it or let it finish first.')
                    WHERE EXISTS(SELECT 1 FROM bot_item_links l JOIN turns t ON t.chat=l.reference
                        WHERE l.item=NEW.number AND l.kind='task' AND t.state IN ('queued','running'));
                SELECT RAISE(ABORT,'This item still has an active wait. Turn off its linked automation first.')
                    WHERE EXISTS(SELECT 1 FROM bot_item_links l JOIN schedule_definitions s ON s.id=l.reference
                        WHERE l.item=NEW.number AND l.kind='schedule' AND s.enabled<>0);
                SELECT RAISE(ABORT,'This item still has an open pull request. Merge or close it first.')
                    WHERE EXISTS(SELECT 1 FROM bot_item_links l JOIN bot_item_open_pulls p ON p.reference=l.reference
                        WHERE l.item=NEW.number AND l.kind='url'
                          AND p.seen>CAST(strftime('%s','now') AS INTEGER)*1000-{PULL_KNOWN_MS});
            END;"
    ))
    .map_err(db_err)
}

/// Names what the trigger would refuse. Runs inside the closing transaction.
pub(super) fn check(chats: &Chats, number: u64) -> io::Result<()> {
    let list = |sql: &str| -> io::Result<Vec<String>> {
        chats
            .db
            .prepare(sql)
            .map_err(db_err)?
            .query_map([number], |r| r.get(0))
            .map_err(db_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_err)
    };
    // A worker that died without reporting must not keep its item open.
    for chat in list(
        "SELECT l.reference FROM bot_item_links l JOIN turns t ON t.chat=l.reference
         WHERE l.item=? AND l.kind='task' AND t.state IN ('queued','running')",
    )? {
        chats.reconcile(chat.parse().map_err(io::Error::other)?)?;
    }
    let work = list(&format!(
        "SELECT 'Live worker: '||w.title FROM bot_item_links l JOIN bot_work w ON w.chat=l.reference
            JOIN turns t ON t.chat=w.chat AND t.state IN ('queued','running')
            WHERE l.item=?1 AND l.kind='task'
         UNION ALL SELECT 'Active wait: '||s.name FROM bot_item_links l JOIN schedule_definitions s ON s.id=l.reference
            WHERE l.item=?1 AND l.kind='schedule' AND s.enabled<>0
         UNION ALL SELECT 'Open pull request: '||l.reference FROM bot_item_links l
            JOIN bot_item_open_pulls p ON p.reference=l.reference
            WHERE l.item=?1 AND l.kind='url' AND p.seen>{}",
        now().saturating_sub(PULL_KNOWN_MS)
    ))?;
    if work.is_empty() {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::ResourceBusy,
        format!(
            "Item {number} still has open work. Finish or stop it first.\n{}",
            work.join("\n")
        ),
    ))
}

fn github_pull(reference: &str) -> Option<(String, u64)> {
    let url = url::Url::parse(reference).ok()?;
    if !matches!(url.host_str()?, "github.com" | "www.github.com") {
        return None;
    }
    let mut parts = url.path_segments()?;
    let repo = format!("{}/{}", parts.next()?, parts.next()?);
    (parts.next()? == "pull").then_some(())?;
    Some((repo, parts.next()?.parse().ok()?))
}

impl Chats {
    /// Keeps what a read of one GitHub repository's pull requests says about the ones linked to items.
    /// One in neither list is closed only if `open` is the whole list (`all_open`). Otherwise what was known stays.
    pub fn note_open_pulls(
        &self,
        repo: &str,
        open: &[u64],
        all_open: bool,
        closed: &[u64],
    ) -> io::Result<()> {
        let linked = self
            .db
            .prepare(
                "SELECT DISTINCT reference FROM bot_item_links
                 WHERE kind='url' AND reference LIKE '%github.com/%/pull/%'",
            )
            .map_err(db_err)?
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        let at = now();
        for reference in linked {
            let Some((_, number)) =
                github_pull(&reference).filter(|(name, _)| name.eq_ignore_ascii_case(repo))
            else {
                continue;
            };
            // The closed list is read last, so it wins.
            if closed.contains(&number) || (all_open && !open.contains(&number)) {
                self.db.execute(
                    "DELETE FROM bot_item_open_pulls WHERE reference=?",
                    [&reference],
                )
            } else if open.contains(&number) {
                self.db.execute(
                    "INSERT INTO bot_item_open_pulls(reference,seen) VALUES(?,?)
                     ON CONFLICT(reference) DO UPDATE SET seen=excluded.seen",
                    params![reference, at],
                )
            } else {
                continue;
            }
            .map_err(db_err)?;
        }
        Ok(())
    }
}
