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
    job: Option<Job<Vec<Use>>>,
    /// Each session's percent of one processor and bytes of memory.
    shown: Option<Vec<Use>>,
}

/// What one session uses: its id, percent of one processor, and bytes of memory.
type Use = (ruca_sessions::Uuid, f64, u64);

/// Orca's status bar segments that its menu shows and hides, by the key kept in the settings.
const SEGMENTS: [(&str, &str); 4] = [
    ("blame", "Git Blame"),
    ("ports", "Ports"),
    ("resources", "Resource Manager"),
    ("awake", "Keep computer awake"),
];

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
                Ok(report
                    .rows
                    .iter()
                    .map(|row| (row.root.session, row.cpu, row.memory))
                    .collect())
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
        // Orca's E′: on the shell frame, with no line above.
        egui::TopBottomPanel::bottom("status-bar")
            .frame(
                Frame::new()
                    .fill(p.frame())
                    .inner_margin(Margin::symmetric(14, 0)),
            )
            .show_separator_line(false)
            .exact_height(STATUS_BAR_HEIGHT)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Orca's menu of the bar: which segments it shows.
                // Opened by hand on a right click: sensing clicks itself, the bar would take them
                // from what lies under its edge.
                let bar = ui.interact(
                    ui.max_rect(),
                    ui.id().with("status-bar-menu"),
                    Sense::hover(),
                );
                let asked = ui.input(|i| i.pointer.secondary_clicked())
                    && ui.rect_contains_pointer(ui.max_rect());
                egui::Popup::menu(&bar)
                    .open_memory(asked.then_some(egui::SetOpenCommand::Bool(true)))
                    .at_pointer_fixed()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        let hidden = &mut self.settings.status_hidden;
                        for (key, label) in SEGMENTS {
                            let mut on = !hidden.iter().any(|k| k == key);
                            if ui.checkbox(&mut on, label).changed() {
                                hidden.retain(|k| k != key);
                                if !on {
                                    hidden.push(key.to_owned());
                                }
                            }
                        }
                        ui.separator();
                        if ui.button("Hide status bar").clicked() {
                            self.settings.status_bar = false;
                            ui.close();
                        }
                    });
                let shows = |key: &str| !self.settings.status_hidden.iter().any(|k| k == key);
                let (blame_on, ports_on, resources_on, awake_on) = (
                    shows("blame"),
                    shows("ports"),
                    shows("resources"),
                    shows("awake"),
                );
                let quiet = |text: String| {
                    Label::new(RichText::new(text).size(12.0).color(p.muted_foreground))
                        .selectable(false)
                };
                let mut open_commit = None;
                let mut open_ports = false;
                let mut end = None;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if cfg!(target_os = "macos") && awake_on {
                        self.awake_segment(ui);
                        ui.add_space(10.0);
                    }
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
                    // Orca's Git Blame segment: the line's commit, opened on a click.
                    if let Some(blame) = self.blame.answer.as_ref().filter(|_| blame_on) {
                        let text = ui.add(
                            Label::new(
                                RichText::new(blame.line(crate::blame::now()))
                                    .size(12.0)
                                    .color(p.muted_foreground),
                            )
                            .selectable(false)
                            .sense(Sense::click()),
                        );
                        let (mark, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                        icons::paint(ui.painter(), mark, Icon::History, p.muted_foreground);
                        let text = text.on_hover_ui(|ui| {
                            ui.label(
                                RichText::new(format!("Git blame: {}", blame.summary)).strong(),
                            );
                            crate::blame::card(ui, blame);
                            ui.label(RichText::new("Click to open the commit").size(11.5).weak());
                        });
                        if text.clicked() {
                            open_commit = Some(blame.commit.clone());
                        }
                        ui.add_space(10.0);
                    }
                    // Orca's Ports segment: what the workspace serves, as last read.
                    let listening = self
                        .workspace
                        .as_deref()
                        .map_or(0, |w| self.ports.live(w).len());
                    if ports_on && listening > 0 {
                        let ports = ui.add(
                            Label::new(
                                RichText::new(format!("Ports {listening}"))
                                    .size(12.0)
                                    .color(p.muted_foreground),
                            )
                            .selectable(false)
                            .sense(Sense::click()),
                        );
                        if ports.on_hover_text("Ports").clicked() {
                            open_ports = true;
                        }
                        ui.add_space(10.0);
                    }
                    if self
                        .workspace
                        .as_ref()
                        .is_some_and(|w| self.has_sessions(w))
                    {
                        if let Some(rows) = self.usage.shown.as_ref().filter(|_| resources_on) {
                            let cpu: f64 = rows.iter().map(|r| r.1).sum();
                            let memory: u64 = rows.iter().map(|r| r.2).sum();
                            let figures = format!("CPU {cpu:.0}% · {}", megabytes(memory));
                            let segment = ui
                                .add(
                                    Label::new(
                                        RichText::new(figures).size(12.0).color(p.muted_foreground),
                                    )
                                    .selectable(false)
                                    .sense(Sense::click()),
                                )
                                .on_hover_text("Resource Manager");
                            // Orca's Resource Manager: each session, with End.
                            egui::Popup::menu(&segment)
                                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                .show(|ui| {
                                    ui.set_min_width(280.0);
                                    ui.label(RichText::new("Resource Manager").strong());
                                    for (session, cpu, memory) in rows {
                                        let name = self
                                            .benches
                                            .values()
                                            .flat_map(|tabs| tabs.terminals())
                                            .flat_map(|split| split.leaves())
                                            .find(|t| t.id() == *session)
                                            .map_or_else(
                                                || session.to_string()[..8].to_owned(),
                                                |t| t.label().to_owned(),
                                            );
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(name).size(12.5));
                                            ui.label(
                                                RichText::new(format!(
                                                    "{cpu:.0}% · {}",
                                                    megabytes(*memory)
                                                ))
                                                .size(12.0)
                                                .color(p.muted_foreground),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ui.small_button("End").clicked() {
                                                        end = Some(*session);
                                                    }
                                                },
                                            );
                                        });
                                    }
                                });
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
                if let (Some(commit), Some(workspace)) = (open_commit, self.workspace.clone()) {
                    let history = crate::history::History::open_at(&workspace, &commit, ui.ctx());
                    self.graphs.insert(workspace.clone(), history);
                    self.benches
                        .entry(workspace)
                        .or_default()
                        .reveal(Tab::Graph);
                }
                if open_ports {
                    self.activity = crate::right_sidebar::Activity::Ports;
                    self.right_sidebar_open = true;
                }
                if let Some(session) = end {
                    let found = self
                        .benches
                        .values()
                        .flat_map(|tabs| tabs.terminals())
                        .flat_map(|split| split.leaves())
                        .find(|t| t.id() == session);
                    if let Some(Err(e)) = found.map(|t| t.stop()) {
                        self.error = Some(e.to_string());
                    }
                }
            });
    }
}

