//! The second half of the review: what each chosen worktree would lose, read again for the
//! confirmation, and the deletions, one after another.
use super::scan::Reads;
use super::*;
use crate::sidebar::along::{self, Agreed, Branch, Offer, Script, Watch};
use ruca_sessions::records::Records;
use ruca_workspace::lineage::branch::Pull;
use std::{cell::Cell, collections::BTreeSet, sync::Mutex};

pub(super) struct Plan {
    /// The digest of all that was confirmed, compared again right before the deletion. Git's
    /// own deletion would miss edits in files it was told not to check.
    pub approval: [u8; 32],
    /// What goes for good.
    pub lost: Vec<String>,
    /// The build output that goes too.
    pub made: Option<String>,
    /// The saved output of its terminals, which goes too.
    pub records: Records,
    pub stays: Vec<String>,
    pub rescue: Option<String>,
    children: Vec<PathBuf>,
    /// Its branch, and whether that goes too: only once ticked.
    pub branch: Option<Offer>,
    pub also: Cell<bool>,
}

/// One worktree on its way through the confirmation and the run.
pub(super) struct Chosen<S> {
    pub project: Project,
    pub path: PathBuf,
    pub title: String,
    /// The sessions of its terminal tabs, which the confirmation names.
    pub terminals: Vec<Uuid>,
    pub state: S,
}

impl<S> Chosen<S> {
    fn with<T>(self, state: T) -> Chosen<T> {
        Chosen {
            project: self.project,
            path: self.path,
            title: self.title,
            terminals: self.terminals,
            state,
        }
    }
}

pub(super) type Planned = Option<Result<Plan, String>>;

pub(super) struct Confirm {
    pub items: Vec<Chosen<Planned>>,
    /// Of the projects that have one, or why it cannot be read.
    pub scripts: Vec<(Project, Result<Script, String>)>,
    /// Back took the keyboard once.
    pub focused: Cell<bool>,
    pub reads: Option<Reads<Read>>,
}

pub(super) enum Read {
    Script(Project, Result<Script, String>),
    Plan(usize, Box<io::Result<Plan>>),
    /// What GitHub says of its branch. The confirmation does not wait for that.
    Pull(usize, Pull),
}

pub(super) fn plan(
    store: &crate::Store,
    sessions: &ruca_sessions::Store,
    project: &Project,
    path: &Path,
    terminals: &[Uuid],
) -> io::Result<Plan> {
    force_delete::check_runs(sessions, path, terminals)?;
    let plan = store.preview_force_removal(project, path)?;
    let held = Held {
        unsaved: vec![],
        terminals: terminals.to_vec(),
    };
    let rescue = force_delete::rescue(&plan);
    let branch = plan.branch.as_deref();
    let branch = Offer::find(store, project, path, branch, Some(&plan.head));
    let mut lost = force_delete::summary(&plan, &held);
    lost.extend(rescue.iter().map(|_| force_delete::loose(plan.only_here)));
    Ok(Plan {
        approval: plan.digest(),
        lost,
        made: force_delete::made(&plan),
        records: Records::default(),
        stays: force_delete::stays(&plan),
        rescue,
        children: plan.children,
        branch,
        also: Cell::new(false),
    })
}

impl Plan {
    /// Whether output goes with it, of a build or of its terminals.
    pub fn loses_output(&self) -> bool {
        self.made.is_some() || !self.records.ids.is_empty()
    }
}

