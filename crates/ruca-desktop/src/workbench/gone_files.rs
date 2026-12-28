//! Which files open in tabs are gone from the disk. A worker looks: a folder on the network can
//! take long to answer, and the window would wait for it.

use super::{Desktop, Job, Path, PathBuf, Tab, egui};
use ruca_workspace::reach;
use std::{collections::HashSet, io::ErrorKind};

#[derive(Default)]
pub(crate) struct GoneFiles {
    /// The workspace, its files in tabs and the changes noticed until then, when last asked.
    asked: (PathBuf, Vec<PathBuf>, u64),
    looking: Option<Job<HashSet<PathBuf>>>,
    gone: HashSet<PathBuf>,
}

impl GoneFiles {
    pub fn has(&self, path: &Path) -> bool {
        self.gone.contains(path)
    }
}

impl Desktop {
    /// Asks again once other files are open or something changed in the workspace. What was
    /// found stays until the answer.
    pub(super) fn look_for_gone_files(&mut self, ctx: &egui::Context) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let tabs = self.benches.get(workspace);
        let files = tabs.into_iter().flat_map(|tabs| &tabs.list);
        let files = files.filter_map(|tab| match tab {
            Tab::File(path) | Tab::Image(path) => Some(path),
            _ => None,
        });
        let known = &mut self.gone_files;
        if known.asked.0 != *workspace {
            *known = GoneFiles::default();
        }
        if let Some(found) = known.looking.as_ref().and_then(Job::poll) {
            known.looking = None;
            match found {
                Ok(gone) => known.gone = gone,
                // The disk does not answer. The worker waited for it, so the next one can start.
                Err(e) if e.kind() == ErrorKind::TimedOut => known.asked = Default::default(),
                Err(_) => {}
            }
        }
        let changes = self.review.file_generation;
        let same = known.asked.2 == changes && files.clone().eq(&known.asked.1);
        if same || known.looking.is_some() {
            return;
        }
        let (root, list) = (workspace.clone(), files.cloned().collect::<Vec<_>>());
        known.asked = (root.clone(), list.clone(), changes);
        known.looking = Some(Job::start(ctx, move || {
            reach::answers(&root)?;
            let gone = |path: &PathBuf| matches!(root.join(path).try_exists(), Ok(false));
            Ok(list.into_iter().filter(gone).collect())
        }));
    }
}

#[cfg(test)]
mod tests;
