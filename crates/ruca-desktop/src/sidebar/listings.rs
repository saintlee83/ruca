//! Publish the local catalog before starting optional network reads. A
//! slow host cannot hold up workspace navigation, links or folder filters.
use super::{Desktop, Job, Listing, PULLS_FRESH, ProjectKind, egui};
use std::time::Instant;

const READERS: usize = 2;

impl Desktop {
    pub(crate) fn refresh_stale_pull_badges(&mut self) {
        for row in self.listings.values_mut() {
            if row.pulls_at.is_some_and(|at| at.elapsed() >= PULLS_FRESH) {
                row.pulls_at = None;
            }
        }
    }

    pub(crate) fn load_listings(&mut self, ctx: &egui::Context) {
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
                        let (workspaces, failed) = match store.partition_workspaces(&project) {
                            Ok((workspaces, _)) => (workspaces, None),
                            Err(error) => (vec![], Some(error.to_string())),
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
            let project = project.path.clone();
            let branches = row
                .workspaces
                .iter()
                .filter_map(|w| w.branch.clone())
                .collect::<Vec<_>>();
            row.pulls_job = Some(Job::start(ctx, move || {
                ruca_workspace::github::sidebar::reviews(&project, history, &branches)
            }));
            capacity -= 1;
            if capacity == 0 {
                break;
            }
        }
    }
}
