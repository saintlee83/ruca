//! Publish the local catalog before starting optional network reads. A
//! slow host cannot hold up workspace navigation, links or folder filters.
use super::{Desktop, Job, Listing, PULLS_FRESH, Project, ProjectKind, PullLink, Workspace, egui};
use std::{path::Path, time::Instant};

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

    pub(crate) fn load_listings(&mut self, ctx: &egui::Context) {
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
                        let (workspaces, unnamed, failed) = match store.checkouts(&project, false) {
                            Ok((workspaces, unnamed)) => (workspaces, unnamed, None),
                            Err(error) => (vec![], vec![], Some(error.to_string())),
                        };
                        let metadata = store.project_metadata(&project).unwrap_or_default();
                        let details = store
                            .workspace_details(&project, &workspaces)
                            .unwrap_or_default();
                        (
                            project.path,
                            Listing {
                                workspaces,
                                metadata,
                                details,
                                failed,
                                unnamed,
                                pulls: Default::default(),
                                pulls_job: None,
                                pulls_at: None,
                                with_history: false,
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
                    metadata: Default::default(),
                    details: Default::default(),
                    failed: None,
                    unnamed: vec![],
                    pulls: Default::default(),
                    pulls_job: Some(Job::start(&ctx, move || {
                        let _ = read.recv();
                        Ok(Default::default())
                    })),
                    pulls_at: Some(Instant::now()),
                    with_history: false,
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
}
