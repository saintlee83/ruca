//! Per-item Activity acknowledgements for the local owner. These are not
//! item edits and never append an item event, send mail, or start a worker.
use super::*;
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

mod index;
mod projection;
pub(super) use projection::{project, visible_sql};
#[cfg(test)]
mod tests;

const LIMIT: usize = 500;
type Marks = IndexMap<u64, Mark>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Mark {
    #[serde(skip_serializing_if = "Option::is_none")]
    seen: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cleared: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unread: Option<u64>,
}

struct Facts {
    status: String,
    until: Option<u64>,
    latest: u64,
    other: u64,
}

impl Facts {
    fn listed(&self, at: u64) -> bool {
        self.status == "needs_you" && self.until.is_none_or(|t| t <= at)
    }
    fn hidden(&self, mark: Mark, through: u64) -> bool {
        mark.cleared.is_some_and(|n| self.other <= n) || (through > 0 && self.latest <= through)
    }
    fn unread(&self, mark: Mark, seen: u64) -> bool {
        (self.other > 0 && mark.unread == Some(self.other))
            || (self.other > seen && self.other > mark.seen.unwrap_or_default())
    }
}

impl Mark {
    // An old client may report the whole mark it saw. Neither seen nor
    // cleared goes backwards, and a newer manual unread survives its reply.
    fn merge(self, next: Self, cursor: u64) -> Self {
        let seen = self
            .seen
            .max(next.seen)
            .filter(|&n| next.seen.is_some() || n > cursor);
        let cleared = self.cleared.max(next.cleared);
        let observed = next.seen.max(next.cleared).max(next.unread);
        let unread = self
            .unread
            .filter(|n| Some(*n) > observed)
            .max(next.unread)
            .filter(|n| Some(*n) > cleared);
        Self {
            seen,
            cleared,
            unread,
        }
    }
}

fn number(raw: &str) -> io::Result<u64> {
    let n = raw
        .parse::<u64>()
        .map_err(|_| invalid("Specify a positive item number"))?;
    if n == 0 || n > i64::MAX as u64 || n.to_string() != raw {
        return Err(invalid("Specify a positive item number"));
    }
    Ok(n)
}

fn event(raw: &str) -> io::Result<u64> {
    let raw = raw.trim();
    let digits = raw.strip_prefix('e').unwrap_or(raw);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("Use an event ID such as e41"));
    }
    digits
        .parse::<u64>()
        .map_err(|_| invalid("Use an event ID such as e41"))
}

fn validate(db: &Connection, bot: Uuid, key: u64, mark: Mark, facts: &Facts) -> io::Result<()> {
    if facts.status != "needs_you" || mark == Mark::default() {
        return Err(invalid("Select a Needs you item and an observed event"));
    }
    for n in [mark.seen, mark.cleared, mark.unread].into_iter().flatten() {
        if n == 0
            || n > facts.other
            || !db
                .query_row(
                    &format!(
                        "SELECT EXISTS(SELECT 1 FROM bot_item_activity_events e
             WHERE bot=? AND item=? AND event=? AND {})",
                        index::NEWS
                    ),
                    params![bot.to_string(), key, n],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_err)?
        {
            return Err(invalid(
                "Use an observed event belonging to this bot and item",
            ));
        }
    }
    Ok(())
}

// Prefer keeping cleared rows over unreads, and never evict an incoming write.
fn trim(marks: &mut Marks, incoming: &BTreeSet<u64>) {
    if marks.len() <= LIMIT {
        return;
    }
    let mut older = marks
        .iter()
        .filter(|(key, _)| !incoming.contains(*key))
        .map(|(&key, m)| ((m.cleared.is_some(), m.unread.is_some()), key))
        .collect::<Vec<_>>();
    older.sort_by_key(|v| v.0);
    let drop = older
        .into_iter()
        .take(marks.len() - LIMIT)
        .map(|v| v.1)
        .collect::<BTreeSet<_>>();
    marks.retain(|id, _| !drop.contains(id));
}

impl Chats {
    /// Each key is an item number, each value is a partial Activity mark.
    /// Null explicitly resets a mark. Pruning considers the current item and
    /// cannot erase a mark written in this call.
    pub fn mark_owner_items(
        &self,
        bot: Uuid,
        changes: Value,
        prune: &[String],
        cleared_through: Option<&str>,
    ) -> io::Result<Value> {
        if changes.as_object().is_none_or(|obj| obj.len() > LIMIT) || prune.len() > LIMIT {
            return Err(invalid(
                "Use at most 500 item marks and 500 prune candidates",
            ));
        }
        let changes: BTreeMap<String, Option<Mark>> = serde_json::from_value(changes)
            .map_err(|_| invalid("Use seen, cleared or unread with positive event numbers"))?;
        let requested = cleared_through.map(event).transpose()?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.bot(bot)?;
        index::install(&tx, bot)?;
        let current = index::load(&tx, bot)?;
        let mut marks = current.clone();
        let seen = owner::seen_revision(&tx, bot)?;
        let latest = tx
            .query_row(
                "SELECT coalesce(max(event),0) FROM bot_item_activity_events WHERE bot=?",
                [bot.to_string()],
                |r| r.get::<_, u64>(0),
            )
            .map_err(db_err)?;
        let through = index::state(&tx, bot)?
            .unwrap_or_default()
            .max(requested.unwrap_or_default().min(latest));
        let at = now();
        for raw in prune {
            let key = number(raw)?;
            if changes.contains_key(raw) {
                continue;
            }
            let Some(mark) = marks.get_mut(&key) else {
                continue;
            };
            if let Some(facts) = index::facts(&tx, bot, key)?
                && facts.status == "needs_you"
            {
                if !facts.listed(at) || mark.unread.is_some_and(|n| n < facts.other) {
                    mark.unread = None;
                }
                if *mark != Mark::default() {
                    continue;
                }
            }
            marks.shift_remove(&key);
        }
        let mut incoming = BTreeSet::new();
        for (raw, change) in changes {
            let key = number(&raw)?;
            let facts = index::facts(&tx, bot, key)?
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
            let previous = marks.shift_remove(&key).unwrap_or_default();
            let Some(change) = change else { continue };
            validate(&tx, bot, key, change, &facts)?;
            let next = previous.merge(change, seen);
            if next != Mark::default() {
                marks.insert(key, next);
                incoming.insert(key);
            }
        }
        trim(&mut marks, &incoming);
        index::save(&tx, bot, &current, &marks, through)?;
        tx.commit().map_err(db_err)?;
        let mut answer = json!({"marks":marks.into_iter().collect::<BTreeMap<_,_>>()});
        if requested.is_some() {
            answer["clearedThrough"] = json!(format!("e{through}"));
        }
        Ok(answer)
    }
}