/// Orca's keep-awake modes with their words.
const AWAKE: [(&str, &str, &str); 3] = [
    ("on", "On", "Keep this computer awake continuously"),
    ("auto", "Agent", "Stay awake while an agent is working"),
    ("off", "Off", "Allow normal system sleep behavior"),
];

impl Desktop {
    /// Orca's coffee cup: the keep-awake mode, and the system sleep held off when it asks.
    fn awake_segment(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let working = self.benches.values().any(|tabs| {
            tabs.terminals()
                .any(|split| split.leaves().iter().any(|terminal| terminal.working))
        });
        let mode = self.settings.keep_awake.clone();
        let wanted = mode == "on" || (mode == "auto" && working);
        self.hold_awake(wanted);
        let tooltip = match (mode.as_str(), wanted) {
            ("on", _) => "Keep computer awake: On",
            ("auto", true) => "Keep computer awake: Active",
            ("auto", false) => "Keep computer awake: Idle",
            _ => "Keep computer awake: Off",
        };
        let (rect, response) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tooltip));
        let ink = if wanted || response.hovered() {
            p.foreground
        } else {
            p.muted_foreground
        };
        icons::paint(
            ui.painter(),
            egui::Rect::from_center_size(rect.center(), egui::vec2(13.0, 13.0)),
            Icon::Coffee,
            ink,
        );
        let response = response.on_hover_text(tooltip);
        egui::Popup::menu(&response).show(|ui| {
            ui.set_min_width(256.0);
            ui.label(RichText::new("Keep computer awake").strong());
            // Orca's radio rows: the mode, and what it does under it.
            for (id, label, about) in AWAKE {
                let on = self.settings.keep_awake == id;
                if ui.radio(on, label).clicked() {
                    self.settings.keep_awake = id.to_owned();
                }
                ui.label(RichText::new(about).size(11.0).color(p.muted_foreground));
            }
        });
    }

    /// Holds system sleep off with macOS's caffeinate while `wanted`, and lets it go after.
    fn hold_awake(&mut self, wanted: bool) {
        // A test never holds the machine awake.
        if cfg!(test) || !cfg!(target_os = "macos") {
            return;
        }
        match (&mut self.awake, wanted) {
            (None, true) => {
                // Bound to this process, so the hold ends with the app even if it is killed.
                self.awake = std::process::Command::new("/usr/bin/caffeinate")
                    .args(["-i", "-s", "-w", &std::process::id().to_string()])
                    .spawn()
                    .ok();
            }
            (Some(child), false) => {
                let _ = child.kill();
                let _ = child.wait();
                self.awake = None;
            }
            _ => {}
        }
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
