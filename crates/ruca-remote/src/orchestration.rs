//! Workspace-scoped orchestration requests for Ruca runtimes.
#[cfg(test)]
mod lifecycle;
use serde_json::Value;
use uuid::Uuid;

pub const HANDOFF: &str = "ruca.runs.handoff.v1";
pub const TRANSCRIPT: &str = "ruca.runs.transcript.v1";
pub const BRIEF: &str = "ruca.runs.brief.v1";
pub const LOCATION: &str = "ruca.runs.partyLocation.v1";
pub const PARTY_OPEN: &str = "ruca.runs.partyOpen.v1";
pub const LIFECYCLE: &str = "ruca.runs.lifecycle.v1";
#[derive(Clone, Copy, clap::ValueEnum, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    Prompt,
    Answer,
}
pub const CAPABILITY: &str = "ruca.runs.v1";
pub const COORDINATE: &str = "ruca.runs.coordinate.v1";
pub const COORDINATOR_STATUS: &str = "ruca.runs.coordinatorStatus.v1";

#[derive(clap::Args)]
pub struct Request {
    /// Registered worktree ID or absolute path on the host.
    #[arg(long)]
    pub worktree: String,
    #[command(subcommand)]
    pub command: Command,
}

impl Request {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let (method, mut params) = self.command.rpc();
        if let Some(p) = params.as_mut() {
            p["worktree"] = Value::String(self.worktree);
        }
        (method, params)
    }
}

fn page() -> u16 {
    25
}

fn interval() -> u64 {
    250
}
fn parallel() -> u8 {
    2
}

