//! Run-scoped questions and answers. Mail is delivered by polling, never by
//! writing into a terminal or automatically starting a provider.
use super::{Chats, Uuid, db_err, invalid, now};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub(in crate::chat) mod storage;
#[cfg(test)]
mod tests;

const DEFAULT_LIMIT: u16 = 25;
const MAX_WAIT_MS: u64 = 5_000;

fn page_size() -> u16 {
    DEFAULT_LIMIT
}

fn default_wait() -> bool {
    true
}

/// The CLI and the host accept exactly the same fields. Worktree and run
/// are selected separately and cannot be overridden inside a command.
#[derive(Clone, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Command {
    /// Ask the owning run a question, or collect an answer by message ID.
    #[serde(rename = "orchestration.ask")]
    Ask {
        #[arg(long, value_name = "dispatch:TASK_UUID")]
        from: String,
        #[arg(long, value_name = "run:RUN_UUID")]
        to: Option<String>,
        #[arg(long, conflicts_with = "resume", required_unless_present = "resume")]
        question: Option<String>,
        #[arg(long, conflicts_with_all = ["question", "options", "request_id"])]
        resume: Option<Uuid>,
        /// Reuse this UUID when retrying the same question.
        #[arg(long, required_unless_present = "resume")]
        request_id: Option<Uuid>,
        /// Optional comma-separated suggestions. Free text replies remain valid.
        #[arg(long)]
        options: Option<String>,
        /// Wait briefly for a reply. A timeout leaves the question open.
        #[arg(long)]
        #[serde(default = "default_wait")]
        wait: bool,
        #[arg(long, requires = "wait")]
        timeout_ms: Option<u64>,
    },
    /// List recent mail without consuming it. Omit the address to see the whole run.
    #[serde(rename = "orchestration.inbox")]
    Inbox {
        #[arg(long, value_name = "ADDRESS")]
        terminal: Option<String>,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = DEFAULT_LIMIT)]
        #[serde(default = "page_size")]
        limit: u16,
    },
    /// Answer one question as its run coordinator.
    #[serde(rename = "orchestration.reply")]
    Reply {
        #[arg(long)]
        id: Uuid,
        #[arg(long)]
        body: String,
        #[arg(long, value_name = "run:RUN_UUID")]
        from: Option<String>,
    },
    /// Read unread messages oldest first. Peek and all do not acknowledge them.
    #[serde(rename = "orchestration.check")]
    Check {
        #[arg(long, value_name = "ADDRESS")]
        terminal: Option<String>,
        #[arg(long, conflicts_with = "all")]
        #[serde(default)]
        peek: bool,
        #[arg(long)]
        #[serde(default)]
        all: bool,
        #[arg(long, num_args=0..=1, require_equals=true, default_missing_value="true")]
        #[serde(default)]
        unread: Option<bool>,
        /// Acknowledge only this message instead of consuming a page.
        #[arg(long, conflicts_with_all = ["peek", "all", "types", "wait"])]
        ack: Option<Uuid>,
        /// Comma-separated message types (question or status).
        #[arg(long)]
        types: Option<String>,
        #[arg(long, default_value_t = DEFAULT_LIMIT)]
        #[serde(default = "page_size")]
        limit: u16,
        #[arg(long)]
        #[serde(default)]
        wait: bool,
        #[arg(long, requires = "wait")]
        timeout_ms: Option<u64>,
    },
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum Access {
    Read,
    Answer,
    Worker(Uuid),
}

fn task_id(address: &str) -> io::Result<Uuid> {
    let id = address
        .strip_prefix("dispatch:")
        .and_then(|s| s.parse::<Uuid>().ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| invalid("Expected dispatch:TASK_UUID"))?;
    Ok(id)
}

fn party(run: Uuid, address: Option<&str>) -> io::Result<Option<Uuid>> {
    match address {
        None => Ok(None),
        Some(s) if s == format!("run:{run}") => Ok(None),
        Some(s) => task_id(s).map(Some),
    }
}