impl Confirm {
    pub fn start(ctx: &egui::Context, app: &Desktop, chosen: Vec<Chosen<()>>) -> Self {
        let (store, sessions) = (app.store.clone(), app.sessions.clone());
        let todo: Vec<_> = chosen
            .iter()
            .enumerate()
            .map(|(at, c)| (at, c.project.clone(), c.path.clone(), c.terminals.clone()))
            .collect();
        let mut projects = BTreeMap::new();
        for Chosen { project, .. } in &chosen {
            let known = || (project.clone(), along::Known::of(&app.settings, project));
            projects.entry(&project.path).or_insert_with(known);
        }
        let projects: Vec<_> = projects.into_values().collect();
        let finder = app.record_finder();
        Self {
            scripts: vec![],
            focused: Default::default(),
            reads: Some(Reads::start(ctx, move |out| {
                for (project, known) in projects {
                    let script = Script::read(&store, &project, &known);
                    if let Some(script) = script.transpose() {
                        out.send(Read::Script(project, script));
                    }
                }
                let asked = Mutex::new(vec![]);
                out.each(&todo, |(at, project, path, terminals)| {
                    let mut plan = plan(&store, &sessions, project, path, terminals);
                    if let Ok(plan) = &mut plan {
                        plan.records = finder.of(path);
                    }
                    let branch = plan.iter().find_map(|plan| plan.branch.as_ref()?.asks());
                    if let Some(branch) = branch {
                        let row = (*at, project.clone(), branch.clone());
                        asked.lock().unwrap().push(row);
                    }
                    Read::Plan(*at, plan.into())
                });
                // One that is not answered about is not asked about again for each branch.
                let silent = Mutex::new(BTreeSet::new());
                out.each(&asked.into_inner().unwrap(), |(at, project, branch)| {
                    let known = silent.lock().unwrap().contains(&project.path);
                    let pull = if known {
                        Pull::Unknown
                    } else {
                        branch.ask(project)
                    };
                    if pull == Pull::Unknown {
                        silent.lock().unwrap().insert(project.path.clone());
                    }
                    Read::Pull(*at, pull)
                });
            })),
            items: chosen.into_iter().map(|c| c.with(None)).collect(),
        }
    }

    pub fn poll(&mut self) {
        let Some(reads) = &self.reads else {
            return;
        };
        let (found, ended) = reads.take();
        for found in found {
            match found {
                Read::Script(project, script) => self.scripts.push((project, script)),
                Read::Plan(at, plan) => {
                    self.items[at].state = Some((*plan).map_err(|e| e.to_string()));
                }
                Read::Pull(at, pull) => self.answer(at, pull),
            }
        }
        if ended {
            self.reads = None;
            for item in &mut self.items {
                item.state
                    .get_or_insert_with(|| Err("It could not be checked".into()));
            }
            // A worker that broke off leaves no question open.
            for at in 0..self.items.len() {
                if self.offer(at).is_some_and(|branch| branch.asks().is_some()) {
                    self.answer(at, Pull::Unknown);
                }
            }
        }
    }

    fn offer(&mut self, at: usize) -> Option<&mut Offer> {
        self.items[at]
            .state
            .as_mut()?
            .as_mut()
            .ok()?
            .branch
            .as_mut()
    }

    pub fn answer(&mut self, at: usize, pull: Pull) {
        if let Some(branch) = self.offer(at) {
            branch.answer(pull);
        }
    }

    /// Whether everything but GitHub answered. The scripts come before the first plan.
    pub fn ready(&self) -> bool {
        self.reads.is_none() || self.items.iter().all(|item| item.state.is_some())
    }

    /// How many can go.
    pub fn count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| matches!(item.state, Some(Ok(_))))
            .count()
    }

    /// How many branches go too.
    pub fn branches(&self) -> usize {
        let plans = self.items.iter().filter_map(|item| item.state.as_ref());
        plans.flatten().filter(|plan| plan.also.get()).count()
    }
}

pub(super) enum State {
    Waiting(Box<Plan>),
    /// The way back to its commits, for when it is gone.
    Deleting(Job<(Outcome, Option<Branch>)>, Option<String>),
    Deleted(Option<String>),
    Kept(String),
    Partly(String),
}

#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    /// With what kept Ruca from recording it.
    Deleted(Option<String>),
    Kept(String),
    Partly(String),
}

#[derive(Default)]
pub(super) struct Run {
    pub items: Vec<Chosen<State>>,
    pub scripts: Vec<(Project, Script)>,
    /// Of the one that is being deleted.
    pub watch: Arc<Watch>,
    /// What became of the branches of those that are gone.
    pub branches: BTreeMap<PathBuf, Branch>,
    /// What goes with each that goes.
    pub records: records::Found,
}

pub(super) struct Counts {
    pub deleted: usize,
    pub kept: usize,
    pub partly: usize,
    /// Gone, with commits only a command brings back.
    pub loose: usize,
}

