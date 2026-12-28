//! Where a dragged tab or pane lands. The strips, the groups and the panes say where they are
//! while they are drawn. Then one rule finds the place under the pointer: what it marks there is
//! what a release does.

use super::{Color32, Desktop, PathBuf, Rect, Sense, Ui, Uuid, egui, file_drop, single};
use crate::right_sidebar::tree_drag::scroll_at_edge;
use crate::split::Goal;
use crate::tabs::{Tab, Tabs};
use crate::theme;
use egui::{Context, DragAndDrop, Id, Order, Pos2, StrokeKind};

/// Orca's share of a group's width or height, from each side, that splits it.
const EDGE: f32 = 0.2;
/// Orca's points below its own strip where a tab does nothing yet, and so far a pane has to go
/// from its grip.
const PULL_OUT: f32 = 18.0;

/// What is dragged, by who it is: tabs close, move and change their places meanwhile.
pub(crate) enum Drag {
    /// The workspace, and the key of its tab.
    Tab(PathBuf, String),
    /// With the middle of its grip.
    Pane(Uuid, Pos2),
}

/// Below rather than beside, and before rather than after.
type Side = (bool, bool);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Landing {
    /// In the strip of the first or the second group, before the tab at this place.
    Strip(bool, usize),
    /// In a group of its own, at this side of the other tabs.
    Group(Side),
    /// This pane at this side of the other one.
    Pane(Uuid, Uuid, Side),
}

#[derive(Clone)]
struct Strip {
    row: Rect,
    /// The part of its tabs in sight.
    view: Rect,
    tabs: Vec<Rect>,
}

impl Strip {
    /// How many of the tabs the pointer is at or past the middle of, at most those in sight.
    fn place(&self, x: f32) -> usize {
        let x = x.max(self.view.left()).min(self.view.right());
        self.tabs.iter().filter(|tab| tab.center().x <= x).count()
    }

    /// Orca's line in the gap before the tab at `place`, or after the last one.
    fn line(&self, place: usize) -> Rect {
        let half = theme::PILL_GAP / 2.0;
        let before = self.tabs.get(place).map(|tab| tab.left() - half);
        let after = self.tabs.last().map(|tab| tab.right() + half);
        let x = before.or(after).unwrap_or(self.view.left());
        let x = x.max(self.view.left() + 1.0).min(self.view.right() - 1.0);
        Rect::from_x_y_ranges(x - 1.0..=x + 1.0, self.row.y_range().shrink(5.0))
    }
}

/// What this frame drew, for the first group and the second.
#[derive(Clone, Default)]
struct Places {
    strips: [Option<Strip>; 2],
    bodies: [Option<Rect>; 2],
    panes: Vec<(Uuid, Rect)>,
}

pub(super) fn dragging(ctx: &Context) -> bool {
    DragAndDrop::has_payload_of_type::<Drag>(ctx)
}

fn note(ctx: &Context, add: impl FnOnce(&mut Places)) {
    if dragging(ctx) {
        ctx.data_mut(|d| add(d.get_temp_mut_or_default(Id::new("tab-drop"))));
    }
}

/// Says where the tabs of a strip are, `view` being the part in sight and `row` the strip's
/// whole row. A drag at one of its ends scrolls it.
pub(super) fn strip(ui: &Ui, tabs: &Tabs, second: bool, row: Rect, view: Rect, rects: Vec<Rect>) {
    let at = ui.ctx().pointer_latest_pos();
    if let Some(at) = at.filter(|at| dragging(ui.ctx()) && reaches(tabs, second, row, *at)) {
        scroll_at_edge(ui, at, 0);
    }
    let strip = Strip {
        row,
        view,
        tabs: rects,
    };
    note(ui.ctx(), |places| {
        places.strips[usize::from(second)] = Some(strip);
    });
}

pub(super) fn body(ui: &Ui, second: bool) {
    let area = ui.max_rect();
    note(ui.ctx(), |places| {
        places.bodies[usize::from(second)] = Some(area);
    });
}

pub(crate) fn pane(ctx: &Context, id: Uuid, area: Rect) {
    note(ctx, |places| places.panes.push((id, area)));
}

/// Whether the pointer is at the height of this strip and not over the one beside it. Its outer
/// end also takes what is over a sidebar there.
fn reaches(tabs: &Tabs, second: bool, row: Rect, at: Pos2) -> bool {
    row.y_range().contains(at.y)
        && match &tabs.group {
            Some(group) if !group.down && second == group.before => at.x < row.right(),
            Some(group) if !group.down => at.x >= row.left(),
            _ => true,
        }
}

/// How far `at` is into `area` from each side, as a share of it. Orca's order, for the corners.
fn sides(area: Rect, at: Pos2) -> [(f32, Side); 4] {
    let at = (at - area.min) / area.size();
    [
        (at.x, (false, true)),
        (1.0 - at.x, (false, false)),
        (at.y, (true, true)),
        (1.0 - at.y, (true, false)),
    ]
}

fn half(area: Rect, side: Side) -> Rect {
    let middle = area.center();
    match side {
        (false, true) => area.with_max_x(middle.x),
        (false, false) => area.with_min_x(middle.x),
        (true, true) => area.with_max_y(middle.y),
        (true, false) => area.with_min_y(middle.y),
    }
}

