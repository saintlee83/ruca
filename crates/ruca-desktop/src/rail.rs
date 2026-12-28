//! Orca's app rail: icon-only navigation at the window's left edge, beside the sidebar. It
//! leads to the workspaces, Activity, Tasks and Automations, and holds settings and help at its
//! foot, under the workspace list's Reveal current and board. Auto-hidden, as the macOS Dock can
//! be, it waits off the edge and floats back over the content when the edge is hovered or a key
//! moves into it.

use crate::controls;
use crate::icons::{self, Icon};
use crate::motion;
use crate::theme::{self, HEADER_HEIGHT};
use crate::{Desktop, Page};
use eframe::egui::{
    self, Align, Layout, Rect, Response, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2,
};

/// The rail's width, as Orca's `w-10`.
pub const WIDTH: f32 = 40.0;
/// The auto-hidden rail over the content: Orca's `w-12`, inset from the window's edges.
const FLOATING_WIDTH: f32 = 48.0;
const INSET: f32 = 6.0;
/// Between two buttons, over the first and under the last.
const GAP: f32 = 10.0;
const ABOVE: f32 = 8.0;
const BELOW: f32 = 6.0;
/// Why there is nothing to reveal.
const NOTHING: &str = "Nothing is open";
/// Orca's hover intent on the window's edge before the rail comes out, so sweeping past the
/// edge does nothing, and the grace after the pointer leaves, so overshooting the rail by a
/// few points does not slam it shut.
const OPEN_DELAY: f64 = 0.09;
const HIDE_DELAY: f64 = 0.32;

/// Where the auto-hidden rail stands, kept from one frame to the next.
#[derive(Clone, Default)]
struct Peek {
    /// Out over the content.
    out: bool,
    /// Auto-hide as last drawn, to tell when the docked rail's own controls turned it on.
    auto_hide: Option<bool>,
    /// The pointer was on the window's edge, and when the rail comes out or goes.
    on_edge: bool,
    open_at: Option<f64>,
    hide_at: Option<f64>,
}

