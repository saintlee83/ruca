use crate::Desktop;
use ruca_workspace::{Project, simplified_path};
use std::{
    io,
    path::{Path, PathBuf},
};

impl Desktop {
    pub(crate) fn bot_owner(&self, folder: &Path) -> io::Result<(Project, PathBuf)> {
        let folder = simplified_path(folder);
        let unavailable = || {
            io::Error::other(format!(
                "Open {} as an active Ruca workspace before opening this bot.",
                folder.display()
            ))
        };
        // Never substitute a project's primary checkout for a vanished,
        // unregistered or archived linked worktree.
        let project = self
            .projects
            .iter()
            .find(|p| {
                simplified_path(&p.path) == folder
                    || self
                        .listed(p)
                        .0
                        .iter()
                        .any(|w| simplified_path(&w.path) == folder)
            })
            .ok_or_else(unavailable)?;
        let current = self.store.get(&project.path)?;
        if current.path != project.path || current.kind != project.kind {
            return Err(unavailable());
        }
        let workspace = self
            .store
            .workspaces(&current, false)?
            .into_iter()
            .find(|w| simplified_path(&w.path) == folder)
            .ok_or_else(unavailable)?;
        Ok((current, workspace.path))
    }
}
