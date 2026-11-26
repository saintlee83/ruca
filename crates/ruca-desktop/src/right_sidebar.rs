//! The right sidebar: an activity bar over the explorer or the source control panel.

use crate::Desktop;
use crate::controls::{self, RowFill};
use crate::icons::{self, Icon};
use crate::navigation::Navigation;
use crate::review::Activation;
use crate::tabs::Tab;
use crate::theme::{self, HEADER_HEIGHT};
use eframe::egui::{
    self, Align, Frame, Layout, Margin, Rect, Response, Sense, Ui, WidgetInfo, WidgetType, pos2,
    vec2,
};
use std::path::PathBuf;

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Activity {
    #[default]
    Explorer,
    SourceControl,
}

fn activity_button(ui: &mut Ui, icon: Icon, label: &str, active: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, HEADER_HEIGHT), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, active, label));
    if ui.is_rect_visible(rect) {
        let p = theme::palette(ui.ctx());
        let hot = response.hovered() || response.has_focus();
        icons::paint(
            ui.painter(),
            Rect::from_center_size(rect.center(), vec2(16.0, 16.0)),
            icon,
            if active || hot {
                p.foreground
            } else {
                p.muted_foreground
            },
        );
        if active {
            // The indicator spans the middle half of the button, flush with the bar's edge.
            let line = Rect::from_min_max(
                pos2(rect.left() + rect.width() * 0.25, rect.bottom() - 2.0),
                pos2(rect.right() - rect.width() * 0.25, rect.bottom()),
            );
            ui.painter().rect_filled(
                line,
                egui::CornerRadius {
                    nw: 2,
                    ne: 2,
                    sw: 0,
                    se: 0,
                },
                p.foreground,
            );
        }
    }
    response.on_hover_text(label)
}

impl Desktop {
    pub(crate) fn right_sidebar(&mut self, ctx: &egui::Context) {
        let Some(path) = self.workspace.clone() else {
            return;
        };
        let p = theme::palette(ctx);
        let git = self.is_git();
        if !git {
            self.activity = Activity::Explorer;
        }
        egui::SidePanel::right("right-sidebar")
            .frame(controls::surface(p.sidebar))
            .default_width(self.saved.right_sidebar_width.unwrap_or(300.0))
            .width_range(220.0..=520.0)
            .show(ctx, |ui| {
                egui::TopBottomPanel::top("activity-bar")
                    .frame(Frame::NONE)
                    .exact_height(HEADER_HEIGHT)
                    .show_inside(ui, |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_space(6.0);
                            if controls::icon_button(ui, Icon::PanelRight, "Hide sidebar").clicked()
                            {
                                self.right_sidebar_open = false;
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add_space(8.0);
                                let mut items = vec![(Activity::Explorer, Icon::Files, "Explorer")];
                                if git {
                                    items.push((
                                        Activity::SourceControl,
                                        Icon::GitBranch,
                                        "Source control",
                                    ));
                                }
                                for (activity, icon, label) in items {
                                    if activity_button(ui, icon, label, self.activity == activity)
                                        .clicked()
                                    {
                                        self.activity = activity;
                                    }
                                }
                            });
                        });
                    });
                egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show_inside(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        match self.activity {
                            Activity::Explorer => self.explorer_panel(ui),
                            Activity::SourceControl => {
                                match self.review.panel(ui, &path, &self.store) {
                                    Some(Activation::Changes) => self
                                        .benches
                                        .entry(path.clone())
                                        .or_default()
                                        .reveal(Tab::Changes),
                                    Some(Activation::File(file)) => {
                                        self.next = Some(Navigation::File(file));
                                    }
                                    Some(Activation::Branch(branch)) => {
                                        // The cards, the status bar and the tree follow the checkout.
                                        if let Some(workspace) =
                                            self.workspaces.iter_mut().find(|w| w.path == path)
                                        {
                                            workspace.branch = Some(branch);
                                        }
                                        self.listings_stale = true;
                                        if let Some(explorer) = &mut self.explorer
                                            && let Err(e) = explorer.refresh()
                                        {
                                            self.error = Some(e.to_string());
                                        }
                                    }
                                    None => {}
                                }
                            }
                        }
                    });
            });
    }

    fn explorer_panel(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        let mut directory = None;
        let mut file = None;
        let location = self
            .workspace
            .as_ref()
            .and_then(|w| w.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".into());
        let refresh = controls::bar(ui, 28.0, 12.0, p.sidebar, |ui| {
            controls::category(ui, &location);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                controls::small_icon_button(ui, Icon::Refresh, "Refresh files").clicked()
            })
            .inner
        });
        if refresh && let Err(e) = explorer.refresh() {
            self.error = Some(e.to_string());
        }
        let explorer = &*explorer;
        let current = match self
            .benches
            .get(self.workspace.as_ref().unwrap_or(&PathBuf::new()))
        {
            Some(tabs) => match tabs.front() {
                Some(Tab::File(path)) => Some(path.as_path()),
                _ => None,
            },
            None => None,
        };
        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        egui::ScrollArea::vertical()
            .id_salt("entries")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        let rows = explorer.rows();
                        if rows.is_empty() {
                            controls::empty_state(ui, "Empty directory");
                        }
                        for row in &rows {
                            let entry = row.entry;
                            let name = entry.name.to_string_lossy();
                            let (rect, response) = controls::row(
                                ui,
                                24.0,
                                current == Some(row.path.as_path()),
                                entry.can_open,
                                fill,
                                &name,
                            );
                            let middle = rect.center().y;
                            // Entries that cannot be opened stay listed, dimmed.
                            let fade = if entry.can_open { 1.0 } else { 0.45 };
                            let left = rect.left() + 8.0 + row.depth as f32 * 14.0;
                            if entry.is_dir {
                                icons::paint(
                                    ui.painter(),
                                    Rect::from_center_size(
                                        pos2(left + 5.0, middle),
                                        vec2(10.0, 10.0),
                                    ),
                                    if row.expanded {
                                        Icon::ChevronDown
                                    } else {
                                        Icon::ChevronRight
                                    },
                                    p.muted_foreground,
                                );
                            }
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(pos2(left + 21.0, middle), vec2(14.0, 14.0)),
                                if entry.is_dir {
                                    Icon::Folder
                                } else {
                                    Icon::File
                                },
                                p.muted_foreground.gamma_multiply(fade),
                            );
                            controls::text(
                                ui,
                                pos2(left + 34.0, middle),
                                rect.right() - left - 42.0,
                                &name,
                                theme::sans(13.0),
                                p.foreground.gamma_multiply(fade),
                            );
                            if response.clicked() {
                                if entry.is_dir {
                                    directory = Some(row.path.clone());
                                } else {
                                    file = Some(row.path.clone());
                                }
                            }
                        }
                        if explorer.truncated() {
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new("A folder lists only its first 512 entries.")
                                    .size(12.0)
                                    .weak(),
                            );
                        }
                    });
            });
        if let Some(path) = directory {
            self.next = Some(Navigation::Directory(path));
        }
        if let Some(path) = file {
            self.next = Some(Navigation::File(path));
        }
    }
}
