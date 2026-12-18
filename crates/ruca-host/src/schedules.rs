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
use ruca_sessions::chat::schedule::{Schedule, SchedulePlan};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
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
    plans: BTreeMap<(Uuid, String), String>,
    worker: Option<Executable>,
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
        if ids.is_empty() && options.plan_schedule.is_empty() {
            return Ok(None);
        }
        ensure!(
            ids.len() + options.plan_schedule.len() / 2 <= 128,
            "Select at most 128 time schedules and plans"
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
            .map(|p| Executable::open(p, paths.iter().map(|p| p.as_path()), writes))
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
            plans,
            worker,
            options,
            targets,
        }))
    }

    fn card(&self, job: &Schedule) -> Value {
        json!({"id":job.id,"bot":job.bot,"name":job.name,"rrule":job.schedule,
               "timezone":job.timezone,"everySeconds":job.every_seconds,"enabled":job.enabled,
               "nextMs":job.next_ms,"lastChat":job.last_chat,
               "canUpdate":self.options.manage_schedule.contains(&job.id),
               "canDelete":self.options.remove_schedule.contains(&job.id),
               "canRun":self.options.run_schedule.contains(&job.id)})
    }

    pub(super) fn query(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        if !params.is_object() {
            return Err(INVALID);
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
            if job.bot != pinned.bot
                || job.name != pinned.name
                || job.prompt != pinned.prompt
                || job.schedule != pinned.schedule
                || job.timezone != pinned.timezone
                || job.every_seconds != pinned.every_seconds
            {
                return Err(DENIED);
            }
            Ok(job)
        };
        let id = match &cmd {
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
        let _guard = hold(job.bot)?;
        match cmd {
            Show { .. } => Ok(json!({"automation":self.card(&job)})),
            Runs { before, limit, .. } => chats.schedule_runs(id, before, limit).map_err(fault),
            Set { enabled, .. } if self.options.manage_schedule.contains(&id) => {
                chats.set_schedule_enabled(id, enabled).map_err(fault)?;
                Ok(json!({"automation":self.card(&current(id)?)}))
            }
            Remove { .. } if self.options.remove_schedule.contains(&id) => {
                chats.delete_schedule(id).map_err(fault)?;
                Ok(json!({"removed":id}))
            }
            RunNow { request_id, .. } if self.options.run_schedule.contains(&id) => {
                let worker = self.worker.as_ref().ok_or(DENIED)?.check()?;
                let chat = chats
                    .run_schedule_once(&job, request_id, worker)
                    .map_err(fault)?;
                Ok(json!({"chat":chat,"automationId":id}))
            }
            _ => Err(DENIED),
        }
    }
}
