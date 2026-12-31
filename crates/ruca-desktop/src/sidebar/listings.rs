//! Publish the local catalog before starting optional network reads. A
//! slow host cannot hold up workspace navigation, links or folder filters.
//! Each project is read on its own, so that a disk which does not answer holds up no other.
use super::{
    Desktop, Job, Listing, PULLS_FRESH, Project, ProjectKind, ProjectRow, PullLink, Workspace,
    controls, egui,
};
use crate::refused_folder::explain;
use looks::{Known, Looks};
use ruca_workspace::{github::sidebar::Silence, reach};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

mod git_marks;
mod looks;
pub(super) use git_marks::Marks;
pub(super) use looks::Asked;

const READERS: usize = 2;
/// How many projects are read at the same time. One that takes longer than [`PATIENCE`] leaves
/// its place to the next, as long as there are not [`MOST`].
const AT_ONCE: usize = 4;
const MOST: usize = 16;
/// How long a disk may take to answer before the list says that it does not.
const PATIENCE: Duration = Duration::from_secs(3);
/// When it is asked again after it did not.
const AGAIN: Duration = Duration::from_secs(15);

/// When GitHub is asked again after one, two and more readings that it did not answer.
const SILENT: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(120),
    Duration::from_secs(300),
];

struct Reading {
    job: Job<Listing>,
    began: Instant,
    /// Whether the disk has answered. Git can still take a while then.
    answered: Arc<AtomicBool>,
    /// Something changed since it began, so the project is read again after it.
    again: bool,
    /// And what it read must not be shown.
    outdated: bool,
    /// For a look: what the window knew when it began.
    look: Option<Arc<Known>>,
}

/// The projects whose worktrees are being read, each at most once at a time: what hangs on a disk
/// cannot be ended, and must not collect.
#[derive(Default)]
pub(crate) struct Readings {
    running: BTreeMap<PathBuf, Reading>,
    waiting: VecDeque<PathBuf>,
    /// The projects whose disk did not answer, since when, and what was said.
    away: BTreeMap<PathBuf, (Instant, String)>,
    looks: Looks,
}

impl Readings {
    pub(crate) fn start(&mut self, project: PathBuf, job: Job<Listing>, answered: Arc<AtomicBool>) {
        let reading = Reading {
            job,
            began: Instant::now(),
            answered,
            again: false,
            outdated: false,
            look: None,
        };
        self.running.insert(project, reading);
    }

    /// Why nothing is known of the project now, while its disk does not answer.
    pub(crate) fn silent(&self, project: &Path) -> Option<String> {
        if let Some((_, why)) = self.away.get(project) {
            return Some(why.clone());
        }
        let reading = self.running.get(project)?;
        let waits =
            !reading.answered.load(Ordering::Relaxed) && reading.began.elapsed() >= PATIENCE;
        waits.then(|| reach::no_answer(project).to_string())
    }

    /// Whether the project is being read, or will be soon.
    pub(crate) fn reads(&self, project: &Path) -> bool {
        self.silent(project).is_none()
            && (self.running.contains_key(project) || self.waiting.iter().any(|p| p == project))
    }

    #[cfg(test)]
    pub(crate) fn idle(&self) -> bool {
        self.running.is_empty() && self.waiting.is_empty()
    }

    /// Reads this project again now, ahead of the others.
    pub(super) fn retry(&mut self, project: &Path) {
        let _ = reach::ask_again(project);
        self.away.remove(project);
        self.waiting.retain(|p| p != project);
        self.looks.skip(project);
        match self.running.get_mut(project) {
            Some(reading) => (reading.began, reading.again) = (Instant::now(), true),
            None => self.waiting.push_front(project.to_owned()),
        }
    }

    /// Lets no result in that may be from before a change.
    pub(super) fn outdate(&mut self) {
        for reading in self.running.values_mut() {
            (reading.again, reading.outdated) = (true, true);
        }
    }

    /// Reads all of `projects` again, and forgets the others.
    fn renew(&mut self, projects: &[Project]) {
        let there = |path: &PathBuf| projects.iter().any(|p| p.path == *path);
        self.waiting.retain(there);
        self.away.retain(|path, _| there(path));
        for Project { path, .. } in projects {
            self.looks.skip(path);
            match self.running.get_mut(path) {
                Some(reading) => reading.again = true,
                None if self.waiting.contains(path) => (),
                None => self.waiting.push_back(path.clone()),
            }
        }
    }

    /// The projects to begin with now.
    fn due(&mut self) -> Vec<PathBuf> {
        for (path, (since, _)) in &self.away {
            if since.elapsed() >= AGAIN
                && !self.running.contains_key(path)
                && !self.waiting.contains(path)
            {
                self.waiting.push_back(path.clone());
            }
        }
        let away = &self.away;
        let busy = self.running.iter().filter(|(path, reading)| {
            reading.began.elapsed() < PATIENCE && !away.contains_key(*path)
        });
        let free = AT_ONCE.saturating_sub(busy.count());
        // Those that were silent come after the others, and leave places for them.
        let waiting = self.waiting.make_contiguous();
        waiting.sort_by_key(|path| away.contains_key(path));
        let begins = |(at, path): &(usize, &PathBuf)| {
            let most = MOST - if away.contains_key(*path) { AT_ONCE } else { 0 };
            *at < free && self.running.len() + at < most
        };
        let count = waiting.iter().enumerate().take_while(begins).count();
        self.waiting.drain(..count).collect()
    }

    /// When something is to be done here though nothing ended.
    fn wakes(&self) -> Option<Duration> {
        let slow = self.running.values().map(|r| (PATIENCE, r.began));
        let away = self.away.values().map(|(since, _)| (AGAIN, *since));
        slow.chain(away)
            .map(|(wait, since)| wait.saturating_sub(since.elapsed()))
            .filter(|wait| !wait.is_zero())
            .min()
    }
}

fn read(store: &ruca_workspace::Store, project: &Project) -> io::Result<Listing> {
    // Before Git is asked, so that what changes meanwhile is found by the next look.
    let marks = match project.kind {
        ProjectKind::Git => Marks::read(&project.path).ok().flatten(),
        ProjectKind::Folder => None,
    };
    let (workspaces, archived, left_out) = store.checkouts(project)?;
    // Upgrade an older registration only while it can still be identified.
    let _ = store.remember_project_directory(project, workspaces.iter().chain(&archived));
    let details = store.workspace_details(project, &workspaces);
    Ok(Listing {
        bare: project.is_bare(),
        hooks: (project.kind == ProjectKind::Git).then(|| {
            let hooks = store.repo_hooks(project, None);
            hooks.map_err(|error| error.to_string())
        }),
        metadata: store.project_metadata(project).unwrap_or_default(),
        details: details.unwrap_or_default(),
        workspaces,
        archived,
        left_out,
        marks,
        ..Default::default()
    })
}

