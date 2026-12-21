//! Read, clear and manual unread cutoffs for the native chat rows returned
//! by worktree.ps. Only the owner host sees the registration and launch IDs.
use super::{Chats, Uuid, db_err, invalid, now};
use crate::{activity::Agent, control};
use ring::digest::{SHA256, digest};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io,
    path::Path,
};

#[cfg(test)]
mod tests;

type Changes = BTreeMap<String, Option<u64>>;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Patch {
    pub acknowledged_agents_by_pane_key: Changes,
    pub activity_cleared_at_by_pane_key: Changes,
    pub manually_unread_turns_by_pane_key: Changes,
}

impl std::str::FromStr for Patch {
    type Err = serde_json::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(s)
    }
}

#[derive(Clone, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Command {
    /// Read a complete snapshot or the changes since the last observation.
    #[serde(rename = "agentActivity.marks")]
    Marks {
        #[arg(long)]
        epoch: Option<String>,
        #[arg(long)]
        since_revision: Option<u64>,
    },
    /// Apply a bounded JSON patch. A null value clears that entry.
    #[serde(rename = "agentActivity.mark")]
    Mark {
        #[arg(long)]
        patch: Patch,
    },
    /// Mark the displayed chat turns read or unread.
    #[serde(rename = "agentActivity.setRead")]
    SetRead {
        #[arg(long = "pane-key", required = true)]
        pane_keys: Vec<String>,
        #[arg(long,action=clap::ArgAction::Set,required=true)]
        read: bool,
        #[arg(long)]
        up_to_timestamp: Option<u64>,
    },
    /// Clear completed activity up to the displayed time without removing history.
    #[serde(rename = "agentActivity.clear")]
    Clear {
        #[arg(long = "pane-key", required = true)]
        pane_keys: Vec<String>,
        #[arg(long)]
        up_to_timestamp: Option<u64>,
    },
    /// Map currently visible agent panes to their own run and dispatch.
    #[serde(rename = "agentActivity.orchestration")]
    Orchestration {
        #[arg(long)]
        since_revision: Option<u64>,
    },
}

impl Command {
    pub fn method(&self) -> &'static str {
        match self {
            Self::Marks { .. } => "agentActivity.marks",
            Self::Mark { .. } => "agentActivity.mark",
            Self::SetRead { .. } => "agentActivity.setRead",
            Self::Clear { .. } => "agentActivity.clear",
            Self::Orchestration { .. } => "agentActivity.orchestration",
        }
    }

    pub fn writes(&self) -> bool {
        matches!(
            self,
            Self::Mark { .. } | Self::SetRead { .. } | Self::Clear { .. }
        )
    }
}

fn fingerprint(value: &impl Serialize) -> io::Result<[u8; 32]> {
    Ok(digest(&SHA256, &serde_json::to_vec(value)?)
        .as_ref()
        .try_into()
        .expect("SHA256 size"))
}

pub fn pane_key(chat: Uuid) -> String {
    format!("chat:{chat}")
}

#[derive(Default, Deserialize, Serialize)]
struct Record {
    revision: u64,
    marks: Patch,
    last: Patch,
}

struct Roster<'a> {
    scope: [u8; 32],
    epoch: String,
    agents: BTreeMap<String, &'a Agent>,
}

impl<'a> Roster<'a> {
    fn new(
        path: &Path,
        directory: &File,
        registration: &str,
        agents: &'a [Agent],
    ) -> io::Result<Self> {
        let actual = control::file_id(&control::open_directory(path)?)?;
        if actual != control::file_id(directory)? || registration.is_empty() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let scope = fingerprint(&(path.as_os_str(), actual.as_slice(), registration))?;
        let rows: BTreeMap<_, _> = agents
            .iter()
            .map(|agent| (pane_key(agent.chat), agent))
            .collect();
        if rows.len() != agents.len() || rows.len() > 2000 {
            return Err(invalid("The activity selection is ambiguous or too large"));
        }
        // A changed visible set invalidates a cached delta, even when the
        // removed chat was the only one with marks.
        let epoch = hex::encode(fingerprint(&(scope, rows.keys().collect::<Vec<_>>()))?);
        Ok(Self {
            scope,
            epoch,
            agents: rows,
        })
    }

