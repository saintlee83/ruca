//! Exact time-schedule grants. The host never accepts arbitrary prompt text,
//! worker commands, trigger destinations or executable paths from a peer.
use crate::{
    chat_store::Pinned,
    executable::Executable,
    shares::{DENIED, Fault, INVALID, Shares},
    worktree_ps::Grant,
};
use anyhow::{Context, Result, ensure};
use ruca_remote::schedules::Command::{self, *};
use ruca_sessions::chat::schedule::{Schedule, SchedulePlan, cancel};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct ScheduleOptions {
    /// Share this time schedule and run metadata. Does not include prompt or output text.
    #[arg(long, value_name = "ID")]
    share_schedule: Vec<Uuid>,
    /// Share this schedule and permit pausing and resuming it.
    #[arg(long, value_name = "ID")]
    manage_schedule: Vec<Uuid>,
    /// Share this schedule and permit deleting it while retaining past chats.
    #[arg(long, value_name = "ID")]
    remove_schedule: Vec<Uuid>,
    /// Share this enabled schedule and permit immediate execution with a retry UUID.
    #[arg(long, value_name = "ID", requires = "schedule_worker")]
    run_schedule: Vec<Uuid>,
    /// Cancel tracking for this exact started run. Its agent continues and later slots stay scheduled.
    #[arg(long,num_args=2,value_names=["SCHEDULE_UUID","RUN_CHAT_UUID"],action=clap::ArgAction::Append)]
    cancel_schedule_run: Vec<Uuid>,
    /// Installed ruca-session for approved on-demand runs.
    #[arg(long, value_name = "PATH", requires = "run_schedule")]
    schedule_worker: Option<PathBuf>,
    /// Allow creating disabled calendar plans for this specific saved bot task.
    #[arg(long,num_args=2,value_names=["BOT","SAVED"],action=clap::ArgAction::Append)]
    plan_schedule: Vec<String>,
}
pub(super) struct Grants {
    db: Pinned,
    targets: Vec<Grant>,
    options: ScheduleOptions,
    selected: BTreeMap<Uuid, Schedule>,
    cancellations: BTreeMap<(Uuid, Uuid), cancel::Review>,
    plans: BTreeMap<(Uuid, String), String>,
    worker: Option<Arc<Executable>>,
}

const FAILED: Fault = ("schedule_unavailable", "Could not verify this schedule");
fn fault(e: io::Error) -> Fault {
    match e.kind() {
        io::ErrorKind::WouldBlock => (
            "schedule_busy",
            "Schedule is disabled, paused, due or already running",
        ),
        io::ErrorKind::InvalidInput => INVALID,
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => DENIED,
        _ => FAILED,
    }
}