/// Deletes one worktree as it was confirmed, or says why it was kept.
pub(super) fn delete(
    store: &crate::Store,
    sessions: &ruca_sessions::Store,
    project: &Project,
    path: &Path,
    terminals: &[Uuid],
    approval: &[u8; 32],
    script: Option<(&str, &Watch)>,
) -> Outcome {
    let mut begun = false;
    let result = force_delete::close(store, sessions, path, terminals).and_then(|_closed| {
        let mut now = store.preview_force_removal(project, path)?;
        if now.digest() != *approval {
            return Err(io::Error::other(
                "It was changed since it was confirmed. Review it again.",
            ));
        }
        if let Some((script, watch)) = script {
            now = watch.run_forced(script, store, project, &now)?;
        }
        begun = true;
        store.force_remove_worktree(project, &now, || {
            force_delete::stop_first(sessions, terminals, || Ok(true))
        })
    });
    let why = match result {
        Ok(unrecorded) => return Outcome::Deleted(unrecorded),
        Err(e) => along::told(e),
    };
    match why.strip_prefix("Nothing was deleted: ") {
        Some(refused) => Outcome::Kept(refused.to_owned()),
        None if begun => Outcome::Partly(why),
        None => Outcome::Kept(why),
    }
}

impl Run {
    /// Parents before their children: a child that went first would change what was confirmed
    /// of its parent.
    pub fn new(confirm: Confirm) -> Self {
        let plans = confirm.items.iter().filter_map(|item| {
            let plan = item.state.as_ref()?.as_ref().ok()?;
            Some((item.path.clone(), plan.records.clone()))
        });
        let records = plans.collect();
        let mut items: Vec<_> = confirm
            .items
            .into_iter()
            .map(|mut item| {
                let state = match item.state.take() {
                    Some(Ok(plan)) => State::Waiting(plan.into()),
                    Some(Err(why)) => State::Kept(why),
                    None => State::Kept("It was not checked".into()),
                };
                item.with(state)
            })
            .collect();
        let mut parents = BTreeMap::new();
        for item in &items {
            if let State::Waiting(plan) = &item.state {
                for child in &plan.children {
                    parents.insert(child.clone(), item.path.clone());
                }
            }
        }
        items.sort_by_key(|item| {
            let up = std::iter::successors(parents.get(&item.path), |path| parents.get(*path));
            // As many steps as there are links, should they ever form a circle.
            up.take(parents.len()).count()
        });
        let scripts = confirm.scripts.into_iter();
        Self {
            items,
            scripts: scripts.filter_map(|(p, s)| Some((p, s.ok()?))).collect(),
            records,
            ..Default::default()
        }
    }

    /// The one that is being deleted.
    pub fn deleting(&self) -> Option<&Chosen<State>> {
        self.items
            .iter()
            .find(|item| matches!(item.state, State::Deleting(..)))
    }

    /// Lets the deletion that has begun end, when no frame will come any more. The worktree,
    /// when it is gone.
    pub fn finish(&self) -> Option<PathBuf> {
        let item = self.deleting()?;
        let State::Deleting(job, _) = &item.state else {
            return None;
        };
        let ended = job.settle(std::time::Duration::MAX);
        matches!(ended, Some(Ok((Outcome::Deleted(_), _)))).then(|| item.path.clone())
    }

    pub fn finished(&self) -> bool {
        !self
            .items
            .iter()
            .any(|item| matches!(item.state, State::Waiting(_) | State::Deleting(..)))
    }

    /// Keeps what has not begun.
    pub fn stop(&mut self) {
        for item in &mut self.items {
            if matches!(item.state, State::Waiting(_)) {
                item.state = State::Kept("You stopped before it".into());
            }
        }
    }

    pub fn counts(&self) -> Counts {
        let count =
            |of: fn(&State) -> bool| self.items.iter().filter(|item| of(&item.state)).count();
        Counts {
            deleted: count(|s| matches!(s, State::Deleted(_))),
            kept: count(|s| matches!(s, State::Kept(_))),
            partly: count(|s| matches!(s, State::Partly(_))),
            loose: count(|s| matches!(s, State::Deleted(Some(_)))),
        }
    }
}