impl Command {
    pub fn method(&self) -> &'static str {
        match self {
            Self::Ask { .. } => "orchestration.ask",
            Self::Inbox { .. } => "orchestration.inbox",
            Self::Reply { .. } => "orchestration.reply",
            Self::Check { .. } => "orchestration.check",
        }
    }

    pub fn access(&self, run: Uuid) -> io::Result<Access> {
        if run.is_nil() {
            return Err(invalid("Choose an existing run"));
        }
        match self {
            Self::Ask {
                from,
                to,
                question,
                resume,
                request_id,
                options,
                wait,
                timeout_ms,
            } => {
                if party(run, to.as_deref())?.is_some()
                    || question.is_some() == resume.is_some()
                    || question.is_some() != request_id.is_some()
                    || request_id.is_some_and(|id| id.is_nil())
                    || (resume.is_some() && options.is_some())
                    || (!wait && timeout_ms.is_some())
                {
                    return Err(invalid(
                        "Choose a question with a request UUID, or resume its message ID. Address only the owning run.",
                    ));
                }
                Ok(Access::Worker(task_id(from)?))
            }
            Self::Reply { from, .. } => {
                if party(run, from.as_deref())?.is_some() {
                    return Err(invalid("Only the owning run can answer a question"));
                }
                Ok(Access::Answer)
            }
            Self::Inbox { terminal, .. } => {
                Ok(party(run, terminal.as_deref())?.map_or(Access::Read, Access::Worker))
            }
            Self::Check {
                terminal,
                peek,
                all,
                unread,
                ack,
                types,
                wait,
                timeout_ms,
                ..
            } => {
                if (*peek && *all)
                    || (unread == &Some(true) && (*all || *peek))
                    || (!wait && timeout_ms.is_some())
                    || (ack.is_some()
                        && (*wait || *peek || *all || types.is_some() || unread == &Some(false)))
                {
                    return Err(invalid(
                        "Choose one of unread, peek, all or a single acknowledgement",
                    ));
                }
                let read_only = *peek || *all || unread == &Some(false);
                let access = if read_only {
                    Access::Read
                } else {
                    Access::Answer
                };
                Ok(party(run, terminal.as_deref())?.map_or(access, Access::Worker))
            }
        }
    }

    /// Drop both the database lock and the host registration lease between
    /// polls. Each observation must independently verify its caller.
    pub fn execute<E>(&self, mut call: impl FnMut(&Self) -> Result<Value, E>) -> Result<Value, E> {
        let timeout = match self {
            Self::Ask {
                wait: true,
                timeout_ms,
                ..
            }
            | Self::Check {
                wait: true,
                timeout_ms,
                ..
            } => timeout_ms.unwrap_or(MAX_WAIT_MS).min(MAX_WAIT_MS),
            _ => return call(self),
        };
        let deadline = Instant::now() + Duration::from_millis(timeout);
        let mut result = call(self)?;
        let resumed = match self {
            Self::Ask { from, .. } => result["messageId"]
                .as_str()
                .and_then(|id| id.parse().ok())
                .map(|id| Self::Ask {
                    from: from.clone(),
                    to: None,
                    resume: Some(id),
                    question: None,
                    options: None,
                    request_id: None,
                    wait: false,
                    timeout_ms: None,
                }),
            _ => None,
        };
        let poll = resumed.as_ref().unwrap_or(self);
        loop {
            let pending = result["pending"] == true || result["count"] == 0;
            let left = deadline.saturating_duration_since(Instant::now());
            if !pending || left.is_zero() {
                result["timeoutMs"] = timeout.into();
                result["timedOut"] = pending.into();
                return Ok(result);
            }
            thread::sleep(left.min(Duration::from_millis(120)));
            result = call(poll)?;
        }
    }
}

impl Chats {
    /// Validate the worker address for a host grant without reading the
    /// prompt or answer. The task UUID names one immutable dispatch.
    pub fn run_mail_worker(&self, cwd: &Path, run: Uuid, task: Uuid) -> io::Result<Uuid> {
        self.runs(cwd)?.show(run)?;
        storage::binding(&self.db, run, task, false)
    }

    pub fn run_mail(&self, cwd: &Path, run: Uuid, command: &Command) -> io::Result<Value> {
        self.run_mail_at(cwd, run, command, None)
    }

    /// Compare the granted session again in the same snapshot as the
    /// actual write. The owner CLI resolves its worker at invocation.
    pub fn run_mail_at(
        &self,
        cwd: &Path,
        run: Uuid,
        command: &Command,
        expected: Option<Uuid>,
    ) -> io::Result<Value> {
        let access = command.access(run)?;
        let runs = self.runs(cwd)?;
        runs.show(run)?;
        storage::install(&self.db)?;
        // A provider can exit before it has updated its turn. Reconcile that
        // turn before accepting new work, even if nobody has opened the dock.
        let dispatch = match command {
            Command::Ask { from, .. } => Some(task_id(from)?),
            Command::Reply { id, .. } => Some(storage::reply_target(&self.db, run, *id)?),
            _ => None,
        };
        if let Some(task) = dispatch {
            if let Some(granted) = expected
                && storage::binding(&self.db, run, task, false)? != granted
            {
                return Err(invalid("The run worker changed"));
            }
            runs.reconcile_worker(run, task)?;
        }
        let mode = if matches!(
            command,
            Command::Inbox { .. }
                | Command::Check { peek: true, .. }
                | Command::Check { all: true, .. }
                | Command::Check {
                    unread: Some(false),
                    ..
                }
        ) {
            TransactionBehavior::Deferred
        } else {
            TransactionBehavior::Immediate
        };
        let tx = Transaction::new_unchecked(&self.db, mode).map_err(db_err)?;
        let active = runs.show(run)?.state == "active";
        let worker = if let Access::Worker(task) = access {
            let session = storage::binding(&tx, run, task, false)?;
            if expected.is_some_and(|p| p != session) {
                return Err(invalid("The run worker changed"));
            }
            Some((task, session))
        } else {
            if expected.is_some() {
                return Err(invalid("Wrong mailbox role"));
            }
            None
        };
        let mailbox = storage::Mailbox {
            db: &tx,
            run,
            active,
            worker,
        };
        let result = match command {
            Command::Ask {
                question: Some(body),
                request_id: Some(request),
                options,
                ..
            } => mailbox.ask(*request, body, options.as_deref())?,
            Command::Ask {
                resume: Some(question),
                ..
            } => mailbox.resume(*question)?,
            Command::Ask { .. } => return Err(invalid("Invalid question")),
            Command::Reply { id, body, .. } => mailbox.reply(*id, body)?,
            Command::Inbox {
                terminal,
                before,
                limit,
            } => mailbox.inbox(terminal.is_none(), *before, *limit)?,
            Command::Check { ack: Some(id), .. } => mailbox.ack(*id)?,
            Command::Check {
                peek,
                all,
                unread,
                types,
                limit,
                ..
            } => mailbox.check(
                *peek,
                *all || (!peek && unread == &Some(false)),
                types.as_deref(),
                *limit,
            )?,
        };
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
}
