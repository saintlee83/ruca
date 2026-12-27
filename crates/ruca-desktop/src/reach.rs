//! Another workspace is opened once its disk answers. Till then the window stays as it is, and the
//! user can go somewhere else: opening one reads from its disk on the window's thread.
use crate::{Desktop, Navigation, Page, Project, job::Job, sidebar::Rows, toast};
use eframe::egui;
use ruca_workspace::reach;
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The longest that the window's thread waits for a disk, a listing or another Ruca, where
/// nothing else is done in time.
pub(crate) const LIMIT: Duration = Duration::from_secs(3);
const WAITING: &str = "waiting-for-disk";

/// The project if it is known, and the folder.
type Place = (Option<Project>, PathBuf);

/// The way to the place that the pending navigation leads to.
struct Way {
    to: Place,
    began: Instant,
    /// Until the disk has answered.
    job: Option<Job<Option<Rows>>>,
    /// The project's worktrees, if no list had this one yet.
    rows: Option<Rows>,
    told: bool,
}

#[derive(Default)]
pub(crate) struct Reach {
    way: Option<Way>,
    /// The page that comes back with the window's first workspace.
    page: Page,
}

/// How long a frame waits for the answer. Most come before that, so nothing is seen of it.
#[cfg(not(test))]
fn glance() -> Duration {
    Duration::from_millis(250)
}

#[cfg(test)]
thread_local! {
    /// Long, so that a slow machine does not show what a user hardly ever sees.
    static GLANCE: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::from_secs(60)) };
}

#[cfg(test)]
fn glance() -> Duration {
    GLANCE.get()
}

impl Reach {
    /// The worktrees of the project read on the way to it, and whether that was a while ago.
    pub(crate) fn rows(&mut self, project: &Path) -> Option<(Rows, bool)> {
        let way = self.way.as_mut()?;
        way.to.0.as_ref().filter(|to| to.path == project)?;
        Some((way.rows.take()?, way.began.elapsed() > LIMIT))
    }
}

impl Desktop {
    /// Where the navigation opens another workspace, unless its files were made just now.
    fn leads_to(&self, navigation: &Navigation) -> Option<Place> {
        let (project, path) = match navigation {
            Navigation::Start(project, path) => {
                (Some(project), path.as_ref().unwrap_or(&project.path))
            }
            Navigation::Open(project, path) => (Some(project), path),
            Navigation::Linked(visit) => (Some(&visit.0), &visit.1.path),
            Navigation::Launched(found) => (Some(&found.project), &found.workspace),
            Navigation::Attached(visit) => (Some(&visit.item.project), &visit.item.workspace.path),
            Navigation::Workspace(path) => (self.project.as_ref(), path),
            Navigation::ResumeConversation(path, ..)
            | Navigation::AgentSession(path, _)
            | Navigation::Activity(path, _)
            | Navigation::ChatActivity(path, _) => (None, path),
            Navigation::Bot(visit) => (None, &visit.folder),
            Navigation::OpenTab(target) => (None, &target.workspace),
            Navigation::Place(place) => (None, &place.workspace),
            _ => return None,
        };
        let project = project.or_else(|| self.listed_owner(path).map(|(owner, _)| owner));
        Some((project.cloned(), path.clone()))
    }