impl Desktop {
    pub(crate) fn refresh_stale_pull_badges(&mut self) {
        for row in self.listings.values_mut() {
            // One that GitHub did not answer about has times of its own.
            if row.pulls.silence().is_none()
                && row.pulls_at.is_some_and(|at| at.elapsed() >= PULLS_FRESH)
            {
                row.pulls_at = None;
            }
        }
    }

    /// Whether the cards say anything of pull requests.
    fn cards_have_pulls(&self) -> bool {
        self.settings.cards.pulls || self.settings.view.group == super::Group::PullRequest
    }

    /// Says below the workspaces of `projects` that some of them can have a pull request that is
    /// not on their card, or that what is there can be old. A silent GitHub is said once for all.
    pub(super) fn missed_pulls(&self, ui: &mut egui::Ui, projects: &[&Project]) {
        if !self.cards_have_pulls() {
            return;
        }
        // What was not done goes first in a text, as a narrow sidebar cuts the end off.
        let (mut silent, mut unasked) = (vec![], vec![]);
        for project in projects {
            let Some(row) = self.listings.get(&project.path) else {
                continue;
            };
            match row.pulls.silence() {
                Some(silence) => silent.push((&*project.name, silence)),
                None => {
                    // A fork and its upstream are asked about the same branches.
                    let count = row.pulls.each().map(|pulls| pulls.unasked).max();
                    unasked.push((&*project.name, count.unwrap_or(0)));
                }
            }
        }
        let silence = silent.iter().map(|(_, silence)| *silence);
        if let Some(silence) = silence.reduce(Silence::and) {
            let names: Vec<_> = silent.iter().map(|(name, _)| *name).collect();
            let (of, which) = match &names[..] {
                [name] => ((*name).to_owned(), String::new()),
                names => (
                    format!("{} projects", names.len()),
                    format!("{}. ", names.join(", ")),
                ),
            };
            // Each project can have a limit of its own.
            let until = silence.until.filter(|at| *at > SystemTime::now());
            let next = match until.filter(|_| names.len() == 1) {
                Some(at) => format!(
                    "GitHub takes no more requests until {}. Ruca asks again then.",
                    clock(at)
                ),
                None => "Ruca tries again by itself while you use its window.".into(),
            };
            missed(
                ui,
                format!(
                    "No answer from GitHub since {} for {of}",
                    clock(silence.since)
                ),
                format!(
                    "{which}The cards keep what GitHub said of pull requests before, which can have changed. {next}"
                ),
            );
        }
        for (name, count) in unasked.into_iter().filter(|(_, count)| *count > 0) {
            let branches = if count == 1 { "branch" } else { "branches" };
            missed(
                ui,
                format!("PRs not looked up for {count} {branches} of {name}"),
                "Ruca asks GitHub about a limited number of branches, and stops when GitHub \
                refuses. Checks finds the pull request of the workspace that is open."
                    .into(),
            );
        }
    }

    /// The projects whose pull requests are in view somewhere, or in use as those of the open one.
    fn pulls_in_view(&self) -> Vec<PathBuf> {
        let mut shown: Vec<_> = self.project.iter().map(|p| p.path.clone()).collect();
        let everything = self.cleanup.picks();
        if everything || self.cards_have_pulls() && self.project_sidebar_visible() {
            let (rows, excluded) = self.list_rows();
            let by_project = self.settings.view.group == super::Group::Project;
            shown.extend(
                self.projects
                    .iter()
                    .enumerate()
                    .filter_map(|(at, project)| {
                        let row =
                            |row: &ProjectRow| matches!(row, ProjectRow::Project(of) if *of == at);
                        let seen = match by_project {
                            true => rows.iter().any(row) && !self.collapsed.contains(&project.path),
                            false => !excluded.iter().any(|path| Path::new(path) == project.path),
                        };
                        (everything || seen).then(|| project.path.clone())
                    }),
            );
        }
        shown
    }

    /// Another sign-in was chosen for `project` or for all. It may not see what the one before did,
    /// so nothing of that waits on the cards for the next answer.
    pub(crate) fn forget_pulls(&mut self, project: Option<&Path>) {
        for (path, row) in &mut self.listings {
            if project.is_none_or(|project| project == path) {
                row.pulls = Default::default();
                (row.pulls_job, row.pulls_at, row.silent) = (None, None, 0);
            }
        }
    }

    /// Puts what GitHub confirmed on the cards of every checkout of the repository at once, as its
    /// next answer can be long in coming.
    pub(crate) fn note_pull(&mut self, confirmed: &crate::github_refresh::Confirmed) {
        if let Some((revision, standing)) = confirmed {
            for row in self.listings.values_mut() {
                Arc::make_mut(&mut row.pulls).changed(revision, *standing);
            }
        }
    }

    /// The open pull requests Source Control can offer to open for this checkout.
    pub(crate) fn share_known_pulls(&mut self, worktree: &std::path::Path) {
        let row = self
            .listings
            .values()
            .find(|row| row.workspaces.iter().any(|w| w.path == worktree));
        let pulls = row.map(|row| row.pulls.clone()).unwrap_or_default();
        self.review.pull_link = self.pull_link(worktree).cloned();
        self.review.known_pulls = pulls;
    }

    /// The project and workspace of a checkout in any project's list.
    pub(crate) fn listed_owner(&self, worktree: &Path) -> Option<(&Project, &Workspace)> {
        let open = self.project.iter().chain(&self.projects);
        open.into_iter().find_map(|project| {
            let (workspaces, _) = self.listed(project);
            let workspace = workspaces.iter().find(|w| w.path == worktree)?;
            Some((project, workspace))
        })
    }

    /// The folder of every workspace, of any project.
    pub(crate) fn known_workspaces(&self) -> Vec<PathBuf> {
        let listed = self.projects.iter().flat_map(|p| self.listed(p).0);
        listed.map(|workspace| workspace.path.clone()).collect()
    }

    /// The pull request the user linked to a checkout or unlinked from it.
    pub(crate) fn pull_link(&self, worktree: &Path) -> Option<&PullLink> {
        let (project, _) = self.listed_owner(worktree)?;
        self.listed(project).1.get(worktree)?.pull.as_ref()
    }

