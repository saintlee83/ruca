use crate::{controls, egui, theme};
use ruca_workspace::{CloneProgress, index::remote::Online, lineage::Checkout};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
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
    /// How far Git is with the files.
    files: Option<CloneProgress>,
    /// The most of them, as Git counts each of its phases from the start.
    reached: u8,
    /// The checkout stays from now on: all files are there, or its workspace is open.
    kept: bool,
    cancelled: bool,
    /// What waits for a server now.
    server: Option<Arc<Online>>,
    checkout: Option<Checkout>,
}

impl State {
    /// Whether Cancel leaves nothing of the workspace.
    fn can_undo(&self) -> bool {
        self.phase.before_checkout() || self.phase == Phase::CheckingOut && !self.kept
    }

    fn cancel(&mut self) {
        self.cancelled = true;
        if let Some(server) = &self.server {
            server.stop();
        }
    }
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Workspace creation cancelled.")
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Stops Git while it writes the files.
    stop: AtomicBool,
}

#[derive(Clone, Default)]
pub(crate) struct Progress(Arc<Shared>);

impl Progress {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        let state = &self.0.state;
        state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Transition to CheckingOut and decide whether to cancel under one
    /// lock.
    pub(super) fn begin(&self, phase: Phase, ctx: &egui::Context) -> io::Result<()> {
        let mut state = self.state();
        if state.cancelled && state.phase.before_checkout() {
            return Err(cancelled());
        }
        state.phase = phase;
        state.server = None;
        drop(state);
        ctx.request_repaint();
        Ok(())
    }

    /// Before a server is asked, so that Cancel ends the waiting for it.
    pub(super) fn asking(&self, server: &Arc<Online>) -> io::Result<()> {
        let mut state = self.state();
        if state.cancelled {
            return Err(cancelled());
        }
        state.server = Some(server.clone());
        Ok(())
    }

    /// Runs `make`, which creates the worktree, and shows how far its files are.
    pub(super) fn watching<T>(
        &self,
        ctx: &egui::Context,
        make: impl FnOnce(&ruca_workspace::Watch<'_>) -> T,
    ) -> T {
        make(&ruca_workspace::Watch {
            stop: &self.0.stop,
            progress: &|files| {
                let mut state = self.state();
                state.reached = state.reached.max(files.percent);
                state.files = Some(files);
                drop(state);
                ctx.request_repaint();
            },
            written: &|| {
                self.keep();
                ctx.request_repaint();
            },
        })
    }

    /// From now on Cancel only skips the launch.
    pub(super) fn keep(&self) {
        self.state().kept = true;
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

    pub(crate) fn before_checkout(&self) -> bool {
        self.state().phase.before_checkout()
    }

    /// Nothing is launched, and no server is waited for. A checkout that Git has begun goes on.
    pub(super) fn cancel(&self) {
        self.state().cancel();
    }

    /// [`Self::cancel`], and nothing of the workspace stays while that can still be had.
    fn undo(&self) {
        let mut state = self.state();
        state.cancel();
        if state.can_undo() {
            self.0.stop.store(true, Ordering::Relaxed);
        }
    }

    fn undoing(&self) -> bool {
        self.0.stop.load(Ordering::Relaxed)
    }

    /// Tells it from every other one there is.
    pub(crate) fn id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    /// With a `branch` its name says which one it is for.
    pub(crate) fn cancel_button(&self, ui: &mut egui::Ui, compact: bool, branch: Option<&str>) {
        let undo = self.state().can_undo();
        let label = if undo {
            "Cancel creation"
        } else {
            "Cancel launch"
        };
        let hint = if undo {
            "Stop, and keep no files and no new branch."
        } else {
            "Let Git finish and keep the checkout. Skip setup and agent launch."
        };
        let button = if compact {
            controls::small_icon_button_tip(ui, crate::icons::Icon::Close, label, hint)
        } else {
            controls::ghost_button(ui, true, label).on_hover_text(hint)
        };
        if let Some(branch) = branch {
            let name = format!("{label} · {branch}");
            button.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name.clone())
            });
        }
        if button.clicked() {
            self.undo();
        }
    }

    pub(super) fn header(&self, ui: &mut egui::Ui, branch: &str, several: bool) {
        let (phase, cancelled, undo, files, reached) = {
            let state = self.state();
            let files = state.files.filter(|_| state.phase == Phase::CheckingOut);
            let undo = state.can_undo();
            (state.phase, state.cancelled, undo, files, state.reached)
        };
        let label = if cancelled && undo && (phase.before_checkout() || self.undoing()) {
            "Cancelling creation…".to_owned()
        } else if cancelled {
            "Finishing checkout without launching…".to_owned()
        } else {
            match files {
                Some(files) => format!("{} {}%", files.phase, files.percent),
                None => phase.label().to_owned(),
            }
        };
        ui.horizontal(|ui| {
            ui.add(crate::motion::Spinner::new().size(14.));
            let width = (ui.available_width() - if cancelled { 0. } else { 142. }).max(40.);
            ui.add_sized(
                [width, 26.],
                egui::Label::new(egui::RichText::new(format!("{label} · {branch}")).size(13.))
                    .truncate(),
            )
            .on_hover_text(branch);
            if !cancelled {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.cancel_button(ui, false, several.then_some(branch))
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
            Phase::CheckingOut => 0.25 + f32::from(reached) * 0.0045,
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
    fn cancelling_a_fetch_prevents_checkout_and_closing_during_an_add_only_stops_the_launch() {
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
        assert!(!progress.before_checkout() && progress.cancelled() && !progress.undoing());
    }

    #[test]
    fn cancel_ends_the_waiting_for_a_server_and_lets_no_other_begin() {
        let ctx = egui::Context::default();
        for cancel in [Progress::cancel, Progress::undo] {
            let (progress, first, next) = (Progress::default(), Arc::default(), Arc::default());
            progress.begin(Phase::Fetching, &ctx).unwrap();
            progress.asking(&first).unwrap();
            assert!(!first.stopped());
            cancel(&progress);
            assert!(first.stopped());
            assert_eq!(
                progress.asking(&next).unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
        }
        // What was fetched is there for others too.
        let (progress, done) = (Progress::default(), Arc::default());
        progress.asking(&done).unwrap();
        progress.begin(Phase::CheckingOut, &ctx).unwrap();
        progress.undo();
        assert!(!done.stopped());
    }

    #[test]
    fn git_is_stopped_only_while_it_writes_the_files() {
        let ctx = egui::Context::default();
        let progress = Progress::default();
        progress.begin(Phase::CheckingOut, &ctx).unwrap();
        progress.watching(&ctx, |watch| {
            (watch.written)();
            progress.undo();
            assert!(!watch.stop.load(Ordering::Relaxed));
        });
        assert!(progress.cancelled());
        let progress = Progress::default();
        progress.begin(Phase::CheckingOut, &ctx).unwrap();
        progress.watching(&ctx, |watch| {
            progress.undo();
            assert!(watch.stop.load(Ordering::Relaxed));
        });
    }

    #[test]
    fn the_bar_does_not_go_back_when_git_begins_another_phase() {
        let ctx = egui::Context::default();
        let progress = Progress::default();
        progress.watching(&ctx, |watch| {
            for (phase, percent) in [("Updating files", 100), ("Filtering content", 3)] {
                (watch.progress)(CloneProgress { phase, percent });
            }
        });
        let state = progress.state();
        assert_eq!((state.files.unwrap().percent, state.reached), (3, 100));
    }
}
