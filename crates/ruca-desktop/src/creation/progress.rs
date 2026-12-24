use crate::{controls, egui, theme};
use ruca_workspace::lineage::Checkout;
use std::{
    io,
    sync::{Arc, Mutex},
};

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    #[default]
    Preparing,
    Fetching,
    CheckingOut,
    Saving,
    Updating,
    Opening,
}

impl Phase {
    fn label(self) -> &'static str {
        match self {
            Self::Preparing => "Preparing workspace",
            Self::Fetching => "Fetching base",
            Self::CheckingOut => "Checking out branch",
            Self::Saving => "Saving workspace details",
            Self::Updating => "Checking local base",
            Self::Opening => "Opening workspace",
        }
    }

    fn before_checkout(self) -> bool {
        matches!(self, Self::Preparing | Self::Fetching)
    }
}

#[derive(Default)]
struct State {
    phase: Phase,
    cancelled: bool,
    checkout: Option<Checkout>,
}

#[derive(Clone, Default)]
pub(crate) struct Progress(Arc<Mutex<State>>);

impl Progress {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Transition to CheckingOut and decide whether to cancel under one
    /// lock. Once Git starts, never remove its branch or partial files.
    pub(super) fn begin(&self, phase: Phase, ctx: &egui::Context) -> io::Result<()> {
        let mut state = self.state();
        if state.cancelled && state.phase.before_checkout() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Workspace creation cancelled.",
            ));
        }
        state.phase = phase;
        drop(state);
        ctx.request_repaint();
        Ok(())
    }

    pub(super) fn created(&self, checkout: Checkout) {
        self.state().checkout = Some(checkout);
    }

    pub(super) fn checkout(&self) -> Option<Checkout> {
        self.state().checkout.clone()
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.state().cancelled
    }

    pub(super) fn before_checkout(&self) -> bool {
        self.state().phase.before_checkout()
    }

    pub(super) fn cancel(&self) {
        self.state().cancelled = true;
    }

    pub(crate) fn cancel_button(&self, ui: &mut egui::Ui, compact: bool) {
        let before = self.before_checkout();
        let label = if before {
            "Cancel creation"
        } else {
            "Cancel launch"
        };
        let hint = if before {
            "Cancel before Git starts creating the worktree."
        } else {
            "Let Git finish and keep the checkout. Skip setup and agent launch."
        };
        let clicked = if compact {
            controls::small_icon_button_tip(ui, crate::icons::Icon::Close, label, hint).clicked()
        } else {
            controls::ghost_button(ui, true, label)
                .on_hover_text(hint)
                .clicked()
        };
        if clicked {
            self.cancel();
        }
    }

    pub(super) fn header(&self, ui: &mut egui::Ui, branch: &str) {
        let (phase, cancelled) = {
            let state = self.state();
            (state.phase, state.cancelled)
        };
        let label = if cancelled && phase.before_checkout() {
            "Cancelling creation…"
        } else if cancelled {
            "Finishing checkout without launching…"
        } else {
            phase.label()
        };
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(14.));
            let width = (ui.available_width() - if cancelled { 0. } else { 142. }).max(40.);
            ui.add_sized(
                [width, 26.],
                egui::Label::new(egui::RichText::new(format!("{label} · {branch}")).size(13.))
                    .truncate(),
            )
            .on_hover_text(branch);
            if !cancelled {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.cancel_button(ui, false)
                });
            }
        });
        let p = theme::palette(ui.ctx());
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 2.), egui::Sense::hover());
        ui.painter().rect_filled(rect, 1, p.wash(0.08));
        let fraction = match phase {
            Phase::Preparing => 0.08,
            Phase::Fetching => 0.2,
            Phase::CheckingOut => 0.45,
            Phase::Saving => 0.7,
            Phase::Updating => 0.86,
            Phase::Opening => 1.,
        };
        ui.painter().rect_filled(
            rect.with_max_x(rect.left() + rect.width() * fraction),
            1,
            if cancelled {
                p.muted_foreground
            } else {
                p.primary
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_a_fetch_prevents_checkout_and_cancelling_an_add_only_stops_the_launch() {
        let ctx = egui::Context::default();
        let progress = Progress::default();
        progress.begin(Phase::Fetching, &ctx).unwrap();
        progress.cancel();
        assert_eq!(
            progress.begin(Phase::CheckingOut, &ctx).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert!(progress.before_checkout());
        let progress = Progress::default();
        progress.begin(Phase::CheckingOut, &ctx).unwrap();
        progress.cancel();
        progress.begin(Phase::Saving, &ctx).unwrap();
        assert!(!progress.before_checkout() && progress.cancelled());
    }
}
