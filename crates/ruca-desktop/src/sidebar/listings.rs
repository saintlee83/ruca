//! Publish the local catalog before starting optional network reads. A
//! slow host cannot hold up workspace navigation, links or folder filters.
//! Each project is read on its own, so that a disk which does not answer holds up no other.
use super::{
    Desktop, Job, Listing, PULLS_FRESH, Project, ProjectKind, PullLink, Workspace, controls, egui,
};
use crate::refused_folder::explain;
use ruca_workspace::reach;
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const READERS: usize = 2;
/// How many projects are read at the same time. One that takes longer than [`PATIENCE`] leaves
/// its place to the next, as long as there are not [`MOST`].
const AT_ONCE: usize = 4;
const MOST: usize = 16;
/// How long a disk may take to answer before the list says that it does not.
const PATIENCE: Duration = Duration::from_secs(3);
/// When it is asked again after it did not.
const AGAIN: Duration = Duration::from_secs(15);

struct Reading {
    job: Job<Listing>,
    began: Instant,
    /// Whether the disk has answered. Git can still take a while then.
    answered: Arc<AtomicBool>,
    /// Something changed since it began, so the project is read again after it.
    again: bool,
    /// And what it read must not be shown.
    outdated: bool,
}

/// The projects whose worktrees are being read, each at most once at a time: what hangs on a disk
/// cannot be ended, and must not collect.
#[derive(Default)]
pub(crate) struct Readings {
    running: BTreeMap<PathBuf, Reading>,
    waiting: VecDeque<PathBuf>,
    /// The projects whose disk did not answer, since when, and what was said.
    away: BTreeMap<PathBuf, (Instant, String)>,
}

impl Readings {
    pub(crate) fn start(&mut self, project: PathBuf, job: Job<Listing>, answered: Arc<AtomicBool>) {
        let reading = Reading {
            job,
            began: Instant::now(),
            answered,
            again: false,
            outdated: false,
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
    let (workspaces, archived, left_out) = store.checkouts(project)?;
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
        ..Default::default()
    })
}

impl Desktop {
    pub(crate) fn refresh_stale_pull_badges(&mut self) {
        for row in self.listings.values_mut() {
            if row.pulls_at.is_some_and(|at| at.elapsed() >= PULLS_FRESH) {
                row.pulls_at = None;
            }
        }
    }

    /// Says below a project's workspaces that some of them can have a pull request that is not on
    /// their card.
    pub(super) fn unasked_pulls(&self, ui: &mut egui::Ui, project: &Project) {
        let settings = &self.settings;
        if !settings.cards.pulls && settings.view.group != super::Group::PullRequest {
            return;
        }
        let row = self.listings.get(&project.path);
        // A fork and its upstream are asked about the same branches.
        let unasked = row.and_then(|row| row.pulls.each().map(|pulls| pulls.unasked).max());
        let unasked = unasked.unwrap_or(0);
        if unasked == 0 {
            return;
        }
        let branches = if unasked == 1 { "branch" } else { "branches" };
        // What was not done goes first, as a narrow sidebar cuts the end off.
        let text = format!(
            "PRs not looked up for {unasked} {branches} of {}",
            project.name
        );
        controls::strip(ui, 26.0, 0.0, |ui| {
            ui.add_space(26.0);
            let text = egui::RichText::new(text).size(12.0).weak();
            let why = "Ruca asks GitHub about a limited number of branches, and stops when GitHub \
                refuses. Checks finds the pull request of the workspace that is open.";
            let label = ui.add(egui::Label::new(text).truncate());
            ui.ctx()
                .accesskit_node_builder(label.id, |node| node.set_description(why));
            label.on_hover_text(why);
        });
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
                row.answers = Default::default();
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
        self.rows_job = None;
        if !same {
            return;
        }
        match result {
            Ok(rows) => (self.workspaces, self.archived) = rows,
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

    fn take_readings(&mut self) {
        let ended: Vec<_> = (self.readings.running.iter())
            .filter_map(|(path, reading)| Some((path.clone(), reading.job.poll()?)))
            .collect();
        for (path, result) in ended {
            let reading = self.readings.running.remove(&path);
            if !self.projects.iter().any(|p| p.path == path) {
                continue;
            }
            if reading.as_ref().is_some_and(|reading| reading.again) {
                self.readings.waiting.push_back(path.clone());
            }
            if reading.is_some_and(|reading| reading.outdated) {
                continue;
            }
            match result {
                Ok(mut row) => {
                    // The disk is back, with a list that nobody could read meanwhile.
                    self.rows_stale |= self.readings.away.remove(&path).is_some()
                        && self.project.as_ref().is_some_and(|p| p.path == path);
                    if let Some(previous) = self.listings.remove(&path) {
                        row.answers = previous.answers;
                        if previous.workspaces == row.workspaces {
                            row.pulls = previous.pulls;
                            row.pulls_job = previous.pulls_job;
                            row.pulls_at =
                                previous.pulls_at.filter(|at| at.elapsed() < PULLS_FRESH);
                            row.with_history = previous.with_history;
                        }
                    }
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
        self.take_readings();
        if std::mem::take(&mut self.listings_stale) {
            self.readings.renew(&self.projects);
            let there = |path: &PathBuf| self.projects.iter().any(|p| p.path == *path);
            self.listings.retain(|path, _| there(path));
        }
        for path in self.readings.due() {
            let Some(project) = self.projects.iter().find(|p| p.path == path).cloned() else {
                continue;
            };
            let (store, answered) = (self.store.clone(), Arc::new(AtomicBool::new(false)));
            let told = answered.clone();
            let job = Job::start(ctx, move || {
                reach::answers(&project.path)?;
                told.store(true, Ordering::Relaxed);
                let read = read(&store, &project);
                read.map_err(|e| explain(&project.path, e))
            });
            self.readings.start(path, job, answered);
        }
        if let Some(wait) = self.readings.wakes() {
            ctx.request_repaint_after(wait);
        }
        let mut capacity = READERS;
        for (path, row) in &mut self.listings {
            if let Some(result) = row.pulls_job.as_ref().and_then(Job::poll) {
                row.pulls_job = None;
                row.pulls_at = Some(Instant::now());
                if let Ok(reviews) = &result {
                    row.answers = reviews.answers.clone();
                }
                row.pulls = result.unwrap_or_default().into();
            } else if row.pulls_job.is_some() && self.readings.silent(path).is_none() {
                capacity = capacity.saturating_sub(1);
            }
        }
        if capacity == 0 {
            return;
        }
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
                || (row.pulls_at.is_some() && (!history || row.with_history))
            {
                continue;
            }
            row.with_history = history;
            let metadata = if Some(project) == current {
                &self.metadata
            } else {
                &row.metadata
            };
            let project = project.path.clone();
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
            let (sessions, before) = (self.sessions.clone(), row.answers.clone());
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
    }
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
            (row.answers.repo.clone(), row.pulls.unasked)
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
        assert_eq!(told(&app), ("acme/app".into(), 0));
        // Without a connection nothing new is known.
        answer(&mut app, Err(io::Error::other("offline")));
        assert_eq!(told(&app), ("acme/app".into(), 0));
        app.refresh_after_pull(&ctx, &other.path);
        assert_eq!(told(&app), (String::new(), 0));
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
    fn a_workspace_that_left_the_list_is_kept_until_its_edits_are_settled() -> io::Result<()> {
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
        assert!(matches!(app.next, Some(super::super::Navigation::Refresh)));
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
        // The project's only workspace, archived meanwhile.
        app.store.set_archived(&project, &project.path, true)?;
        app.rows_stale = true;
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
