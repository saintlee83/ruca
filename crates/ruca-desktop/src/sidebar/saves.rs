//! Changes of the catalog that ask Git about their workspace, written off the UI thread, one
//! after another in the order they were made.
use super::{Desktop, Job, Navigation, Patch, Project, Workspace, egui};
use crate::Store;
use std::io;

pub(crate) type Save = Box<dyn FnOnce(&Store) -> io::Result<()> + Send>;

/// What the window takes in once a change is written.
pub(crate) enum AfterSave {
    /// Nothing: the workspace to open next time.
    Visit,
    /// What is noted about the project's workspaces.
    Notes(Project),
    /// The worktrees too.
    Refresh,
}

impl Desktop {
    pub(crate) fn save_change(
        &mut self,
        after: AfterSave,
        change: impl FnOnce(&Store) -> io::Result<()> + Send + 'static,
    ) {
        self.saves.push_back((after, Box::new(change)));
    }

    pub(crate) fn save_notes(&mut self, project: Project, workspace: Workspace, patch: Patch) {
        self.save_change(AfterSave::Notes(project.clone()), move |store| {
            store
                .workspace_metadata(&project, &workspace, patch)
                .map(drop)
        });
    }

    /// Notes that a workspace was `seen`, and `opened`: the next run opens on it.
    pub(crate) fn save_visit(
        &mut self,
        project: Project,
        workspace: Workspace,
        seen: bool,
        opened: bool,
    ) {
        if seen {
            let patch = Patch {
                unread: Some(false),
                ..Default::default()
            };
            self.save_notes(project.clone(), workspace.clone(), patch);
        }
        if opened {
            // Of the visits that still wait, only the last one counts.
            self.saves
                .retain(|(after, _)| !matches!(after, AfterSave::Visit));
            self.save_change(AfterSave::Visit, move |store| {
                store.select_workspace(&project, &workspace)
            });
        }
    }

    pub(crate) fn finish_saves(&mut self, ctx: &egui::Context) {
        if let Some((_, job)) = &self.saving {
            let Some(result) = job.poll() else { return };
            let after = self.saving.take().map(|(after, _)| after);
            match (result, after) {
                (Err(error), _) => self.error = Some(error.to_string()),
                (Ok(()), Some(AfterSave::Notes(project))) => self.reload_metadata(&project),
                (Ok(()), Some(AfterSave::Refresh)) if self.next.is_none() => {
                    self.next = Some(Navigation::Refresh);
                }
                (Ok(()), Some(AfterSave::Refresh)) => {
                    self.rows_stale = true;
                    self.listings_stale = true;
                }
                _ => (),
            }
        }
        if let Some((after, change)) = self.saves.pop_front() {
            let store = self.store.clone();
            self.saving = Some((after, Job::start(ctx, move || change(&store))));
        }
    }

    /// Whether something goes on beside the frames that changes what the window shows.
    #[cfg(test)]
    pub(crate) fn busy(&self) -> bool {
        self.saving.is_some()
            || !self.saves.is_empty()
            || self.rows_job.is_some()
            || self.rows_stale
            || self.removal.is_some()
            || self.adding.is_some()
            || self.base_search.is_some()
            || self.formatting.is_some()
            || matches!(self.next, Some(Navigation::Refresh))
    }

    /// Writes what still waits when no frame will come any more.
    pub(crate) fn end_saves(&mut self) {
        if let Some((_, job)) = self.saving.take() {
            job.settle(std::time::Duration::from_secs(30));
        }
        for (_, change) in self.saves.drain(..) {
            let _ = change(&self.store);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn changes_are_written_in_order_beside_the_frames_and_none_is_lost_at_the_end() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(Store::new(root.path().to_owned()))?;
        let ctx = egui::Context::default();
        let (written, order) = mpsc::channel();
        let (go, waits) = mpsc::channel::<()>();
        let first = written.clone();
        app.save_change(AfterSave::Refresh, move |_| {
            let _ = waits.recv();
            first.send("archive").map_err(io::Error::other)
        });
        let last = written.clone();
        app.save_change(AfterSave::Refresh, move |_| {
            last.send("restore").map_err(io::Error::other)
        });
        for _ in 0..3 {
            app.finish_saves(&ctx);
        }
        assert!(order.try_recv().is_err() && app.next.is_none());
        go.send(()).unwrap();
        app.end_saves();
        assert_eq!(order.try_iter().collect::<Vec<_>>(), ["archive", "restore"]);
        assert!(!app.busy());
        Ok(())
    }
}
