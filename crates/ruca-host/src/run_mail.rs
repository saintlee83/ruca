//! The host grants a single run's coordinator mailbox or an individual
//! worker address. Existing run-list, plan and stop grants imply no mail.
use crate::{
    chat_store::Pinned,
    shares::{DENIED, Fault, INVALID},
    worktree_ps::Grant,
};
use anyhow::{Result, ensure};
use ruca_remote::run_mail::{self, Access, Command};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const OFFLINE: Fault = (
    "run_mail_unavailable",
    "The selected run mailbox is unavailable",
);

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct Options {
    /// Read messages in this run without changing read state.
    #[arg(long, num_args=2, value_names=["WORKTREE","RUN"], action=clap::ArgAction::Append)]
    share_run_mail: Vec<String>,
    /// Read, acknowledge and answer questions as this run's coordinator.
    #[arg(long, num_args=2, value_names=["WORKTREE","RUN"], action=clap::ArgAction::Append)]
    answer_run_mail: Vec<String>,
    /// Ask questions and collect replies as one dispatched task in this run.
    #[arg(long, num_args=3, value_names=["WORKTREE","RUN","DISPATCH"], action=clap::ArgAction::Append)]
    ask_run_mail: Vec<String>,
}

struct Scope {
    root: Grant,
    run: Uuid,
    role: Access,
    session: Option<Uuid>,
}

pub(super) struct Grants {
    db: Pinned,
    scopes: Vec<Scope>,
}

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "orchestration.ask" | "orchestration.inbox" | "orchestration.check" | "orchestration.reply"
    )
}

impl Grants {
    pub(super) fn open(
        store: &Store,
        options: Options,
        credentials: &[Option<&Path>],
    ) -> Result<Option<Self>> {
        let Options {
            share_run_mail: reads,
            answer_run_mail: answers,
            ask_run_mail: asks,
        } = options;
        if reads.is_empty() && answers.is_empty() && asks.is_empty() {
            return Ok(None);
        }
        ensure!(
            reads.len().is_multiple_of(2)
                && answers.len().is_multiple_of(2)
                && asks.len().is_multiple_of(3)
                && reads.len() / 2 + answers.len() / 2 + asks.len() / 3 <= 128,
            "Select up to 128 complete run mailbox grants"
        );
        let mut db = Pinned::open(store.profile_dir())?;
        let mut scopes = vec![];
        for (args, role) in reads
            .chunks_exact(2)
            .map(|a| (a, Some(Access::Read)))
            .chain(answers.chunks_exact(2).map(|a| (a, Some(Access::Answer))))
            .chain(asks.chunks_exact(3).map(|a| (a, None)))
        {
            let run = args[1].parse()?;
            let mut grants = Grant::capture(store, &[PathBuf::from(&args[0])], credentials, true)?;
            let root = grants
                .pop()
                .ok_or_else(|| anyhow::anyhow!("Choose a registered run workspace"))?;
            let path = &root.share.session_cwd;
            let chats = db.initial();
            chats.runs(path)?.show(run)?;
            let (role, session) = if let Some(access) = role {
                (access, None)
            } else {
                let task = args[2].parse()?;
                (
                    Access::Worker(task),
                    Some(chats.run_mail_worker(path, run, task)?),
                )
            };
            scopes.push(Scope {
                root,
                run,
                role,
                session,
            });
        }
        Ok(Some(Self { db, scopes }))
    }

    pub(super) fn capabilities(&self) -> Vec<Value> {
        let mut caps = Vec::new();
        if self
            .scopes
            .iter()
            .any(|s| matches!(s.role, Access::Read | Access::Answer))
        {
            caps.push(json!(run_mail::READ));
        }
        if self.scopes.iter().any(|s| s.role == Access::Answer) {
            caps.push(json!(run_mail::ANSWER));
        }
        if self
            .scopes
            .iter()
            .any(|s| matches!(s.role, Access::Worker(_)))
        {
            caps.push(json!(run_mail::WORKER));
        }
        caps
    }

    pub(super) fn query(
        &self,
        store: &Store,
        method: &str,
        mut params: Value,
    ) -> Result<Value, Fault> {
        let values = params.as_object_mut().ok_or(INVALID)?;
        let selector = values.remove("worktree").ok_or(INVALID)?;
        let key = selector.as_str().ok_or(INVALID)?;
        let run: Uuid =
            serde_json::from_value(values.remove("run").ok_or(INVALID)?).map_err(|_| INVALID)?;
        let command: Command =
            serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let role = command.access(run).map_err(|_| INVALID)?;
        let scope = self
            .scopes
            .iter()
            .find(|s| {
                s.run == run
                    && s.root.share.matches(key)
                    && (s.role == role || (s.role == Access::Answer && role == Access::Read))
            })
            .ok_or(DENIED)?;
        command.execute(|request| {
            let chats = self.db.lock(OFFLINE)?;
            let _guard = scope.root.hold_registration(store).map_err(|_| DENIED)?;
            scope.root.active(store)?;
            chats
                .run_mail_at(&scope.root.share.session_cwd, run, request, scope.session)
                .map_err(|e| match e.kind() {
                    io::ErrorKind::InvalidInput => (
                        "run_mail_changed",
                        "Check the run, dispatch, message and request ID",
                    ),
                    io::ErrorKind::AlreadyExists => (
                        "answer_conflict",
                        "The question already has a different answer",
                    ),
                    _ => OFFLINE,
                })
        })
    }
}