/// Starts the agent of this run of `schedule` once its setup script ended well. This host has no
/// scheduler that would, and the script ends with the process that started it.
fn start_after_setup(profile: PathBuf, schedule: Uuid, run: Uuid, worker: Arc<Executable>) {
    std::thread::spawn(move || {
        let failed = |why: &dyn std::fmt::Display| {
            eprintln!("ruca-host: could not start an automation after its setup: {why}");
        };
        let next = |worker: &Path| -> io::Result<bool> {
            let chats = ruca_sessions::Store::at(&profile)?.chats()?;
            let runs = chats.dispatch_checked(worker)?;
            // Another one that cannot be read is not this run's trouble.
            let mut own = runs.iter().filter(|run| run.schedule == schedule);
            if let Some(why) = own.find_map(|run| run.unread()) {
                return Err(io::Error::other(why.to_owned()));
            }
            Ok(chats.run_setup_of(run)?.is_some_and(|setup| setup.active))
        };
        let mut told = String::new();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let worker = match worker.check() {
                Ok(worker) => worker,
                Err((_, why)) => return failed(&why),
            };
            match next(worker) {
                Ok(true) => {}
                Ok(false) => return,
                // As the scheduler does: a busy database is no reason to leave the run waiting.
                Err(e) => {
                    let why = e.to_string();
                    if why != told {
                        failed(&why);
                        told = why;
                    }
                    std::thread::sleep(Duration::from_secs(4));
                }
            }
        }
    });
}

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "automation.list"
            | "automation.show"
            | "automation.runs"
            | "automation.create"
            | "automation.update"
            | "automation.delete"
            | "automation.runNow"
            | "automation.cancelRun"
    )
}
impl Grants {
    pub(super) fn open(
        store: &Store,
        options: ScheduleOptions,
        credentials: &[Option<&Path>],
        writes: [&Shares; 4],
    ) -> Result<Option<Self>> {
        let ids = options
            .share_schedule
            .iter()
            .chain(&options.manage_schedule)
            .chain(&options.remove_schedule)
            .chain(&options.run_schedule)
            .copied()
            .collect::<BTreeSet<_>>();
        if ids.is_empty()
            && options.plan_schedule.is_empty()
            && options.cancel_schedule_run.is_empty()
        {
            return Ok(None);
        }
        ensure!(
            ids.len() + options.plan_schedule.len() / 2 + options.cancel_schedule_run.len() / 2
                <= 128,
            "Select at most 128 time schedules, runs and plans"
        );
        let mut db = Pinned::open(store.profile_dir())?;
        let chats = db.initial();
        let mut selected = BTreeMap::new();
        let mut paths = BTreeSet::new();
        for id in ids {
            let job = chats.schedule_by_id(id)?;
            paths.insert(chats.bot(job.bot)?.cwd);
            selected.insert(id, job);
        }
        // Cancellation alone does not expose a schedule's other run IDs,
        // saved task, management rights, or future executions.
        let mut cancellations = BTreeMap::new();
        for spec in options.cancel_schedule_run.chunks_exact(2) {
            let review = chats
                .review_schedule_run(spec[0], spec[1])
                .context("Select an existing run by schedule UUID and run chat UUID")?;
            paths.insert(review.directory().to_owned());
            ensure!(
                cancellations.insert((spec[0], spec[1]), review).is_none(),
                "Select each schedule run only once"
            );
        }
        let mut plans = BTreeMap::new();
        for spec in options.plan_schedule.chunks_exact(2) {
            let bot = spec[0].parse::<Uuid>()?;
            let (name, prompt) = chats
                .prompts(bot)?
                .into_iter()
                .find(|(n, _)| n == &spec[1])
                .context("Select an existing saved task for schedule planning")?;
            paths.insert(chats.bot(bot)?.cwd);
            plans.insert((bot, name), prompt);
        }
        let worker = options
            .schedule_worker
            .as_ref()
            .map(|p| Executable::open(p, paths.iter().map(|p| p.as_path()), writes).map(Arc::new))
            .transpose()?;
        let targets = Grant::capture(
            store,
            &paths.into_iter().collect::<Vec<_>>(),
            credentials,
            true,
        )?;
        Ok(Some(Self {
            db,
            selected,
            cancellations,
            plans,
            worker,
            options,
            targets,
        }))
    }

    pub(super) fn can_cancel(&self) -> bool {
        !self.cancellations.is_empty()
    }

    fn card(&self, job: &Schedule) -> Value {
        json!({"id":job.id,"bot":job.bot,"name":job.name,"rrule":job.schedule,
               "timezone":job.timezone,"everySeconds":job.every_seconds,"enabled":job.enabled,
               "nextMs":job.next_ms,"lastChat":job.last_chat,
               "canUpdate":self.options.manage_schedule.contains(&job.id),
               "canDelete":self.options.remove_schedule.contains(&job.id),
               "canRun":self.options.run_schedule.contains(&job.id)})
    }

