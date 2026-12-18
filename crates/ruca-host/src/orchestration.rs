//! Scoped access to local run plans. Only existing, individually selected tasks
//! and gate choices may start provider workers.
mod handoffs;
use crate::{
    chat_store::Pinned,
    executable::Executable,
    shares::{DENIED, Fault, INVALID, Shares},
    worktree_ps::Grant,
};
use anyhow::{Result, ensure};
use ruca_remote::orchestration::{
    CAPABILITY,
    Command::{self, *},
};
use ruca_sessions::chat::{
    Chats, gates,
    runs::{Plan, Runs},
};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct RunOptions {
    #[command(flatten)]
    handoffs: Box<handoffs::Options>,
    /// Share only the saved prompt and answer of this exact launched run task.
    #[arg(long,value_name="RUN:TASK",value_parser=parse_pair)]
    share_run_transcript: Vec<(Uuid, Uuid)>,
    /// Share run, task and gate metadata for this registered workspace.
    #[arg(long, value_name = "PATH")]
    share_runs: Vec<PathBuf>,
    /// Plan runs, request approvals and acknowledge worker outcomes in this workspace.
    #[arg(long, value_name = "PATH")]
    plan_runs: Vec<PathBuf>,
    /// Share run metadata and allow stopping runs and workers in this workspace.
    #[arg(long, value_name = "PATH")]
    stop_runs: Vec<PathBuf>,
    /// Share run metadata and worker answer text in this workspace.
    #[arg(long, value_name = "PATH")]
    share_run_output: Vec<PathBuf>,
    /// Allow starting this existing saved task once, subject to its dependencies.
    #[arg(long,value_name="RUN:TASK",value_parser=parse_pair,requires="run_session_worker")]
    start_run_task: Vec<(Uuid, Uuid)>,
    /// Let clients reject this gate, or select a saved option if --run-session-worker is installed.
    #[arg(long,value_name="BOT:GATE",value_parser=parse_pair)]
    decide_run_gate: Vec<(Uuid, Uuid)>,
    /// Absolute path to the owner's installed ruca-session for approved starts.
    #[arg(long, value_name = "PATH")]
    run_session_worker: Option<PathBuf>,
}

fn parse_pair(value: &str) -> Result<(Uuid, Uuid), String> {
    let error = || "Expected two UUIDs separated by a colon".to_owned();
    let (a, b) = value.split_once(':').ok_or_else(error)?;
    Ok((
        a.parse().map_err(|_| error())?,
        b.parse().map_err(|_| error())?,
    ))
}

struct Scope {
    grant: Grant,
    plan: bool,
    stop: bool,
    output: bool,
}

pub(super) struct Grants {
    handoffs: handoffs::Access,
    transcripts: BTreeSet<(Uuid, Uuid)>,
    scopes: Vec<Scope>,
    store: Pinned,
    worker: Option<Executable>,
    starts: BTreeSet<(Uuid, Uuid)>,
    gates: BTreeSet<(Uuid, Uuid)>,
}

const UNAVAILABLE: Fault = ("runs_unavailable", "The selected run store is unavailable");

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "orchestration.dispatch"
            | "orchestration.dispatchShow"
            | "orchestration.requestShow"
            | "orchestration.sessionAddress"
            | "orchestration.sessionWorkers"
            | "orchestration.workerTranscript"
            | "bots.request.outcome"
            | "orchestration.runList"
            | "orchestration.runCurrent"
            | "orchestration.runShow"
            | "orchestration.runCreate"
            | "orchestration.runUse"
            | "orchestration.runStop"
            | "orchestration.taskList"
            | "orchestration.taskCreate"
            | "orchestration.workerDockRead"
            | "orchestration.workerDockAcknowledge"
            | "orchestration.workerDockResult"
            | "orchestration.workerDockStop"
            | "ruca.orchestration.pending"
            | "orchestration.workerList"
            | "orchestration.workerShow"
            | "orchestration.workerRead"
            | "orchestration.workerStart"
            | "orchestration.workerStop"
            | "orchestration.gateList"
            | "ruca.orchestration.gateShow"
            | "orchestration.gateCreate"
            | "orchestration.gateResolve"
    )
}

