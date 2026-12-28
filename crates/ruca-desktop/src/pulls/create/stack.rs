//! What a form offers to a branch that builds on one with an open pull request: that branch as
//! the base, and a place above its pull request in a GitHub stack. Nothing is chosen for the user.
use super::{Draft, Pushed, origin};
use crate::{controls, job::Job, theme};
use eframe::egui::{self, RichText, Ui};
use ruca_workspace::github::push_create::{self, Parents};
use std::path::Path;

#[derive(Default)]
pub(in crate::pulls) struct Offer {
    /// The usual base, which no pull request stands for.
    default: String,
    reading: Option<Job<Parents>>,
    parents: Parents,
    /// The pull request the new one was ticked to go above.
    above: Option<u64>,
}

impl Offer {
    pub(in crate::pulls) fn beside(default: &str) -> Self {
        Self {
            default: default.to_owned(),
            ..Self::default()
        }
    }
}

impl Draft {
    /// Reads the open pull requests behind the form, which is complete without them.
    pub(in crate::pulls) fn look(&mut self, path: &Path, ctx: &egui::Context) {
        self.offer.parents.moved();
        // A stack has only branches of its own repository, and these are a fork's.
        if self
            .pushed
            .as_ref()
            .is_some_and(|pushed| pushed.plan.fork.is_some())
        {
            return;
        }
        let (path, head) = (path.to_owned(), self.head.clone());
        let default = self.offer.default.clone();
        self.offer.reading = Some(Job::start(ctx, move || {
            push_create::parents(&path, &origin(&path)?, &head, &default)
        }));
    }

    /// The pull request to stack the new one on: the ticked one, while its branch is the base.
    pub(super) fn above(&self) -> Option<u64> {
        let parent = self.offer.parents.of(self.base.trim())?;
        let ticked = self.offer.above == Some(parent.number);
        (ticked && !parent.covered && self.pushed.is_some()).then_some(parent.number)
    }

    /// The rows under the base branch.
    pub(in crate::pulls) fn bases(&mut self, ui: &mut Ui) {
        if let Some(read) = self.offer.reading.as_ref().and_then(Job::poll) {
            self.offer.reading = None;
            // Without an answer the form is what it is without this offer.
            if let Ok(parents) = read {
                self.offer.parents = parents;
            }
        }
        let ink = theme::palette(ui.ctx()).muted_foreground;
        let small = |text: String| RichText::new(text).size(12.0).color(ink);
        let nearest = self.offer.parents.nearest();
        let other = nearest.filter(|parent| parent.branch != self.base.trim());
        let mut focus = false;
        if let Some(parent) = other {
            let used = ui.horizontal_wrapped(|ui| {
                let (branch, number) = (&parent.branch, parent.number);
                ui.label(small(format!(
                    "PR #{number} is open for {branch}, which this branch builds on."
                )))
                .on_hover_text(&parent.title);
                controls::ghost_button(ui, true, "Use as base")
            });
            if used.inner.clicked() {
                // The button goes away. A keyboard on it goes on to what comes instead.
                focus = used.inner.has_focus();
                self.base = parent.branch.clone();
                ui.ctx().request_repaint();
            }
        }
        let above = self.above();
        let Some(parent) = self.offer.parents.of(self.base.trim()) else {
            return;
        };
        let (mut stacked, number) = (above.is_some(), parent.number);
        let why = if self.pushed.is_none() {
            "Source Control's Create PR can add it to a GitHub stack."
        } else if parent.covered {
            "Its stack already goes on above it, and GitHub adds only at the top."
        } else {
            "Creates a GitHub stack or extends the one it is in."
        };
        let possible = self.pushed.is_some() && !parent.covered;
        let label = format!("Stack this PR above #{number}");
        let tick = egui::Checkbox::new(&mut stacked, label);
        let tick = ui.add_enabled(possible, tick);
        tick.clone().on_hover_text(&parent.title);
        if focus {
            tick.request_focus();
        }
        ui.label(small(why.into()));
        if tick.changed() {
            self.offer.above = stacked.then_some(number);
        }
    }

    /// Whether to try once more to stack the pull request that was created without it.
    pub(in crate::pulls) fn stack_button(&self, ui: &mut Ui) -> bool {
        let Some(Pushed {
            open: Some(_),
            above: Some((parent, _)),
            ..
        }) = &self.pushed
        else {
            return false;
        };
        controls::ghost_button(ui, true, &format!("Stack it above #{parent}")).clicked()
    }
}
