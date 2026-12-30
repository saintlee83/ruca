//! Files the system hands to the app: a launch argument, "Open With" or a double-click. Each
//! opens in the workspace it is in. No project is added for one that is in none.

mod floating;
pub(crate) use floating::{Floating, Ready};
#[cfg(target_os = "macos")]
pub(crate) mod mac;
#[cfg(test)]
mod tests;

use crate::{Desktop, Navigation, Page, Project, Store, egui, job::Job, links::Link};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};

/// What a launch or the system asks the window to open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Open {
    Link(Link),
    Path(PathBuf),
}

impl Open {
    pub(crate) fn argument(arg: &OsStr) -> Self {
        let text = arg.to_string_lossy();
        if let Some(link) = Link::of(&text) {
            return Self::Link(link);
        }
        // A Linux desktop names a file by its URL, because the launcher takes links.
        let file = url::Url::parse(&text)
            .ok()
            .filter(|url| url.scheme() == "file")
            .and_then(|url| url.to_file_path().ok());
        Self::Path(file.unwrap_or_else(|| std::path::absolute(arg).unwrap_or_else(|_| arg.into())))
    }
}

/// A file with the workspace that holds it.
pub(crate) struct Found {
    pub(crate) project: Project,
    pub(crate) workspace: PathBuf,
    /// Its path in the workspace.
    path: PathBuf,
}

/// The innermost workspace of any project that holds `file`, which may be named through a link.
fn find(store: &Store, file: &Path) -> io::Result<Found> {
    let file = ruca_workspace::canonical_path(file)?;
    if !fs::metadata(&file)?.is_file() {
        return Err(io::Error::other("It is not a regular file."));
    }
    let (mut found, mut silent) = (None::<Found>, None);
    for project in store.list()? {
        // A project that cannot be read, such as one on a missing disk, does not hold it.
        let read = store.partition_workspaces(&project);
        if read.is_err() && file.starts_with(&project.path) {
            crate::refused_folder::check(&project.path)?;
        }
        let Some((workspaces, _)) = ruca_workspace::reach::known(read, &mut silent) else {
            continue;
        };
        for workspace in workspaces {
            // The path left is the shortest in the innermost workspace.
            if let Ok(path) = file.strip_prefix(&workspace.path)
                && found
                    .as_ref()
                    .is_none_or(|f| path.components().count() < f.path.components().count())
            {
                found = Some(Found {
                    project: project.clone(),
                    path: path.to_owned(),
                    workspace: workspace.path,
                });
            }
        }
    }
    let nowhere = "It is in no workspace. Add its folder as a project, then open it again.";
    found.ok_or_else(|| silent.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, nowhere)))
}

impl Desktop {
    /// Looks for the file's workspace off the UI thread: listing worktrees runs Git. A folder,
    /// which only a slow disk leaves to this, is added as a project.
    pub(crate) fn open_file(&mut self, ctx: &egui::Context, file: PathBuf) {
        let store = self.store.clone();
        self.file_launched = Some(Job::start(ctx, move || {
            let look = || {
                ruca_workspace::reach::answers(&file)?;
                if file.is_dir() {
                    return Ok(Ready::Navigate(Box::new(Navigation::AddProject(
                        file.clone(),
                    ))));
                }
                match find(&store, &file) {
                    Ok(found) => Ok(Ready::Navigate(Box::new(Navigation::Launched(Box::new(
                        found,
                    ))))),
                    Err(e) if e.kind() == io::ErrorKind::NotFound && file.is_file() => {
                        floating::File::open(&file).map(|file| Ready::Floating(Box::new(file)))
                    }
                    Err(e) => Err(e),
                }
            };
            look().map_err(|e| {
                let name = file.file_name().unwrap_or(file.as_os_str()).display();
                io::Error::other(format!("Failed to open the file {name}. {e}"))
            })
        }));
    }

    pub(crate) fn poll_open_files(&mut self, ctx: &egui::Context) {
        if self.next.is_some() {
            return;
        }
        if let Some(result) = self.file_launched.as_ref().and_then(Job::poll) {
            self.file_launched = None;
            // Another file may be waiting for this one.
            ctx.request_repaint();
            let result = match result {
                Ok(Ready::Floating(file)) => {
                    ctx.memory_mut(|m| m.stop_text_input());
                    if let Err(e) = self.floating.open(*file, &mut self.unsaved_files) {
                        self.error = Some(format!("Failed to open the file. {e}"));
                    }
                    return;
                }
                Ok(Ready::Navigate(nav)) => Ok(*nav),
                Err(e) => Err(e),
            };
            match result {
                Ok(Navigation::Launched(found))
                    if self.workspace.as_ref() == Some(&found.workspace) =>
                {
                    self.show_file(ctx, *found)
                }
                Ok(Navigation::Bot(visit)) => self.request_bot(visit),
                Ok(next) => {
                    if matches!(next, Navigation::AddProject(_)) {
                        self.page = Page::Workbench;
                    }
                    self.next = Some(next);
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        // A test keeps the queue to itself.
        #[cfg(all(target_os = "macos", not(test)))]
        if self.next.is_none()
            && self.file_launched.is_none()
            && let Some(open) = mac::next(ctx)
        {
            crate::single_instance::bring_forward(ctx);
            self.open_launched(ctx, open);
        }
    }

    pub(crate) fn show_file(&mut self, ctx: &egui::Context, found: Found) {
        let Found {
            project,
            workspace,
            path,
        } = found;
        if self.workspace.as_ref() != Some(&workspace) {
            self.select_project(Some(project), Some(workspace.clone()));
        }
        if self.workspace.as_ref() != Some(&workspace) || self.explorer.is_none() {
            return;
        }
        self.page = Page::Workbench;
        let second = self.active_group(&workspace);
        let path = self.open_document_in_group(path, second, false, false);
        self.focus_opened_file(ctx, &workspace, &path);
    }
}