    fn current(&self, key: &str) -> io::Result<&Agent> {
        self.agents
            .get(key)
            .copied()
            .ok_or_else(|| io::ErrorKind::PermissionDenied.into())
    }

    fn selected(&self, keys: &[String]) -> io::Result<()> {
        if !(1..=500).contains(&keys.len())
            || keys.iter().collect::<BTreeSet<_>>().len() != keys.len()
        {
            return Err(invalid("Choose 1 to 500 distinct pane keys"));
        }
        for key in keys {
            self.current(key)?;
        }
        Ok(())
    }

    fn patch(&self, command: &Command, read: &Patch, clock: u64) -> io::Result<Patch> {
        let mut patch = Patch::default();
        let cutoff = |value: Option<u64>| match value {
            Some(0) => Err(invalid("The activity cutoff must be positive")),
            _ => Ok(value.unwrap_or(clock).min(clock)),
        };
        match command {
            Command::Mark { patch: incoming } => {
                let mut total = 0;
                for field in [
                    &incoming.acknowledged_agents_by_pane_key,
                    &incoming.manually_unread_turns_by_pane_key,
                    &incoming.activity_cleared_at_by_pane_key,
                ] {
                    total += field.len();
                    for (key, stamp) in field {
                        self.current(key)?;
                        if *stamp == Some(0) {
                            return Err(invalid("Activity timestamps must be positive"));
                        }
                    }
                }
                if total > 1500 {
                    return Err(invalid("Review at most 1500 activity marks at once"));
                }
                for (key, stamp) in &incoming.manually_unread_turns_by_pane_key {
                    if stamp.is_some_and(|s| s != self.agents[key].created) {
                        return Err(invalid("Review the latest turn before marking it unread"));
                    }
                }
                patch = incoming.clone();
            }
            Command::SetRead {
                pane_keys,
                read: seen,
                up_to_timestamp,
            } => {
                self.selected(pane_keys)?;
                let at = cutoff(*up_to_timestamp)?;
                for key in pane_keys {
                    let agent = self.agents[key];
                    if agent.updated > at {
                        continue;
                    }
                    if *seen {
                        patch
                            .acknowledged_agents_by_pane_key
                            .insert(key.clone(), Some(at));
                        patch
                            .manually_unread_turns_by_pane_key
                            .insert(key.clone(), None);
                    } else {
                        // A prior clear would otherwise hide this explicit
                        // unread mark, even after the next full snapshot.
                        patch
                            .activity_cleared_at_by_pane_key
                            .insert(key.clone(), None);
                        patch
                            .manually_unread_turns_by_pane_key
                            .insert(key.clone(), Some(agent.created));
                    }
                }
            }
            Command::Clear {
                pane_keys,
                up_to_timestamp,
            } => {
                self.selected(pane_keys)?;
                let at = cutoff(*up_to_timestamp)?;
                for key in pane_keys {
                    let agent = self.agents[key];
                    // A turn can finish without producing another output timestamp.
                    if !agent.working
                        && agent.updated <= at
                        && at > value(&read.activity_cleared_at_by_pane_key, key)
                    {
                        patch
                            .activity_cleared_at_by_pane_key
                            .insert(key.clone(), Some(at));
                    }
                }
            }
            _ => return Err(invalid("Expected an activity change")),
        }
        Ok(patch)
    }
}

fn value(field: &Changes, key: &str) -> u64 {
    field.get(key).copied().flatten().unwrap_or(0)
}

fn merge(field: &mut Changes, changes: &mut Changes, clock: u64, monotone: bool) {
    changes.retain(|key, stamp| {
        if let Some(t) = stamp {
            *t = (*t).min(clock);
            if monotone {
                *t = (*t).max(value(field, key).min(clock));
            }
            field.insert(key.clone(), Some(*t)) != Some(Some(*t))
        } else {
            field.remove(key).is_some()
        }
    });
}

