//! The base of a new workspace is fetched while its dialog is open, so that Create does not wait
//! for it: only what Create itself would fetch, and once for each base.
use super::source::Source;
use crate::Store;
use ruca_workspace::index::remote::{Online, Refreshed, left_out};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

/// Orca's longest wait for a base to be fetched.
const LIMIT: Duration = Duration::from_secs(60);
/// How long Create takes what its own dialog fetched, and how long the next dialog does.
const OWN: Duration = Duration::from_secs(300);
const NEXT: Duration = Duration::from_secs(30);

pub(crate) struct Fetch {
    project: PathBuf,
    base: Option<String>,
    began: Instant,
    /// Who cancels a workspace that waits for this stops it for all.
    pub(super) online: Arc<Online>,
    done: OnceLock<io::Result<Refreshed>>,
}

impl Fetch {
    fn new(project: &Path, base: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            project: project.to_owned(),
            base: base.map(str::to_owned),
            began: Instant::now(),
            online: Arc::default(),
            done: OnceLock::new(),
        })
    }

    fn is_for(&self, project: &Path, base: Option<&str>) -> bool {
        self.project == project && self.base.as_deref() == base
    }

    /// Whether it still runs, or worked and is no older than `age`. One that failed is tried again.
    fn serves(&self, project: &Path, base: Option<&str>, age: Duration) -> bool {
        self.is_for(project, base)
            && !self.online.stopped()
            && match self.done.get() {
                None => true,
                Some(Ok((.., None))) => self.began.elapsed() < age,
                Some(_) => false,
            }
    }

    /// What came of it. This waits while another thread is at it, and else does it.
    pub(super) fn result(&self, store: &Store) -> &io::Result<Refreshed> {
        self.done.get_or_init(|| {
            let base = self.base.as_deref();
            store.refresh_worktree_base(&self.project, base, Some(LIMIT), &self.online)
        })
    }
}

impl Source {
    /// Begins to fetch `base` if Create will, as [`Source::resolve`] does. `last` is what the
    /// dialogs fetched last.
    pub(crate) fn fetch_early(
        &mut self,
        store: &Store,
        project: &Path,
        base: Option<&str>,
        keep_current: bool,
        last: &mut Option<Arc<Fetch>>,
    ) {
        let wanted = self.refresh || keep_current && base.is_some();
        if !wanted || self.fetches.iter().any(|fetch| fetch.is_for(project, base)) {
            return;
        }
        let known = last.clone().filter(|f| f.serves(project, base, NEXT));
        let fetch = known.unwrap_or_else(|| {
            let fetch = Fetch::new(project, base);
            let (early, store) = (fetch.clone(), store.clone());
            std::thread::spawn(move || {
                // Create still fetches such a one, as it is asked to.
                if !left_out(&early.project, early.base.as_deref()) {
                    early.result(&store);
                }
            });
            fetch
        });
        *last = Some(fetch.clone());
        self.fetches.push(fetch);
    }

    pub(super) fn fetch(&self, project: &Path, base: Option<&str>) -> Arc<Fetch> {
        let early = self.fetches.iter().find(|f| f.serves(project, base, OWN));
        early.cloned().unwrap_or_else(|| Fetch::new(project, base))
    }
}

#[cfg(test)]
mod tests;
