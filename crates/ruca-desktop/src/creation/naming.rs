//! Orca's names from the work: once the first prompt in a workspace without a name says what
//! the work is, the Source Control agent names it and its branch, on a run of its own.
mod retry;
use super::{Desktop, egui, job::Job, toast};
use crate::{
    Store,
    chat::naming::{line_in, run_args},
    controls,
    review::{self, CommitAgent},
    split::Split,
    terminal::{Work, tells_work},
};
use ruca_sessions::Uuid;
use ruca_workspace::{
    auto_name::{Named, Target},
    redact,
};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) const LABEL: &str = "Automatically rename branches and workspaces";
const HINT: &str = "When you send the first prompt in a workspace you created without a name, rename it and its branch (e.g. workspace-1f3c) to match the task. For that, Ruca also sends the prompt, up to 4,000 characters of it, to the Source Control agent below. That can be another provider than the one you wrote it to, and it costs one more request for each such workspace. A branch that was pushed keeps its name, and the folder always does. Workspaces created while this is off stay unchanged.";

pub(crate) fn setting(ui: &mut egui::Ui, on: &mut bool) {
    controls::switch_row(ui, on, LABEL);
    crate::settings::quiet(ui, HINT);
}

/// Whether nothing in the dialog names the workspace: [`crate::branch_for`] then makes a name up.
pub(crate) fn unnamed(name: &str, branch: &str, prefix: &str) -> bool {
    let branch = branch.trim();
    name.trim().is_empty() && (branch.is_empty() || branch == prefix.trim())
}

#[derive(Default)]
pub(crate) struct Naming {
    jobs: Vec<Job<Option<Named>>>,
    /// The workspaces being named, so that two prompts at once cost one request.
    busy: Arc<Mutex<HashSet<PathBuf>>>,
    /// The first prompts of those that could not be named, to try again with.
    told: Arc<Mutex<HashMap<PathBuf, String>>>,
    /// The setting was turned off, which ends the runs.
    off: Arc<AtomicBool>,
    /// A dialog goes by the branches as they are now, so names wait for its end.
    hold: Arc<AtomicBool>,
}

impl Naming {
    /// Lets a name that is being given be given whole before the app exits. The agents have
    /// ended, and a name that still waits is not given.
    pub(crate) fn finish(&self) {
        self.off.store(true, Ordering::Relaxed);
        let until = Instant::now() + Duration::from_secs(2);
        for job in &self.jobs {
            job.settle(until.saturating_duration_since(Instant::now()));
        }
    }
}

/// Where a first prompt was sent.
enum First {
    Chat(ruca_sessions::Store, Uuid),
    Terminal(PathBuf, String),
    /// It was sent before, and the user wants another try for this folder.
    Again(ruca_sessions::Store, PathBuf),
}

impl First {
    fn folder(&self) -> io::Result<PathBuf> {
        match self {
            Self::Chat(sessions, id) => Ok(sessions.chats()?.info(*id)?.cwd),
            Self::Terminal(folder, _) | Self::Again(_, folder) => Ok(folder.clone()),
        }
    }

    fn text(self) -> io::Result<Option<String>> {
        match self {
            Self::Chat(sessions, id) => sessions.chats()?.work_prompt(id, tells_work),
            Self::Terminal(_, text) => Ok(Some(text).filter(|text| tells_work(text))),
            Self::Again(sessions, folder) => {
                // As the chats spell it, which is not as the workspaces do on Windows.
                let folder = folder.canonicalize()?;
                match sessions.chats()?.first_work_in(&folder, tells_work)? {
                    None => Err(io::Error::other(
                        "Ruca does not have its first prompt any more. Rename it, or send the first prompt of another chat or terminal.",
                    )),
                    text => Ok(text),
                }
            }
        }
    }
}

fn prompt(first: &str) -> String {
    format!(
        "Generate a short git branch name that summarizes the coding task described below.
Use two to four lowercase English words joined by hyphens, such as fix-login-redirect, whatever language the task is written in.
Output ONLY the branch name on a single line, nothing else.

User request:
{first}

This is a naming-only task. Do not edit files, run commands, use tools, or perform the user request."
    )
}

struct Request {
    store: Store,
    first: First,
    agent: Option<CommitAgent>,
    /// These wait for their setup, with messages that are not sent once the checkout changes.
    waiting: Vec<PathBuf>,
    busy: Arc<Mutex<HashSet<PathBuf>>>,
    told: Arc<Mutex<HashMap<PathBuf, String>>>,
    off: Arc<AtomicBool>,
    hold: Arc<AtomicBool>,
}

fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Request {
    /// The name the workspace got, or none when it needs none or this prompt does not tell one.
    fn run(self) -> io::Result<Option<Named>> {
        let folder = self.first.folder();
        let Ok(folder) = folder.and_then(|folder| ruca_workspace::canonical_path(&folder)) else {
            return Ok(None);
        };
        if self.waiting.contains(&folder) || !locked(&self.busy).insert(folder.clone()) {
            return Ok(None);
        }
        let busy = self.busy.clone();
        let named = self.name(&folder);
        locked(&busy).remove(&folder);
        named
    }

    fn name(self, folder: &Path) -> io::Result<Option<Named>> {
        let again = matches!(self.first, First::Again(..));
        let Some(target) = Target::made_up(&self.store, folder) else {
            return if again {
                Err(io::Error::other(
                    "This workspace has a name or a branch of its own now, so it stays as it is.",
                ))
            } else {
                Ok(None)
            };
        };
        let ask = || {
            let known = again.then(|| locked(&self.told).get(folder).cloned());
            let first = match known.flatten() {
                None => self.first.text()?,
                known => known,
            };
            let Some(first) = first else {
                return Ok(None);
            };
            locked(&self.told).insert(folder.to_owned(), first.clone());
            let agent = self.agent.ok_or_else(|| {
                io::Error::other(
                    "Install Claude or Codex, or choose the Source Control agent in Settings.",
                )
            })?;
            let args = run_args(agent.id);
            let ask = prompt(&first);
            let answer = review::run_headless_until(folder, &agent, args, ask, "a name", &self.off);
            let answer = match answer {
                // It was deleted, archived or named by hand while the agent ran.
                Err(_) if Target::made_up(&self.store, folder).is_none() => return Ok(None),
                answer => answer?,
            };
            while self.hold.load(Ordering::Relaxed) && !self.off.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
            if self.off.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let line = line_in(&answer).unwrap_or_default();
            target.name(&self.store, &line)
        };
        let named = ask();
        if let Ok(Some(_)) = named {
            locked(&self.told).remove(folder);
        }
        named.map_err(|e| {
            if e.kind() == io::ErrorKind::Interrupted {
                return e;
            }
            let why: String = redact::shown(&e.to_string()).chars().take(300).collect();
            // The card only lacks its mark when this cannot be kept.
            let _ = target.failed_because(&self.store, why.clone());
            io::Error::other(format!("Couldn’t name {}: {why}", target.original()))
        })
    }
}

impl Desktop {
    /// Whether something that is open or goes on relies on the branches it has shown: a deletion
    /// that was confirmed, or a new workspace that starts from one of them.
    fn goes_by_branches(&self) -> bool {
        self.prompt.is_some()
            || self.form.is_some()
            || self.creations().next().is_some()
            || self.removal.is_some()
            || self.deletion.is_some()
            || self.cleanup.shows()
    }

    /// Names the workspaces whose first prompt was just sent, in the chats `sent` or in a
    /// terminal, and shows the names that came.
    pub(crate) fn name_workspaces(&mut self, ctx: &egui::Context, sent: &[(Uuid, bool)]) {
        let on = self.settings.workspace_auto_name;
        let was_on = !self.workspace_naming.off.swap(!on, Ordering::Relaxed);
        let hold = self.goes_by_branches();
        self.workspace_naming.hold.store(hold, Ordering::Relaxed);
        let mut firsts: Vec<(First, bool)> = vec![];
        if was_on && !on {
            let tabs = self.benches.values_mut();
            let splits = tabs.flat_map(|tabs| tabs.terminals_mut());
            let panes = splits.flat_map(Split::leaves_mut);
            panes.for_each(|pane| pane.forget_work());
            locked(&self.workspace_naming.told).clear();
        }
        if on {
            for (folder, tabs) in &mut self.benches {
                let panes = tabs.terminals_mut().flat_map(Split::leaves_mut);
                let told = panes.filter_map(|pane| pane.take_work());
                firsts.extend(
                    told.map(|(text, own): Work| (First::Terminal(folder.clone(), text), own)),
                );
            }
            let chat = |id| First::Chat(self.sessions.clone(), id);
            firsts.extend(sent.iter().map(|(id, own)| (chat(*id), *own)));
        }
        if on && !firsts.is_empty() {
            let waiting = self.waiting_setups.iter();
            let waiting: Vec<_> = waiting.map(|w| w.target.workspace.path.clone()).collect();
            for (first, own) in firsts {
                let project = match &first {
                    First::Chat(_, id) => self.chat_project(*id),
                    First::Terminal(folder, _) | First::Again(_, folder) => self.rules_in(folder),
                };
                let agent = self.commit_agent_in(project);
                // A custom command, which Ruca can't limit, only runs when the user does
                // something. Another program, an automation or a paired device can send too.
                if !own && agent.as_ref().is_some_and(|agent| agent.command.is_some()) {
                    continue;
                }
                let request = self.name_request(first, agent, waiting.clone());
                let job = Job::start(ctx, move || request.run());
                self.workspace_naming.jobs.push(job);
            }
        }
        let mut done = Vec::new();
        self.workspace_naming.jobs.retain(|job| {
            let result = job.poll();
            let runs = result.is_none();
            done.extend(result);
            runs
        });
        for result in done {
            match result {
                Ok(Some(named)) => self.show_named(ctx, named),
                Err(e) if e.kind() != io::ErrorKind::Interrupted => {
                    toast::warning(ctx, e.to_string());
                    // The branch can have its new name when the catalog could not be written.
                    self.listings_stale = true;
                    self.rows_stale = true;
                }
                Ok(None) | Err(_) => {}
            }
        }
    }

    fn name_request(
        &self,
        first: First,
        agent: Option<CommitAgent>,
        waiting: Vec<PathBuf>,
    ) -> Request {
        Request {
            store: self.store.clone(),
            first,
            agent,
            waiting,
            busy: self.workspace_naming.busy.clone(),
            told: self.workspace_naming.told.clone(),
            off: self.workspace_naming.off.clone(),
            hold: self.workspace_naming.hold.clone(),
        }
    }

    fn show_named(&mut self, ctx: &egui::Context, named: Named) {
        if let Some(why) = named.refused {
            let text = format!("The branch {} keeps its name: {why}", named.branch);
            toast::warning(ctx, text);
        }
        if let Some(row) = self.workspaces.iter_mut().find(|w| w.path == named.path) {
            row.branch = Some(named.branch);
        }
        self.reload_metadata(&named.project);
        self.listings_stale = true;
        // A read that began before has the old branch.
        self.rows_stale |= self.rows_job.is_some();
    }
}

#[cfg(test)]
mod tests;