crate::rpc_commands::rpc_commands! {
    /// Inspect a fixed bot delegation before launching its saved task.
    DispatchShow=>"orchestration.dispatchShow"{task:Uuid}
    /// Start or replay the one host-approved handoff by request UUID.
    Dispatch=>"orchestration.dispatch"{task:Uuid,#[arg(long)]#[serde(default)]dry_run:bool}
    /// Read a submitted handoff's exact receipt and current state.
    RequestShow=>"orchestration.requestShow"{request:Uuid}
    /// Find the conversation of a known local run worker session.
    SessionAddress=>"orchestration.sessionAddress"{session_id:Uuid}
    /// Find a structured worker by dispatch:TASK, chat:CHAT or session:SESSION.
    PartyLocation=>"orchestration.partyLocation"{run:Uuid,address:String}
    /// Open the original worker chat read-only. Text requires a separate grant.
    PartyOpen => "orchestration.partyOpen" {
        run:Uuid,
        /// Use dispatch:TASK, chat:CHAT or session:WORKER_SESSION.
        address:String,
        #[arg(long,value_enum)]
        #[serde(skip_serializing_if="Option::is_none")]
        part:Option<Part>,
        /// UTF-8 byte offset returned in page.next.
        #[arg(long,requires="part")]
        #[serde(skip_serializing_if="Option::is_none")]
        offset:Option<usize>,
    }
    /// Read the original task and coordination instructions for this dispatch.
    Brief=>"orchestration.brief"{run:Uuid,dispatch:Uuid}
    /// List approved handoff workers for the original parent conversation.
    SessionWorkers=>"orchestration.sessionWorkers"{session:Uuid}
    /// Read the recipient's first completed answer by handoff request UUID.
    Outcome=>"bots.request.outcome"{message_id:Uuid,#[arg(long,default_value_t=0)]#[serde(default)]offset:usize}
    /// Read the selected run worker's original saved prompt or answer.
    Transcript=>"orchestration.workerTranscript"{
        run:Uuid,dispatch:Uuid,part:Part,#[arg(long,default_value_t=0)]#[serde(default)]offset:usize,
    }
    /// List workspace runs, newest first.
    List => "orchestration.runList" {
        #[arg(long)] before:Option<u64>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// Show the current run, if selected.
    Current => "orchestration.runCurrent" {}
    /// Inspect one run by UUID.
    Show => "orchestration.runShow" { run:Uuid }
    /// Start or resume one plan approved at host startup. Use the exact saved objective.
    Coordinate=>"orchestration.run"{
        run:Uuid,
        #[arg(long)] spec:String,
        #[arg(long,default_value_t=parallel(),value_parser=clap::value_parser!(u8).range(1..=8))]
        #[serde(default="parallel")] max_concurrent:u8,
        #[arg(long,default_value_t=interval(),value_parser=clap::value_parser!(u64).range(100..=5000))]
        #[serde(default="interval")] poll_interval_ms:u64,
    }
    /// Read a run's coordinator state. No task inputs or answers are included.
    CoordinatorStatus=>"ruca.orchestration.coordinatorStatus"{run:Uuid}
    /// Create and select a run. Reuse the same UUID on retry.
    Create => "orchestration.runCreate" {
        run:Uuid,
        #[arg(long)] objective:String,
    }
    /// Select an active run.
    Use => "orchestration.runUse" {run:Uuid}
    /// Block new workers and stop active ones for a run.
    Stop => "orchestration.runStop" {run:Uuid}
    /// List tasks and their dependency states.
    Tasks => "orchestration.taskList" {
        run:Uuid,
        #[arg(long)] before:Option<u64>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// Plan one named saved task without starting it.
    Add => "orchestration.taskCreate" {
        run:Uuid,
        task:Uuid,
        #[arg(long)] bot:Uuid,
        #[arg(long)] saved:String,
        #[arg(long)] parent:Option<Uuid>,
        #[arg(long="requires")] #[serde(default)] requires:Vec<Uuid>,
    }
    /// List dispatched workers and the exact outcomes needing acknowledgement.
    Dock => "orchestration.workerDockRead" {
        run: Uuid,
        #[arg(long)] before:Option<u64>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// Acknowledge a specific settlement or restore it to unread.
    Acknowledge => "orchestration.workerDockAcknowledge" {
        run:Uuid,task:Uuid,
        #[arg(long)] settlement:String,
        #[arg(long)] #[serde(default)] unread:bool,
    }
    /// Read the completed output from a dock entry with output permission.
    DockResult => "orchestration.workerDockResult" {
        run:Uuid,task:Uuid,
        #[arg(long,default_value_t=0)] #[serde(default)] offset:usize,
    }
    /// Stop this specific dock worker under the original run's stop grant.
    DockStop => "orchestration.workerDockStop" {run:Uuid,task:Uuid}
    /// List pending saved-task approvals without revealing prompt bodies.
    Pending => "ruca.orchestration.pending" {bot:Uuid}
    /// List tasks with a dispatched worker.
    Workers => "orchestration.workerList" {
        run:Uuid,
        #[arg(long)] before:Option<u64>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// Inspect worker state without revealing prompts or responses.
    Worker => "orchestration.workerShow" {run:Uuid,task:Uuid}
    /// Read a worker's answer by byte offset with explicit output permission.
    Output => "orchestration.workerRead" {
        run:Uuid,task:Uuid,
        #[arg(long,default_value_t=0)] #[serde(default)] offset:usize,
    }
    /// Start a specific operator-approved task once.
    Start => "orchestration.workerStart" {run:Uuid,task:Uuid}
    /// Stop a single task's worker.
    StopWorker => "orchestration.workerStop" {run:Uuid,task:Uuid}
    /// Read whether this structured worker is protected or scheduled to leave the dock.
    WorkerAutoClose => "orchestration.workerAutoClose" {session_id:Uuid}
    /// Protect a worker from stop and release, or allow auto-close again.
    WorkerKeepOpen => "orchestration.workerKeepOpen" {
        session_id:Uuid,
        #[arg(long,action=clap::ArgAction::Set,required=true)] keep:bool,
    }
    /// Suspend automatic cleanup. An explicit release is still possible after completion.
    WorkerRetain => "orchestration.workerRetain" {run:Uuid,#[serde(alias="task")] dispatch:Uuid}
    /// Remove a finished worker from the dock while preserving its transcript.
    WorkerRelease => "orchestration.workerRelease" {run:Uuid,#[serde(alias="task")] dispatch:Uuid}
    /// Abandon a dispatch without signaling its process or satisfying dependencies.
    WorkerAbandon => "orchestration.workerAbandon" {run:Uuid,#[serde(alias="task")] dispatch:Uuid}
    /// List saved-task approval questions for this bot.
    Gates => "orchestration.gateList" {
        bot:Uuid,
        #[arg(long)] before:Option<u64>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// Show a question and saved task labels without prompt text.
    Gate => "ruca.orchestration.gateShow" {bot:Uuid,gate:Uuid}
    /// Request approval for one or more saved task labels.
    Ask => "orchestration.gateCreate" {
        bot:Uuid,gate:Uuid,
        #[arg(long)] question:String,
        #[arg(long="choice",required=true)] choices:Vec<String>,
        #[arg(long)] parent:Option<Uuid>,
        #[arg(long)] deadline:Option<u64>,
    }
    /// Reject or execute an already approved gate's saved option.
    Decide => "orchestration.gateResolve" {
        bot:Uuid,gate:Uuid,
        #[arg(long,conflicts_with="reject",required_unless_present="reject")] choice:Option<String>,
        #[arg(long)] #[serde(default)] reject:bool,
    }
}
