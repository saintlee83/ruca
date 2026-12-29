//! Changes of the catalog that ask Git about their workspace, written off the UI thread, one
//! after another in the order they were made.
use super::{Desktop, Job, Patch, Project, Workspace, egui};
use crate::{Store, toast};
use ruca_workspace::reach;
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How long quitting waits for changes that are still being written.
pub(crate) const END_LIMIT: Duration = Duration::from_secs(30);

pub(crate) type Save = Box<dyn FnOnce(&Store) -> io::Result<()> + Send>;

/// What the window takes in once a change is written.
pub(crate) enum AfterSave {
    /// Nothing: the workspace to open next time.
    Visit,
    /// The branch that new worktrees of the project at this path start from.
    Base(PathBuf),
    /// Nothing: an unread mark the window has cleared already.
    Seen,
    /// What is noted about the project's workspaces.
    Notes(Project),
    /// The worktrees too, with the path the user chose to archive in this window.
    Rows(Project, Option<PathBuf>),
    /// What the open dialog of a workspace changed, which waits for the answer.
    Details(Project),
}

/// The change that makes `base` what new worktrees of a project start from. Git looks it up.
pub(crate) fn base(project: PathBuf, base: String) -> Save {
    Box::new(move |store| {
        reach::answers(&project)?;
        store.set_base(&project, Some(&base)).map(drop)
    })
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
            let (project, workspace) = (project.clone(), workspace.clone());
            self.save_change(AfterSave::Seen, move |store| {
                store
                    .workspace_metadata(&project, &workspace, patch)
                    .map(drop)
            });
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

    /// Whether the branch that new worktrees of the project start from is still being written.
    pub(crate) fn saves_base(&self, project: &Path) -> bool {
        let running = self.saving.iter().map(|(after, _)| after);
        let waiting = self.saves.iter().map(|(after, _)| after);
        running
            .chain(waiting)
            .any(|after| matches!(after, AfterSave::Base(at) if at == project))
    }

    /// Whether a note of a workspace is still being written, or waits for that.
    pub(super) fn saves_notes(&self) -> bool {
        let running = self.saving.iter().map(|(after, _)| after);
        let waiting = self.saves.iter().map(|(after, _)| after);
        running
            .chain(waiting)
            .any(|after| matches!(after, AfterSave::Notes(_) | AfterSave::Details(_)))
    }

    pub(crate) fn finish_saves(&mut self, ctx: &egui::Context) {
        if let Some((_, job)) = &self.saving {
            let Some(result) = job.poll() else { return };
            let after = self.saving.take().map(|(after, _)| after);
            match (result, after) {
                (result, Some(AfterSave::Details(project))) => {
                    self.details_saved(ctx, &project, result)
                }
                (Err(error), _) => self.error = Some(error.to_string()),
                (Ok(()), Some(AfterSave::Base(project))) => {
                    self.base_saved(&project);
                    toast::info(ctx, "Set as default");
                }
                (Ok(()), Some(AfterSave::Notes(project))) => self.reload_metadata(&project),
                (Ok(()), Some(AfterSave::Rows(project, archived))) => {
                    // Only our own archive can take the user away. Other changes to the
                    // list keep the old card while its workspace is open.
                    if let Some(path) = archived
                        && self
                            .project
                            .as_ref()
                            .is_some_and(|open| open.path == project.path)
                    {
                        self.workspaces.retain(|w| w.path != path);
                    }
                    self.reload_metadata(&project);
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
            // Its answer waits for a dialog that is open.
            || self.rows_job.is_some() && !self.asking()
            || self.rows_stale
            || self.removal.is_some()
            || !self.adding.jobs.is_empty()
            || !self.adding.dropped.is_empty()
            || self.nested.as_ref().is_some_and(|n| n.importing.is_some())
            || self.base_search.is_some()
            || matches!(self.next, Some(super::Navigation::Refresh))
    }

    /// Writes what still waits when no frame will come any more, for at most `limit`: a Git that
    /// hangs keeps the catalog locked, and what waits for it is lost.
    pub(crate) fn end_saves(&mut self, limit: Duration) {
        let until = Instant::now() + limit;
        let left = || until.saturating_duration_since(Instant::now());
        let saves = std::mem::take(&mut self.saves);
        if let Some(import) = self.nested.as_mut().and_then(|n| n.importing.take()) {
            import.settle(left());
        }
        for (_, job) in self.adding.jobs.drain(..) {
            job.settle(left());
        }
        if let Some((_, job)) = self.saving.take()
            && job.settle(left()).is_none()
        {
            return;
        }
        if !saves.is_empty() {
            let store = self.store.clone();
            let rest = Job::start(&egui::Context::default(), move || {
                for (_, change) in saves {
                    let _ = change(&store);
                }
                Ok(())
            });
            rest.settle(left());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_change_that_hangs_does_not_hold_the_end() -> io::Result<()> {
        for running in [true, false] {
            let root = tempfile::tempdir()?;
            let mut app = Desktop::new(Store::new(root.path().to_owned()))?;
            let (written, order) = mpsc::channel();
            let (_never, waits) = mpsc::channel::<()>();
            app.save_change(AfterSave::Visit, move |_| {
                waits.recv().map_err(io::Error::other)
            });
            app.save_change(AfterSave::Visit, move |_| {
                written.send(()).map_err(io::Error::other)
            });
            if running {
                app.finish_saves(&egui::Context::default());
            }
            let began = Instant::now();
            app.end_saves(Duration::from_millis(50));
            assert!(began.elapsed() < Duration::from_secs(20));
            assert!(order.try_recv().is_err() && app.saves.is_empty());
        }
        Ok(())
    }

    #[test]
    fn the_end_waits_for_an_import_that_has_begun() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(Store::new(root.path().join("state")))?;
        let ctx = egui::Context::default();
        app.import_nested(&ctx, root.path());
        let (done, ended) = mpsc::channel();
        let import = Job::start(&ctx, move || {
            std::thread::sleep(Duration::from_millis(300));
            done.send(()).map_err(io::Error::other)
        });
        app.nested.as_mut().unwrap().importing = Some(import);
        app.end_saves(END_LIMIT);
        assert!(ended.try_recv().is_ok());
        Ok(())
    }

    #[test]
    fn an_archived_workspace_leaves_the_list_and_asks_about_no_other() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(Store::new(root.path().to_owned()))?;
        let folder = tempfile::tempdir()?;
        std::fs::write(folder.path().join("notes"), "saved")?;
        let project = app.store.add(folder.path())?;
        app.refresh(None);
        let explorer = app.explorer.as_mut().unwrap();
        explorer.preview("notes".into())?;
        explorer.documents[0].text = "typed meanwhile".into();
        (app.rows_stale, app.listings_stale) = (false, false);
        app.saves.clear();
        app.save_change(AfterSave::Rows(project, None), |_| Ok(()));
        let ctx = egui::Context::default();
        let until = Instant::now() + Duration::from_secs(60);
        while !app.rows_stale {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
            app.finish_saves(&ctx);
            assert!(app.next.is_none());
        }
        assert!(app.listings_stale);
        Ok(())
    }

    #[test]
    fn changes_are_written_in_order_beside_the_frames_and_none_is_lost_at_the_end() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(Store::new(root.path().to_owned()))?;
        let ctx = egui::Context::default();
        let (written, order) = mpsc::channel();
        let (go, waits) = mpsc::channel::<()>();
        let first = written.clone();
        app.save_change(AfterSave::Visit, move |_| {
            let _ = waits.recv();
            first.send("archive").map_err(io::Error::other)
        });
        let last = written.clone();
        app.save_change(AfterSave::Visit, move |_| {
            last.send("restore").map_err(io::Error::other)
        });
        for _ in 0..3 {
            app.finish_saves(&ctx);
        }
        assert!(order.try_recv().is_err() && app.next.is_none());
        go.send(()).unwrap();
        app.end_saves(END_LIMIT);
        assert_eq!(order.try_iter().collect::<Vec<_>>(), ["archive", "restore"]);
        assert!(!app.busy());

        // So is a folder just added.
        let folder = tempfile::tempdir()?;
        app.add_project(&ctx, folder.path().to_owned());
        app.end_saves(END_LIMIT);
        assert_eq!(app.store.list()?.len(), 1);
        Ok(())
    }

    #[test]
    fn details_do_not_open_on_what_a_running_change_replaces() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let app = h.state_mut();
        let project = app.project.clone().unwrap();
        let workspace = app.workspaces[0].clone();
        let (go, waits) = mpsc::channel::<()>();
        app.save_change(AfterSave::Visit, move |_| {
            let _ = waits.recv();
            Ok(())
        });
        let patch = Patch {
            name: Some("Renamed".into()),
            ..Default::default()
        };
        app.save_notes(project, workspace.clone(), patch);
        app.open_details(workspace.clone());
        assert!(app.prompt.is_none() && app.error.is_some());
        go.send(()).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while h.state().busy() {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.run_steps(1);
        }
        h.state_mut().open_details(workspace);
        assert!(matches!(&h.state().prompt,
            Some(super::super::Prompt::Details(draft)) if draft.name == "Renamed"));
        Ok(())
    }
}
