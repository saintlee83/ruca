//! A repository being cloned or created for the add project dialog.
use crate::{AddStep, Desktop, Form, Navigation, controls, job::Job, toast};
use eframe::egui;
use ruca_workspace::{CloneProgress, CloneTargetCheck, Project, ProjectKind, reach};
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub(crate) mod adding;
pub(crate) mod looking;

pub(crate) struct Provision {
    job: Job<Made>,
    cancel: Arc<AtomicBool>,
    /// How far a clone is, none until Git says something.
    progress: Option<Arc<Mutex<Option<CloneProgress>>>>,
}

enum Made {
    Project(Project),
    /// Nothing was cloned, as the folder's name is taken.
    Taken(CloneFolder),
}

/// Orca's name for a clone's folder, asked for once the usual one turned out to be taken.
pub(crate) struct CloneFolder {
    /// The address and the parent folder it is for, as they were typed.
    url: String,
    parent: String,
    pub(crate) name: String,
    taken: String,
    other_repository: bool,
    /// Not shown yet.
    fresh: bool,
}

impl CloneFolder {
    /// Another address or parent folder asks anew.
    pub(crate) fn is_for(&self, url: &str, parent: &str) -> bool {
        self.url == url && self.parent == parent
    }

    fn why(&self) -> String {
        let why = if self.other_repository {
            "in this folder is already a different repository"
        } else {
            "already exists in this folder"
        };
        format!(
            "“{}” {why}, so this clone needs its own folder.",
            self.taken
        )
    }

    /// The field, named by `label`. Whether the name can be tried and the field was left.
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, label: egui::Id) -> (bool, bool) {
        let field = egui::TextEdit::singleline(&mut self.name).desired_width(f32::INFINITY);
        let field = ui.add(controls::name_edit("clone-folder", field));
        let field = field.labelled_by(label);
        if std::mem::take(&mut self.fresh) {
            field.request_focus();
        }
        ui.label(egui::RichText::new(self.why()).size(12.0).weak());
        (!self.name.trim().is_empty(), field.lost_focus())
    }
}

/// Whether the folder is a repository itself, a bare one too, not only inside one.
pub(crate) fn is_repository(folder: &std::path::Path) -> bool {
    folder.join(".git").exists() || ruca_workspace::is_bare(folder)
}

/// Whether a folder can be added only as one without Git. One that macOS refuses does not say.
pub(crate) fn asks_about(folder: &std::path::Path) -> bool {
    !is_repository(folder) && crate::refused_folder::check(folder).is_ok()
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

    /// Orca's phase and percentage of a clone over a bar.
    pub(crate) fn show_progress(&self, ui: &mut egui::Ui) {
        let Some(progress) = &self.progress else {
            return;
        };
        let now = *progress.lock().unwrap_or_else(PoisonError::into_inner);
        // Drawn from the start, so that nothing moves away from the pointer later.
        let (phase, percent) = now.map_or(("Connecting", 0), |now| (now.phase, now.percent));
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(format!("{phase} {percent}%"))
                .size(12.0)
                .weak(),
        );
        ui.add(egui::ProgressBar::new(f32::from(percent) / 100.0).desired_height(6.0));
    }
}

impl Desktop {
    /// Clones `url` under `parent`, or creates an empty repository there without one. `name` is its
    /// folder, which only a clone can go without. The dialog stays until it is there, and says why
    /// when it is not.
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
        let progress = (!url.trim().is_empty()).then(Arc::<Mutex<Option<CloneProgress>>>::default);
        let (heard, repaint) = (progress.clone(), ctx.clone());
        let job = Job::start(ctx, move || {
            let folder = match parent.trim() {
                "" => {
                    let parent = store.default_create_parent()?;
                    std::fs::create_dir_all(&parent)?;
                    parent
                }
                parent => typed_folder(parent)?,
            };
            // No other repository is set up until this ends.
            reach::answers(&folder)?;
            let name = name.trim();
            let Some(heard) = heard else {
                let target = folder.join(name);
                let made = store.provision_until(&target, ProjectKind::Git, None, &stop);
                return made.map(Made::Project);
            };
            let (source, name) = (url.trim(), (!name.is_empty()).then_some(name));
            if let CloneTargetCheck::Taken {
                folder_name,
                reason,
                suggested_folder_name,
            } = store.check_clone_target(source, &folder, name)?
            {
                return Ok(Made::Taken(CloneFolder {
                    name: suggested_folder_name.unwrap_or_else(|| folder_name.clone()),
                    taken: folder_name,
                    other_repository: reason == "other-repository",
                    fresh: true,
                    url,
                    parent,
                }));
            }
            let mut hear = |now| {
                *heard.lock().unwrap_or_else(PoisonError::into_inner) = Some(now);
                repaint.request_repaint();
            };
            let made = store.clone_until(source, &folder, name, &stop, &mut hear);
            made.map(Made::Project)
        });
        self.provision = Some(Provision {
            job,
            cancel,
            progress,
        });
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
            Ok(Made::Project(project)) => {
                if matches!(self.form, Some(Form::Project { .. })) {
                    self.form = None;
                }
                self.next = Some(Navigation::AddProject(project.path));
            }
            Ok(Made::Taken(_)) if cancelled => {}
            Ok(Made::Taken(folder)) => {
                let asked = matches!(
                    &self.form,
                    Some(Form::Project { step: AddStep::Clone, path, url, .. })
                        if folder.is_for(url, path)
                );
                if !asked {
                    self.error = Some(folder.why());
                }
                self.clone_folder = Some(folder);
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
pub(crate) mod tests;
