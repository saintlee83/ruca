//! Scoped access to local run plans. Only existing, individually selected tasks
//! and gate choices may start provider workers.
mod coordinator;
pub(crate) mod federation;
mod handoffs;
mod party;
use crate::{
    chat_store::Pinned,
    executable::Executable,
    shares::{DENIED, Fault, INVALID, Shares},
    worktree_ps::Grant,
};
use anyhow::{Result, ensure};
pub(super) use coordinator::coordinate;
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
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct RunOptions {
    #[command(flatten)]
    peers: Box<federation::Options>,
    #[command(flatten)]
    handoffs: Box<handoffs::Options>,
    /// Share the saved brief, prompt and answer of this exact launched run task.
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
    /// Share run metadata and allow retaining, releasing or abandoning structured workers.
    #[arg(long, value_name = "PATH")]
    manage_run_workers: Vec<PathBuf>,
    /// Share run metadata and allow setting or clearing the user's Keep open protection.
    #[arg(long, value_name = "PATH")]
    keep_run_workers: Vec<PathBuf>,
    /// Share run metadata and worker answer text in this workspace.
    #[arg(long, value_name = "PATH")]
    share_run_output: Vec<PathBuf>,
    /// Allow starting this existing saved task once, subject to its dependencies.
    #[arg(long,value_name="RUN:TASK",value_parser=parse_pair,requires="run_session_worker")]
    start_run_task: Vec<(Uuid, Uuid)>,
    /// Approve one run's frozen task list and worker limit from ruca-session run review.
    #[arg(long,num_args=3,value_names=["RUN","VERSION","MAX_CONCURRENT"],action=clap::ArgAction::Append,requires="run_session_worker")]
    coordinate_run: Vec<String>,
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
    manage_workers: bool,
    keep_workers: bool,
    output: bool,
}

pub(super) struct Grants {
    handoffs: handoffs::Access,
    transcripts: BTreeMap<(Uuid, Uuid), [u8; 32]>,
    scopes: Vec<Scope>,
    store: Pinned,
    worker: Option<Executable>,
    starts: BTreeSet<(Uuid, Uuid)>,
    coordinators: BTreeMap<Uuid, coordinator::Approval>,
    peers: BTreeMap<Uuid, federation::Grant>,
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
            | "orchestration.partyLocation"
            | "orchestration.partyOpen"
            | "orchestration.brief"
            | "orchestration.sessionWorkers"
            | "orchestration.workerTranscript"
            | "bots.request.outcome"
            | "orchestration.runList"
            | "orchestration.runCurrent"
            | "orchestration.runShow"
            | "ruca.orchestration.coordinatorStatus"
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
            | "orchestration.workerAutoClose"
            | "orchestration.workerKeepOpen"
            | "orchestration.workerRetain"
            | "orchestration.workerRelease"
            | "orchestration.workerAbandon"
            | "orchestration.gateList"
            | "ruca.orchestration.gateShow"
            | "orchestration.gateCreate"
            | "orchestration.gateResolve"
    )
}