fn failure(err: io::Error) -> Fault {
    match err.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => DENIED,
        io::ErrorKind::InvalidInput => (
            "invalid_run",
            "Check the run, task dependencies, saved prompt and approval state",
        ),
        _ => UNAVAILABLE,
    }
}

impl Grants {
    pub(super) fn open(
        store: &Store,
        o: RunOptions,
        credentials: &[Option<&Path>],
        writes: [&Shares; 4],
    ) -> Result<Option<Self>> {
        let paths = o
            .share_runs
            .iter()
            .chain(&o.plan_runs)
            .chain(&o.stop_runs)
            .chain(&o.share_run_output)
            .cloned()
            .collect::<Vec<_>>();
        if paths.is_empty() {
            ensure!(
                o.handoffs.empty()
                    && o.share_run_transcript.is_empty()
                    && o.start_run_task.is_empty()
                    && o.decide_run_gate.is_empty()
                    && o.run_session_worker.is_none(),
                "Select a registered run workspace first"
            );
            return Ok(None);
        }
        ensure!(
            o.start_run_task.len() + o.decide_run_gate.len() + o.share_run_transcript.len() <= 128,
            "Select at most 128 tasks and gates"
        );
        let mut scopes = Vec::new();
        let canonical = |paths: Vec<PathBuf>| {
            paths
                .iter()
                .map(|p| ruca_workspace::canonical_path(p))
                .collect::<io::Result<BTreeSet<_>>>()
        };
        let plan = canonical(o.plan_runs)?;
        let stop = canonical(o.stop_runs)?;
        let output = canonical(o.share_run_output)?;
        for grant in Grant::capture(store, &paths, credentials, true)? {
            let path = &grant.share.path;
            scopes.push(Scope {
                plan: plan.contains(path),
                stop: stop.contains(path),
                output: output.contains(path),
                grant,
            });
        }
        let mut pinned = Pinned::open(store.profile_dir())?;
        let chats = pinned.initial();
        let handoffs = handoffs::Access::open(chats, &scopes, *o.handoffs)?;
        for &(run, task) in &o.share_run_transcript {
            ensure!(
                scopes.iter().any(|s| chats
                    .runs(&s.grant.share.session_cwd)
                    .and_then(|runs| runs.worker(run, task))
                    .is_ok()),
                "Choose an existing dispatched task for transcript sharing"
            );
        }
        for &(bot, gate) in &o.decide_run_gate {
            let cwd = chats.bot(bot)?.cwd;
            ensure!(
                scopes.iter().any(|s| s.grant.share.session_cwd == cwd),
                "Gate must belong to a shared workspace"
            );
            chats.gate(bot, gate)?;
        }
        // Authorize only tasks that already exist, never a future task with a client-chosen UUID.
        for &(run, task) in &o.start_run_task {
            let mut found = false;
            for scope in &scopes {
                let runs = chats.runs(&scope.grant.share.session_cwd)?;
                if runs.show(run).is_err() {
                    continue;
                }
                let mut before = None;
                loop {
                    let page = runs.tasks(run, before, 100, false)?;
                    found = page.iter().any(|row| row.id == task.to_string());
                    if found || page.len() < 100 {
                        break;
                    }
                    before = page.last().map(|row| row.sequence);
                }
                break;
            }
            ensure!(found, "Choose an existing task in a shared run");
        }
        let worker = o
            .run_session_worker
            .as_deref()
            .map(|p| {
                Executable::open(
                    p,
                    scopes.iter().map(|s| s.grant.share.path.as_path()),
                    writes,
                )
            })
            .transpose()?;
        Ok(Some(Self {
            scopes,
            handoffs,
            transcripts: o.share_run_transcript.into_iter().collect(),
            store: pinned,
            worker,
            starts: o.start_run_task.into_iter().collect(),
            gates: o.decide_run_gate.into_iter().collect(),
        }))
    }