    /// Reads a project's cards and the Checks panel again after a pull request was
    /// created or merged. A read that began before is dropped, since it can be out of date.
    pub(crate) fn refresh_after_pull(&mut self, ctx: &egui::Context, path: &Path) {
        for (project, row) in &mut self.listings {
            if project == path || row.workspaces.iter().any(|w| w.path == path) {
                row.pulls_job = None;
                row.pulls_at = None;
                Arc::make_mut(&mut row.pulls).answers = Default::default();
            }
        }
        self.checks.restart(ctx);
    }

    /// Reads the open project's worktrees again after a change, apart from the other
    /// projects', which can be on a slow disk.
    fn load_rows(&mut self, ctx: &egui::Context) {
        if self.rows_stale
            && let Some((read, job)) = &self.rows_job
            && self.project.as_ref().is_some_and(|p| p.path == read.path)
        {
            // One that began before the change ends first, for nothing: on a slow disk they
            // would collect.
            if job.poll().is_none() {
                return;
            }
        }
        if std::mem::take(&mut self.rows_stale)
            && let Some(project) = self.project.clone()
        {
            let store = self.store.clone();
            self.rows_job = Some((
                project.clone(),
                Job::start(ctx, move || {
                    let rows = store.partition_workspaces(&project);
                    rows.map_err(|e| explain(&project.path, e))
                }),
            ));
        }
        // The answer can open another workspace, and a dialog may be about this one.
        let Some((project, job)) = self.rows_job.as_ref().filter(|_| !self.asking()) else {
            return;
        };
        let Some(result) = job.poll() else { return };
        // Compared by path: the project may have been renamed since.
        let same = self
            .project
            .as_ref()
            .is_some_and(|p| p.path == project.path);
        let project = project.path.clone();
        self.rows_job = None;
        if !same {
            return;
        }
        match result {
            Ok((mut workspaces, mut archived)) => {
                self.keep_open_workspace(&project, &mut workspaces, &mut archived);
                (self.workspaces, self.archived) = (workspaces, archived);
            }
            Err(error) => {
                self.error = Some(error.to_string());
                return;
            }
        }
        let gone = match &self.workspace {
            Some(open) => self.workspaces.iter().all(|w| w.path != *open),
            None => !self.workspaces.is_empty(),
        };
        if gone {
            if self.has_edits() {
                // Asks about them first.
                self.next = Some(super::Navigation::Refresh);
            } else {
                self.select_project(self.project.clone(), None);
            }
        }
    }

