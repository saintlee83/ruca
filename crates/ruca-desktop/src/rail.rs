//! Orca's app rail: icon-only navigation at the window's left edge, beside the sidebar. It
//! leads to the workspaces, Tasks and Automations, and holds settings and help at its foot, under
//! the workspace list's Reveal current and board.

use crate::controls;
use crate::icons::{self, Icon};
use crate::theme::{self, HEADER_HEIGHT};
use crate::{Desktop, Page};
use eframe::egui::{self, Align, Layout, Rect, Response, Sense, Ui, WidgetInfo, WidgetType, vec2};

/// The rail's width, as Orca's `w-10`.
pub const WIDTH: f32 = 40.0;

/// A 28-point rail button: its icon dimmed until hovered, a tile behind it while current.
fn rail_button(ui: &mut Ui, icon: Icon, label: &str, current: bool) -> Response {
    let p = theme::palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, enabled, current, label));
    // Off reads as off, as Orca's: no tile on hover.
    let hot = enabled && (response.hovered() || response.has_focus());
    let base = p.worktree_sidebar;
    if current {
        ui.painter()
            .rect_filled(rect, 6, theme::mix(p.foreground, 0.10, base));
    } else if hot {
        ui.painter()
            .rect_filled(rect, 6, theme::mix(p.foreground, 0.06, base));
    }
    let ink = if current || hot {
        p.foreground
    } else {
        theme::mix(p.muted_foreground, 0.7, base)
    };
    icons::paint(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(16.0, 16.0)),
        icon,
        ink,
    );
    response.on_hover_text(label)
}

impl Desktop {
    pub(crate) fn app_rail(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        egui::SidePanel::left("app-rail")
            .resizable(false)
            .exact_width(WIDTH)
            .show_separator_line(false)
            .frame(controls::surface(p.worktree_sidebar))
            .show(ctx, |ui| {
                let whole = ui.max_rect();
                ui.painter()
                    .vline(whole.right() - 0.5, whole.y_range(), p.hairline());
                // The titlebar's share of the rail moves the window, and the window buttons
                // reach over it on macOS.
                let (top, _) = ui.allocate_exact_size(vec2(WIDTH, HEADER_HEIGHT), Sense::hover());
                let drag = ui.interact(top, ui.id().with("rail-drag"), Sense::click_and_drag());
                if drag.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.add_space(8.0);
                    let workspaces = self.page == Page::Workbench;
                    if rail_button(ui, Icon::Layers, "Workspaces", workspaces).clicked() {
                        // Orca's Workspaces: from a page it returns to the list; on it, it
                        // shows or hides the list.
                        if workspaces {
                            self.sidebar_open = !self.sidebar_open;
                        } else {
                            self.page = Page::Workbench;
                            self.sidebar_open = true;
                        }
                    }
                    if self.settings.rail_tasks
                        && rail_button(ui, Icon::List, "Tasks", self.page == Page::Tasks).clicked()
                    {
                        self.page = Page::Tasks;
                    }
                    if self.settings.rail_automations
                        && rail_button(
                            ui,
                            Icon::Automations,
                            "Automations",
                            self.page == Page::Automations,
                        )
                        .clicked()
                    {
                        self.page = Page::Automations;
                    }
                    // Orca's Skills, hidden until the rail's Customize shows it.
                    if self.settings.rail_skills
                        && rail_button(ui, Icon::Skills, "Skills", self.page == Page::Skills)
                            .clicked()
                    {
                        self.page = Page::Skills;
                    }
                    if self.settings.rail_artifacts
                        && rail_button(
                            ui,
                            Icon::FileText,
                            "Artifacts",
                            self.page == Page::Artifacts,
                        )
                        .clicked()
                    {
                        self.page = Page::Artifacts;
                    }
                    let customize = rail_button(ui, Icon::Ellipsis, "Customize", false);
                    egui::Popup::menu(&customize).show(|ui| {
                        ui.label(egui::RichText::new("Show in rail").size(11.0).weak());
                        ui.checkbox(&mut self.settings.rail_tasks, "Tasks");
                        ui.checkbox(&mut self.settings.rail_automations, "Automations");
                        ui.checkbox(&mut self.settings.rail_skills, "Skills");
                        ui.checkbox(&mut self.settings.rail_artifacts, "Artifacts");
                    });
                });
                ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.add_space(6.0);
                    let settings = self.page == Page::Settings;
                    let account = rail_button(ui, Icon::Settings, "Account", settings);
                    egui::Popup::menu(&account).show(|ui| {
                        ui.set_min_width(200.0);
                        if ui.button("Settings").clicked() {
                            self.page = Page::Settings;
                        }
                        ui.separator();
                        self.help_items(ui);
                    });
                    // Orca's Reveal current and Workspace board, above the account button
                    // while the workspace list they act on is in front.
                    if self.page != Page::Workbench || !self.sidebar_open {
                        return;
                    }
                    if self.settings.workspace_board {
                        let label = if self.board_open {
                            "Close workspace board"
                        } else {
                            "Workspace board"
                        };
                        if rail_button(ui, Icon::Kanban, label, self.board_open).clicked() {
                            self.board_open = !self.board_open;
                        }
                    }
                    let current = self.workspace.is_some();
                    let reveal = ui
                        .add_enabled_ui(current, |ui| {
                            rail_button(ui, Icon::Crosshair, "Reveal current", false)
                        })
                        .inner
                        .on_disabled_hover_text("Nothing is open");
                    if reveal.clicked() {
                        self.scroll_to_current = true;
                    }
                });
            });
    }
}
