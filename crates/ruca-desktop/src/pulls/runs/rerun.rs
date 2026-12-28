//! Rerunning the GitHub Actions runs of the open pull request. The request lives in the
//! window's memory, because a refresh or navigation replaces the page while it is on its way.

use super::EVERY;
use crate::{controls, job::Job, theme, toast};
use eframe::egui::{self, Ui};
use ruca_workspace::github::{
    checks::{Report, Runner},
    pull_details::{Header, Revision},
};
#[cfg(test)]
use std::io;
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
};

#[cfg(test)]
type Sender = Arc<dyn Fn(&Revision, bool) -> io::Result<usize> + Send + Sync>;

#[derive(Default)]
pub(super) struct Rerun {
    pending: Option<Job<usize>>,
    accepted: Option<Instant>,
    /// Why the last request did not start every run. It stays while the checks are read again.
    notice: Option<String>,
    #[cfg(test)]
    sender: Option<Sender>,
}

/// The state of one head. An answer can only reach the pull request and head it was sent for.
pub(super) fn state(ctx: &egui::Context, path: &Path, rev: &Revision) -> Arc<Mutex<Rerun>> {
    let id = egui::Id::new(("pr-rerun", path, &rev.repo, rev.number, &rev.head));
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Rerun>>>(id).clone())
}

impl Rerun {
    /// True once after each request, whatever its outcome: the checks must be read again.
    pub fn finished(&mut self) -> bool {
        let Some(result) = self.pending.as_ref().and_then(Job::poll) else {
            return false;
        };
        self.pending = None;
        match result {
            Ok(_) => self.accepted = Some(Instant::now()),
            Err(error) => self.notice = Some(error.to_string()),
        }
        true
    }

    /// GitHub can still list the finished attempt just after it accepts a rerun.
    pub fn recent(&self) -> bool {
        self.accepted.is_some_and(|at| at.elapsed() < 2 * EVERY)
    }

    pub fn show_notice(&self, ui: &mut Ui) {
        if let Some(notice) = &self.notice {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(14, 8))
                .show(ui, |ui| {
                    ui.colored_label(theme::palette(ui.ctx()).destructive, notice)
                });
        }
    }

    pub fn buttons(&mut self, ui: &mut Ui, path: &Path, header: &Header, report: &Report) {
        if self.pending.is_some() {
            crate::motion::spinner(ui);
            ui.weak("Requesting reruns…");
            return;
        }
        let running = report.checks.iter().any(|c| c.status != "completed");
        if self.recent() && !running {
            ui.weak("Rerun requested. Waiting for GitHub to list the new attempt…");
            return;
        }
        let actions = report
            .checks
            .iter()
            .filter(|c| c.runner != Runner::Other)
            .count();
        for (failed_only, label, hint) in [
            (
                true,
                "Rerun unsuccessful",
                "Rerun the failed, cancelled and timed out jobs of finished GitHub Actions runs.",
            ),
            (
                false,
                "Rerun all checks",
                "Rerun every finished GitHub Actions run.",
            ),
        ] {
            if report.can_rerun(failed_only)
                && controls::ghost_button(ui, true, label)
                    .on_hover_text(hint)
                    .clicked()
            {
                self.send(ui.ctx(), path, header, failed_only);
                return;
            }
        }
        if actions < report.checks.len() {
            ui.weak("Only GitHub Actions jobs can be rerun here.");
        }
    }

    fn send(&mut self, ctx: &egui::Context, path: &Path, header: &Header, failed_only: bool) {
        self.notice = None;
        self.accepted = None;
        let (path, worker) = (path.to_owned(), ctx.clone());
        let (rev, access) = (header.revision.clone(), header.access.clone());
        #[cfg(test)]
        let sender = self.sender.clone();
        self.pending = Some(Job::start(ctx, move || {
            #[cfg(not(test))]
            let result = rev.rerun(&path, access.as_ref(), failed_only);
            #[cfg(test)]
            let result = {
                let _ = (path, access);
                sender.expect("a test must not reach GitHub")(&rev, failed_only)
            };
            // Reported from here because the user may have left this page.
            let name = format!("{} #{}", rev.repo, rev.number);
            toast::info(
                &worker,
                match &result {
                    Ok(1) => format!("Check rerun requested for {name}"),
                    Ok(_) => format!("Check reruns requested for {name}"),
                    Err(_) => format!("Not every check rerun for {name} was confirmed"),
                },
            );
            result
        }));
    }
}

#[cfg(test)]
mod tests;
