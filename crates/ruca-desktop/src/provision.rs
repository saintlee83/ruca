//! A repository being cloned or created for the add project dialog.
use crate::{Desktop, Navigation, job::Job};
use eframe::egui;
use ruca_workspace::{Project, ProjectKind};
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub(crate) struct Provision {
    job: Job<Project>,
    cancel: Arc<AtomicBool>,
}

impl Desktop {
    /// Clones `url` under `parent`, or creates an empty repository called `name` there without
    /// one. The dialog stays, with why, while another is being set up: its result would be lost.
    pub(crate) fn start_provision(
        &mut self,
        ctx: &egui::Context,
        parent: String,
        name: String,
        url: String,
    ) {
        if self.provision.is_some() {
            self.error = Some(
                "Another repository is still being set up. Try again once it is there.".to_owned(),
            );
            return;
        }
        let store = self.store.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let job = Job::start(ctx, move || {
            let (name, source) = match crate::clone_name(&url) {
                Some(name) => (name, Some(url.trim())),
                None if url.trim().is_empty() => (name.trim(), None),
                None => return Err(io::Error::other("The URL does not name a repository.")),
            };
            let parent = match parent.trim() {
                "" => {
                    let parent = store.default_create_parent()?;
                    std::fs::create_dir_all(&parent)?;
                    parent
                }
                parent => PathBuf::from(parent),
            };
            store.provision_until(&parent.join(name), ProjectKind::Git, source, &stop)
        });
        self.provision = Some(Provision { job, cancel });
        self.error = None;
        self.form = None;
    }

    pub(crate) fn finish_provision(&mut self) {
        let Some(result) = self.provision.as_ref().and_then(|p| p.job.poll()) else {
            return;
        };
        self.provision = None;
        match result {
            // Opened the way an added folder is, once unsaved edits allow it.
            Ok(project) => self.next = Some(Navigation::AddProject(project.path)),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// When no frame will come any more: takes back what is not finished, private folder and all.
    pub(crate) fn end_provision(&self) {
        if let Some(provision) = &self.provision {
            provision.cancel.store(true, Ordering::Relaxed);
            provision.job.settle(Duration::from_secs(10));
        }
    }
}

#[cfg(test)]
mod tests;
