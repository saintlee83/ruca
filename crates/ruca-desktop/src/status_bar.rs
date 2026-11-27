//! The status bar: where the open workspace lives and what is still unsaved.

use crate::Desktop;
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::tabs::Tab;
use crate::theme::{self, STATUS_BAR_HEIGHT};
use eframe::egui::{self, Align, Frame, Label, Layout, Margin, RichText, Sense, vec2};
use std::path::Path;
use std::time::{Duration, Instant};

/// How often the sessions' processes are measured.
const MEASURE_EVERY: Duration = Duration::from_secs(5);

/// What the open workspace's terminal sessions use, measured now and then while any runs.
#[derive(Default)]
pub struct Usage {
    asked: Option<Instant>,
    job: Option<Job<(f64, u64)>>,
    /// Percent of one processor and bytes of memory, summed over the sessions.
    shown: Option<(f64, u64)>,
}

fn megabytes(bytes: u64) -> String {
    match bytes / (1024 * 1024) {
        mb if mb >= 1024 => format!("{:.1} GB", mb as f64 / 1024.0),
        mb => format!("{mb} MB"),
    }
}

impl Usage {
    fn follow(&mut self, ctx: &egui::Context, profile: &Path, workspace: Option<&Path>) {
        if let Some(result) = self.job.as_ref().and_then(|job| job.poll()) {
            self.job = None;
            // A measurement that fails only leaves the bar without the figures.
            self.shown = result.ok();
        }
        let Some(workspace) = workspace else {
            self.shown = None;
            return;
        };
        let due = self.asked.is_none_or(|at| at.elapsed() >= MEASURE_EVERY);
        if self.job.is_none() && due {
            self.asked = Some(Instant::now());
            let (profile, workspace) = (profile.to_owned(), workspace.to_owned());
            self.job = Some(Job::start(ctx, move || {
                let directory = ruca_sessions::control::open_directory(&workspace)?;
                let scope = [(workspace.as_path(), &directory)];
                let report = ruca_sessions::resources::measure(&profile, &scope, false)?;
                let sum = |(cpu, memory), row: &ruca_sessions::resources::Measured| {
                    (cpu + row.cpu, memory + row.memory)
                };
                Ok(report.rows.iter().fold((0.0, 0), sum))
            }));
        }
    }
}

impl Desktop {
    pub(crate) fn status_bar(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        let running = self.workspace.as_deref().filter(|_| self.sessions_live);
        self.usage.follow(ctx, self.store.profile_dir(), running);
        // The line the cursor rests on, while its file is the tab in front.
        let line = match (&self.workspace, self.front_tab(), &self.caret) {
            (Some(workspace), Some(Tab::File(path)), Some((file, line))) if path == file => {
                Some((workspace.clone(), file.clone(), *line))
            }
            _ => None,
        };
        let at = line.as_ref().map(|(.., line)| *line);
        self.blame.follow(ctx, line.filter(|_| self.is_git()));
        egui::TopBottomPanel::bottom("status-bar")
            .frame(
                Frame::new()
                    .fill(p.card)
                    .inner_margin(Margin::symmetric(12, 0)),
            )
            .exact_height(STATUS_BAR_HEIGHT)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let quiet = |text: String| {
                    Label::new(RichText::new(text).size(12.0).color(p.muted_foreground))
                        .selectable(false)
                };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let unsaved = self
                        .explorer
                        .iter()
                        .flat_map(|e| &e.documents)
                        .filter(|d| d.dirty())
                        .count();
                    if unsaved > 0 {
                        ui.add(quiet(format!("{unsaved} unsaved")));
                        ui.add_space(10.0);
                    }
                    if let Some(line) = at {
                        ui.add(quiet(format!("Ln {line}")));
                        ui.add_space(10.0);
                    }
                    if let Some(blame) = &self.blame.answer {
                        ui.add(quiet(blame.clone()));
                        ui.add_space(10.0);
                    }
                    if self
                        .workspace
                        .as_ref()
                        .is_some_and(|w| self.has_sessions(w))
                    {
                        if let Some((cpu, memory)) = self.usage.shown {
                            let figures = format!("CPU {cpu:.0}% · {}", megabytes(memory));
                            ui.add(quiet(figures))
                                .on_hover_text("What this workspace's terminal sessions use");
                            ui.add_space(10.0);
                        }
                        ui.add(quiet("Session attached".into()));
                        let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                        ui.painter()
                            .circle_filled(dot.center(), 3.0, p.status_success);
                        ui.add_space(10.0);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let Some(path) = &self.workspace else {
                            ui.add(quiet("No workspace".into()));
                            return;
                        };
                        let branch = self
                            .workspaces
                            .iter()
                            .find(|w| &w.path == path)
                            .and_then(|w| w.branch.as_deref());
                        if let Some(branch) = branch {
                            let (icon, _) =
                                ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                            icons::paint(ui.painter(), icon, Icon::GitBranch, p.muted_foreground);
                            ui.add(
                                Label::new(RichText::new(branch).size(12.0).color(p.foreground))
                                    .selectable(false),
                            );
                            ui.add_space(10.0);
                        }
                        ui.add(
                            Label::new(
                                RichText::new(path.display().to_string())
                                    .font(theme::mono(11.0))
                                    .color(p.muted_foreground),
                            )
                            .truncate(),
                        );
                    });
                });
            });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn memory_reads_in_megabytes_until_it_takes_gigabytes() {
        assert_eq!(super::megabytes(0), "0 MB");
        assert_eq!(super::megabytes(412 * 1024 * 1024 + 5), "412 MB");
        assert_eq!(super::megabytes(1536 * 1024 * 1024), "1.5 GB");
    }
}