fn failure(err: io::Error) -> Fault {
    if ruca_sessions::chat::runs::is_worker_kept_open(&err) {
        return (
            "terminal_kept_open",
            "Allow auto-close before stopping a protected worker",
        );
    }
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
            .chain(&o.manage_run_workers)
            .chain(&o.keep_run_workers)
            .chain(&o.share_run_output)
            .cloned()
            .collect::<Vec<_>>();
        if paths.is_empty() {
            ensure!(
                o.handoffs.empty()
                    && o.peers.empty()
                    && o.share_run_transcript.is_empty()
                    && o.start_run_task.is_empty()
                    && o.coordinate_run.is_empty()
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
        let manage_workers = canonical(o.manage_run_workers)?;
        let keep_workers = canonical(o.keep_run_workers)?;
        let output = canonical(o.share_run_output)?;
        for grant in Grant::capture(store, &paths, credentials, true)? {
            let path = &grant.share.path;
            scopes.push(Scope {
                plan: plan.contains(path),
                stop: stop.contains(path),
                manage_workers: manage_workers.contains(path),
                keep_workers: keep_workers.contains(path),
                output: output.contains(path),
                grant,
            });
        }
        let mut pinned = Pinned::open(store.profile_dir())?;
        let chats = pinned.initial();
        let coordinators = coordinator::open(&scopes, chats, &o.coordinate_run)?;
        let peers = federation::open(store, &scopes, chats, *o.peers)?;
        let handoffs = handoffs::Access::open(chats, &scopes, *o.handoffs)?;
        let mut transcripts = BTreeMap::new();
        for &(run, task) in &o.share_run_transcript {
            let mut binding = None;
            for scope in &scopes {
                let runs = chats.runs(&scope.grant.share.session_cwd)?;
                if runs.show(run).is_ok() {
                    let (_, brief) = runs.dispatch_snapshot(run, task)?;
                    binding = Some(brief_identity(&scope.grant, &brief));
                    break;
                }
            }
            let Some(binding) = binding else {
                anyhow::bail!("Choose an existing dispatched task for transcript sharing")
            };
            transcripts.insert((run, task), binding);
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
            transcripts,
            store: pinned,
            worker,
            starts: o.start_run_task.into_iter().collect(),
            coordinators,
            peers,
            gates: o.decide_run_gate.into_iter().collect(),
        }))
    }

    pub(super) fn capabilities(&self) -> Vec<Value> {
        let mut caps = vec![
            json!(CAPABILITY),
            json!(ruca_remote::orchestration::LIFECYCLE),
            json!(ruca_remote::orchestration::LOCATION),
            json!(ruca_remote::orchestration::PARTY_OPEN),
        ];
        if self.handoffs.enabled() {
            caps.push(json!(ruca_remote::orchestration::HANDOFF));
        }
        if !self.coordinators.is_empty() {
            caps.push(json!(ruca_remote::orchestration::COORDINATE));
        }
        if !self.peers.is_empty() {
            caps.push(json!(ruca_remote::federation::CAPABILITY));
        }
        if self.peers.values().any(federation::Grant::shares_live) {
            caps.push(json!(ruca_remote::federation::LIVE));
        }
        if self.peers.values().any(federation::Grant::shares_mail) {
            caps.push(json!(ruca_remote::federation::RELAY));
        }
        caps.push(json!(ruca_remote::orchestration::COORDINATOR_STATUS));
        if !self.transcripts.is_empty() {
            caps.push(json!(ruca_remote::orchestration::TRANSCRIPT));
            caps.push(json!(ruca_remote::orchestration::BRIEF));
        }
        for (allowed, name) in [
            (self.scopes.iter().any(|s| s.plan), "plan"),
            (self.scopes.iter().any(|s| s.stop), "stop"),
            (
                self.scopes.iter().any(|s| s.manage_workers),
                "manage-workers",
            ),
            (self.scopes.iter().any(|s| s.keep_workers), "keep-workers"),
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
            Coordinate { .. } => false,
            Dispatch { .. }
            | DispatchShow { .. }
            | RequestShow { .. }
            | SessionWorkers { .. }
            | Outcome { .. } => self.handoffs.enabled(),
            Brief { run, dispatch } | Transcript { run, dispatch, .. } => {
                self.transcripts.contains_key(&(*run, *dispatch))
            }
            List { .. }
            | SessionAddress { .. }
            | PartyLocation { .. }
            | PartyOpen { .. }
            | Current {}
            | Show { .. }
            | CoordinatorStatus { .. }
            | Tasks { .. }
            | Dock { .. }
            | Pending { .. }
            | Workers { .. }
            | WorkerAutoClose { .. }
            | Command::Worker { .. }
            | Gates { .. }
            | Gate { .. } => true,
            Acknowledge { .. } | Create { .. } | Use { .. } | Add { .. } | Ask { .. } => scope.plan,
            DockStop { .. } | Stop { .. } | StopWorker { .. } => scope.stop,
            WorkerKeepOpen { .. } => scope.keep_workers,
            WorkerRetain { .. } | WorkerRelease { .. } | WorkerAbandon { .. } => {
                scope.manage_workers
            }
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
        let value = match cmd {
            Brief { run, dispatch } | Transcript { run, dispatch, .. } => {
                let (original, brief) = runs.dispatch_snapshot(run, dispatch).map_err(failure)?;
                if self.transcripts.get(&(run, dispatch))
                    != Some(&brief_identity(&scope.grant, &brief))
                {
                    return Err(DENIED);
                }
                if let Transcript { part, offset, .. } = cmd {
                    use ruca_remote::orchestration::Part;
                    let text = match part {
                        Part::Prompt => &original.prompt,
                        Part::Answer => &original.answer,
                    };
                    let mut page = text_page(text, offset).map_err(failure)?;
                    page["turn"] = json!(original.task.turn);
                    page["state"] = json!(original.task.worker_state);
                    page["part"] = json!(part);
                    page
                } else {
                    brief
                }
            }
            CoordinatorStatus { run } => {
                let status = runs.coordinator_status(run).map_err(failure)?;
                let running = status
                    .as_ref()
                    .zip(self.coordinators.get(&run))
                    .is_some_and(|(s, approval)| approval.driving(s));
                json!({"coordinator":status,"drivingOnThisHost":running})
            }
            PartyLocation { run, address } => {
                let mut result = runs.party_location(run, &address).map_err(failure)?;
                if let Some(location) = result["location"].as_object_mut() {
                    location.insert(
                        "worktreeId".to_owned(),
                        crate::agents::workspace_id(&scope.grant.share).into(),
                    );
                }
                result
            }
            PartyOpen {
                run,
                address,
                part,
                offset,
            } => {
                let reply = self.open_party(scope, &runs, run, &address, part, offset)?;
                scope.grant.active(store)?;
                reply
            }
            other => execute(&chats, runs, other, worker).map_err(failure)?,
        };
        if serde_json::to_vec(&value).map_err(|_| UNAVAILABLE)?.len() > 3 * 1024 * 1024 {
            return Err(("run_page_too_large", "Use a smaller page size"));
        }
        Ok(value)
    }
}

