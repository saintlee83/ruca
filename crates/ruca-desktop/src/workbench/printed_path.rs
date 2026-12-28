//! Goes where a path printed in a terminal leads, besides a file of the pane's own workspace: to
//! a folder in the Explorer, or into another workspace.
use super::{Activity, Desktop, Page, Tab};
use crate::terminal::LinkedPlace;
use eframe::egui::Context;

impl Desktop {
    /// Any unsaved text of the workspace that is left was asked about before.
    pub(crate) fn visit_place(&mut self, ctx: &Context, place: LinkedPlace) {
        let there = Some(&place.workspace);
        if self.workspace.as_ref() != there {
            let owner = self.listed_owner(&place.workspace);
            let Some(project) = owner.map(|(project, _)| project.clone()) else {
                self.error = Some("The linked workspace is no longer in Ruca.".into());
                return;
            };
            self.select_project(Some(project), Some(place.workspace.clone()));
        }
        // A worktree that is gone or being deleted does not open, and that was told.
        let Some(explorer) = self
            .explorer
            .as_mut()
            .filter(|_| self.workspace.as_ref() == there)
        else {
            return;
        };
        self.page = Page::Workbench;
        if !place.folder {
            // It looks for the file again, as for one of the pane's own workspace.
            self.request_terminal_file(place.source);
            ctx.request_repaint();
            return;
        }
        if let Err(e) = ruca_workspace::reach::answers(&place.workspace) {
            self.error = Some(e.to_string());
            return;
        }
        if !place.has_folder(&explorer.root) {
            self.error = Some("The linked folder is no longer available in this workspace.".into());
            return;
        }
        let path = place.source.path;
        explorer.reveal_selected(&path);
        self.show_side(crate::side_room::Side::Right);
        self.show_activity(Activity::Explorer);
        if path.as_os_str().is_empty() {
            return;
        }
        // The tree shows the folder now, and not the file in front, which can be new to it.
        self.shown_file = match self.front_tab() {
            Some(Tab::File(file)) => Some(file.clone()),
            _ => None,
        };
        self.tree_range = None;
        self.tree_anchor = Some(path.clone());
        self.tree_selection = vec![path.clone()];
        self.tree_scroll = Some(path);
    }
}

#[cfg(test)]
mod tests;
