//! Quit Completely is different from a normal quit: its confirmation names the
//! terminal sessions of this profile. A chat turn has a worker too, but is not a PTY.
use crate::{Desktop, Navigation, controls, egui, job::Job, toast};
use ruca_sessions::{State, Store, Uuid};
use std::{
    io,
    path::PathBuf,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Terminal {
    id: Uuid,
    born: u64,
    cwd: PathBuf,
    name: String,
}

fn running(store: &Store) -> io::Result<Vec<Terminal>> {
    let mut found = Vec::new();
    for (info, _) in store.list_for_desktop(|_| false)? {
        if info.unread() && matches!(info.state, State::Running | State::Lost) {
            return Err(io::Error::other(format!(
                "Session {} could not be checked.",
                info.id
            )));
        }
        if info.state == State::Starting {
            return Err(io::Error::other(
                "A session is starting. Wait for it to open and try again.",
            ));
        }
        if info.state != State::Running || !store.open(info.id)?.is_terminal()? {
            continue;
        }
        found.push(Terminal {
            id: info.id,
            born: info.created_ms,
            cwd: info.cwd,
            name: ruca_workspace::redact::shown(&info.title),
        });
    }
    Ok(found)
}

fn summary(terminals: &[Terminal]) -> String {
    use std::fmt::Write;
    if terminals.is_empty() {
        return "No terminal sessions are running in this profile.".to_owned();
    }
    let mut text = "Programs in these terminals will stop. Unsaved work in them may be lost. Their saved output stays on this computer. A normal quit leaves them running.".to_owned();
    for t in terminals {
        let name = t.name.replace(char::is_control, " ");
        let path = t.cwd.display().to_string().escape_debug().to_string();
        let _ = write!(text, "\n\n{name} · {}\n{path}", t.id);
    }
    text
}

fn stop(store: &Store, reviewed: &[Terminal], deadline: Instant) -> io::Result<()> {
    // Check again after Save / Discard / Cancel. New sessions need their own confirmation.
    let current = running(store)?;
    if current.iter().any(|t| !reviewed.contains(t)) {
        return Err(io::Error::other(
            "The terminal list changed. Review it again.",
        ));
    }
    let mut failed = Vec::new();
    let mut waiting = Vec::new();
    for t in current {
        let tell = || {
            let s = store.open(t.id)?;
            let info = s.info()?;
            if info.created_ms != t.born || info.cwd != t.cwd || !s.is_terminal()? {
                return Err(io::Error::other("The terminal changed."));
            }
            if Instant::now() >= deadline {
                return Err(timed_out());
            }
            s.stop()?;
            Ok(s)
        };
        match tell() {
            Ok(s) => waiting.push(s),
            Err(e) => failed.push(format!("{}: {e}", t.id)),
        }
    }
    for s in waiting {
        if let Err(e) = s.wait_stopped(deadline) {
            failed.push(format!("{}: {e}", s.id()));
        }
    }
    if !failed.is_empty() {
        return Err(io::Error::other(failed.join("\n")));
    }
    if !running(store)?.is_empty() {
        return Err(io::Error::other(
            "A terminal is still running. Review it again.",
        ));
    }
    Ok(())
}

fn timed_out() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "Timed out waiting for the terminal workers.",
    )
}

#[derive(Default)]
pub(super) enum QuitAll {
    #[default]
    Idle,
    Reading(Job<Vec<Terminal>>),
    Review(Vec<Terminal>),
    Stopping(Job<()>, Instant),
    /// Hold new launches through the final native close event.
    Leaving,
}

