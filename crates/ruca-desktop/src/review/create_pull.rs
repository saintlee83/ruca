//! Source Control's way into a pull request: one button for the checked-out branch.
use super::{Activation, Job, Pulls, Review, Ui, controls, egui, tracking_of};
use std::path::Path;

/// What a branch can be offered from, read with each status and without the network.
#[derive(Default)]
pub(super) struct Offer {
    seen: Option<u64>,
    job: Option<Job<Option<String>>>,
    /// The default branch, when it is known; none at all without a GitHub origin.
    github: Option<Option<String>>,
}

pub(super) enum Ask {
    Compose,
    /// The repository as `owner/name`, and the number of the pull request in it.
    Open(Option<String>, u64),
}

impl Review {
    pub(super) fn pull_offer(&mut self, ui: &mut Ui, worktree: &Path, idle: bool) -> Option<Ask> {
        let generation = self.status.generation;
        let offer = &mut self.offer;
        if let Some(result) = offer.job.as_ref().and_then(Job::poll) {
            offer.job = None;
            offer.github = result.ok();
        }
        let (at, status) = self.parsed.as_ref()?;
        if offer.job.is_none() && offer.seen != Some(generation) && *at == generation {
            offer.seen = Some(generation);
            let path = worktree.to_owned();
            offer.job = Some(Job::start(ui.ctx(), move || {
                ruca_workspace::github::push_create::default_branch(&path)
            }));
        }
        let default = offer.github.as_ref()?;
        let branch = status.branch.as_str();
        let pulls = Some(&*self.known_pulls);
        let link = self.pull_link.as_ref();
        let known = crate::sidebar::workspace_pull(pulls, Some(branch), link);
        let linked = link.is_some_and(|link| !link.hidden) && known.is_some();
        if !linked
            && (branch.starts_with("HEAD (no branch)")
                || branch.starts_with("No commits yet on ")
                || default.as_deref() == Some(branch))
        {
            return None;
        }
        if let Some(known) = known {
            let number = known.number;
            let mut button = controls::ghost_button(ui, true, &format!("Open PR #{number}"));
            if let Some(pull) = known.pull {
                button = button.on_hover_text(&pull.title);
            }
            let repo = known.repo.map(str::to_owned);
            return button.clicked().then_some(Ask::Open(repo, number));
        }
        // A branch started from origin/main tracks that until it is published itself.
        let (upstream, ahead, behind) = tracking_of(&status.tracking);
        let published = upstream.is_some_and(|name| name == format!("origin/{branch}"));
        let behind = published && behind > 0;
        let label = if published && ahead == 0 {
            "Create PR"
        } else {
            "Push & Create PR"
        };
        let clicked = controls::ghost_button(ui, idle && !behind, label).clicked();
        if behind {
            let why = if ahead > 0 {
                "This branch and its upstream have diverged. Sync or reconcile them before creating a PR."
            } else {
                "This branch is behind its upstream. Pull before creating a PR."
            };
            ui.label(egui::RichText::new(why).size(12.0).weak());
        }
        clicked.then_some(Ask::Compose)
    }

    /// The same button outside Source Control, which then need not be open.
    pub(crate) fn offer_pull(&mut self, ui: &mut Ui, worktree: &Path) -> Option<Activation> {
        self.enter(worktree);
        let switched = self.settle(ui.ctx(), worktree);
        self.poll_status(ui.ctx(), worktree);
        let working =
            self.actions.busy() || self.submitting_pull(worktree) || self.shares_commit(worktree);
        let ask = self.pull_offer(ui, worktree, !working);
        switched.or(ask.map(|ask| self.show_pull(ui.ctx(), worktree, ask)))
    }

    /// Puts what the button asked for into the changes tab.
    pub(super) fn show_pull(
        &mut self,
        ctx: &egui::Context,
        worktree: &Path,
        ask: Ask,
    ) -> Activation {
        match ask {
            Ask::Compose => self.enter_pulls(worktree, || Pulls::compose(worktree, ctx)),
            Ask::Open(repo, number) => {
                self.leave_pulls();
                self.history = None;
                self.github = Some(Pulls::opened(worktree, repo.as_deref(), number, ctx));
            }
        }
        Activation::Changes
    }

    /// Leaves the pull requests pane, keeping a form that is being written or sent.
    pub(super) fn leave_pulls(&mut self) {
        if let Some(pane) = self.github.take()
            && pane.unfinished()
        {
            self.unfinished_pulls.insert(pane.path.clone(), pane);
        }
    }

    /// Shows the pull requests pane, on the form left unfinished if there is one.
    pub(super) fn enter_pulls(&mut self, worktree: &Path, other: impl FnOnce() -> Pulls) {
        self.leave_pulls();
        self.history = None;
        self.github = Some(self.unfinished_pulls.remove(worktree).unwrap_or_else(other));
    }

    /// Adds the pull requests that are being written here.
    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        for pane in self.github.iter().chain(self.unfinished_pulls.values()) {
            pane.unsent(places);
        }
        for section in self.sections.values() {
            section.unsent(places);
        }
    }

    pub(super) fn submitting_pull(&self, worktree: &Path) -> bool {
        self.github
            .iter()
            .chain(self.unfinished_pulls.get(worktree))
            .any(Pulls::submitting)
    }

    /// A submission ends whether or not its form is on screen.
    pub(super) fn poll_pull(&mut self, ctx: &egui::Context, worktree: &Path) {
        let mut done = false;
        for pane in self
            .github
            .iter_mut()
            .chain(self.unfinished_pulls.get_mut(worktree))
        {
            done |= pane.poll_submission(ctx);
        }
        if done {
            self.outdate();
            self.pulls_changed = Some(worktree.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_begun_in_the_list_keeps_its_text_when_the_pane_is_left() {
        let path = Path::new("project");
        let mut review = Review {
            github: Some(Pulls::drafting(path, "Typed by hand")),
            ..Default::default()
        };
        review.leave_pulls();
        assert!(review.github.is_none());
        let mut unsent = vec![];
        review.unsent(&mut unsent);
        assert_eq!(unsent, ["New pull request: Typed by hand"]);
        review.enter_pulls(path, || Pulls::unloaded_tasks(path));
        let title = review.github.as_ref().and_then(Pulls::draft_title);
        assert_eq!(title, Some("Typed by hand"));
    }
}