    pub(super) fn capabilities(&self) -> Vec<Value> {
        let mut caps = vec![json!(CAPABILITY)];
        if self.handoffs.enabled() {
            caps.push(json!(ruca_remote::orchestration::HANDOFF));
        }
        if !self.transcripts.is_empty() {
            caps.push(json!(ruca_remote::orchestration::TRANSCRIPT));
        }
        for (allowed, name) in [
            (self.scopes.iter().any(|s| s.plan), "plan"),
            (self.scopes.iter().any(|s| s.stop), "stop"),
            (self.scopes.iter().any(|s| s.output), "output"),
            (!self.starts.is_empty(), "start"),
            (!self.gates.is_empty(), "decide"),
        ] {
            if allowed {
                caps.push(json!(format!("ruca.runs.{name}.v1")))
            }
        }
        caps
    }

    pub(super) fn query(
        &self,
        store: &Store,
        method: &str,
        mut params: Value,
    ) -> Result<Value, Fault> {
        let selector = params
            .as_object_mut()
            .and_then(|p| p.remove("worktree"))
            .ok_or(INVALID)?;
        let key = selector.as_str().ok_or(INVALID)?;
        let scope = self
            .scopes
            .iter()
            .find(|s| s.grant.share.matches(key))
            .ok_or(DENIED)?;
        let cmd: Command = serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let handoff = matches!(
            cmd,
            Dispatch { .. }
                | DispatchShow { .. }
                | RequestShow { .. }
                | SessionWorkers { .. }
                | Outcome { .. }
        );
        let allowed = match &cmd {
            Dispatch { .. }
            | DispatchShow { .. }
            | RequestShow { .. }
            | SessionWorkers { .. }
            | Outcome { .. } => self.handoffs.enabled(),
            Transcript { run, dispatch, .. } => self.transcripts.contains(&(*run, *dispatch)),
            List { .. }
            | SessionAddress { .. }
            | Current {}
            | Show { .. }
            | Tasks { .. }
            | Dock { .. }
            | Pending { .. }
            | Workers { .. }
            | Command::Worker { .. }
            | Gates { .. }
            | Gate { .. } => true,
            Acknowledge { .. } | Create { .. } | Use { .. } | Add { .. } | Ask { .. } => scope.plan,
            DockStop { .. } | Stop { .. } | StopWorker { .. } => scope.stop,
            DockResult { .. } | Output { .. } => scope.output,
            Start { run, task } => self.starts.contains(&(*run, *task)),
            Decide { bot, gate, .. } => self.gates.contains(&(*bot, *gate)),
        };
        if !allowed {
            return Err(DENIED);
        }
        let chats = self.store.lock(UNAVAILABLE)?;
        let _guard = scope.grant.hold_registration(store).map_err(failure)?;
        scope.grant.active(store)?;
        let cwd = &scope.grant.share.session_cwd;
        if handoff {
            return self.handoffs.query(&chats, cwd, &cmd, self.worker.as_ref());
        }
        match &cmd {
            Pending { bot }
            | Gates { bot, .. }
            | Gate { bot, .. }
            | Ask { bot, .. }
            | Decide { bot, .. }
            | Add { bot, .. }
                if chats.bot(*bot).map_err(|_| DENIED)?.cwd != *cwd =>
            {
                return Err(DENIED);
            }
            _ => {}
        }
        let worker = if matches!(
            &cmd,
            Start { .. }
                | Decide {
                    choice: Some(_),
                    ..
                }
        ) {
            self.worker.as_ref().ok_or(DENIED)?.check()?
        } else {
            Path::new("")
        };
        let runs = chats.runs(cwd).map_err(failure)?;
        let value = execute(&chats, runs, cmd, worker).map_err(failure)?;
        if serde_json::to_vec(&value).map_err(|_| UNAVAILABLE)?.len() > 3 * 1024 * 1024 {
            return Err(("run_page_too_large", "Use a smaller page size"));
        }
        Ok(value)
    }
}

fn gate_card(detail: gates::Detail) -> Value {
    json!({"gate":detail.gate,"choices":detail.saved_prompts.keys().collect::<Vec<_>>()})
}