    /// Whether the pending navigation can be followed now. One whose disk does not answer at all
    /// is given up, before anything of the workspace that is open was.
    pub(crate) fn reached(&mut self, ctx: &egui::Context) -> bool {
        if toast::acted(ctx, WAITING) {
            self.next = None;
        }
        let to = self.next.as_ref().and_then(|next| self.leads_to(next));
        let Some(to) = to else {
            self.end_way(ctx);
            return true;
        };
        let fresh = self.reach.way.as_ref().is_none_or(|way| way.to != to);
        if fresh {
            self.end_way(ctx);
            self.reach.way = Some(self.set_out(ctx, to));
        }
        let start = matches!(self.next, Some(Navigation::Start(..)));
        let Some(way) = &mut self.reach.way else {
            return true;
        };
        let Some(job) = &way.job else {
            // Since then a dialog asks about unsaved edits.
            return true;
        };
        let answer = if fresh {
            // No window is there yet that could be drawn meanwhile.
            job.settle(glance() * if start { 4 } else { 1 })
        } else {
            job.poll()
        };
        match answer {
            None => {
                if !fresh && !way.told {
                    way.told = true;
                    let name = way.to.1.file_name().unwrap_or(way.to.1.as_os_str());
                    toast::action(
                        ctx,
                        format!("Waiting for the disk of {}", name.display()),
                        "It opens once the disk answers. You can open something else meanwhile.",
                        "Stop waiting",
                        WAITING,
                        f64::INFINITY,
                    );
                }
                // The first job began before there was a window to repaint.
                ctx.request_repaint_after(Duration::from_millis(100));
                false
            }
            Some(Err(e)) if e.kind() == io::ErrorKind::TimedOut => {
                self.next = None;
                self.end_way(ctx);
                self.error = Some(format!("{e} Nothing was opened."));
                false
            }
            // Whatever else is wrong is said by what opens it.
            Some(rows) => {
                way.rows = rows.ok().flatten();
                way.job = None;
                toast::dismiss(ctx, WAITING);
                true
            }
        }
    }

    fn end_way(&mut self, ctx: &egui::Context) {
        if self.reach.way.take().is_some_and(|way| way.told) {
            toast::dismiss(ctx, WAITING);
        }
    }

    fn set_out(&self, ctx: &egui::Context, to: Place) -> Way {
        let (project, path) = to.clone();
        let listed = project.as_ref().is_some_and(|project| {
            let (workspaces, _) = self.listed(project);
            workspaces.iter().any(|w| w.path == path)
        });
        let store = self.store.clone();
        let job = Job::start(ctx, move || {
            if let Some(project) = project.as_ref().filter(|p| p.path != path) {
                reach::answers(&project.path)?;
            }
            reach::answers(&path)?;
            let unknown = project.filter(|_| !listed);
            unknown.map(|p| store.partition_workspaces(&p)).transpose()
        });
        Way {
            to,
            began: Instant::now(),
            job: Some(job),
            rows: None,
            told: false,
        }
    }

    /// Opens the workspace that was open last, or the first project's.
    pub(crate) fn open_selected(&mut self) {
        if !self.read_projects() {
            return;
        }
        self.reach.page = self.saved.page;
        let first = || (self.projects.first()).map(|p| Navigation::Start(p.clone(), None));
        self.next = match self.store.selected_place() {
            Ok((project, path)) => Some(Navigation::Start(project, Some(path))),
            Err(_) => first(),
        };
        // A disk that does not answer now is waited for in the frames.
        let ctx = egui::Context::default();
        while self.next.is_some() && self.reached(&ctx) {
            if let Some(Navigation::Start(project, path)) = self.next.take() {
                self.start_in(project, path);
            }
        }
    }

    /// Opens the window's first workspace. Without the one that was open last it is the main one
    /// of the first project.
    pub(crate) fn start_in(&mut self, project: Project, path: Option<PathBuf>) {
        let rows = self.reach.way.as_ref().and_then(|way| way.rows.as_ref());
        let there = |path: &PathBuf| {
            let mut rows = rows.iter().flat_map(|(active, _)| active);
            rows.any(|w| w.path == *path) || self.listed(&project).0.iter().any(|w| w.path == *path)
        };
        if path.as_ref().is_some_and(|path| !there(path)) {
            self.next = (self.projects.first()).map(|p| Navigation::Start(p.clone(), None));
            return;
        }
        self.select_project(Some(project), path);
        if self.page == Page::Workbench && self.workspace.is_some() {
            self.page = self.reach.page;
        }
    }

    /// Whether the workspace is known to be on a disk that does not answer.
    pub(crate) fn out_of_reach(&self, workspace: &Path) -> bool {
        (self.listed_owner(workspace))
            .is_some_and(|(project, _)| self.readings.silent(&project.path).is_some())
    }

    /// Fails while the disk of the project does not answer, for what is read from it in a frame.
    pub(crate) fn answers(&self, project: &Project) -> io::Result<()> {
        match self.readings.silent(&project.path) {
            Some(_) => Err(reach::no_answer(&project.path)),
            None => reach::answers(&project.path),
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
