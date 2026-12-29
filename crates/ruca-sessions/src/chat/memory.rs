//! Owner-written facts for new local bot conversations, including scoped, reversible history.
use super::*;
use rusqlite::Transaction;

pub mod tidy;

const DAYS_90_MS: u64 = 90 * 24 * 60 * 60 * 1000;
/// What a new conversation is given of a bot's facts, newest first.
pub const MAX_CONTEXT_FACTS: usize = 200;
pub const MAX_CONTEXT_BYTES: usize = 16 * 1024;

pub(super) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS bot_memory_facts(id TEXT PRIMARY KEY,bot TEXT NOT NULL,text TEXT,version INTEGER NOT NULL,origin INTEGER NOT NULL,UNIQUE(bot,text));
        CREATE INDEX IF NOT EXISTS bot_memory_current ON bot_memory_facts(bot,version) WHERE text IS NOT NULL;
        CREATE TABLE IF NOT EXISTS bot_memory_history(seq INTEGER PRIMARY KEY AUTOINCREMENT,bot TEXT NOT NULL,fact TEXT NOT NULL,at INTEGER NOT NULL,
            old TEXT,new TEXT,previous INTEGER NOT NULL,undo_of INTEGER UNIQUE);
        CREATE INDEX IF NOT EXISTS bot_memory_log ON bot_memory_history(bot,seq);
        CREATE INDEX IF NOT EXISTS bot_memory_fact_log ON bot_memory_history(fact);")
}

#[derive(Serialize)]
pub struct Fact {
    pub id: String,
    pub text: String,
    pub version: u64,
}
#[derive(Serialize)]
pub struct Entry {
    pub seq: u64,
    pub fact: String,
    pub at_ms: u64,
    pub old: Option<String>,
    pub new: Option<String>,
    pub undo_of: Option<u64>,
}
#[derive(Serialize)]
pub struct Receipt {
    pub fact: String,
    pub sequence: u64,
    pub changed: bool,
}

/// Whether a line looks like it holds a password, key or token.
pub fn credential_like(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    if lower.contains("-----begin ") && lower.contains("private key-----") {
        return true;
    }
    for word in lower.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')) {
        if [
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "github_pat_",
            "glpat-",
            "sk-",
            "xoxb-",
            "xoxa-",
            "xoxp-",
            "xoxr-",
            "xoxs-",
        ]
        .iter()
        .any(|prefix| word.strip_prefix(prefix).is_some_and(|s| s.len() >= 10))
            || (word.starts_with("akia") && word.len() == 20)
        {
            return true;
        }
    }
    for (i, _) in lower.match_indices([':', '=']) {
        let head = lower[..i]
            .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '\\'));
        let key = head
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .next()
            .unwrap_or("")
            .replace(['_', '-'], "");
        if [
            "password",
            "token",
            "apikey",
            "clientsecret",
            "secret",
            "accountkey",
            "accesskey",
            "privatekey",
        ]
        .iter()
        .any(|s| key.ends_with(s))
        {
            return true;
        }
    }
    let mut words = lower.split_whitespace().peekable();
    while let Some(word) = words.next() {
        if word.trim_start_matches(['\'', '"']).eq("bearer")
            && words.peek().is_some_and(|s| s.len() >= 16)
        {
            return true;
        }
        if let Some((prefix, host)) = word.rsplit_once('@') {
            let userinfo = prefix.rsplit('/').next().unwrap_or("");
            if !host.is_empty()
                && userinfo
                    .split_once(':')
                    .is_some_and(|(u, p)| !u.is_empty() && !p.is_empty())
            {
                return true;
            }
        }
    }
    false
}

pub(super) fn validate(text: &str) -> io::Result<()> {
    if text.trim().is_empty()
        || text != text.trim()
        || text.chars().any(char::is_control)
        || text.encode_utf16().count() > 1000
    {
        return Err(invalid(
            "Use one trimmed memory line of 1–1000 UTF-16 units",
        ));
    }
    if credential_like(text) {
        return Err(invalid(
            "Credential-like text cannot be stored as a bot memory",
        ));
    }
    Ok(())
}

/// What the last nightly tidy-up changed stays as long as its undo is offered.
pub(super) fn prune(tx: &Transaction<'_>, bot: &str) -> io::Result<()> {
    tx.execute("DELETE FROM bot_memory_history WHERE bot=?1 AND NOT EXISTS(SELECT 1 FROM bot_tidy_ups t
            WHERE t.bot=?1 AND NOT t.undone AND seq BETWEEN t.first AND t.last) AND (at<?2 OR seq<(SELECT seq FROM bot_memory_history WHERE bot=?1 ORDER BY seq DESC LIMIT 1 OFFSET 999))",
        params![bot,now().saturating_sub(DAYS_90_MS)]).map_err(db_err)?;
    tx.execute("DELETE FROM bot_memory_facts WHERE bot=? AND text IS NULL AND NOT EXISTS(SELECT 1 FROM bot_memory_history WHERE fact=bot_memory_facts.id)",[bot]).map_err(db_err)?;
    Ok(())
}

