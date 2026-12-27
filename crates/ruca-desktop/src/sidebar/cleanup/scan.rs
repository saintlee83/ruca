//! What the review reads off the UI thread: the worktrees of every project, then what Git
//! knows of each, a few at a time.
use super::*;
use ruca_workspace::lineage::cleanup;
use std::{
    collections::BTreeSet,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};

/// How many worktrees are read at the same time, each with one Git process.
const READERS: usize = 4;

/// Values that arrive one by one. Dropped, it ends the work.
pub(super) struct Reads<T> {
    values: mpsc::Receiver<T>,
    stop: Arc<AtomicBool>,
}

impl<T> Drop for Reads<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub(super) struct Out<T> {
    values: mpsc::Sender<T>,
    ctx: egui::Context,
    pub stop: Arc<AtomicBool>,
}

impl<T: Send> Out<T> {
    pub fn send(&self, value: T) {
        let _ = self.values.send(value);
        self.ctx.request_repaint();
    }

    /// Sends what `read` makes of each item.
    pub fn each<I: Sync>(&self, items: &[I], read: impl Fn(&I) -> T + Sync) {
        let next = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..READERS.min(items.len()) {
                scope.spawn(|| {
                    while !self.stop.load(Ordering::Relaxed)
                        && let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        self.send(read(item));
                    }
                });
            }
        });
    }
}

impl<T: Send + 'static> Reads<T> {
    pub fn start(ctx: &egui::Context, work: impl FnOnce(&Out<T>) + Send + 'static) -> Self {
        let (tx, values) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let out = Out {
            values: tx,
            ctx: ctx.clone(),
            stop: stop.clone(),
        };
        thread::spawn(move || {
            let _ = catch_unwind(AssertUnwindSafe(|| work(&out)));
            let ctx = out.ctx.clone();
            drop(out);
            // What never arrived is seen to be missing now.
            ctx.request_repaint();
        });
        Self { values, stop }
    }

    /// What has arrived, and whether nothing more will.
    pub fn take(&self) -> (Vec<T>, bool) {
        let mut found = vec![];
        loop {
            match self.values.try_recv() {
                Ok(value) => found.push(value),
                Err(end) => return (found, end == mpsc::TryRecvError::Disconnected),
            }
        }
    }
}

pub(super) struct Listed {
    pub workspace: Workspace,
    pub metadata: Metadata,
    /// When a commit or a switch last moved its HEAD, in milliseconds.
    pub moved: Option<u64>,
}

pub(super) enum Found {
    /// The folders of the sessions that run, or why they are not known.
    Sessions(Result<Vec<(Uuid, PathBuf)>, String>),
    Project(Project, io::Result<Vec<Listed>>),
    /// What Git says of the worktree at a path, and a checkout inside it.
    Evidence(PathBuf, io::Result<Evidence>, Option<PathBuf>),
    /// Comes last, one worktree after another.
    Size(PathBuf, io::Result<Size>),
}

pub(super) fn start(
    ctx: &egui::Context,
    store: crate::Store,
    sessions: ruca_sessions::Store,
    projects: Vec<Project>,
    silent: BTreeSet<PathBuf>,
    only: Option<Only>,
) -> Reads<Found> {
    Reads::start(ctx, move |out| {
        let live = sessions.placed().map_err(|e| e.to_string()).map(|rows| {
            let rows = rows.into_iter().filter(force_delete::live);
            rows.map(|s| (s.id, ruca_workspace::simplified_path(&s.cwd).to_owned()))
                .collect()
        });
        out.send(Found::Sessions(live));
        let mut checkouts: Vec<_> = projects.iter().map(|p| p.path.clone()).collect();
        let mut todo = vec![];
        for project in projects.into_iter().filter(|p| p.kind == ProjectKind::Git) {
            if out.stop.load(Ordering::Relaxed) {
                return;
            }
            if silent.contains(&project.path) {
                let why = ruca_workspace::reach::no_answer(&project.path);
                out.send(Found::Project(project, Err(why)));
                continue;
            }
            let mut listed =
                store
                    .listed_workspace_metadata(&project, true)
                    .map(|rows| -> Vec<_> {
                        rows.into_iter()
                            .filter(|(workspace, ..)| !workspace.is_main)
                            .map(|(workspace, metadata, _)| Listed {
                                moved: cleanup::last_moved(&workspace.path).and_then(|at| {
                                    let at = at.duration_since(std::time::UNIX_EPOCH).ok()?;
                                    at.as_millis().try_into().ok()
                                }),
                                workspace,
                                metadata,
                            })
                            .collect()
                    });
            for row in listed.iter().flatten() {
                checkouts.push(row.workspace.path.clone());
            }
            if let (Some(only), Ok(rows)) = (&only, &mut listed) {
                rows.retain(|row| only.contains_key(&row.workspace.path));
            }
            for row in listed.iter().flatten() {
                todo.push((project.clone(), row.workspace.path.clone()));
            }
            out.send(Found::Project(project, listed));
        }
        let mut targets = BTreeMap::new();
        for (project, _) in &todo {
            targets
                .entry(&project.path)
                .or_insert_with(|| store.cleanup_target(project));
        }
        out.each(&todo, |(project, path)| {
            let inside = checkouts.iter().find(|c| *c != path && c.starts_with(path));
            let target = targets.get(&project.path).and_then(Option::as_ref);
            Found::Evidence(
                path.clone(),
                cleanup::read(project, path, target, &out.stop),
                inside.cloned(),
            )
        });
        for (_, path) in todo {
            let size = cleanup::size(&path, &out.stop);
            if out.stop.load(Ordering::Relaxed) {
                return;
            }
            out.send(Found::Size(path, size));
        }
    })
}
