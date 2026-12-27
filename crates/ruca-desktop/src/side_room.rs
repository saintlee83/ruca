//! The sidebars give way in a narrow window, so that the workbench keeps Orca's 320 points: the
//! right one first, then the left one. They get narrower, and close where even that is not
//! enough. The width the user chose and what was open come back with the room.

use crate::{Desktop, Page, controls};
use eframe::egui::{Context, Id, SidePanel, containers::panel::PanelState};

/// Orca's `RIGHT_SIDEBAR_MIN_NON_SIDEBAR_AREA`.
const WORKBENCH: f32 = 320.0;
/// The narrowest a sidebar gets.
const LEAST: f32 = 220.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Side {
    Left,
    Right,
}

impl Side {
    fn id(self) -> Id {
        Id::new(["project-navigation", "right-sidebar"][self as usize])
    }

    /// The width it has until the user chooses one, and its widest.
    fn widths(self) -> (f32, f32) {
        [(280.0, 500.0), (300.0, 520.0)][self as usize]
    }
}

#[derive(Default)]
pub(crate) struct SideRoom {
    /// The widths chosen since the start.
    chosen: [Option<f32>; 2],
    /// The widest each can be in this window, once that is known.
    most: [Option<f32>; 2],
    /// Those closed for want of room only. They open again with it.
    tucked: [bool; 2],
    /// Those open in the last frame, to see what the user opened since.
    seen: Option<[bool; 2]>,
    /// The one opened last where not both fit: the other one gives way to it.
    asked: Option<Side>,
}

impl SideRoom {
    /// Notes what was opened since the last look: by the user, for what gives way by itself is
    /// passed to `seen` at once.
    fn look(&mut self, open: [bool; 2]) {
        if let Some([left, right]) = self.seen.replace(open) {
            match (open[0] && !left, open[1] && !right) {
                (true, false) => self.asked = Some(Side::Left),
                (false, true) => self.asked = Some(Side::Right),
                _ => (),
            }
        }
    }

    /// Whether it was opened where not both fit, and stays for that.
    pub(crate) fn asked(&self, side: Side) -> bool {
        self.asked == Some(side)
    }

    /// Whether it is closed only because there is no room for it.
    pub(crate) fn tucked(&self, side: Side) -> bool {
        self.tucked[side as usize]
    }

    /// The width to save, which a narrow window does not change.
    pub(crate) fn width(&self, side: Side, saved: Option<f32>) -> Option<f32> {
        self.chosen[side as usize].or(saved)
    }

    fn most(&self, side: Side) -> f32 {
        self.most[side as usize].unwrap_or(side.widths().1)
    }

    /// The panel of a sidebar, in the width the user chose or what there is room for.
    pub(crate) fn panel(&self, ctx: &Context, side: Side, saved: Option<f32>) -> SidePanel {
        let most = self.most(side);
        let wanted = self.width(side, saved).unwrap_or(side.widths().0);
        let width = wanted.clamp(LEAST, most);
        // egui would go on from the width of the frame before.
        if let Some(mut state) = PanelState::load(ctx, side.id()) {
            state.rect.set_width(width);
            ctx.data_mut(|data| data.insert_persisted(side.id(), state));
        }
        let panel = match side {
            Side::Left => SidePanel::left(side.id()),
            Side::Right => SidePanel::right(side.id()),
        };
        panel.default_width(width).width_range(LEAST..=most)
    }

    /// Takes up the width the edge was dragged to. Called once the panel is drawn.
    pub(crate) fn follow_drag(&mut self, ctx: &Context, side: Side) {
        let edge = controls::panel_handle(ctx, side.id());
        if edge.is_some_and(|edge| edge.drag_delta().x != 0.0)
            && let Some(state) = PanelState::load(ctx, side.id())
        {
            self.chosen[side as usize] = Some(state.rect.width());
        }
    }