/// Writes one change to a fact with its history, inside the caller's transaction.
pub(super) fn record(
    tx: &Transaction<'_>,
    bot: &str,
    id: &str,
    old: Option<&str>,
    new: Option<&str>,
    previous: u64,
) -> io::Result<u64> {
    tx.execute(
        "INSERT INTO bot_memory_history(bot,fact,at,old,new,previous) VALUES(?,?,?,?,?,?)",
        params![bot, id, now(), old, new, previous],
    )
    .map_err(db_err)?;
    let seq = tx.last_insert_rowid() as u64;
    tx.execute("INSERT INTO bot_memory_facts(id,bot,text,version,origin) VALUES(?1,?2,?3,?4,?4) ON CONFLICT(id) DO UPDATE SET text=excluded.text,version=excluded.version,origin=excluded.origin",params![id,bot,new,seq]).map_err(db_err)?;
    Ok(seq)
}

fn entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        seq: r.get(0)?,
        fact: r.get(1)?,
        at_ms: r.get(2)?,
        old: r.get(3)?,
        new: r.get(4)?,
        undo_of: r.get(5)?,
    })
}

fn list_limit(limit: u16) -> io::Result<()> {
    if !(1..=100).contains(&limit) {
        return Err(invalid("Use a page size between 1 and 100"));
    }
    Ok(())
}

impl Chats {
    pub fn memory_facts(
        &self,
        bot: Uuid,
        before: Option<u64>,
        limit: u16,
    ) -> io::Result<Vec<Fact>> {
        list_limit(limit)?;
        self.bot(bot)?;
        let mut q=self.db.prepare("SELECT id,text,version FROM bot_memory_facts WHERE bot=?1 AND text IS NOT NULL AND (?2 IS NULL OR version<?2) ORDER BY version DESC LIMIT ?3").map_err(db_err)?;
        q.query_map(params![bot.to_string(), before, limit], |r| {
            Ok(Fact {
                id: r.get(0)?,
                text: r.get(1)?,
                version: r.get(2)?,
            })
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)
    }

    // Only the selected bot's facts reach the start of its own session.
    pub(super) fn memory_context(&self, bot: &str) -> io::Result<Vec<String>> {
        let mut q=self.db.prepare("SELECT text FROM bot_memory_facts WHERE bot=? AND text IS NOT NULL ORDER BY version DESC LIMIT ?").map_err(db_err)?;
        let mut rows = q.query(params![bot, MAX_CONTEXT_FACTS]).map_err(db_err)?;
        let mut used = 0;
        let mut out = Vec::new();
        while let Some(r) = rows.next().map_err(db_err)? {
            let line: String = r.get(0).map_err(db_err)?;
            used += line.len() + 3;
            if used > MAX_CONTEXT_BYTES {
                break;
            }
            out.push(line);
        }
        Ok(out)
    }

    pub fn memory_history(
        &self,
        bot: Uuid,
        before: Option<u64>,
        limit: u16,
    ) -> io::Result<Vec<Entry>> {
        list_limit(limit)?;
        self.bot(bot)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let bot = bot.to_string();
        prune(&tx, &bot)?;
        let mut q=tx.prepare("SELECT seq,fact,at,old,new,undo_of FROM bot_memory_history WHERE bot=?1 AND (?2 IS NULL OR seq<?2) ORDER BY seq DESC LIMIT ?3").map_err(db_err)?;
        let rows = q
            .query_map(params![bot, before, limit], entry)
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        drop(q);
        tx.commit().map_err(db_err)?;
        Ok(rows)
    }

    /// The changes from `first` to `last`, newest first.
    pub(super) fn memory_history_between(
        &self,
        bot: Uuid,
        first: u64,
        last: u64,
    ) -> io::Result<Vec<Entry>> {
        self.db
            .prepare(
                "SELECT seq,fact,at,old,new,undo_of FROM bot_memory_history
                 WHERE bot=? AND seq BETWEEN ? AND ? ORDER BY seq DESC",
            )
            .map_err(db_err)?
            .query_map(params![bot.to_string(), first, last], entry)
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)
    }

    pub fn edit_memory(
        &self,
        bot: Uuid,
        old: Option<&str>,
        new: Option<&str>,
        expected: Option<u64>,
    ) -> io::Result<Receipt> {
        self.edit_memory_in(None, bot, old, new, expected)
    }