impl QuitAll {
    pub(super) fn open(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

impl Desktop {
    pub(super) fn review_terminals_to_stop(&mut self, ctx: &egui::Context) {
        let store = self.sessions.clone();
        self.quit_all = QuitAll::Reading(Job::on(ctx, self.store.profile_dir(), move || {
            running(&store)
        }));
    }

    /// Only called by navigation, after the user has dealt with edits and drafts.
    pub(super) fn stop_and_quit(&mut self, ctx: &egui::Context, terminals: Vec<Terminal>) {
        let store = self.sessions.clone();
        store.closing().store(true, Ordering::Relaxed);
        let until = Instant::now() + Duration::from_secs(30);
        self.quit_all = QuitAll::Stopping(
            Job::on(ctx, self.store.profile_dir(), move || {
                stop(&store, &terminals, until)
            }),
            until,
        );
    }

    /// While reviewing or stopping, don't let a concurrent close skip the result.
    pub(super) fn quit_all_frame(&mut self, ctx: &egui::Context) -> bool {
        use QuitAll::*;
        if !self.quit_all.open() {
            return false;
        }
        let requested = ctx.input(|i| i.viewport().close_requested());
        if matches!(self.quit_all, Leaving) {
            // A new save error or an edit can still have cancelled the quit.
            if !requested && self.next.is_none() && ctx.current_pass_index() == 0 {
                self.quit_all = Idle;
                self.sessions.closing().store(false, Ordering::Relaxed);
            }
            return false;
        }
        if requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        let mut cancel = false;
        let pending = matches!(self.quit_all, Stopping(..));
        let progress = |label: &str| {
            let modal = egui::Modal::new("quit-all-progress".into())
                .frame(controls::dialog_frame(ctx))
                .show(ctx, |ui| {
                    controls::dialog_width(ui, 356.);
                    ui.horizontal_wrapped(|ui| {
                        ui.add(crate::motion::Spinner::new().size(14.));
                        ui.label(label);
                    });
                    if !pending && controls::ghost_button(ui, true, "Cancel").clicked() {
                        ui.close();
                    }
                });
            !pending && modal.should_close()
        };
        match &self.quit_all {
            Idle | Leaving => unreachable!(),
            Reading(job) => match job.poll() {
                Some(Ok(terminals)) => self.quit_all = Review(terminals),
                Some(Err(e)) => {
                    toast::warning(
                        ctx,
                        format!("Couldn’t check all terminal sessions. Ruca stayed open. {e}"),
                    );
                    cancel = true;
                }
                None => {
                    if !progress("Checking terminal sessions…") {
                        return true;
                    }
                    cancel = true;
                }
            },
            Review(terminals) => {
                match controls::confirm_always(
                    ctx,
                    "quit-all",
                    "Stop all terminal sessions and quit Ruca?",
                    &summary(terminals),
                    "Stop & Quit",
                ) {
                    None => return true,
                    Some(controls::Answer::Cancel) => cancel = true,
                    Some(controls::Answer::Confirm { .. }) => {
                        self.next = Some(Navigation::QuitAll(terminals.clone()));
                        self.quit_all = Idle;
                    }
                }
            }
            Stopping(job, until) => {
                let Some(result) = job
                    .poll()
                    .or_else(|| (Instant::now() >= *until).then(|| Err(timed_out())))
                else {
                    ctx.request_repaint_after(until.saturating_duration_since(Instant::now()));
                    progress("Stopping terminal sessions, then quitting…");
                    return true;
                };
                match result {
                    Ok(()) => {
                        self.quit_all = Leaving;
                        self.next = Some(Navigation::Quit);
                        // Finish on this frame unless it already cancelled
                        // a close request while waiting for the worker.
                        if requested {
                            ctx.request_repaint();
                        }
                        return requested;
                    }
                    Err(e) => {
                        self.quit_all = Idle;
                        self.sessions.closing().store(false, Ordering::Relaxed);
                        toast::warning(
                            ctx,
                            format!(
                                "Couldn’t stop every terminal session, so Ruca stayed open. {e}"
                            ),
                        );
                        self.next = None;
                    }
                }
            }
        }
        if cancel {
            self.quit_all = Idle;
        }
        ctx.request_repaint();
        true
    }
}

#[cfg(test)]
mod tests;
