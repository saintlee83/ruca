//! What a chat's dock lists beside what runs in its own turn: the subagents and background work
//! that failed a short while ago, until the user clears them, and the tasks it handed to other
//! bots that still run.
use super::{
    super::{Chats, Connection, Provider, Uuid, db_err, now, params, steps::Step},
    State,
};
use rusqlite::{Transaction, TransactionBehavior};
use std::{collections::HashSet, io, time::Duration};

/// Orca's limits: a failure is news for four hours, and only the newest few are.
const NEWS: Duration = Duration::from_secs(4 * 60 * 60);
const MOST: usize = 4;

/// `chat_dock_cleared`: the failures the user cleared, by the turn and the call that started them.
/// The transcript keeps them.
pub(in crate::chat) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_dock_cleared(
            session TEXT NOT NULL,call TEXT NOT NULL,PRIMARY KEY(session,call));",
    )
    .map_err(db_err)
}

/// A turn's session and the id of the step in it.
pub type Call = (Uuid, String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub call: Call,
    pub turn: u64,
    /// Where the step stands in the turn, through the subagents around it.
    pub place: Vec<usize>,
    pub name: String,
    pub reason: String,
    /// A command, a monitor or a workflow, not a subagent.
    pub background: bool,
    pub ended_ms: u64,
}

/// A task that another bot works on in a chat of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handed {
    pub bot: Uuid,
    pub name: String,
    pub chat: Uuid,
    pub saved: String,
    pub since_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dock {
    /// Newest first.
    pub failed: Vec<Failure>,
    pub handed: Vec<Handed>,
}

/// The first line of what is known about the end.
fn reason(step: &Step) -> String {
    let said = match (&step.agent, &step.background, step.exit) {
        (Some(agent), ..) => agent.answer.text.lines().next().map(str::to_owned),
        (_, _, Some(code)) => Some(format!("Exit code {code}")),
        (_, Some(work), _) => work.why.clone(),
        _ => None,
    };
    said.filter(|said| !said.trim().is_empty())
        .unwrap_or_else(|| "Failed".to_owned())
}

/// A turn whose failures are looked for.
struct Look<'a> {
    turn: u64,
    session: Uuid,
    provider: Provider,
    since: u64,
    cleared: &'a HashSet<String>,
}

impl Look<'_> {
    fn failures(&self, steps: &[Step], place: &mut Vec<usize>, found: &mut Vec<Failure>) {
        for (index, step) in steps.iter().enumerate() {
            place.push(index);
            let state = match (&step.agent, &step.background) {
                // A call that was refused never started a subagent. OpenCode reports no start.
                (Some(agent), _) => {
                    let began = agent.thread.is_some()
                        || !agent.steps.is_empty()
                        || self.provider == Provider::OpenCode;
                    began.then_some(agent.state)
                }
                (_, work) => work.as_ref().map(|work| work.state),
            };
            if state == Some(State::Failed)
                && let Some(id) = step.id.as_ref().filter(|id| !self.cleared.contains(*id))
                && let Some(ended_ms) = step.ended_ms.filter(|ended| *ended > self.since)
            {
                found.push(Failure {
                    call: (self.session, id.clone()),
                    turn: self.turn,
                    place: place.clone(),
                    name: match &step.agent {
                        Some(agent) => agent.name.clone(),
                        None => step.target.clone(),
                    },
                    reason: reason(step),
                    background: step.agent.is_none(),
                    ended_ms,
                });
            }
            if let Some(agent) = &step.agent {
                self.failures(&agent.steps, place, found);
            }
            place.pop();
        }
    }
}

impl Chats {
    /// It reads the steps of several turns, so call it off the UI thread.
    pub fn dock(&self, chat: Uuid) -> io::Result<Dock> {
        Ok(Dock {
            failed: self.failed_lately(chat)?,
            handed: self.handed_over(chat)?,
        })
    }

    fn failed_lately(&self, chat: Uuid) -> io::Result<Vec<Failure>> {
        let since = now().saturating_sub(NEWS.as_millis() as u64);
        let mut query = self
            .db
            .prepare_cached(
                "SELECT t.number,t.session,c.provider,t.steps,
                    (SELECT json_group_array(call) FROM chat_dock_cleared WHERE session=t.session)
                 FROM turns t JOIN chats c ON c.id=t.chat
                 WHERE t.chat=?1 AND t.state!='imported' AND (t.finished IS NULL OR t.finished>?2)
                   AND instr(t.steps,'\"state\":\"failed\"')",
            )
            .map_err(db_err)?;
        let mut rows = query
            .query(params![chat.to_string(), since])
            .map_err(db_err)?;
        let mut found = vec![];
        while let Some(row) = rows.next().map_err(db_err)? {
            let text = |at: usize| row.get::<_, String>(at).map_err(db_err);
            let look = Look {
                turn: row.get(0).map_err(db_err)?,
                session: text(1)?.parse().map_err(io::Error::other)?,
                provider: Provider::stored(&text(2)?),
                since,
                cleared: &serde_json::from_str(&text(4)?)?,
            };
            let steps: Vec<Step> = serde_json::from_str(&text(3)?)?;
            look.failures(&steps, &mut vec![], &mut found);
        }
        found.sort_by_key(|failure| std::cmp::Reverse(failure.ended_ms));
        found.truncate(MOST);
        Ok(found)
    }

    fn handed_over(&self, chat: Uuid) -> io::Result<Vec<Handed>> {
        let read = || -> io::Result<Vec<Handed>> {
            let id = |r: &rusqlite::Row<'_>, at: usize| {
                let id: String = r.get(at)?;
                id.parse().map_err(|_| rusqlite::Error::InvalidQuery)
            };
            self.db
                .prepare_cached(
                    "SELECT h.target,json_extract(b.role,'$.name'),h.child,h.saved,t.created
                     FROM bot_handoffs h JOIN turns t ON t.number=h.turn AND t.chat=h.child
                     JOIN bots b ON b.id=h.target
                     WHERE h.parent=? AND t.state IN ('queued','running') ORDER BY h.turn",
                )
                .map_err(db_err)?
                .query_map([chat.to_string()], |r| {
                    Ok(Handed {
                        bot: id(r, 0)?,
                        name: r.get(1)?,
                        chat: id(r, 2)?,
                        saved: r.get(3)?,
                        since_ms: r.get(4)?,
                    })
                })
                .map_err(db_err)?
                .collect::<rusqlite::Result<_>>()
                .map_err(db_err)
        };
        let working = read()?;
        if working.is_empty() {
            return Ok(working);
        }
        // Its worker may have died, also while Ruca was closed.
        for task in &working {
            self.reconcile(task.chat)?;
        }
        read()
    }

    /// Takes these failures of the chat off its dock for good.
    pub fn clear_failures(&self, chat: Uuid, calls: &[Call]) -> io::Result<()> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        for (session, call) in calls {
            // The turn may be gone since.
            tx.execute(
                "INSERT OR IGNORE INTO chat_dock_cleared(session,call)
                 SELECT session,?3 FROM turns WHERE chat=?1 AND session=?2",
                params![chat.to_string(), session.to_string(), call],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)
    }
}

#[cfg(test)]
mod tests;
