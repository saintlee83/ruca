//! Another workspace is opened once its disk answers. Till then the window stays as it is, and the
//! user can go somewhere else: opening one reads from its disk on the window's thread.
//! While the disk of the open one does not answer, that is said, and what is shown stays.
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
const SILENT: &str = "silent-disk";
/// How often the disk of the workspace in front is asked beside the frames.
const ASK_EVERY: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });
/// How long that may take. Nobody waits for it, and a slow disk is no silent one.
const PATIENCE: Duration = Duration::from_secs(10);
/// One that is only slow answers by then, and nothing is said of it.
const SAY_AFTER: Duration = Duration::from_secs(2);

/// The project if it is known, and the folder.
type Place = (Option<Project>, PathBuf);

/// The way to another workspace.
struct Way {
    /// What waits for the disk. It is not the window's next navigation till then: that is for what
    /// a dialog asks about, and stops much else.
    waiting: Option<Navigation>,
    to: Place,
    /// The workspace that was open. If another one is opened meanwhile, this one is not any more.
    from: Option<PathBuf>,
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
    open: Open,
}

/// The disk of the open workspace.
#[derive(Default)]
struct Open {
    root: Option<PathBuf>,
    asking: Option<Job<()>>,
    next: Option<Instant>,
    /// Since when it does not answer.
    silent: Option<Instant>,
    told: bool,
}

/// How long a frame waits for the answer. Most come before that, so nothing is seen of it.
#[cfg(not(test))]
pub(crate) fn glance() -> Duration {
    Duration::from_millis(250)
}

#[cfg(test)]
thread_local! {
    /// Long, so that a slow machine does not show what a user hardly ever sees.
    pub(crate) static GLANCE: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::from_secs(60)) };
}

#[cfg(test)]
pub(crate) fn glance() -> Duration {
    GLANCE.get()
}

/// Whether a call failed because the disk is gone or macOS refuses the folder, and not because of
/// the file it was about.
pub(crate) fn cut_off(e: &io::Error) -> bool {
    use io::ErrorKind::*;
    // Windows: the path or the name of the network was not found or is gone, or the network failed.
    // Elsewhere: input or output failed, or the device is gone.
    let codes = if cfg!(windows) {
        [53, 59, 64]
    } else {
        [5, 6, 19]
    };
    let network = matches!(
        e.kind(),
        TimedOut
            | HostUnreachable
            | NetworkUnreachable
            | NetworkDown
            | NotConnected
            | StaleNetworkFileHandle
    );
    network
        || crate::refused_folder::is(e)
        || e.raw_os_error().is_some_and(|code| codes.contains(&code))
}

impl Reach {
    /// The worktrees of the project read on the way to it, and whether that was a while ago.
    pub(crate) fn rows(&mut self, project: &Path) -> Option<(Rows, bool)> {
        let way = self.way.as_mut()?;
        way.to.0.as_ref().filter(|to| to.path == project)?;
        Some((way.rows.take()?, way.began.elapsed() > LIMIT))
    }

    /// The page to open with the next time, when the window shows this one.
    pub(crate) fn page(&self, shown: Page) -> Page {
        let waiting = self.way.as_ref().and_then(|way| way.waiting.as_ref());
        match waiting {
            Some(Navigation::Start(..)) if shown == Page::Workbench => self.page,
            _ => shown,
        }
    }
}

