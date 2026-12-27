//! Publish the local catalog before starting optional network reads. A
//! slow host cannot hold up workspace navigation, links or folder filters.
use super::{Desktop, Job, Listing, PULLS_FRESH, Project, ProjectKind, PullLink, Workspace, egui};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

const READERS: usize = 2;

impl Desktop {
    pub(crate) fn refresh_stale_pull_badges(&mut self) {
        for row in self.listings.values_mut() {
            if row.pulls_at.is_some_and(|at| at.elapsed() >= PULLS_FRESH) {
                row.pulls_at = None;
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
            }
        }
        self.checks.restart(ctx);
    }

    /// Reads the open project's worktrees again after a change, apart from the other
    /// projects', which can be on a slow disk.
    fn load_rows(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.rows_stale)
            && let Some(project) = self.project.clone()
        {
            let store = self.store.clone();
            // In place of one that began before the change.
            self.rows_job = Some((
                project.clone(),
                Job::start(ctx, move || store.partition_workspaces(&project)),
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

    pub(crate) fn load_listings(&mut self, ctx: &egui::Context) {
        self.load_rows(ctx);
        if let Some(worktree) = self.review.pulls_changed.take() {
            self.refresh_after_pull(ctx, &worktree);
        }
        if let Some(result) = self.listings_job.as_ref().and_then(Job::poll) {
            self.listings_job = None;
            match result {
                Ok(mut rows) => {
                    for (path, row) in &mut rows {
                        if let Some(previous) = self.listings.remove(path)
                            && previous.workspaces == row.workspaces
                            && row.failed.is_none()
                        {
                            row.pulls = previous.pulls;
                            row.pulls_job = previous.pulls_job;
                            row.pulls_at =
                                previous.pulls_at.filter(|at| at.elapsed() < PULLS_FRESH);
                            row.with_history = previous.with_history;
                        }
                    }
                    self.listings = rows;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if self.listings_job.is_none() && std::mem::take(&mut self.listings_stale) {
            let (store, projects) = (self.store.clone(), self.projects.clone());
            self.listings_job = Some(Job::start(ctx, move || {
                Ok(projects
                    .into_iter()
                    .map(|project| {
                        let ((workspaces, archived, left_out), failed) =
                            match store.checkouts(&project) {
                                Ok(rows) => (rows, None),
                                Err(error) => (Default::default(), Some(error.to_string())),
                            };
                        let metadata = store.project_metadata(&project).unwrap_or_default();
                        let details = store
                            .workspace_details(&project, &workspaces)
                            .unwrap_or_default();
                        (
                            project.path.clone(),
                            Listing {
                                bare: project.is_bare().then(|| {
                                    let hooks = store.repo_hooks(&project, None);
                                    hooks.map_err(|error| error.to_string())
                                }),
                                workspaces,
                                archived,
                                metadata,
                                details,
                                failed,
                                left_out,
                                ..Default::default()
                            },
                        )
                    })
                    .collect())
            }));
        }
        let mut capacity = READERS;
        for row in self.listings.values_mut() {
            if let Some(result) = row.pulls_job.as_ref().and_then(Job::poll) {
                row.pulls_job = None;
                row.pulls_at = Some(Instant::now());
                row.pulls = result.unwrap_or_default().into();
            } else if row.pulls_job.is_some() {
                capacity = capacity.saturating_sub(1);
            }
        }
        if capacity == 0 || self.listings_job.is_some() {
            return;
        }
        let history = self.settings.view.group == super::Group::PullRequest;
        let current = self.project.as_ref();
        let order = current
            .into_iter()
            .chain(self.projects.iter().filter(|p| Some(*p) != current));
        for project in order.filter(|p| p.kind == ProjectKind::Git) {
            let Some(row) = self.listings.get_mut(&project.path) else {
                continue;
            };
            if row.pulls_job.is_some()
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
                .filter_map(|w| w.branch.clone())
                .collect::<Vec<_>>();
            let mut linked: Vec<_> = metadata
                .values()
                .filter_map(|m| m.pull.as_ref()?.linked(None))
                .collect();
            linked.sort_unstable();
            linked.dedup();
            let sessions = self.sessions.clone();
            row.pulls_job = Some(Job::start(ctx, move || {
                let reviews = ruca_workspace::github::sidebar::reviews(
                    &project, history, &branches, &linked,
                )?;
                if let Some(repo) = &reviews.repo {
                    // Bot items linked to an open pull request stay open. The badges don't depend on it.
                    let seen = &reviews.seen;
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
        app.review.pulls_changed = Some("merged-worktree".into());
        app.load_listings(&ctx);
        assert!(app.review.pulls_changed.is_none());
        let row = |name: &str| &app.listings[&PathBuf::from(name)];
        assert!(row("merged").pulls_at.is_none() && row("merged").pulls_job.is_none());
        assert!(row("other").pulls_at.is_some() && row("other").pulls_job.is_some());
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