    fn take_readings(&mut self, ctx: &egui::Context) {
        let running = &self.readings.running;
        // One that is dropped anyway holds up nothing.
        let looks = |reading: &Reading| reading.look.is_some() && !reading.again;
        let held = running.values().any(looks) && self.hands_on(ctx);
        let ended: Vec<_> = (running.iter())
            .filter(|(_, reading)| !held || !looks(reading))
            .filter_map(|(path, reading)| Some((path.clone(), reading.job.poll()?)))
            .collect();
        for (path, result) in ended {
            let reading = self.readings.running.remove(&path);
            let look = reading.as_ref().and_then(|reading| reading.look.clone());
            let read = result.as_ref().ok();
            let changed = look.is_some() && read.is_some_and(|row| !row.unchanged);
            let took = read.map_or(Duration::ZERO, |row| row.took);
            self.readings.looks.ended(&path, took, changed);
            if !self.projects.iter().any(|p| p.path == path) {
                continue;
            }
            let again = reading.as_ref().is_some_and(|reading| reading.again);
            if again {
                self.readings.waiting.push_back(path.clone());
            }
            if reading.is_some_and(|reading| reading.outdated) || again && look.is_some() {
                continue;
            }
            match result {
                Ok(mut row) => {
                    // The disk is back, with a list that nobody could read meanwhile.
                    self.rows_stale |= self.readings.away.remove(&path).is_some()
                        && self.project.as_ref().is_some_and(|p| p.path == path);
                    if row.unchanged
                        || (look.as_ref())
                            .is_some_and(|known| !self.follows(&path, known, &mut row))
                    {
                        continue;
                    }
                    if let Some(previous) = self.listings.remove(&path) {
                        let silent = previous.pulls.silence().is_some();
                        let same = previous.workspaces == row.workspaces;
                        // They go by branch and commit, so they hold for other worktrees too.
                        row.pulls = previous.pulls;
                        row.silent = previous.silent;
                        row.asked = previous.asked;
                        if same || look.is_some() {
                            row.pulls_job = previous.pulls_job;
                        }
                        if look.is_some() {
                            // What is new here says when GitHub is asked.
                            row.pulls_at = previous.pulls_at;
                            row.with_history = previous.with_history;
                        } else if same || silent {
                            row.pulls_at = (previous.pulls_at)
                                .filter(|at| silent || at.elapsed() < PULLS_FRESH);
                            row.with_history = previous.with_history;
                        }
                    }
                    row.find_news();
                    self.listings.insert(path, row);
                }
                // What was read before stays, as nothing says that it is gone.
                Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                    let why = (Instant::now(), e.to_string());
                    self.readings.away.insert(path, why);
                }
                Err(e) => {
                    self.readings.away.remove(&path);
                    self.listings.entry(path).or_default().failed = Some(e.to_string());
                }
            }
        }
    }

    pub(crate) fn load_listings(&mut self, ctx: &egui::Context) {
        self.load_rows(ctx);
        if let Some(worktree) = self.review.pulls_changed.take() {
            self.refresh_after_pull(ctx, &worktree);
        }
        self.take_readings(ctx);
        if std::mem::take(&mut self.listings_stale) {
            self.readings.renew(&self.projects);
            let there = |path: &PathBuf| self.projects.iter().any(|p| p.path == *path);
            self.listings.retain(|path, _| there(path));
        }
        self.begin_looks(ctx);
        for path in self.readings.due() {
            let Some(project) = self.projects.iter().find(|p| p.path == path).cloned() else {
                continue;
            };
            let (store, answered) = (self.store.clone(), Arc::new(AtomicBool::new(false)));
            let told = answered.clone();
            let looks = self.readings.looks.begins(&path);
            let row = self.listings.get(&path).filter(|_| looks);
            let look = row.map(|_| Arc::new(self.known_of(&project)));
            let before = (look.clone().zip(row)).map(|(known, row)| (row.marks_of(&known), known));
            let job = Job::start(ctx, move || {
                let began = Instant::now();
                reach::answers(&project.path)?;
                told.store(true, Ordering::Relaxed);
                let read = match before {
                    Some((before, known)) => looks::look(&store, &project, &known, before),
                    None => read(&store, &project),
                };
                let read = read.map(|row| Listing {
                    took: began.elapsed(),
                    ..row
                });
                read.map_err(|e| explain(&project.path, e))
            });
            self.readings.start(path.clone(), job, answered);
            if let Some(reading) = self.readings.running.get_mut(&path) {
                reading.look = look;
            }
        }
        if let Some(wait) = self.readings.wakes() {
            ctx.request_repaint_after(wait);
        }
        let mut capacity = READERS;
        for (path, row) in &mut self.listings {
            if let Some(result) = row.pulls_job.as_ref().and_then(Job::poll) {
                row.pulls_job = None;
                row.pulls_at = Some(Instant::now());
                // It has what GitHub did not say anything about. An error is an answer.
                row.pulls = result.unwrap_or_default().into();
                row.silent = match row.pulls.silence() {
                    Some(_) => row.silent + 1,
                    None => 0,
                };
                row.find_news();
            } else if row.pulls_job.is_some() && self.readings.silent(path).is_none() {
                capacity = capacity.saturating_sub(1);
            }
        }
        if capacity == 0 {
            return;
        }
        let used = ctx.input(|i| i.focused && i.viewport().minimized != Some(true));
        let silent = self
            .listings
            .values()
            .any(|row| row.pulls.silence().is_some());
        let now = Instant::now();
        // How long until GitHub is asked about something new.
        let until_news = |row: &Listing| {
            let age = now.saturating_duration_since(row.pulls_at?);
            Some(row.news?.saturating_sub(age))
        };
        let news = |row: &Listing| until_news(row).is_some_and(|wait| wait.is_zero());
        let in_view = if silent && used || self.listings.values().any(news) {
            self.pulls_in_view()
        } else {
            vec![]
        };
        let mut next: Option<Duration> = None;
        let grouped = self.settings.view.group == super::Group::PullRequest;
        let picks = self.cleanup.picks();
        let current = self.project.as_ref();
        let order = current
            .into_iter()
            .chain(self.projects.iter().filter(|p| Some(*p) != current));
        for project in order.filter(|p| p.kind == ProjectKind::Git) {
            let Some(row) = self.listings.get_mut(&project.path) else {
                continue;
            };
            // Review workspaces has linked worktrees only.
            let history = grouped || picks && row.workspaces.iter().any(|w| !w.is_main);
            // What is being read may name other branches in a moment.
            if self.readings.running.contains_key(&project.path)
                || self.readings.away.contains_key(&project.path)
                || row.pulls_job.is_some()
                || row.failed.is_some()
            {
                continue;
            }
            let known = !history || row.with_history;
            if let Some(wait) = row.asks_again().filter(|_| known) {
                if !used || !in_view.contains(&project.path) {
                    continue;
                }
                if !wait.is_zero() {
                    next = Some(next.map_or(wait, |next| next.min(wait)));
                    continue;
                }
            } else if row.pulls_at.is_some() && known {
                let Some(wait) = until_news(row) else {
                    continue;
                };
                if !wait.is_zero() {
                    next = Some(next.map_or(wait, |next| next.min(wait)));
                    continue;
                }
                if !in_view.contains(&project.path) {
                    continue;
                }
            }
            row.with_history = history;
            let metadata = if Some(project) == current {
                &self.metadata
            } else {
                &row.metadata
            };
            let project = project.path.clone();
            (row.asked, row.news) = (row.branches(), None);
            let branches = row
                .workspaces
                .iter()
                .filter_map(|w| Some((w.branch.clone()?, w.head.clone())))
                .collect::<Vec<_>>();
            let mut linked: Vec<_> = metadata
                .values()
                .filter_map(|m| m.pull.as_ref().filter(|link| !link.hidden))
                .map(|link| (link.repo.clone(), link.number))
                .collect();
            linked.sort_unstable();
            linked.dedup();
            let (sessions, before) = (self.sessions.clone(), row.pulls.clone());
            row.pulls_job = Some(Job::start(ctx, move || {
                let reviews = ruca_workspace::github::sidebar::reviews(
                    &project, history, &branches, &linked, &before,
                )?;
                for reviews in reviews.each() {
                    // Bot items linked to an open pull request stay open. The badges don't depend on it.
                    let (Some(repo), seen) = (&reviews.repo, &reviews.seen) else {
                        continue;
                    };
                    let _ = sessions.chats().and_then(|chats| {
                        chats.note_open_pulls(repo, &seen.open, seen.all_open, &seen.closed)
                    });
                }
                Ok(reviews)
            }));
            capacity -= 1;
            if capacity == 0 {
                break;
            }
        }
        if let Some(wait) = next {
            ctx.request_repaint_after(wait);
        }
    }
}

impl Listing {
    /// How long until GitHub is asked again after it did not answer. None if it did, or if the
    /// cards are to be read anyway.
    fn asks_again(&self) -> Option<Duration> {
        let silence = self.pulls.silence()?;
        let wait = SILENT[self.silent.clamp(1, SILENT.len()) - 1];
        let wait = wait.saturating_sub(self.pulls_at?.elapsed());
        // While a limit runs nothing is sent, but another sign-in or remote is seen.
        let until = silence.until.map(|at| at.duration_since(SystemTime::now()));
        Some(until.map_or(wait, |left| wait.min(left.unwrap_or_default())))
    }
}

/// A line that something may be missing on the cards, with the rest of it on hover.
fn missed(ui: &mut egui::Ui, text: String, why: String) {
    controls::strip(ui, 26.0, 0.0, |ui| {
        ui.add_space(26.0);
        let text = egui::RichText::new(text).size(12.0).weak();
        let label = ui.add(egui::Label::new(text).truncate());
        ui.ctx()
            .accesskit_node_builder(label.id, |node| node.set_description(&*why));
        label.on_hover_text(why);
    });
}