fn text_page(text: &str, offset: usize) -> io::Result<Value> {
    if !text.is_char_boundary(offset) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let end = text.floor_char_boundary(offset.saturating_add(64 * 1024));
    Ok(json!({"text":&text[offset..end],"offset":offset,"next":end,"more":end<text.len()}))
}

fn execute(chats: &Chats, runs: Runs<'_>, cmd: Command, worker: &Path) -> io::Result<Value> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    Ok(match cmd {
        Dispatch { .. }
        | DispatchShow { .. }
        | RequestShow { .. }
        | SessionWorkers { .. }
        | Outcome { .. } => return Err(invalid()),
        Transcript {
            run,
            dispatch,
            part,
            offset,
        } => {
            use ruca_remote::orchestration::Part;
            let worker = runs.worker(run, dispatch)?;
            let mut page = text_page(
                match part {
                    Part::Prompt => &worker.prompt,
                    Part::Answer => &worker.answer,
                },
                offset,
            )?;
            page["turn"] = json!(worker.task.turn);
            page["state"] = json!(worker.task.worker_state);
            page["part"] = json!(part);
            page
        }
        SessionAddress { session_id } => {
            json!({"conversationId":runs.session_address(session_id)?})
        }
        List { before, limit } => json!({"runs":runs.list(before,limit)?}),
        Current {} => json!({"run":runs.current()?}),
        Show { run } => json!({"run":runs.show(run)?}),
        Create { run, objective } => json!({"run":runs.create(run,&objective)?}),
        Use { run } => json!({"run":runs.use_run(run)?}),
        Stop { run } => json!({"run":runs.stop(run)?}),
        Tasks { run, before, limit } => json!({"tasks":runs.tasks(run,before,limit,false)?}),
        Add {
            run,
            task,
            bot,
            saved,
            parent,
            requires,
        } => json!({"task":runs.add_task(run,Plan{id:task,bot,saved,parent,requires})?}),
        Dock { run, before, limit } => runs.worker_dock(run, before, limit)?,
        Acknowledge {
            run,
            task,
            settlement,
            unread,
        } => {
            runs.acknowledge_worker(run, task, &settlement, !unread)?;
            json!({"task":task,"acknowledged":!unread})
        }
        Pending { bot } => json!({"gates":chats.gates(bot,Some(gates::Status::Pending),None,100)?}),
        Workers { run, before, limit } => json!({"workers":runs.tasks(run,before,limit,true)?}),
        Command::Worker { run, task } => json!({"worker":runs.worker(run,task)?.task}),
        Start { run, task } => json!({"worker":runs.start(run,task,worker)?.task}),
        DockStop { run, task } | StopWorker { run, task } => {
            json!({"worker":runs.stop_worker(run,task)?.task})
        }
        DockResult { run, task, offset } | Output { run, task, offset } => {
            let w = runs.worker(run, task)?;
            if matches!(cmd, DockResult { .. }) && w.task.state == "dispatched" {
                return Err(invalid());
            }
            if !w.answer.is_char_boundary(offset) {
                return Err(invalid());
            }
            let mut end = w.answer.len().min(offset.saturating_add(64 * 1024));
            while !w.answer.is_char_boundary(end) {
                end -= 1
            }
            json!({"state":w.task.worker_state,"answer":&w.answer[offset..end],"offset":offset,"next":end,"more":end<w.answer.len()})
        }
        Gates { bot, before, limit } => json!({"gates":chats.gates(bot,None,before,limit)?}),
        Gate { bot, gate } => gate_card(chats.gate(bot, gate)?),
        Ask {
            bot,
            gate,
            parent,
            question,
            choices,
            deadline,
        } => gate_card(chats.create_gate(bot, gate, parent, &question, &choices, deadline)?),
        Decide {
            bot,
            gate,
            choice,
            reject,
        } => {
            if reject == choice.is_some() {
                return Err(invalid());
            }
            gate_card(chats.resolve_gate(bot, gate, choice.as_deref(), worker)?)
        }
    })
}