impl Patch {
    fn retain_current(&mut self, roster: &Roster<'_>) {
        for field in [
            &mut self.acknowledged_agents_by_pane_key,
            &mut self.activity_cleared_at_by_pane_key,
            &mut self.manually_unread_turns_by_pane_key,
        ] {
            field.retain(|key, _| roster.agents.contains_key(key));
        }
    }

    fn apply(&mut self, mut changes: Self, clock: u64) -> Option<Self> {
        merge(
            &mut self.acknowledged_agents_by_pane_key,
            &mut changes.acknowledged_agents_by_pane_key,
            clock,
            true,
        );
        merge(
            &mut self.activity_cleared_at_by_pane_key,
            &mut changes.activity_cleared_at_by_pane_key,
            clock,
            false,
        );
        merge(
            &mut self.manually_unread_turns_by_pane_key,
            &mut changes.manually_unread_turns_by_pane_key,
            u64::MAX,
            false,
        );
        (changes != Self::default()).then_some(changes)
    }

    /// No body or title is needed to render the attention indicator.
    pub fn flags(&self, agent: &Agent) -> (bool, bool) {
        let key = pane_key(agent.chat);
        let cleared =
            !agent.working && value(&self.activity_cleared_at_by_pane_key, &key) >= agent.updated;
        let manual = value(&self.manually_unread_turns_by_pane_key, &key) == agent.created;
        let unread = !cleared
            && (manual
                || (!agent.working
                    && value(&self.acknowledged_agents_by_pane_key, &key) < agent.updated));
        (unread, cleared)
    }
}