impl Desktop {
    /// Takes in the deletion that ended and starts the next. True when a row changed.
    pub(super) fn step_cleanup(&mut self, ctx: &egui::Context) -> bool {
        let Some(run) = &mut self.cleanup.run else {
            return false;
        };
        let mut changed = false;
        if let Some(item) = run
            .items
            .iter_mut()
            .find(|item| matches!(item.state, State::Deleting(..)))
            && let State::Deleting(job, rescue) = &mut item.state
        {
            let Some(result) = job.poll() else {
                return false;
            };
            let result = result.map(|(outcome, branch)| {
                let kept = branch.map(|branch| (item.path.clone(), branch));
                run.branches.extend(kept);
                outcome
            });
            let mut unrecorded = None;
            item.state = match result {
                Ok(Outcome::Deleted(why)) => {
                    unrecorded = why;
                    State::Deleted(rescue.take())
                }
                Ok(Outcome::Kept(why)) => State::Kept(why),
                Ok(Outcome::Partly(why)) => State::Partly(why),
                Err(e) => State::Partly(format!("{e} Look at its folder.")),
            };
            let gone = matches!(item.state, State::Deleted(_));
            let (project, path) = (item.project.clone(), item.path.clone());
            changed = true;
            if gone {
                self.cleaned(&project, &path);
                let records = self.cleanup.records();
                self.delete_records(ctx, std::slice::from_ref(&path), records);
            }
            if let Some(why) = unrecorded {
                self.error = Some(force_delete::unrecorded(&path, &why));
            }
        }
        // What waits for the deletions goes first: opening another workspace, or closing.
        if self.next.is_some() || ctx.input(|i| i.viewport().close_requested()) {
            return changed;
        }
        let open = self.workspace.clone();
        let Some(run) = &mut self.cleanup.run else {
            return changed;
        };
        for item in &mut run.items {
            let State::Waiting(plan) = &mut item.state else {
                continue;
            };
            changed = true;
            // Its editor may hold edits by now, and it would vanish under the user.
            if open.as_ref() == Some(&item.path) {
                item.state = State::Kept("It is open now. Open another workspace first".into());
                continue;
            }
            let (store, sessions) = (self.store.clone(), self.sessions.clone());
            let (project, path) = (item.project.clone(), item.path.clone());
            let (terminals, approval) = (item.terminals.clone(), plan.approval);
            let rescue = plan.rescue.take();
            let script = run.scripts.iter().find(|(p, _)| p.path == project.path);
            let agreed = Agreed {
                script: script.and_then(|(_, s)| s.chosen()).map(Into::into),
                branch: plan.branch.take(),
                also: plan.also.get(),
            };
            run.watch = Watch::new(ctx);
            let watch = run.watch.clone();
            let job = Job::start(ctx, move || {
                let script = agreed.script.as_deref().map(|script| (script, &*watch));
                let outcome = delete(
                    &store, &sessions, &project, &path, &terminals, &approval, script,
                );
                let gone = matches!(outcome, Outcome::Deleted(_));
                let branch = gone.then(|| agreed.branch(&store, &project)).flatten();
                Ok((outcome, branch))
            });
            item.state = State::Deleting(job, rescue);
            break;
        }
        changed
    }

    /// Asks about a branch in the list that stayed.
    pub(super) fn ask_about_branch(&mut self, path: PathBuf) {
        if let Some(run) = &self.cleanup.run
            && let Some(Branch::Kept(branch)) = run.branches.get(&path)
            && let Some(item) = run.items.iter().find(|item| item.path == path)
        {
            let project = item.project.clone();
            self.kept_branch = Some(KeptBranch::ask(project, branch.clone(), path));
        }
    }

    /// Lets go of a deleted worktree without opening the workspace in front again, which may
    /// hold unsaved edits.
    fn cleaned(&mut self, project: &Project, path: &Path) {
        self.let_go(path);
        self.card_notices.remove(path);
        // Its children are on their own now.
        self.reload_metadata(project);
        self.listings_stale = true;
    }
}