    /// Orca's keys on the right sidebar's edge while it has the keyboard: Left widens it. Only
    /// then a line marks the edge.
    pub(crate) fn follow_keys(&mut self, ctx: &Context) {
        use eframe::egui::Key::{ArrowLeft, ArrowRight};
        let side = Side::Right;
        let (Some(handle), Some(state)) = (
            controls::panel_handle(ctx, side.id()),
            PanelState::load(ctx, side.id()),
        ) else {
            return;
        };
        let rect = state.rect;
        if handle.has_focus() {
            let line = (2.0, crate::theme::palette(ctx).muted_foreground);
            ctx.layer_painter(handle.layer_id)
                .vline(rect.left() + 1.0, rect.y_range(), line);
        }
        let keys = [ArrowRight, ArrowLeft];
        let widths = LEAST..=self.most(side);
        let steps = [16.0, 64.0];
        let label = "Resize sidebar";
        if let Some(width) =
            controls::resize_key(ctx, &handle, label, keys, rect.width(), steps, widths)
        {
            self.chosen[side as usize] = Some(width);
            ctx.request_repaint();
        }
    }
}

impl Desktop {
    /// Opens a sidebar for what it shows, also from a page that has it out of sight: there it
    /// can be open already, and only be told to give way once it is back in view.
    pub(crate) fn show_side(&mut self, side: Side) {
        match side {
            Side::Left => self.sidebar_open = true,
            Side::Right => self.right_sidebar_open = true,
        }
        self.side_room.asked = Some(side);
    }

    /// Called before the left sidebar is drawn.
    pub(crate) fn left_gives_way(&mut self, ctx: &Context) {
        let beside = self.right_belongs();
        let bar = self.right_least();
        let held = self.held(ctx);
        let own = &mut self.side_room;
        own.look([self.sidebar_open, self.right_sidebar_open]);
        let room = ctx.available_rect().width() - WORKBENCH;
        let left = std::mem::take(&mut own.tucked[0]) || self.sidebar_open;
        let right = beside && (self.right_sidebar_open || own.tucked[1]);
        let mut right_shows = right;
        let asked = held.or(own.asked);
        self.sidebar_open = left;
        if f32::from(left) * LEAST + f32::from(right) * bar > room {
            right_shows &= asked == Some(Side::Right);
            self.sidebar_open &= asked == Some(Side::Left) || !right_shows && LEAST <= room;
            own.tucked[0] = left && !self.sidebar_open;
        } else if beside && !self.board_open {
            own.asked = None;
        }
        own.seen = Some([self.sidebar_open, self.right_sidebar_open]);
        let most = room - f32::from(right_shows) * bar;
        own.most[0] = Some(most.clamp(LEAST, Side::Left.widths().1));
    }

    /// Called before the right sidebar is drawn, once all beside it but the workbench is. A
    /// bot's chat in front may open or close it by itself, which is no wish of the user's.
    pub(crate) fn right_gives_way(&mut self, ctx: &Context) {
        self.side_room
            .look([self.sidebar_open, self.right_sidebar_open]);
        let held = self.held(ctx);
        let was_tucked = std::mem::take(&mut self.side_room.tucked[1]);
        self.right_sidebar_open |= was_tucked;
        self.follow_bot_chat(ctx);
        let room = ctx.available_rect().width() - WORKBENCH;
        let bar = self.right_least();
        let fits = if self.right_belongs() {
            // Panels end on whole pixels.
            bar <= room + 1.0 || held.or(self.side_room.asked) == Some(Side::Right)
        } else {
            !was_tucked
        };
        let own = &mut self.side_room;
        own.tucked[1] = self.right_sidebar_open && !fits;
        self.right_sidebar_open &= fits;
        own.seen = Some([self.sidebar_open, self.right_sidebar_open]);
        if own.tucked[1] != was_tucked {
            // The left one was drawn for the other case.
            ctx.request_repaint();
        }
        own.most[1] = Some((room - bar + LEAST).clamp(LEAST, Side::Right.widths().1));
    }

    /// The sidebar that stays for now: an open dialog can be its own, such as the question
    /// before a discard, and would go with it. Of the left one that is only Delete group.
    fn held(&self, ctx: &Context) -> Option<Side> {
        if self.deleting_group.is_some() {
            return Some(Side::Left);
        }
        let dialog = self.right_sidebar_open && ctx.memory(|m| m.top_modal_layer().is_some());
        dialog.then_some(Side::Right)
    }

    /// Whether what is in front can have the right sidebar beside it.
    pub(crate) fn right_belongs(&self) -> bool {
        self.workspace.is_some() && self.page == Page::Workbench
    }

    /// The narrowest the right sidebar gets, with its activity bar when that is on the side.
    pub(crate) fn right_least(&self) -> f32 {
        LEAST + f32::from(self.settings.activity_bar_side) * 40.0
    }
}

#[cfg(test)]
mod tests;