impl Chats {
    fn activity_record(&self, roster: &Roster<'_>) -> io::Result<Record> {
        if !super::bots::inbox::has(&self.db, "workspace_activity_marks")? {
            return Ok(Record::default());
        }
        let stored: Option<String> = self
            .db
            .query_row(
                "SELECT snapshot FROM workspace_activity_marks WHERE scope=?",
                [roster.scope.as_slice()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let record: Record = stored
            .map(|raw| serde_json::from_str(&raw))
            .transpose()?
            .unwrap_or_default();
        Ok(record)
    }

    /// Use the same snapshot for visibility filtering and the exact latest
    /// turn check. A stale selection aborts the whole patch.
    pub fn agent_marks(
        &self,
        path: &Path,
        directory: &File,
        registration: &str,
        agents: &[Agent],
        command: &Command,
    ) -> io::Result<Value> {
        let roster = Roster::new(path, directory, registration, agents)?;
        if let Command::Orchestration { since_revision } = command {
            return self.activity_context(path, &roster, *since_revision);
        }
        let mode = if command.writes() {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        };
        let tx = Transaction::new_unchecked(&self.db, mode).map_err(db_err)?;
        let mut record = self.activity_record(&roster)?;
        let response = if let Command::Marks {
            epoch,
            since_revision,
        } = command
        {
            if epoch.as_ref().is_some_and(|s| s.len() > 64) {
                return Err(invalid("Invalid marks epoch"));
            }
            // Visibility is per observation. Persisting a filtered snapshot
            // would erase cutoffs for sleeping or temporarily absent chats.
            record.marks.retain_current(&roster);
            record.last.retain_current(&roster);
            let same = epoch.as_ref() == Some(&roster.epoch);
            if same && *since_revision == Some(record.revision) {
                json!({"epoch":roster.epoch,"revision":record.revision,"unchanged":true})
            } else {
                let delta =
                    same && since_revision.and_then(|r| r.checked_add(1)) == Some(record.revision);
                json!({"epoch":roster.epoch,"revision":record.revision,"reset":!delta,
                    "marks":if delta{record.last}else{record.marks}})
            }
        } else {
            let clock = now();
            let patch = roster.patch(command, &record.marks, clock)?;
            let cwd = serde_json::to_vec(path.as_os_str())?;
            {
                let mut check = tx
                    .prepare_cached(
                        "SELECT t.session FROM turns t JOIN chats c ON c.id=t.chat
                     WHERE c.id=? AND c.cwd=? ORDER BY t.number DESC LIMIT 1",
                    )
                    .map_err(db_err)?;
                let keys = patch
                    .acknowledged_agents_by_pane_key
                    .keys()
                    .chain(patch.manually_unread_turns_by_pane_key.keys())
                    .chain(patch.activity_cleared_at_by_pane_key.keys())
                    .collect::<BTreeSet<_>>();
                for key in keys {
                    let agent = roster.current(key)?;
                    let current: Option<String> = check
                        .query_row(params![agent.chat.to_string(), cwd], |r| r.get(0))
                        .optional()
                        .map_err(db_err)?;
                    if current.as_deref() != Some(agent.session.to_string().as_str()) {
                        return Err(invalid("The displayed turn changed. Read activity again."));
                    }
                }
            }
            if let Some(applied) = record.marks.apply(patch, clock) {
                record.revision = record
                    .revision
                    .checked_add(1)
                    .ok_or_else(|| invalid("Too many activity changes"))?;
                record.last = applied;
                tx.execute_batch(
                    "CREATE TABLE IF NOT EXISTS workspace_activity_marks(
                    scope BLOB PRIMARY KEY, snapshot TEXT NOT NULL
                )",
                )
                .map_err(db_err)?;
                tx.execute(
                    "INSERT INTO workspace_activity_marks(scope,snapshot) VALUES(?,?)
                    ON CONFLICT(scope) DO UPDATE SET snapshot=excluded.snapshot",
                    params![roster.scope.as_slice(), serde_json::to_string(&record)?],
                )
                .map_err(db_err)?;
            }
            json!({"epoch":roster.epoch,"revision":record.revision,"applied":true})
        };
        tx.commit().map_err(db_err)?;
        Ok(response)
    }

    pub fn worktree_marks(
        &self,
        path: &Path,
        directory: &File,
        registration: &str,
        agents: &[Agent],
    ) -> io::Result<Patch> {
        let roster = Roster::new(path, directory, registration, agents)?;
        let mut marks = self.activity_record(&roster)?.marks;
        marks.retain_current(&roster);
        Ok(marks)
    }

    fn activity_context(
        &self,
        path: &Path,
        roster: &Roster<'_>,
        since: Option<u64>,
    ) -> io::Result<Value> {
        let runs = self.runs(path)?;
        runs.expire_workers()?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let cwd = serde_json::to_vec(path.as_os_str())?;
        let mut contexts = BTreeMap::new();
        {
            let mut lookup = tx
                .prepare_cached(
                    "SELECT w.run,w.task,w.turn_state,w.state, parent.chat
                 FROM run_bound_workers w JOIN run_tasks k ON w.task=k.id
                 LEFT JOIN run_bound_workers parent ON parent.task=k.parent AND parent.run=w.run
                    AND parent.workspace=w.workspace AND parent.state IN ('active','user_requested')
                 WHERE w.workspace=? AND w.chat=? AND w.session=?
                 AND w.state IN ('active','user_requested') AND w.run_state='active'",
                )
                .map_err(db_err)?;
            for (pane, agent) in &roster.agents {
                let entry=lookup.query_row(params![cwd,agent.chat.to_string(),agent.session.to_string()],|r| {
                    let run:String=r.get(0)?;
                    let task:String=r.get(1)?;
                    let state:String=r.get(2)?;
                    let parent:Option<String>=r.get(4)?;
                    let status=match state.as_str() {"completed"=>"completed","queued"|"running"=>"dispatched",_=>"failed"};
                    let mut context=json!({"taskId":task,"dispatchId":task,"orchestrationRunId":run,"dispatchStatus":status});
                    if let Some(key)=parent.map(|id|format!("chat:{id}")).filter(|k|roster.agents.contains_key(k)) {
                        context["parentPaneKey"]=key.into();
                    }
                    Ok(context)
                }).optional().map_err(db_err)?;
                if let Some(context) = entry {
                    contexts.insert(pane, context);
                }
            }
        }
        tx.commit().map_err(db_err)?;
        // Keep the revision within the exact integer range of JSON clients.
        let bytes = fingerprint(&(&roster.epoch, &contexts))?;
        let revision = u64::from_be_bytes(bytes[..8].try_into().unwrap()) >> 11;
        Ok(if since == Some(revision) {
            json!({"revision":revision,"unchanged":true})
        } else {
            json!({"revision":revision,"contexts":contexts})
        })
    }
}