/// The time of day, with the date if it is another day.
fn clock(at: SystemTime) -> String {
    let zone = jiff::tz::TimeZone::system();
    let Ok(at) = jiff::Timestamp::try_from(at).map(|at| at.to_zoned(zone.clone())) else {
        return "an unknown time".into();
    };
    let today = at.date() == jiff::Timestamp::now().to_zoned(zone).date();
    let format = if today { "%H:%M" } else { "%b %-d, %H:%M" };
    at.strftime(format).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io, path::PathBuf};

    #[test]
    fn a_sent_or_merged_pull_expires_only_its_own_projects_cards_and_drops_older_reads()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(ruca_workspace::Store::new(root.path().to_owned()))?;
        let ctx = egui::Context::default();
        let mut unfinished = vec![];
        for name in ["merged", "other"] {
            let (reading, read) = std::sync::mpsc::channel::<()>();
            unfinished.push(reading);
            app.listings.insert(
                name.into(),
                Listing {
                    workspaces: vec![ruca_workspace::Workspace {
                        path: format!("{name}-worktree").into(),
                        branch: None,
                        head: None,
                        is_main: false,
                    }],
                    pulls_job: Some(Job::start(&ctx, move || {
                        let _ = read.recv();
                        Ok(Default::default())
                    })),
                    pulls_at: Some(Instant::now()),
                    ..Default::default()
                },
            );
        }
        // Neither is a project that would be read again.
        app.listings_stale = false;
        app.review.pulls_changed = Some("merged-worktree".into());
        app.load_listings(&ctx);
        assert!(app.review.pulls_changed.is_none());
        let row = |name: &str| &app.listings[&PathBuf::from(name)];
        assert!(row("merged").pulls_at.is_none() && row("merged").pulls_job.is_none());
        assert!(row("other").pulls_at.is_some() && row("other").pulls_job.is_some());
        Ok(())
    }

    #[test]
    fn a_project_says_how_many_branches_were_not_asked_for() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, _) = super::super::force_delete::tests::window(root.path())?;
        crate::job::calm::settle(&mut h);
        let project = h.state().project.clone().unwrap();
        for (own, upstream, said) in [
            (0, 0, None),
            (3, 0, Some("3 branches")),
            (1, 0, Some("1 branch")),
            (2, 5, Some("5 branches")),
        ] {
            let row = h.state_mut().listings.get_mut(&project.path).unwrap();
            // Not to be read again while the test looks.
            row.pulls_at = Some(Instant::now());
            row.pulls = ruca_workspace::github::sidebar::Reviews {
                unasked: own,
                upstream: Some(Box::new(ruca_workspace::github::sidebar::Reviews {
                    unasked: upstream,
                    ..Default::default()
                })),
                ..Default::default()
            }
            .into();
            h.run_steps(2);
            let shown = h.query_by_label_contains("not looked up");
            assert_eq!(shown.is_some(), said.is_some());
            if let Some(said) = said {
                h.get_by_label(&format!("PRs not looked up for {said} of repo"));
            }
        }
        // Cards without pull requests miss none.
        h.state_mut().settings.cards.pulls = false;
        h.run_steps(2);
        assert!(h.query_by_label_contains("not looked up").is_none());
        Ok(())
    }

    fn row(path: &Path) -> Workspace {
        Workspace {
            path: path.to_owned(),
            branch: None,
            head: None,
            is_main: false,
        }
    }

    /// A window's state on the folder `open`, and the other project `other`.
    fn app(root: &Path) -> io::Result<(Desktop, Project)> {
        let store = ruca_workspace::Store::new(root.join("profile"));
        for name in ["open", "other"] {
            std::fs::create_dir(root.join(name))?;
            std::fs::write(root.join(name).join("notes"), "saved")?;
            store.add(&root.join(name))?;
        }
        let app = Desktop::new(store)?;
        assert!(app.workspace.as_ref().unwrap().ends_with("open"));
        let other = app.projects[1].clone();
        Ok((app, other))
    }

    #[test]
    fn what_github_said_goes_from_one_reading_to_the_next_until_a_pull_request_changes()
    -> io::Result<()> {
        use ruca_workspace::github::sidebar::Reviews;
        let root = tempfile::tempdir()?;
        // Its projects are no repositories, so GitHub is not asked.
        let (mut app, other) = app(root.path())?;
        let ctx = egui::Context::default();
        let until = |app: &mut Desktop, done: &dyn Fn(&Desktop) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(60);
            app.load_listings(&ctx);
            while !done(app) {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
                app.load_listings(&ctx);
            }
        };
        until(&mut app, &|app| app.readings.idle());
        let answer = |app: &mut Desktop, result: io::Result<Reviews>| {
            let row = app.listings.get_mut(&other.path).unwrap();
            row.pulls_job = Some(Job::start(&ctx, || result));
            until(app, &|app| app.listings[&other.path].pulls_job.is_none());
        };
        let told = |app: &Desktop| {
            let row = &app.listings[&other.path];
            (row.pulls.answers.repo.clone(), row.pulls.unasked)
        };
        let mut reviews = Reviews {
            unasked: 1,
            ..Default::default()
        };
        reviews.answers.repo = "acme/app".into();
        answer(&mut app, Ok(reviews));
        assert_eq!(told(&app), ("acme/app".into(), 1));
        // The worktrees are others now, so the cards are read again.
        let shown = app.listings.get_mut(&other.path).unwrap();
        shown.workspaces.push(row(Path::new("gone")));
        app.listings_stale = true;
        until(&mut app, &|app| app.readings.idle());
        assert_eq!(app.listings[&other.path].workspaces.len(), 1);
        assert_eq!(told(&app), ("acme/app".into(), 1));
        assert!(app.listings[&other.path].pulls_at.is_none());
        // While GitHub does not answer, other worktrees are no reason to ask before its time.
        let mut kept = Reviews::clone(&app.listings[&other.path].pulls);
        kept.silence = Some(silence(None));
        for silent in 1..=2 {
            answer(&mut app, Ok(kept.clone()));
            let shown = app.listings.get_mut(&other.path).unwrap();
            assert_eq!(shown.silent, silent);
            shown.workspaces.push(row(Path::new("gone")));
            app.listings_stale = true;
            until(&mut app, &|app| app.readings.idle());
            let shown = &app.listings[&other.path];
            assert_eq!((shown.workspaces.len(), shown.silent), (1, silent));
            assert!(shown.pulls_at.is_some());
        }
        // A sign-in chosen for another project changes nothing here.
        app.forget_pulls(Some(Path::new("elsewhere")));
        assert_eq!(told(&app), ("acme/app".into(), 1));
        for of in [Some(&*other.path), None] {
            app.forget_pulls(of);
            let shown = app.listings.get_mut(&other.path).unwrap();
            assert!(shown.pulls_at.is_none() && shown.pulls.silence().is_none());
            assert_eq!((shown.pulls.repo.as_ref(), shown.silent), (None, 0));
            shown.pulls = kept.clone().into();
        }
        // Something changed in Ruca, so what was said of single branches is over.
        app.refresh_after_pull(&ctx, &other.path);
        assert_eq!(told(&app), (String::new(), 1));
        // An error is an answer, such as that the repository is gone.
        answer(&mut app, Err(io::Error::other("gone")));
        assert_eq!(told(&app), (String::new(), 0));
        assert_eq!(app.listings[&other.path].silent, 0);
        Ok(())
    }

    fn silence(until: Option<SystemTime>) -> ruca_workspace::github::sidebar::Silence {
        ruca_workspace::github::sidebar::Silence {
            since: SystemTime::now(),
            until,
        }
    }

    fn silent_listing(silent: usize, until: Option<SystemTime>) -> Listing {
        Listing {
            pulls: ruca_workspace::github::sidebar::Reviews {
                silence: Some(silence(until)),
                ..Default::default()
            }
            .into(),
            pulls_at: Some(Instant::now()),
            silent,
            ..Default::default()
        }
    }

    #[test]
    fn github_is_asked_again_after_one_two_and_then_every_five_minutes() {
        let wait = |silent, until: Option<SystemTime>| {
            let wait = silent_listing(silent, until).asks_again().unwrap();
            (wait.as_secs_f32() / 60.0).round() as u64
        };
        assert_eq!([1, 2, 3, 9].map(|n| wait(n, None)), [1, 2, 5, 5]);
        // Or once a rate limit is over. Until then nothing is sent, whatever the time.
        let (now, minutes) = (SystemTime::now(), |n: u64| Duration::from_secs(n * 60));
        assert_eq!(wait(3, Some(now + minutes(2))), 2);
        assert_eq!(wait(3, Some(now + minutes(40))), 5);
        assert_eq!(wait(3, Some(now - minutes(1))), 0);
        assert!(Listing::default().asks_again().is_none());
    }

    #[test]
    fn a_silent_github_is_said_once_and_asked_again_while_the_window_is_used() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, _) = super::super::force_delete::tests::window(root.path())?;
        crate::job::calm::settle(&mut h);
        let path = h.state().project.clone().unwrap().path;
        let row = |h: &mut super::super::force_delete::tests::Window, until| {
            let row = h.state_mut().listings.get_mut(&path).unwrap();
            let silent = silent_listing(1, until);
            (row.pulls, row.pulls_at, row.silent) = (silent.pulls, silent.pulls_at, 1);
            // The other line would say less.
            Arc::make_mut(&mut row.pulls).unasked = 3;
        };
        let limit = SystemTime::now() + Duration::from_secs(1800);
        let lines = |h: &super::super::force_delete::tests::Window| {
            h.query_all_by_label_contains("No answer from GitHub")
                .count()
        };
        for until in [None, Some(limit)] {
            row(&mut h, until);
            h.run_steps(2);
            assert_eq!(lines(&h), 1);
            let since = h.state().listings[&path].pulls.silence().unwrap().since;
            let text = format!("No answer from GitHub since {} for repo", clock(since));
            h.get_by_label(&text);
            assert!(h.query_by_label_contains("not looked up").is_none());
        }
        // Its time has come, but the user is elsewhere.
        row(&mut h, None);
        let shown = h.state_mut().listings.get_mut(&path).unwrap();
        shown.pulls_at = Some(Instant::now() - Duration::from_secs(61));
        h.input_mut().focused = false;
        h.run_steps(3);
        assert!(h.state().listings[&path].pulls_job.is_none());
        assert_eq!(lines(&h), 1);
        // The project has no remote, which is an answer: nothing that was kept is left.
        h.input_mut().focused = true;
        for chosen in [false, true] {
            if chosen {
                // Its time has not come, but the sign-in can be another one.
                row(&mut h, None);
                h.run_steps(3);
                assert_eq!(lines(&h), 1);
                crate::github_refresh::signed_in(&h.ctx, None);
            }
            let deadline = Instant::now() + Duration::from_secs(60);
            while h.state().listings[&path].pulls.silence().is_some() {
                assert!(Instant::now() < deadline);
                h.step();
                std::thread::sleep(Duration::from_millis(5));
            }
            h.run_steps(2);
            assert_eq!(lines(&h), 0);
            assert_eq!(h.state().listings[&path].silent, 0);
        }
        Ok(())
    }

    #[test]
    fn many_silent_projects_share_a_line_if_they_have_no_place_of_their_own() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let (mut h, _) = super::super::force_delete::tests::window(root.path())?;
        crate::job::calm::settle(&mut h);
        let project = h.state().project.clone().unwrap();
        let other = Project {
            path: root.path().join("other"),
            name: "other".into(),
            kind: ProjectKind::Git,
        };
        h.state_mut().projects = vec![project.clone(), other.clone()];
        for (path, unasked) in [(project.path, 0), (other.path, 3)] {
            let mut row = silent_listing(1, None);
            Arc::make_mut(&mut row.pulls).unasked = unasked;
            h.state_mut().listings.insert(path, row);
        }
        for (group, lines) in [
            (super::super::Group::Project, 2),
            (super::super::Group::PullRequest, 1),
        ] {
            h.state_mut().settings.view.group = group;
            // Not to be read again for the group while the test looks.
            for row in h.state_mut().listings.values_mut() {
                row.with_history = true;
            }
            h.run_steps(2);
            let shown = h.query_all_by_label_contains("No answer from GitHub");
            assert_eq!(shown.count(), lines);
            let both = h.query_by_label_contains("for 2 projects");
            assert_eq!(both.is_some(), lines == 1);
            assert!(h.query_by_label_contains("not looked up").is_none());
        }
        Ok(())
    }

    #[test]
    fn what_github_confirmed_is_on_the_cards_before_its_next_answer() -> io::Result<()> {
        use ruca_workspace::github::{
            PullRequest,
            pull_details::{Revision, lifecycle::Standing},
            sidebar::Reviews,
        };
        let root = tempfile::tempdir()?;
        let (mut app, other) = app(root.path())?;
        let sha = "a".repeat(40);
        let item = serde_json::json!({"number":7,"id":1,"head":{"sha":sha},
            "base":{"sha":sha,"repo":{"full_name":"acme/app"}}});
        let revision = Revision::from_item("acme/app", 7, &item)?;
        let pull = PullRequest {
            number: 7,
            title: "Test".into(),
            head_ref_name: "feature".into(),
            base_ref_name: "main".into(),
            is_draft: false,
        };
        // Two checkouts of one repository.
        for path in [&other.path, Path::new("second")] {
            let pulls = Reviews {
                repo: Some("Acme/app".into()),
                open: vec![pull.clone()],
                ..Default::default()
            };
            let row = Listing {
                pulls: pulls.into(),
                ..Default::default()
            };
            app.listings.insert(path.to_owned(), row);
        }
        app.note_pull(&None);
        assert!(app.listings.values().all(|row| !row.pulls.merged(&sha)));
        app.note_pull(&Some((revision, Standing::Merged)));
        for path in [&*other.path, Path::new("second")] {
            let pulls = &app.listings[path].pulls;
            assert!(pulls.open.is_empty() && pulls.merged(&sha));
        }
        Ok(())
    }

    #[test]
    fn only_projects_in_view_are_asked_about_again() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, other) = app(root.path())?;
        let open = app.project.clone().unwrap().path;
        let seen = |app: &Desktop| {
            let shown = app.pulls_in_view();
            assert!(shown.contains(&open));
            shown.contains(&other.path)
        };
        app.sidebar_open = true;
        assert!(seen(&app));
        app.collapsed.insert(other.path.clone());
        assert!(!seen(&app));
        // It has no heading of its own there.
        app.settings.view.group = super::super::Group::PullRequest;
        assert!(seen(&app));
        app.settings.hidden_projects = vec![other.path.to_string_lossy().into_owned()];
        assert!(!seen(&app));
        app.settings.hidden_projects.clear();
        app.sidebar_open = false;
        assert!(!seen(&app));
        app.sidebar_open = true;
        app.settings.view.group = super::super::Group::None;
        app.settings.cards.pulls = false;
        assert!(!seen(&app));
        Ok(())
    }

    fn settle(app: &mut Desktop, ctx: &egui::Context) {
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        loop {
            app.load_rows(ctx);
            app.finish_adding(ctx);
            if app.rows_job.is_none() && app.adding.jobs.is_empty() && !app.rows_stale {
                return;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// A reading that ends when what comes with it is dropped or told to.
    fn hung(
        ctx: &egui::Context,
        ends: impl FnOnce() -> io::Result<Listing> + Send + 'static,
    ) -> (std::sync::mpsc::Sender<()>, Job<Listing>) {
        let (end, told) = std::sync::mpsc::channel();
        let job = Job::start(ctx, move || {
            let _ = told.recv();
            ends()
        });
        (end, job)
    }

    #[test]
    fn projects_are_read_a_few_at_a_time_and_none_twice() {
        let ctx = egui::Context::default();
        let project = |n| Project {
            path: format!("/projects/{n}").into(),
            name: format!("{n}"),
            kind: ProjectKind::Git,
        };
        let projects: Vec<_> = (0..200).map(project).collect();
        let mut readings = Readings::default();
        let mut ends = vec![];
        let mut begin = |readings: &mut Readings| {
            readings.renew(&projects);
            let due = readings.due();
            for path in &due {
                let (end, job) = hung(&ctx, || Ok(Default::default()));
                ends.push(end);
                readings.start(path.clone(), job, Default::default());
            }
            due.len()
        };
        assert_eq!((begin(&mut readings), begin(&mut readings)), (AT_ONCE, 0));
        // Those that take long leave their places, but not without end.
        for _ in 0..20 {
            for reading in readings.running.values_mut() {
                reading.began -= PATIENCE;
            }
            begin(&mut readings);
        }
        assert_eq!(readings.running.len(), MOST);
        assert_eq!(readings.waiting.len(), projects.len() - MOST);
        // One is silent only until its disk has answered. Then it is just slow.
        let first = &projects[0].path;
        assert!(readings.silent(first).is_some() && !readings.reads(first));
        readings.running[first]
            .answered
            .store(true, Ordering::Relaxed);
        assert!(readings.silent(first).is_none() && readings.reads(first));
        // One that is not a project any more is forgotten.
        readings.renew(&projects[1..2]);
        assert!(readings.waiting.is_empty() && readings.running.len() == MOST);

        // Of many on a share that is gone, none takes the place of one that answers.
        let mut readings = Readings::default();
        let (live, share) = projects.split_last().unwrap();
        let silent = |p: &Project| (p.path.clone(), (Instant::now(), String::new()));
        readings.away = share.iter().map(silent).collect();
        assert_eq!(begin(&mut readings), AT_ONCE);
        assert!(readings.running.contains_key(&live.path));
        for _ in 0..20 {
            begin(&mut readings);
        }
        assert_eq!(readings.running.len(), MOST - AT_ONCE);
    }

    #[test]
    fn a_project_that_cannot_be_read_keeps_what_was_known_and_an_older_list_never_comes_last()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, other) = app(root.path())?;
        let ctx = egui::Context::default();
        let read = |app: &mut Desktop| {
            let deadline = Instant::now() + Duration::from_secs(60);
            app.load_listings(&ctx);
            while !app.readings.running.is_empty() || !app.readings.waiting.is_empty() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
                app.load_listings(&ctx);
            }
        };
        let known = |app: &Desktop| app.listings[&other.path].workspaces.clone();
        read(&mut app);
        let rows = known(&app);
        assert_eq!(rows.len(), 1);

        for (kind, silent) in [
            (io::ErrorKind::TimedOut, true),
            (io::ErrorKind::NotConnected, false),
        ] {
            let (_, job) = hung(&ctx, move || Err(io::Error::new(kind, "out of reach")));
            (app.readings).start(other.path.clone(), job, Default::default());
            read(&mut app);
            assert_eq!(known(&app), rows);
            assert_eq!(app.readings.silent(&other.path).is_some(), silent);
            let failed = app.listings[&other.path].failed.as_deref();
            assert_eq!(failed, (!silent).then_some("out of reach"));
        }

        // What began before a change of the order is not shown, and read again after it.
        let late = || Listing {
            workspaces: vec![row(Path::new("late"))],
            ..Default::default()
        };
        let (end, job) = hung(&ctx, move || Ok(late()));
        (app.readings).start(other.path.clone(), job, Default::default());
        app.readings.outdate();
        app.load_listings(&ctx);
        drop(end);
        let deadline = Instant::now() + Duration::from_secs(60);
        while !app.readings.idle() {
            assert!(Instant::now() < deadline);
            app.load_listings(&ctx);
            // Not even until the next one has ended.
            assert_eq!(known(&app), rows);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.listings[&other.path].failed.is_none());

        // The open project is read once at a time too, for all that changes meanwhile.
        let (end, told) = std::sync::mpsc::channel::<()>();
        let open = app.project.clone().unwrap();
        let slow = Job::start(&ctx, move || {
            let _ = told.recv();
            Ok((vec![row(Path::new("late"))], vec![]))
        });
        app.rows_job = Some((open, slow));
        for _ in 0..5 {
            app.rows_stale = true;
            app.load_rows(&ctx);
            assert!(app.rows_stale);
        }
        let before = app.workspaces.clone();
        drop(end);
        settle(&mut app, &ctx);
        assert_eq!(app.workspaces, before);
        Ok(())
    }

    #[test]
    fn a_late_list_of_another_project_or_from_before_a_change_is_dropped() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, other) = app(root.path())?;
        let ctx = egui::Context::default();
        let (open, workspaces) = (app.project.clone().unwrap(), app.workspaces.clone());
        // With the open workspace in it, so that nothing but the guard keeps it out.
        let rows = [workspaces.clone(), vec![row(Path::new("late"))]].concat();
        let late = || {
            let rows = rows.clone();
            Job::start(&ctx, || Ok((rows, vec![])))
        };
        app.rows_job = Some((other, late()));
        settle(&mut app, &ctx);
        assert_eq!(app.workspaces, workspaces);
        app.rows_job = Some((open, late()));
        app.rows_stale = true;
        settle(&mut app, &ctx);
        assert_eq!(app.workspaces, workspaces);
        // A deleted worktree leaves the lists of the projects that are not open too.
        let listing = Listing {
            workspaces: vec![row(Path::new("late"))],
            archived: vec![row(Path::new("late"))],
            ..Default::default()
        };
        app.listings.insert("elsewhere".into(), listing);
        app.let_go(Path::new("late"));
        let listing = &app.listings[Path::new("elsewhere")];
        assert!(listing.workspaces.is_empty() && listing.archived.is_empty());
        Ok(())
    }

    #[test]
    fn a_workspace_that_left_the_list_keeps_its_edits_without_navigating() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, _) = app(root.path())?;
        let ctx = egui::Context::default();
        let (project, open) = (app.project.clone().unwrap(), app.workspace.clone());
        let explorer = app.explorer.as_mut().unwrap();
        explorer.preview("notes".into())?;
        explorer.documents[0].text = "typed meanwhile".into();
        let left = vec![row(&root.path().join("other"))];
        app.rows_job = Some((project, Job::start(&ctx, move || Ok((left, vec![])))));
        settle(&mut app, &ctx);
        assert_eq!(app.workspace, open);
        assert!(app.has_edits());
        assert!(app.next.is_none());
        Ok(())
    }

    #[test]
    fn a_folder_that_was_added_is_not_opened_over_edits_made_meanwhile() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, _) = app(root.path())?;
        let ctx = egui::Context::default();
        let open = app.workspace.clone();
        let explorer = app.explorer.as_mut().unwrap();
        explorer.preview("notes".into())?;
        let third = root.path().join("third");
        std::fs::create_dir(&third)?;
        app.add_project(&ctx, third.clone());
        app.explorer.as_mut().unwrap().documents[0].text = "typed meanwhile".into();
        settle(&mut app, &ctx);
        assert_eq!((app.projects.len(), &app.workspace), (3, &open));
        app.explorer.as_mut().unwrap().documents[0].discard();
        app.add_project(&ctx, third);
        settle(&mut app, &ctx);
        assert!(app.workspace.as_ref().unwrap().ends_with("third"));
        Ok(())
    }

    /// Adds a folder called `name`, and takes it in after `meanwhile`.
    fn add(app: &mut Desktop, root: &Path, name: &str, meanwhile: impl FnOnce(&mut Desktop)) {
        let ctx = egui::Context::default();
        std::fs::create_dir(root.join(name)).unwrap();
        app.add_project(&ctx, root.join(name));
        meanwhile(app);
        settle(app, &ctx);
        assert!(app.projects.iter().any(|p| p.name == name));
    }

    #[test]
    fn a_folder_that_was_added_does_not_take_the_user_from_where_they_went() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, other) = app(root.path())?;
        let trash = |app: &Desktop| super::super::Prompt::Trash {
            workspace: app.workspace.clone().unwrap(),
            path: "notes".into(),
        };
        let open = app.workspace.clone();
        add(&mut app, root.path(), "dialog", |app| {
            app.prompt = Some(trash(app));
        });
        assert_eq!(app.workspace, open);
        app.prompt = None;
        // A form opened after it keeps what is typed.
        add(&mut app, root.path(), "form", |app| {
            app.open_project_step(crate::AddStep::Clone);
        });
        assert!(app.form.is_some());
        app.form = None;
        add(&mut app, root.path(), "away", |app| {
            app.select_project(Some(other), None);
        });
        assert!(app.workspace.as_ref().unwrap().ends_with("other"));
        // Of two folders none is lost, and the last one opens.
        add(&mut app, root.path(), "one", |app| {
            let two = root.path().join("two");
            std::fs::create_dir(&two).unwrap();
            app.add_project(&egui::Context::default(), two);
            assert!(app.next.is_none());
        });
        assert!(app.projects.iter().any(|p| p.name == "two"));
        assert!(app.workspace.as_ref().unwrap().ends_with("two"));
        Ok(())
    }

    #[test]
    fn a_list_without_the_open_workspace_waits_for_a_dialog() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut app, _) = app(root.path())?;
        let ctx = egui::Context::default();
        let (project, open) = (app.project.clone().unwrap(), app.workspace.clone());
        app.prompt = Some(super::super::Prompt::Trash {
            workspace: open.clone().unwrap(),
            path: "notes".into(),
        });
        // An archive requested in this window that finishes during the dialog.
        let after = crate::sidebar::AfterSave::Rows(project.clone(), open.clone());
        app.saves.clear();
        app.save_change(after, move |store| {
            store.set_archived(&project, &project.path, true).map(drop)
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        while !app.rows_stale {
            app.finish_saves(&ctx);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        let until = Instant::now() + std::time::Duration::from_millis(500);
        while Instant::now() < until {
            app.load_rows(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(app.workspace, open);
        app.prompt = None;
        settle(&mut app, &ctx);
        assert_eq!(app.workspace, None);
        Ok(())
    }
}