fn peek_id() -> egui::Id {
    egui::Id::new("app-rail-peek")
}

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
    /// The width the rail takes from the layout: none while it auto-hides, as it floats over
    /// the content then.
    pub(crate) fn rail_width(&self) -> f32 {
        if self.settings.app_rail && !self.settings.rail_auto_hide {
            WIDTH
        } else {
            0.0
        }
    }

    pub(crate) fn app_rail(&mut self, ctx: &egui::Context) {
        if self.settings.rail_auto_hide {
            self.floating_rail(ctx);
            return;
        }
        let docked = Peek {
            auto_hide: Some(false),
            ..Default::default()
        };
        ctx.data_mut(|d| d.insert_temp(peek_id(), docked));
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
                let drag = ui.interact(top, ui.id().with("rail-drag"), Sense::CLICK | Sense::DRAG);
                if drag.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                let mut title = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(top)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                title.add_space(8.0);
                self.app_menu_button(&mut title);
                self.rail_items(ui);
                self.grabber(ui, whole);
            });
    }

    /// Orca's auto-hidden rail: off the window's left edge until the edge is hovered or a key
    /// moves into it, then over the content until the pointer has left, no menu of it is open
    /// and the keys are elsewhere.
    fn floating_rail(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        let mut peek: Peek = ctx.data(|d| d.get_temp(peek_id())).unwrap_or_default();
        let was_out = peek.out;
        if peek.auto_hide == Some(false) {
            // Turned on from the docked rail: it stays out under the pointer, then hides as a
            // peek does.
            peek.out = true;
        }
        peek.auto_hide = Some(true);
        let now = ctx.input(|i| i.time);
        // The docked rail's column below the titlebar, as Orca's floats in.
        let column = ctx.available_rect();
        let top = column.top() + HEADER_HEIGHT;
        let shown = ctx.animate_bool_with_time_and_easing(
            peek_id().with("slide"),
            peek.out,
            motion::time(ctx, 0.42),
            egui::emath::easing::cubic_out,
        );
        // Hidden, it waits past the edge, shadow and all, and keeps its tab stops.
        let left = column.left() + INSET - (1.0 - shown) * (FLOATING_WIDTH + 16.0);
        let rail = Rect::from_min_max(
            pos2(left, top + INSET),
            pos2(left + FLOATING_WIDTH, column.bottom() - INSET),
        );
        let area = egui::Area::new(egui::Id::new("app-rail-floating"))
            .order(egui::Order::Middle)
            .fixed_pos(rail.min)
            .constrain(false)
            // The docked rail turned floating stays as it was, with no blink.
            .fade_in(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.worktree_sidebar)
                    .stroke(p.hairline())
                    .corner_radius(12)
                    .shadow(ctx.style().visuals.popup_shadow)
                    .show(ui, |ui| {
                        // Inside the frame's edge.
                        ui.set_width(rail.width() - 2.0);
                        ui.set_height(rail.height() - 2.0);
                        let menu = self.rail_items(ui);
                        self.grabber(ui, rail);
                        menu
                    })
                    .inner
            });
        // Tab moves the keys onto the rail's buttons: egui focuses a button from the keyboard
        // only.
        let keys = ctx
            .memory(|m| m.focused())
            .and_then(|id| ctx.read_response(id))
            .is_some_and(|r| r.layer_id == area.response.layer_id);
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let edge = Rect::from_min_max(
            pos2(column.left(), top),
            pos2(column.left() + 8.0, column.bottom()),
        );
        let on_edge = pointer.is_some_and(|at| edge.contains(at));
        if peek.out {
            // The edge beside the rail counts as the rail.
            let near = Rect::from_min_max(
                pos2(column.left(), top),
                pos2(rail.right(), column.bottom()),
            );
            if area.inner || keys || pointer.is_some_and(|at| near.contains(at)) {
                peek.hide_at = None;
            } else {
                let at = *peek.hide_at.get_or_insert(now + HIDE_DELAY);
                if now >= at {
                    (peek.out, peek.hide_at) = (false, None);
                } else {
                    ctx.request_repaint_after_secs((at - now) as f32);
                }
            }
        } else if keys {
            peek.out = true;
        } else {
            // A drag that crosses the edge, such as a selection or a resize, is not a request
            // for the rail.
            if on_edge && !peek.on_edge && !ctx.input(|i| i.pointer.any_down()) {
                peek.open_at = Some(now + OPEN_DELAY);
            }
            match peek.open_at {
                _ if !on_edge => peek.open_at = None,
                Some(at) if now >= at => (peek.out, peek.open_at) = (true, None),
                Some(at) => ctx.request_repaint_after_secs((at - now) as f32),
                None => {}
            }
        }
        peek.on_edge = on_edge;
        if peek.out != was_out {
            ctx.request_repaint();
        }
        ctx.data_mut(|d| d.insert_temp(peek_id(), peek));
    }

    /// Orca's grabber: a slim pill on the rail's right edge while the rail is hovered, which
    /// widens into a tab under the pointer. It hides the docked rail and docks a peeking one.
    fn grabber(&mut self, ui: &mut Ui, rail: Rect) {
        let p = theme::palette(ui.ctx());
        let (label, icon) = if self.settings.rail_auto_hide {
            ("Keep rail open", Icon::Pin)
        } else {
            ("Hide rail", Icon::ChevronLeft)
        };
        // A tall zone in the middle of the edge and inside the rail, so it never takes the
        // list's clicks. Pointer only: the keys have the same switch in Customize.
        let zone =
            Rect::from_center_size(pos2(rail.right() - 7.0, rail.center().y), vec2(14.0, 96.0));
        let response = ui.interact(zone, ui.id().with("rail-grabber"), Sense::CLICK);
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
        let ctx = ui.ctx();
        let time = motion::time(ctx, 0.2);
        let shown = ctx.animate_bool_with_time(
            response.id.with("shown"),
            ui.rect_contains_pointer(rail),
            time,
        );
        let open = ctx.animate_bool_with_time(response.id.with("open"), response.hovered(), time);
        if shown > 0.0 {
            // Centred on the edge, so half of it lies over what is beside the rail.
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, response.id));
            let pill = Rect::from_center_size(
                pos2(rail.right(), rail.center().y),
                vec2(egui::lerp(5.0..=18.0, open), 40.0),
            );
            let corner = pill.width() / 2.0;
            if response.hovered() {
                painter.rect_filled(pill, corner, p.worktree_sidebar);
                painter.rect_stroke(pill, corner, p.hairline(), egui::StrokeKind::Inside);
                let glyph = Rect::from_center_size(pill.center(), vec2(12.0, 12.0));
                icons::paint(&painter, glyph, icon, p.foreground.gamma_multiply(open));
            } else {
                let fill = p.muted_foreground.gamma_multiply(0.25 * shown);
                painter.rect_filled(pill, corner, fill);
            }
        }
        if response.on_hover_text(label).clicked() {
            self.settings.rail_auto_hide = !self.settings.rail_auto_hide;
        }
    }

    /// Run the same exit as Back to app before following a specific rail
    /// destination. The saved input is restored only when the destination matches.
    fn visit_from_rail(&mut self, ctx: &egui::Context, destination: Page) {
        if self.page == Page::Settings {
            self.close_settings(ctx);
        }
        self.page = destination;
    }

    /// Orca's two list buttons, Workspaces and Activity: the one in front shows or hides the
    /// sidebar, the other, or either from a page, brings its list back.
    fn show_list(&mut self, ctx: &egui::Context, activity: bool) {
        if self.page == Page::Workbench && self.activity_view == activity {
            self.sidebar_open = !self.sidebar_open;
            return;
        }
        self.visit_from_rail(ctx, Page::Workbench);
        self.activity_view = activity;
        self.inbox.toggle(activity);
        self.show_side(crate::side_room::Side::Left);
    }

    /// Whether the workspace list is in front, which Reveal current and the board act on.
    fn lists_workspaces(&self) -> bool {
        self.page == Page::Workbench && self.sidebar_open && !self.activity_view
    }

    /// The rail's buttons: the pages from the top and the account at the foot. Says whether a
    /// menu opened from them is open.
    fn rail_items(&mut self, ui: &mut Ui) -> bool {
        let mut menu = false;
        let settings = &self.settings;
        let pages = [
            (settings.rail_tasks, Icon::List, "Tasks", Page::Tasks),
            (
                settings.rail_automations,
                Icon::Automations,
                "Automations",
                Page::Automations,
            ),
            // Orca's Skills, hidden until the rail's Customize shows it.
            (settings.rail_skills, Icon::Skills, "Skills", Page::Skills),
            (
                settings.rail_artifacts,
                Icon::FileText,
                "Artifacts",
                Page::Artifacts,
            ),
        ];
        let board = if self.board_open {
            "Close workspace board"
        } else {
            "Workspace board"
        };
        // Orca's rail never scrolls: Workspaces, Activity, the menu and the account stay, and
        // the menu takes in what does not fit between them.
        let slot = |offered: bool| offered.then_some(28.0 + GAP);
        let room = ui.available_height() - ABOVE - BELOW - 4.0 * (28.0 + GAP) + GAP;
        let [a, b, c, d, boards, reveals] = controls::staying(
            room,
            [
                slot(settings.rail_tasks),
                slot(settings.rail_automations),
                slot(settings.rail_skills),
                slot(settings.rail_artifacts),
                slot(settings.workspace_board),
                slot(true),
            ],
        );
        let boards = boards || !settings.workspace_board;
        let stays = [a, b, c, d];
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.y = GAP;
            ui.add_space(ABOVE);
            let list = self.page == Page::Workbench;
            let workspaces = list && !self.activity_view;
            if rail_button(ui, Icon::Layers, "Workspaces", workspaces).clicked() {
                self.show_list(ui.ctx(), false);
            }
            let bell = rail_button(ui, Icon::Bell, "Activity", list && self.activity_view);
            if self.unread_threads() > 0 {
                // Orca's unread dot, ringed in the rail's color so it reads as cut out of the bell.
                let p = theme::palette(ui.ctx());
                let dot = bell.rect.right_top() + vec2(-8.5, 8.5);
                ui.painter().circle_filled(dot, 5.5, p.worktree_sidebar);
                ui.painter().circle_filled(dot, 3.5, p.unread);
                ui.ctx()
                    .accesskit_node_builder(bell.id, |n| n.set_description("New activity"));
            }
            if bell.clicked() {
                self.show_list(ui.ctx(), true);
            }
            for ((_, icon, label, page), stays) in pages.into_iter().zip(stays) {
                controls::part(ui, stays, |ui| {
                    if rail_button(ui, icon, label, self.page == page).clicked() {
                        self.visit_from_rail(ui.ctx(), page);
                    }
                });
            }
            // Orca's More, once something is folded into it: Customize with that above.
            let lists = self.lists_workspaces();
            let folded: Vec<_> = (pages.into_iter().zip(stays))
                .filter_map(|(page, stays)| (page.0 && !stays).then_some(page))
                .collect();
            let more = !folded.is_empty() || lists && !(boards && reveals);
            let current = folded.iter().find(|page| page.3 == self.page);
            let label = match current {
                Some(page) => format!("More, {}", page.2),
                None if more => "More".to_owned(),
                None => "Customize".to_owned(),
            };
            let customize = rail_button(ui, Icon::Ellipsis, &label, current.is_some());
            let shown = egui::Popup::menu(&customize).show(|ui| {
                controls::menu_entries(ui, 24.0, |ui| {
                    for (_, icon, label, page) in folded {
                        if controls::menu_item(ui, icon, label).clicked() {
                            self.visit_from_rail(ui.ctx(), page);
                        }
                    }
                    if lists && !boards && controls::menu_item(ui, Icon::Kanban, board).clicked() {
                        self.board_open = !self.board_open;
                    }
                    if lists && !reveals {
                        ui.add_enabled_ui(self.workspace.is_some(), |ui| {
                            let reveal = controls::menu_item(ui, Icon::Crosshair, "Reveal current");
                            self.scroll_to_current |= reveal.clicked();
                            reveal.on_disabled_hover_text(NOTHING);
                        });
                    }
                    if more {
                        ui.separator();
                    }
                    ui.label(egui::RichText::new("Show in rail").size(11.0).weak());
                    ui.checkbox(&mut self.settings.rail_tasks, "Tasks");
                    ui.checkbox(&mut self.settings.rail_automations, "Automations");
                    ui.checkbox(&mut self.settings.rail_skills, "Skills");
                    ui.checkbox(&mut self.settings.rail_artifacts, "Artifacts");
                    // Orca's take on the Dock's Turn Hiding On: a rail setting, below the pages.
                    ui.separator();
                    ui.checkbox(&mut self.settings.rail_auto_hide, "Auto-hide rail");
                });
            });
            menu |= shown.is_some();
        });
        ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.y = GAP;
            ui.add_space(BELOW);
            let settings = self.page == Page::Settings;
            let account = rail_button(ui, Icon::Settings, "Account", settings);
            let shown = egui::Popup::menu(&account).show(|ui| {
                ui.set_min_width(200.0);
                if ui.button("Settings").clicked() {
                    self.open_settings(ui.ctx(), None);
                    ui.close();
                }
                ui.separator();
                self.help_items(ui);
            });
            menu |= shown.is_some();
            // Orca's Reveal current and Workspace board, above the account button
            // while the workspace list they act on is in front.
            if !self.lists_workspaces() {
                return;
            }
            if self.settings.workspace_board
                && boards
                && rail_button(ui, Icon::Kanban, board, self.board_open).clicked()
            {
                self.board_open = !self.board_open;
            }
            if !reveals {
                return;
            }
            let current = self.workspace.is_some();
            let reveal = ui
                .add_enabled_ui(current, |ui| {
                    rail_button(ui, Icon::Crosshair, "Reveal current", false)
                })
                .inner
                .on_disabled_hover_text(NOTHING);
            if reveal.clicked() {
                self.scroll_to_current = true;
            }
        });
        menu
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::accesskit::Role;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn activity_opens_from_the_rail_in_place_of_the_workspaces() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let click = |h: &mut Harness<'_, Desktop>, label: &str| {
            h.get_by_role_and_label(Role::Button, label).click();
            h.run_steps(3);
        };
        let shown = |h: &Harness<'_, Desktop>, label: &str| h.query_by_label(label).is_some();
        // From a page, on the rail alone: the sidebar's header leaves its bell out.
        h.state_mut().page = Page::Tasks;
        h.state_mut().sidebar_open = false;
        h.run_steps(2);
        click(&mut h, "Activity");
        assert!(h.state().page == Page::Workbench && h.state().sidebar_open);
        assert!(shown(&h, "No activity yet."));
        assert!(!shown(&h, "Workspace options") && !shown(&h, "Reveal current"));
        // Again, it folds the sidebar and opens it on the same list.
        click(&mut h, "Activity");
        assert!(!h.state().sidebar_open && h.state().activity_view);
        click(&mut h, "Activity");
        assert!(shown(&h, "No activity yet."));
        click(&mut h, "Workspaces");
        assert!(h.state().sidebar_open && shown(&h, "Workspace options"));
        assert!(!shown(&h, "No activity yet."));
        // Revealing a workspace leaves Activity for the list that holds it.
        click(&mut h, "Activity");
        h.state_mut().scroll_to_current = true;
        h.run_steps(3);
        assert!(shown(&h, "Workspace options") && h.state().revealed_at.is_some());
        Ok(())
    }
}
