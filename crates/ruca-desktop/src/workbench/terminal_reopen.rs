//! Reopen a user-closed terminal as one fresh shell in the same local workspace.
use super::{Desktop, LaunchTarget, OsString, Path, PathBuf, Tab, Terminal, Uuid, egui};
use crate::{job::Job, tabs::ClosedTerminal};
use std::io;

/// Refuse a redirected workspace. A moved or redirected startup directory
/// falls back to the workspace root, as does an attached session from outside.
pub(super) fn reopen_cwd(workspace: &Path, startup: &Path) -> io::Result<PathBuf> {
    // Session records use std's canonical form, including the Windows verbatim prefix.
    let root = workspace.canonicalize()?;
    if ruca_workspace::simplified_path(&root) != ruca_workspace::simplified_path(workspace)
        || !root.is_dir()
    {
        return Err(io::Error::other(
            "The original workspace is no longer available.",
        ));
    }
    if startup.starts_with(&root)
        && startup
            .canonicalize()
            .is_ok_and(|current| current == startup && current.is_dir())
    {
        Ok(startup.to_owned())
    } else {
        Ok(root)
    }
}

impl Desktop {
    pub(super) fn remove_terminal_tab(&mut self, workspace: &Path, index: usize, user: bool) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let closed = tabs.close(index);
        let Tab::Terminal(split) = &closed else {
            return;
        };
        for terminal in split.leaves() {
            if !terminal.ended
                && let Err(e) = terminal.stop()
            {
                self.error = Some(e.to_string());
            }
        }
        if user {
            tabs.remember_closed(closed);
        }
        self.history.refresh();
    }

    pub(super) fn reopen_terminal(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        snapshot: ClosedTerminal,
        open: impl FnOnce(&ruca_sessions::Store, &Path, &[OsString]) -> io::Result<Terminal>
        + Send
        + 'static,
    ) {
        let shell = self.configured_shell();
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let argv = match shell {
            Ok(argv) => argv,
            Err(error) => {
                tabs.closed.return_terminal(snapshot);
                self.error = Some(error);
                return;
            }
        };
        let id = Uuid::new_v4();
        tabs.reopen_terminal_slot(id);
        let sessions = self.sessions.clone();
        let root = workspace.to_owned();
        let job = Job::start(ctx, move || {
            let cwd = reopen_cwd(&root, &snapshot.cwd)?;
            let argv = crate::login_path::shell(argv, &cwd)?;
            let mut terminal = open(&sessions, &cwd, &argv)?;
            terminal.name = snapshot.name;
            Ok(terminal)
        });
        self.track_terminal_start(workspace.to_owned(), LaunchTarget::Tab(id), None, job);
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests;
