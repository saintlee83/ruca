//! A repository being cloned or created for the add project dialog.
use crate::{Desktop, Form, Navigation, job::Job, toast};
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

/// A typed path, with `~` as the home folder.
pub(crate) fn expand_home(typed: &str) -> PathBuf {
    let typed = typed.trim();
    match (typed.strip_prefix('~'), std::env::home_dir()) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with(std::path::is_separator) => {
            home.join(rest.trim_start_matches(std::path::is_separator))
        }
        _ => typed.into(),
    }
}

/// A typed folder. Orca refuses a relative one too: the app is in no folder the user knows of.
pub(crate) fn typed_folder(typed: &str) -> io::Result<PathBuf> {
    let folder = expand_home(typed);
    if folder.is_absolute() {
        return Ok(folder);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "{} is not a whole path. Start it at the top folder or with ~/.",
            typed.trim()
        ),
    ))
}

/// Where a new worktree's typed destination is, none without one. A relative one is inside the
/// project, as a relative workspace directory is.
pub(crate) fn typed_destination(project: &Project, typed: &str) -> Option<PathBuf> {
    (!typed.trim().is_empty()).then(|| project.path.join(expand_home(typed)))
}

impl Provision {
    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

impl Desktop {
    /// Clones `url` under `parent`, or creates an empty repository called `name` there without
    /// one. The dialog stays until it is there, and says why when it is not.
    pub(crate) fn start_provision(
        &mut self,
        ctx: &egui::Context,
        parent: String,
        name: String,
        url: String,
    ) {
        if self.provision.is_some() {
            self.error = Some(
                "Another repository is still being set up or cancelled. Try again in a moment."
                    .to_owned(),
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
                parent => typed_folder(parent)?,
            };
            store.provision_until(&parent.join(name), ProjectKind::Git, source, &stop)
        });
        self.provision = Some(Provision { job, cancel });
        self.error = None;
    }

    pub(crate) fn finish_provision(&mut self, ctx: &egui::Context) {
        let Some(provision) = &self.provision else {
            return;
        };
        let Some(result) = provision.job.poll() else {
            return;
        };
        let cancelled = provision.cancelled();
        self.provision = None;
        match result {
            // Opened the way an added folder is, once unsaved edits allow it.
            Ok(project) => {
                if matches!(self.form, Some(Form::Project { .. })) {
                    self.form = None;
                }
                self.next = Some(Navigation::AddProject(project.path));
            }
            Err(e) if cancelled => toast::info(ctx, e.to_string()),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// When no frame will come any more: takes back what is not finished, private folder and all.
    pub(crate) fn end_provision(&self) {
        if let Some(provision) = &self.provision {
            provision.cancel();
            provision.job.settle(Duration::from_secs(10));
        }
    }
}

#[cfg(test)]
mod tests;
