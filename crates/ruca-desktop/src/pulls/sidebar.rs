//! The pull request page's actions and comments in the Checks panel. They are the same
//! parts with the same safeguards, laid out for a narrow column.

use super::{Pulls, Read, conversation::Place, lifecycle::Conflict};
use crate::issues::{read_error, workspaces::Links};
use eframe::egui::{self, Ui};

impl Pulls {
    /// Whether a change is being sent, here or from another view of the pull request.
    fn sending(&self, ctx: &egui::Context) -> bool {
        let detail = self.detail.as_ref();
        detail.is_some_and(|detail| detail.sending(ctx, &self.path))
    }

    /// Reads the pull request again behind what is on screen. False while it is busy.
    pub(crate) fn reread(&mut self, ctx: &egui::Context) -> bool {
        if !self.can_refresh() || self.sending(ctx) {
            return false;
        }
        match (&self.detail, self.read) {
            (Some(detail), _) => {
                self.load(Read::ReturnToPull(detail.revision().number), ctx);
                self.quiet = true;
            }
            (None, Some(read)) => self.load(read, ctx),
            (None, None) => {}
        }
        true
    }

    /// Whether GitHub now names another head commit or state than the one shown.
    pub(crate) fn differs(&self, head: &str, state: &str) -> bool {
        let detail = self.detail.as_ref();
        detail.is_some_and(|detail| detail.differs(head, state))
    }

    /// The stack, the merge state and its actions. Returns the page of another pull request of
    /// the stack to open: the panel itself stays with the branch.
    pub(crate) fn sidebar_actions(&mut self, ui: &mut Ui) -> Option<String> {
        if !self.sending(ui.ctx()) && self.refresh_on_return(ui.ctx()) {
            self.reread(ui.ctx());
        }
        self.receive(ui.ctx());
        if self.busy() && !self.quiet {
            crate::motion::spinner(ui);
            return None;
        }
        if let (Some(error), Some(read)) = (&self.error, self.read)
            && read_error(ui, error)
        {
            self.load(read, ui.ctx());
            return None;
        }
        let page = self.detail.as_mut().and_then(|detail| {
            detail.sidebar_actions(ui, &self.path);
            let number = detail.stack.chosen.take()?;
            let repo = &detail.revision().repo;
            Some(format!("https://github.com/{repo}/pull/{number}"))
        });
        self.send_confirmed(ui.ctx());
        page
    }

    /// The conflicts that GitHub reports for the pull request on show.
    pub(crate) fn conflict(&self) -> Option<Conflict<'_>> {
        self.detail.as_ref()?.conflict()
    }

    /// The people and comments. Returns the file and line of a comment to open.
    pub(crate) fn sidebar_comments(&mut self, ui: &mut Ui, links: &mut Links) -> Option<Place> {
        let detail = self.detail.as_mut()?;
        detail.sidebar_comments(ui, &self.path, links)
    }

    /// Close, for the panel's own menu.
    pub(crate) fn close_item(&mut self, ui: &mut Ui) {
        if (!self.busy() || self.quiet)
            && let Some(detail) = &mut self.detail
        {
            detail.close_item(ui);
        }
    }
}

#[cfg(test)]
mod tests;