    /// The same, made in one of the bot's conversations.
    pub fn edit_memory_in(
        &self,
        chat: Option<Uuid>,
        bot: Uuid,
        old: Option<&str>,
        new: Option<&str>,
        expected: Option<u64>,
    ) -> io::Result<Receipt> {
        if let Some(text) = new {
            validate(text)?
        }
        if old.is_none() && (new.is_none() || expected.is_some()) {
            return Err(invalid(
                "Rewording or forgetting a fact requires its original text",
            ));
        }
        if schedule::local::workspace_helper(&self.bot(bot)?.role) && new.is_some() {
            return Err(invalid(
                "The automations of a workspace keep no memory. Write it into the automation's prompt.",
            ));
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let bot = bot.to_string();
        let found: Option<(String, u64, u64)> = tx
            .query_row(
                "SELECT id,version,origin FROM bot_memory_facts WHERE bot=? AND text=?",
                params![bot, old.or(new)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        let (id, previous) = match found {
            None if old.is_some() => return Err(invalid("The selected fact changed or is absent")),
            None => (Uuid::new_v4().to_string(), 0),
            Some((id, version, origin)) => {
                if expected.is_some_and(|n| n != version) {
                    return Err(invalid("Fact revision changed"));
                }
                if old.is_none() || old == new {
                    return Ok(Receipt {
                        fact: id,
                        sequence: version,
                        changed: false,
                    });
                }
                (id, origin)
            }
        };
        let seq = record(&tx, &bot, &id, old, new, previous)?;
        self.record_memory_chat(seq, chat)?;
        prune(&tx, &bot)?;
        tx.commit().map_err(db_err)?;
        Ok(Receipt {
            fact: id,
            sequence: seq,
            changed: true,
        })
    }

    pub fn undo_memory(&self, bot: Uuid, seq: u64) -> io::Result<Receipt> {
        self.undo_memory_in(None, bot, seq)
    }

    /// The same, made in one of the bot's conversations.
    pub fn undo_memory_in(&self, chat: Option<Uuid>, bot: Uuid, seq: u64) -> io::Result<Receipt> {
        self.bot(bot)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let receipt = self.undo_memory_with(&tx, chat, bot, seq)?;
        tx.commit().map_err(db_err)?;
        Ok(receipt)
    }

    /// The same, inside the caller's transaction.
    pub(super) fn undo_memory_with(
        &self,
        tx: &Transaction<'_>,
        chat: Option<Uuid>,
        bot: Uuid,
        seq: u64,
    ) -> io::Result<Receipt> {
        let bot = bot.to_string();
        prune(tx, &bot)?;
        let row:Option<(String,Option<String>,Option<String>,u64)>=tx.query_row(
            "SELECT fact,old,new,previous FROM bot_memory_history WHERE bot=? AND seq=? AND undo_of IS NULL",
            params![bot,seq],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(db_err)?;
        let (fact, old, new, previous) =
            row.ok_or_else(|| invalid("Unknown or ineligible memory change"))?;
        let undone: Option<u64> = tx
            .query_row(
                "SELECT seq FROM bot_memory_history WHERE bot=? AND undo_of=?",
                params![bot, seq],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if let Some(sequence) = undone {
            return Ok(Receipt {
                fact,
                sequence,
                changed: false,
            });
        }
        let again: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_memory_facts WHERE bot=? AND text=? AND id<>?)",
                params![bot, old, fact],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if again {
            return Err(invalid(
                "This fact was added again since, so there is nothing to put back",
            ));
        }
        tx.execute("INSERT INTO bot_memory_history(bot,fact,at,old,new,previous,undo_of) VALUES(?,?,?,?,?,?,?)",params![bot,fact,now(),new,old,seq,seq]).map_err(db_err)?;
        let sequence = tx.last_insert_rowid() as u64;
        self.record_memory_chat(sequence, chat)?;
        let applied = tx
            .execute(
                "UPDATE bot_memory_facts SET text=?,version=?,origin=? WHERE bot=? AND id=? AND origin=?",
                params![old, sequence, previous, bot, fact, seq],
            )
            .map_err(db_err)?;
        if applied != 1 {
            return Err(invalid("A later change to this fact must be undone first"));
        }
        prune(tx, &bot)?;
        Ok(Receipt {
            fact,
            sequence,
            changed: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undoing_a_change_whose_text_is_there_again_says_so() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        let role = bots::Role {
            name: "Notes".into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let bot = chats.register_bot(root.path(), Provider::Claude, role)?;
        chats.edit_memory(bot, None, Some("Uses tabs"), None)?;
        let forgotten = chats.edit_memory(bot, Some("Uses tabs"), None, None)?;
        let again = chats.edit_memory(bot, None, Some("Uses tabs"), None)?;
        let error = chats.undo_memory(bot, forgotten.sequence).err().unwrap();
        assert!(error.to_string().contains("added again"), "{error}");
        // Once that is gone it can still be undone.
        chats.edit_memory(bot, Some("Uses tabs"), None, Some(again.sequence))?;
        assert!(chats.undo_memory(bot, forgotten.sequence)?.changed);
        Ok(())
    }
}
