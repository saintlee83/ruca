//! The status bar: where the open workspace lives and what is still unsaved.

use crate::Desktop;
use crate::icons::{self, Icon};
use crate::tabs::Tab;
use crate::theme::{self, STATUS_BAR_HEIGHT};
use eframe::egui::{self, Align, Frame, Label, Layout, Margin, RichText, Sense, vec2};

impl Desktop {
    pub(crate) fn status_bar(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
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
