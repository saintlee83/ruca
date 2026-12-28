//! Orca's Open in File Explorer: from a changed file to its row in the tree.
use super::*;

impl Desktop {
    /// Selects `file` in the explorer of `workspace`, the open one. Of a file that is gone, the
    /// closest folder that is still there.
    pub(crate) fn show_in_explorer(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        file: PathBuf,
    ) {
        if self.workspace.as_deref() != Some(workspace) {
            return;
        }
        self.right_sidebar_open = true;
        self.show_activity(Activity::Explorer);
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        if let Err(e) = ruca_workspace::reach::answers(workspace) {
            self.error = Some(e.to_string());
            return;
        }
        let inside = file.ancestors().filter(|at| !at.as_os_str().is_empty());
        let found = { inside }.find(|at| explorer.root.symlink_metadata(at).is_ok());
        if found != Some(&*file) {
            let shown = found.map_or(String::new(), |at| format!(" This is {}.", at.display()));
            let gone = format!("{} is not in the workspace now.{shown}", file.display());
            crate::toast::info(ctx, gone);
        }
        let Some(found) = found.map(Path::to_owned) else {
            return;
        };
        explorer.reveal(&found);
        // The front file would else be shown in its place.
        let front = self.benches.get(workspace).and_then(|tabs| tabs.front());
        self.shown_file = match front {
            Some(Tab::File(path)) => Some(path.clone()),
            _ => None,
        };
        self.tree_range = None;
        self.tree_keys = true;
        self.tree_selection = vec![found.clone()];
        self.tree_anchor = Some(found.clone());
        self.tree_scroll = Some(found.clone());
        self.tree_sought = Some(found);
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests;