// The launch and original instructions are fixed. The answer and worker
// lifecycle can still advance after the operator has granted access.
fn brief_identity(grant: &Grant, brief: &Value) -> [u8; 32] {
    use ring::digest::{Context, SHA256};
    let mut context = Context::new(&SHA256);
    context.update(crate::agents::workspace_id(&grant.share).as_bytes());
    context.update(brief.to_string().as_bytes());
    context.finish().as_ref().try_into().expect("SHA256 size")
}

fn gate_card(detail: gates::Detail) -> Value {
    json!({"gate":detail.gate,"choices":detail.saved_prompts.keys().collect::<Vec<_>>()})
}

fn text_page(text: &str, offset: usize) -> io::Result<Value> {
    page_with_limit(text, offset, 64 * 1024)
}

fn page_with_limit(text: &str, offset: usize, limit: usize) -> io::Result<Value> {
    if !text.is_char_boundary(offset) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let end = text.floor_char_boundary(offset.saturating_add(limit));
    Ok(json!({"text":&text[offset..end],"offset":offset,"next":end,"more":end<text.len()}))
}

fn execute(chats: &Chats, runs: Runs<'_>, cmd: Command, worker: &Path) -> io::Result<Value> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    Ok(match cmd {
        Dispatch { .. }
        | DispatchShow { .. }
        | RequestShow { .. }
        | SessionWorkers { .. }
        | Outcome { .. }
        | Transcript { .. }
        | Brief { .. }
        | PartyLocation { .. }
        | PartyOpen { .. } => return Err(invalid()),
        SessionAddress { session_id } => {
            json!({"conversationId":runs.session_address(session_id)?})
        }
        List { before, limit } => json!({"runs":runs.list(before,limit)?}),
        Current {} => json!({"run":runs.current()?}),
        Show { run } => json!({"run":runs.show(run)?}),
        Coordinate { .. } => return Err(invalid()),
        CoordinatorStatus { .. } => return Err(invalid()),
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
        WorkerAutoClose { session_id } => runs.worker_auto_close(session_id)?,
        WorkerKeepOpen { session_id, keep } => runs.worker_keep_open(session_id, keep)?,
        WorkerRetain { run, dispatch } => runs.worker_retain(run, dispatch)?,
        WorkerRelease { run, dispatch } => runs.worker_release(run, dispatch)?,
        WorkerAbandon { run, dispatch } => runs.worker_abandon(run, dispatch)?,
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
