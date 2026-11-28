//! The right sidebar's checks panel: the checks of the pull request that offers the branch
//! checked out in the open workspace.

use crate::Desktop;
use crate::controls::{self, RowFill};
use crate::icons::Icon;
use crate::job::Job;
use crate::theme;
use eframe::egui::{self, Align, Frame, Layout, Margin, RichText, Ui};
use ruca_workspace::github::checks;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often the checks are read again while the panel is open: they change as they run.
const EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Checks {
    /// The workspace and the pull request the report was read for, and when.
    read: Option<(PathBuf, u64, Instant)>,
    job: Option<Job<checks::Report>>,
    report: Option<checks::Report>,
    error: Option<String>,
}

impl Desktop {
    pub(crate) fn checks_panel(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let refresh = controls::bar(ui, 28.0, 12.0, p.sidebar, |ui| {
            controls::category(ui, "Checks");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                controls::small_icon_button(ui, Icon::Refresh, "Refresh checks").clicked()
            })
            .inner
        });
        // The pull request that offers the branch checked out here, as the cards know it.
        let open = self.workspaces.iter().find(|w| w.path == workspace);
        let branch = open.and_then(|w| w.branch.as_deref());
        let project = self.project.as_ref();
        let listing = project.and_then(|project| self.listings.get(&project.path));
        let pull = listing.and_then(|listing| crate::sidebar::pull_for(&listing.pulls, branch));
        let Some((number, title)) = pull.map(|pull| (pull.number, pull.title.clone())) else {
            self.checks = Checks::default();
            controls::empty_state(ui, "No open pull request offers this branch.");
            return;
        };
        let checks = &mut self.checks;
        if let Some(job) = &checks.job
            && let Some(result) = job.poll()
        {
            checks.job = None;
            match result {
                Ok(report) => {
                    checks.report = Some(report);
                    checks.error = None;
                }
                Err(e) => checks.error = Some(e.to_string()),
            }
        }
        // Another workspace's checks, or another pull request's, are not these: what was
        // read for them goes, and so does a reading still under way.
        let current = checks
            .read
            .as_ref()
            .is_some_and(|(root, read, _)| *root == workspace && *read == number);
        if !current {
            (checks.report, checks.error, checks.job) = (None, None, None);
        }
        let due = checks
            .read
            .as_ref()
            .is_none_or(|(.., at)| at.elapsed() >= EVERY);
        if checks.job.is_none() && (refresh || due || !current) {
            checks.read = Some((workspace.clone(), number, Instant::now()));
            checks.job = Some(Job::start(ui.ctx(), move || {
                checks::read(&workspace, number, None)
            }));
        }
        ui.ctx().request_repaint_after(EVERY);
        Frame::new()
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.label(RichText::new(format!("#{number} {title}")).size(13.0));
                match (&checks.report, &checks.error) {
                    (_, Some(error)) => drop(ui.colored_label(p.destructive, error)),
                    (Some(report), _) => {
                        let failed = report.summary.failed > 0;
                        let color = if failed {
                            p.destructive
                        } else {
                            p.muted_foreground
                        };
                        let summary = crate::pulls::summarize(&report.summary);
                        ui.label(RichText::new(summary).size(12.5).color(color));
                    }
                    (None, None) => drop(ui.spinner()),
                }
            });
        let Some(report) = &checks.report else {
            return;
        };
        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        let page = egui::ScrollArea::vertical()
            .id_salt("checks-panel")
            .auto_shrink([false, false])
            .show(ui, |ui| crate::pulls::check_rows(ui, report, fill))
            .inner;
        if let Some(url) = page
            && let Err(e) = self.browser.open(&url, ui.ctx())
        {
            self.error = Some(e.to_string());
        }
    }
}
