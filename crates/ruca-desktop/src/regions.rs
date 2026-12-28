//! One key goes from part to part of the window, out of a terminal too. A panel that a command
//! opens with the keys takes the keyboard, and gives it back when the keys close it.

use crate::{Desktop, Page, focus, theme::HEADER_HEIGHT};
use eframe::egui::{Context, Id, Popup, Rect, containers::panel::PanelState};

/// The parts of the window, in the order in which the key goes through them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Region {
    Rail,
    Sidebar,
    Board,
    Tabs,
    Work,
    Right,
    Status,
}

const ORDER: [Region; 7] = [
    Region::Rail,
    Region::Sidebar,
    Region::Board,
    Region::Tabs,
    Region::Work,
    Region::Right,
    Region::Status,
];

#[derive(Clone, Copy)]
enum Go {
    /// To the next part, or with true to the one before.
    Step(bool),
    Into(Region),
    /// Out of a panel that closed, to what had the keyboard when it opened.
    Back(Region),
}

#[derive(Default)]
pub(crate) struct Regions {
    /// What was asked for, and in which pass. Done once everything is drawn, and for a panel
    /// that opens in the pass after, in which it shows.
    asked: Option<(Go, u64)>,
    /// What had the keyboard when the keys opened this panel.
    from: Option<(Region, Id)>,
    /// The tab in front, as its strip has drawn it.
    pub tab: Option<Id>,
    /// The card of the open workspace on the board.
    pub card: Option<Id>,
}

impl Desktop {
    /// Goes to the next part of the window, or `back` to the one before. A menu or dialog keeps
    /// the keyboard.
    pub(crate) fn step_region(&mut self, ctx: &Context, back: bool) {
        if !Popup::is_any_open(ctx) {
            self.ask_region(ctx, Go::Step(back));
        }
    }

    /// Called before a command opens or closes `panel`. With the pointer in use the keyboard
    /// stays where it is.
    pub(crate) fn panel_by_key(&mut self, ctx: &Context, panel: Region, opens: bool) {
        if !focus::keys_used(ctx) {
            return;
        }
        let inside = self.region(ctx) == panel;
        if opens && !inside {
            let focused = ctx.memory(|m| m.focused());
            self.regions.from = focused.map(|id| (panel, id));
        }
        if opens || inside {
            let go = if opens { Go::Into } else { Go::Back };
            self.ask_region(ctx, go(panel));
        }
    }

    /// The same for one that Escape closes, which has taken the focus away already.
    pub(crate) fn panel_escaped(&mut self, ctx: &Context, panel: Region) {
        self.ask_region(ctx, Go::Back(panel));
    }

    fn ask_region(&mut self, ctx: &Context, go: Go) {
        self.regions.asked = Some((go, ctx.cumulative_pass_nr()));
        ctx.request_repaint();
    }

    /// Moves the keyboard as asked. Called once everything is drawn.
    pub(crate) fn move_region(&mut self, ctx: &Context) {
        let Some((go, pass)) = self.regions.asked.take() else {
            // Whoever left the panel, or closed it in another way, does not go back there.
            if let Some((panel, _)) = self.regions.from
                && (ctx.memory(|m| m.focused()).is_some() && self.region(ctx) != panel
                    || !self.regions(ctx).iter().any(|(shown, _)| *shown == panel))
            {
                self.regions.from = None;
            }
            return;
        };
        match go {
            Go::Into(_) if pass == ctx.cumulative_pass_nr() => {
                self.regions.asked = Some((go, pass))
            }
            Go::Into(panel) => {
                self.enter_region(ctx, panel);
            }
            Go::Back(panel) => {
                let from = self.regions.from.take().filter(|(of, _)| *of == panel);
                match from.filter(|(_, id)| drawn(ctx, *id)) {
                    Some((_, id)) => ctx.memory_mut(|m| m.request_focus(id)),
                    None => {
                        self.enter_region(ctx, Region::Work);
                    }
                }
            }
            Go::Step(back) => {
                let count = ORDER.len();
                let from = self.region(ctx);
                let at = ORDER.iter().position(|region| *region == from).unwrap();
                let step = if back { count - 1 } else { 1 };
                for by in 1..count {
                    if self.enter_region(ctx, ORDER[(at + by * step) % count]) {
                        break;
                    }
                }
            }
        }
    }