impl Desktop {
    /// Finds out whether the disk of the open workspace still answers, says so when it does not,
    /// and has everything read again once it does.
    pub(crate) fn follow_silence(&mut self, ctx: &egui::Context) {
        // On Windows what is read cannot be deleted.
        let deleting = cfg!(windows) && self.deleting_worktree();
        let open = &mut self.reach.open;
        let root = self.workspace.as_ref().filter(|_| self.explorer.is_some());
        if open.root.as_ref() != root {
            if open.told {
                toast::dismiss(ctx, SILENT);
            }
            *open = Open {
                root: root.cloned(),
                ..Default::default()
            };
        }
        let Some(root) = &open.root else {
            return;
        };
        if toast::acted(ctx, SILENT) {
            if let Err(e) = reach::ask_again(root) {
                self.error = Some(e.to_string());
            }
            (open.silent, open.told) = (Some(Instant::now()), false);
        }
        if open.asking.as_ref().is_some_and(|job| job.poll().is_some()) {
            open.asking = None;
        }
        let now = Instant::now();
        if !reach::silent(root) {
            if open.silent.take().is_some() {
                if std::mem::take(&mut open.told) {
                    toast::dismiss(ctx, SILENT);
                }
                self.review.let_go();
                if let Some(explorer) = &mut self.explorer {
                    explorer.let_go();
                }
                self.gone_files = Default::default();
                // A look from before can hang for good.
                self.watched = None;
                self.read_again(ctx);
                self.invalidate_explorer_search();
                return;
            }
            if !self.follows_disk || deleting || !ctx.input(|i| i.focused) || open.asking.is_some()
            {
                return;
            }
            let wait = open
                .next
                .get_or_insert(now + ASK_EVERY)
                .saturating_duration_since(now);
            if wait.is_zero() {
                open.next = None;
                let root = root.clone();
                open.asking = Some(Job::start(ctx, move || {
                    reach::be_quick(PATIENCE);
                    reach::answers(&root)
                }));
            } else {
                ctx.request_repaint_after(wait);
            }
            return;
        }
        // It wakes the window as soon as the disk answers.
        if open.asking.is_none() {
            let root = root.clone();
            open.asking = Some(Job::start(ctx, move || reach::answers(&root)));
        }
        let wait = SAY_AFTER.saturating_sub(open.silent.get_or_insert(now).elapsed());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
        } else if !open.told {
            open.told = true;
            let name = root.file_name().unwrap_or(root.as_os_str());
            toast::action(
                ctx,
                format!("The disk of {} does not answer", name.display()),
                "Its files are shown as they were read last. Edits that are not saved stay in this window.",
                "Retry",
                SILENT,
                f64::INFINITY,
            );
        }
    }

    /// Whether the open workspace is known to be on a disk that does not answer.
    pub(crate) fn silent(&self) -> bool {
        self.workspace.as_deref().is_some_and(reach::silent)
    }

    /// Where the navigation opens another workspace, unless its files were made just now.
    fn leads_to(&self, navigation: &Navigation) -> Option<Place> {
        // These go on in the one that is open, without opening it again.
        let stays = matches!(
            navigation,
            Navigation::Linked(_)
                | Navigation::Launched(_)
                | Navigation::AgentSession(..)
                | Navigation::ChatActivity(..)
                | Navigation::Bot(_)
                | Navigation::OpenTab(_)
                | Navigation::Place(_)
        );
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
        if stays && self.explorer.is_some() && self.workspace.as_ref() == Some(path) {
            return None;
        }
        let project = project.or_else(|| self.listed_owner(path).map(|(owner, _)| owner));
        Some((project.cloned(), path.clone()))
    }

    /// Sets a navigation to another workspace aside until its disk answers, and brings it back
    /// then. One whose disk does not answer at all is given up, before anything of the workspace
    /// that is open was.
    pub(crate) fn reached(&mut self, ctx: &egui::Context) {
        let left = (self.reach.way.as_ref()).is_some_and(|way| way.from != self.workspace);
        if toast::acted(ctx, WAITING) || left {
            self.end_way(ctx);
        }
        let to = self.next.as_ref().and_then(|next| self.leads_to(next));
        let (edits, mut fresh) = (self.has_edits(), false);
        match (to, &mut self.reach.way) {
            (Some(to), Some(way)) if way.to == to && way.job.is_some() => {
                way.waiting = self.next.take();
            }
            // Its disk has answered, and a dialog asks about unsaved edits. That can stay open for
            // long, so the disk is asked again after it.
            (Some(to), Some(way)) if way.to == to && (edits || way.began.elapsed() < LIMIT) => {
                return;
            }
            (Some(to), _) => {
                self.end_way(ctx);
                self.reach.way = Some(self.set_out(ctx, to));
                fresh = true;
            }
            (None, Some(way)) if way.job.is_none() => self.end_way(ctx),
            (None, _) => (),
        }
        // Nothing opens under a dialog or a form.
        if !fresh && self.asking() {
            return;
        }
        let Some(way) = &mut self.reach.way else {
            return;
        };
        let Some(job) = &way.job else {
            return;
        };
        let answer = if fresh {
            // No window is there yet that could be drawn meanwhile.
            let start = matches!(way.waiting, Some(Navigation::Start(..)));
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
                        "It opens once the disk answers. You can go on meanwhile, or open something else.",
                        "Stop waiting",
                        WAITING,
                        f64::INFINITY,
                    );
                }
                // The first job began before there was a window to repaint.
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Some(Err(e)) if e.kind() == io::ErrorKind::TimedOut => {
                self.end_way(ctx);
                self.error = Some(format!("{e} Nothing was opened."));
            }
            // Whatever else is wrong is said by what opens it.
            Some(rows) => {
                way.rows = rows.ok().flatten();
                way.job = None;
                self.next = way.waiting.take();
                toast::dismiss(ctx, WAITING);
            }
        }
    }

    fn end_way(&mut self, ctx: &egui::Context) {
        if self.reach.way.take().is_some_and(|way| way.told) {
            toast::dismiss(ctx, WAITING);
        }
    }

    /// The project was removed: none of its workspaces opens any more once the disk answers.
    pub(crate) fn not_to(&mut self, ctx: &egui::Context, project: &Path) {
        let way = self.reach.way.as_ref();
        let to = way.and_then(|way| way.to.0.as_ref());
        if to.is_some_and(|to| to.path == project) {
            self.end_way(ctx);
        }
    }

    fn set_out(&mut self, ctx: &egui::Context, to: Place) -> Way {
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
            waiting: self.next.take(),
            to,
            from: self.workspace.clone(),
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
        self.reached(&ctx);
        while let Some(Navigation::Start(project, path)) = self.next.take() {
            self.start_in(project, path);
            self.reached(&ctx);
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
pub(crate) mod tests;