    pub(super) fn query(
        &self,
        store: &Store,
        method: &str,
        mut params: Value,
    ) -> Result<Value, Fault> {
        if !params.is_object() {
            return Err(INVALID);
        }
        if method == "automation.cancelRun"
            && let Some(owner) = params
                .as_object_mut()
                .and_then(|p| p.remove("expectedOwner"))
            && owner != json!({"selector":{"kind":"self"}})
        {
            return Err(DENIED);
        }
        let cmd: Command = serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let chats = self.db.lock(FAILED)?;
        let hold = |bot| -> Result<std::fs::File, Fault> {
            let cwd = chats.bot(bot).map_err(|_| DENIED)?.cwd;
            let grant = self
                .targets
                .iter()
                .find(|g| g.share.session_cwd == cwd)
                .ok_or(DENIED)?;
            let guard = grant.hold_registration(store).map_err(|_| DENIED)?;
            grant.active(store)?;
            Ok(guard)
        };
        let current = |id| -> Result<Schedule, Fault> {
            let pinned = self.selected.get(&id).ok_or(DENIED)?;
            let job = chats.schedule_by_id(id).map_err(|_| DENIED)?;
            if !job.same_definition(pinned) {
                return Err(DENIED);
            }
            Ok(job)
        };
        let id = match &cmd {
            CancelRun {
                automation_id,
                run_id,
            } => {
                let review = self
                    .cancellations
                    .get(&(*automation_id, *run_id))
                    .ok_or(DENIED)?;
                let grant = self
                    .targets
                    .iter()
                    .find(|g| g.share.session_cwd == review.directory())
                    .ok_or(DENIED)?;
                let _guard = grant.hold_registration(store).map_err(|_| DENIED)?;
                grant.active(store)?;
                return chats.cancel_reviewed_schedule_run(review).map_err(|err| {
                    match err.kind() {
                        io::ErrorKind::WouldBlock => (
                            "schedule_run_starting",
                            "Wait for this exact run to start before canceling its tracking",
                        ),
                        io::ErrorKind::AlreadyExists => DENIED,
                        _ => fault(err),
                    }
                });
            }
            List {} => {
                let mut rows = Vec::new();
                for &id in self.selected.keys() {
                    if let Ok(job) = current(id)
                        && let Ok(_guard) = hold(job.bot)
                    {
                        rows.push(self.card(&job));
                    }
                }
                return Ok(json!({"automations":rows}));
            }
            Plan {
                creation_key,
                bot,
                saved,
                rrule,
                timezone,
            } => {
                let expected_prompt = self.plans.get(&(*bot, saved.clone())).ok_or(DENIED)?;
                let _guard = hold(*bot)?;
                let id = chats
                    .plan_schedule(SchedulePlan {
                        request: *creation_key,
                        bot: *bot,
                        saved,
                        expected_prompt,
                        expression: rrule,
                        timezone,
                    })
                    .map_err(fault)?;
                return Ok(json!({"id":id,"createdDisabled":true}));
            }
            Show { id } | Remove { id } | Set { id, .. } | RunNow { id, .. } => *id,
            Runs { automation_id, .. } => *automation_id,
        };
        let job = current(id)?;
        let guard = hold(job.bot)?;
        match cmd {
            Show { .. } => {
                Ok(json!({"automation":self.card(&job),"owner":{"selector":{"kind":"self"}}}))
            }
            Runs { before, limit, .. } => chats
                .reviewed_schedule_runs(&job, before, limit)
                .map_err(fault),
            Set { enabled, .. } if self.options.manage_schedule.contains(&id) => {
                chats
                    .set_reviewed_schedule_enabled(&job, enabled)
                    .map_err(fault)?;
                Ok(json!({"automation":self.card(&current(id)?)}))
            }
            Remove { .. } if self.options.remove_schedule.contains(&id) => {
                chats.delete_reviewed_schedule(&job).map_err(fault)?;
                Ok(json!({"removed":id}))
            }
            RunNow { request_id, .. } if self.options.run_schedule.contains(&id) => {
                let program = self.worker.as_ref().ok_or(DENIED)?;
                let worker = program.check()?;
                // Creating the run's worktree writes the catalog this guard holds. The run
                // looks its project up again.
                if job.new_run.is_some() {
                    drop(guard);
                }
                let run = chats
                    .run_schedule_once(&job, request_id, worker)
                    .map_err(fault)?;
                if job.options.setup.is_some() {
                    start_after_setup(store.profile_dir().to_owned(), id, run, program.clone());
                }
                let chat = chats.run_chat(run).map_err(fault)?;
                Ok(json!({"chat":chat,"runId":run,"automationId":id}))
            }
            _ => Err(DENIED),
        }
    }
}