impl Places {
    /// Where the tab at `from`, or this pane of it, lands when it is let go, with what to mark
    /// there. None where nothing changes.
    fn landing(
        &self,
        tabs: &Tabs,
        from: usize,
        pane: Option<Uuid>,
        at: Pos2,
    ) -> Option<(Landing, Rect)> {
        let groups = &[false, true][..1 + usize::from(tabs.group.is_some())];
        for &second in groups {
            let Some(strip) = &self.strips[usize::from(second)] else {
                continue;
            };
            if !reaches(tabs, second, strip.row, at) || pane.is_some() && !strip.row.contains(at) {
                continue;
            }
            let pinned = pane.is_none() && from < tabs.pinned;
            let place = tabs.place_in(second, strip.place(at.x), pinned);
            let own = tabs.group_indices(second).iter().position(|i| *i == from);
            let stays = pane.is_none() && own.is_some_and(|own| place == own || place == own + 1);
            return (!stays).then(|| (Landing::Strip(second, place), strip.line(place)));
        }
        if let Some(pane) = pane {
            let Some(Tab::Terminal(split)) = tabs.list.get(from) else {
                return None;
            };
            let (to, area) = *self.panes.iter().find(|(_, area)| area.contains(at))?;
            // Orca has no middle here: the nearest side takes the pane.
            let nearest = sides(area, at)
                .into_iter()
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let side = nearest?.1;
            let mut now = split.map(&|pane| pane.id());
            now.equalize();
            let then = now.clone().place(&|id| *id == pane, &|id| *id == to, side);
            return (then != now).then(|| (Landing::Pane(pane, to, side), half(area, side)));
        }
        let own = tabs.in_group(from);
        let (second, area) = groups.iter().find_map(|&second| {
            let area = self.bodies[usize::from(second)].filter(|area| area.contains(at));
            Some((second, area?))
        })?;
        if second == own && at.y < area.top() + PULL_OUT {
            return None;
        }
        let side = sides(area, at)
            .into_iter()
            .find(|(share, _)| *share < EDGE)
            .map(|(_, side)| side);
        let apart = |side| (Landing::Group(side), half(area, side));
        let Some(group) = &tabs.group else {
            return side.filter(|_| tabs.list.len() > 1).map(apart);
        };
        if second == own {
            return None;
        }
        // There are two groups at most, so only a group that is this tab alone can go to
        // another side. From a larger one the tab joins the group it is over.
        let there = (group.down, group.before == own);
        let turns = side.filter(|side| *side != there && tabs.group_indices(own).len() == 1);
        Some(turns.map_or((Landing::Strip(second, usize::MAX), area), apart))
    }
}

/// Over the panes, and as an area, so that a web page makes room for it.
fn mark(ctx: &Context, place: Rect, line: bool) {
    let blue = Color32::from_rgb(0x3b, 0x82, 0xf6);
    egui::Area::new(Id::new("tab-drop-mark"))
        .order(Order::Foreground)
        .interactable(false)
        .fade_in(false)
        .constrain(false)
        .fixed_pos(place.min)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(place.size(), Sense::hover());
            if line {
                ui.painter().rect_filled(rect, 0, blue);
                return;
            }
            let (fill, edge) = (blue.gamma_multiply(0.2), blue.gamma_multiply(0.5));
            let inside = StrokeKind::Inside;
            ui.painter()
                .rect(rect, theme::CARD_RADIUS, fill, (2.0, edge), inside);
        });
}

impl Desktop {
    /// Marks where the dragged tab or pane would land, and has it land there on the release.
    pub(super) fn finish_tab_drop(&mut self, ctx: &Context) {
        let places = ctx.data_mut(|d| d.remove_temp::<Places>(Id::new("tab-drop")));
        let (Some(places), Some(drag)) = (places, DragAndDrop::payload::<Drag>(ctx)) else {
            return;
        };
        let at = ctx.pointer_latest_pos().filter(|at| {
            let free = |layer: egui::LayerId| layer.order == Order::Background;
            file_drop::active(ctx)
                && ctx.screen_rect().contains(*at)
                && ctx.layer_id_at(*at).is_none_or(free)
        });
        let (Some(at), Some(workspace)) = (at, &self.workspace) else {
            return;
        };
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let (from, pane) = match &*drag {
            Drag::Tab(owner, key) if owner == workspace => (tabs.index_of(key), None),
            Drag::Tab(..) => return,
            // The grip is held from the press on, and a click on it can slip.
            Drag::Pane(_, grip) if grip.distance(at) < PULL_OUT => return,
            Drag::Pane(id, _) => (tabs.list.iter().position(|t| t.has_session(*id)), Some(*id)),
        };
        let Some(from) = from else {
            return;
        };
        // The only pane of a tab is all of it.
        let pane = pane.filter(|_| !single(tabs.list.get(from)));
        let Some((landing, place)) = places.landing(tabs, from, pane, at) else {
            return;
        };
        if !ctx.input(|i| i.pointer.primary_released()) {
            let line = matches!(landing, Landing::Strip(_, place) if place < usize::MAX);
            mark(ctx, place, line);
            return;
        }
        match landing {
            Landing::Strip(second, place) => match pane {
                Some(pane) => tabs.detach_pane(from, pane, second, place),
                None => tabs.drop_tab(from, second, place),
            },
            Landing::Group(side) if tabs.group.is_some() => tabs.turn_group(from, side),
            Landing::Group((down, before)) => tabs.move_to_group(from, true, down, before),
            Landing::Pane(pane, to, side) => tabs.move_pane(from, pane, Goal::Pane(to), side),
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests;