    /// The parts that show beside the work area, and where. Tabs of a split work area have two.
    fn regions(&self, ctx: &Context) -> Vec<(Region, Rect)> {
        let bench = self.page == Page::Workbench;
        let right = bench && self.right_sidebar_open && self.workspace.is_some();
        let tabs = self.workspace.as_ref().and_then(|w| self.benches.get(w));
        let tabs = tabs.filter(|tabs| bench && tabs.front().is_some());
        let split = tabs.is_some_and(|tabs| tabs.group_fronts().is_some());
        let settings = &self.settings;
        [
            (Region::Status, "status-bar", settings.status_bar),
            (Region::Tabs, "tab-strip", tabs.is_some() && !split),
            (Region::Tabs, "tab-group-strip", split),
            (Region::Tabs, "main-group-strip", split),
            (
                Region::Rail,
                "app-rail",
                settings.app_rail && !settings.rail_auto_hide,
            ),
            (
                Region::Sidebar,
                "project-navigation",
                self.project_sidebar_visible(),
            ),
            (Region::Board, "workspace-board", bench && self.board_open),
            (Region::Right, "right-sidebar", right),
            (
                Region::Right,
                "side-activities",
                right && settings.activity_bar_side,
            ),
        ]
        .into_iter()
        .filter(|(.., shown)| *shown)
        .filter_map(|(region, id, _)| Some((region, PanelState::load(ctx, Id::new(id))?.rect)))
        .collect()
    }

    /// The part that has the keyboard.
    fn region(&self, ctx: &Context) -> Region {
        if self.list_cursor.is_some() {
            return Region::Sidebar;
        }
        if self.tree_has_keys(ctx) {
            return Region::Right;
        }
        let held = ctx.memory(|m| m.focused());
        let at = held.and_then(|id| Some(ctx.read_response(id)?.interact_rect.center()));
        let regions = self.regions(ctx).into_iter();
        at.and_then(|at| { regions }.find(|(_, rect)| rect.contains(at)))
            .map_or(Region::Work, |(region, _)| region)
    }

    /// Gives the keyboard to a part of the window, if it shows and has something to take it.
    fn enter_region(&mut self, ctx: &Context, region: Region) -> bool {
        let regions = self.regions(ctx);
        let mut areas = regions.iter().filter(|(of, _)| *of == region);
        let first = |area: Rect| focus::first_in(ctx, area, &[]);
        // Below its own buttons.
        let below = |area: Rect| first(area.with_min_y(area.top() + HEADER_HEIGHT));
        let to = match region {
            Region::Work => self.work_input(ctx, &regions),
            _ if areas.clone().next().is_none() => None,
            Region::Sidebar if !self.activity_view && self.focus_list(ctx) => return true,
            Region::Tabs => self.regions.tab,
            Region::Board => self.regions.card,
            Region::Right if self.tree_shown() => {
                self.tree_keys = true;
                Some(self.search.tree_id())
            }
            _ => areas.clone().find_map(|(_, area)| below(*area)),
        };
        let to = to.filter(|id| drawn(ctx, *id));
        let Some(to) = to.or_else(|| areas.find_map(|(_, area)| first(*area))) else {
            return false;
        };
        self.list_cursor = None;
        ctx.memory_mut(|m| m.request_focus(to));
        ctx.request_repaint();
        true
    }

    /// The field that what is typed in the tab in front goes to, or else its first control.
    fn work_input(&self, ctx: &Context, others: &[(Region, Rect)]) -> Option<Id> {
        let field = self.tab_content_input();
        let field = field.filter(|id| self.page == Page::Workbench && drawn(ctx, *id));
        field.or_else(|| {
            let others: Vec<Rect> = others.iter().map(|(_, rect)| *rect).collect();
            focus::first_in(ctx, ctx.available_rect(), &others)
        })
    }

    /// Orca's Focus worktree list: its keys need no focus. False if it shows no workspace.
    pub(crate) fn focus_list(&mut self, ctx: &Context) -> bool {
        // The list may not have been in view.
        self.card_order = self.listed_order();
        let at = self.visible_workspace_position().unwrap_or(0);
        self.list_cursor = self.card_order.get(at).cloned();
        // Brings the card into view again, too, if it was marked and scrolled away.
        self.list_keys = Default::default();
        let marked = self.list_cursor.is_some();
        if marked {
            focus::release(ctx);
        }
        marked
    }
}

fn drawn(ctx: &Context, id: Id) -> bool {
    ctx.viewport(|v| v.this_pass.widgets.contains(id))
}

#[cfg(test)]
mod tests;
