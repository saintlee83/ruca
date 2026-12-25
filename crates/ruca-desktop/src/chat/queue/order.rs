//! Puts queued messages into another order: a row is dragged by its grip, or moved with the Up
//! and Down keys on it.
use super::Queued;
use crate::{focus, icons, icons::Icon, theme};
use eframe::egui::{
    self, DragAndDrop, EventFilter, Key, Modifiers, PointerButton, Rect, Sense, Ui, vec2,
};
use ruca_sessions::Uuid;

const HINT: &str = "Drag to reorder, or use the Up and Down arrow keys.";
/// How far above and below the list a row can still be let go.
const SLACK: f32 = 12.;
/// This close to an edge, a drag scrolls the list.
const EDGE: f32 = 14.;

/// A message is told by its ID: the rows can change while it is dragged.
struct Dragged(Uuid);

/// Where a message goes: before another one, or to the end.
pub(in crate::chat) struct Move {
    pub id: Uuid,
    pub revision: u32,
    pub before: Option<Uuid>,
}

impl Move {
    /// None when the row at `from` is at `to` already.
    fn new(rows: &[Queued], from: usize, to: usize) -> Option<Self> {
        let row = &rows[from];
        let before = rows.iter().filter(|other| other.id != row.id).nth(to);
        (from != to).then(|| Self {
            id: row.id,
            revision: row.revision,
            before: before.map(|row| row.id),
        })
    }
}

pub(super) struct Order<'a> {
    rows: &'a [Queued],
    enabled: bool,
    drawn: Vec<Rect>,
    by_key: Option<Move>,
}

impl<'a> Order<'a> {
    pub fn new(rows: &'a [Queued], enabled: bool) -> Self {
        Self {
            rows,
            enabled,
            drawn: vec![],
            by_key: None,
        }
    }

    pub fn row(&mut self, rect: Rect) {
        self.drawn.push(rect);
    }

    /// The handle at the start of the row `at`. It keeps the focus as its message moves, and
    /// while the queue cannot be changed.
    pub fn grip(&mut self, ui: &mut Ui, at: usize) {
        if self.rows.len() < 2 {
            return;
        }
        let (rect, _) = ui.allocate_exact_size(vec2(14., 20.), Sense::hover());
        let id = ui.id().with("grip");
        let grip = ui.interact(rect, id, Sense::drag()).on_hover_text(HINT);
        focus::takes_keys(&grip);
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(egui::accesskit::Role::Button);
            node.set_label("Reorder message");
            node.set_value(format!("{} of {}", at + 1, self.rows.len()));
            node.set_description(HINT);
            node.set_keyboard_shortcut("ArrowUp ArrowDown");
            if !self.enabled {
                node.set_disabled();
            }
        });
        let ink = if !self.enabled {
            ui.visuals().weak_text_color().gamma_multiply(0.45)
        } else if grip.hovered() || grip.dragged() || grip.has_focus() {
            ui.visuals().text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        let icon = Rect::from_center_size(rect.center(), vec2(14., 14.));
        icons::paint(ui.painter(), icon, Icon::GripVertical, ink);
        if self.enabled {
            if grip.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
            if grip.drag_started_by(PointerButton::Primary) {
                DragAndDrop::set_payload(ui.ctx(), Dragged(self.rows[at].id));
            }
        }
        let moved = id.with("moved");
        if ui.data_mut(|d| d.remove_temp::<bool>(moved)).is_some() {
            grip.scroll_to_me(None);
        }
        if !grip.has_focus() {
            return;
        }
        let keys = EventFilter {
            vertical_arrows: true,
            escape: true,
            ..Default::default()
        };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, keys));
        // It leaves the grip. With no focus it would stop the agent.
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            grip.surrender_focus();
            return;
        }
        let steps = ui.input_mut(|i| {
            // Modified arrows belong to the app's shortcuts.
            if i.modifiers.any() {
                return 0;
            }
            let mut count = |key| i.count_and_consume_key(Modifiers::NONE, key) as isize;
            count(Key::ArrowDown) - count(Key::ArrowUp)
        });
        let to = at.saturating_add_signed(steps).min(self.rows.len() - 1);
        if self.enabled
            && let Some(by_key) = Move::new(self.rows, at, to)
        {
            self.by_key = Some(by_key);
            ui.data_mut(|d| d.insert_temp(moved, true));
        }
    }

    /// Shows where the dragged row would go, once all rows are drawn, and says where one is to
    /// go. Let go anywhere else, it stays where it is.
    pub fn moved(self, ui: &mut Ui) -> Option<Move> {
        if self.by_key.is_some() {
            return self.by_key;
        }
        let dragged = DragAndDrop::payload::<Dragged>(ui.ctx())?.0;
        // None once the message was sent or deleted.
        let from = self.rows.iter().position(|row| row.id == dragged)?;
        let pos = ui.input(|i| i.pointer.interact_pos().filter(|_| i.focused))?;
        let list = ui.clip_rect();
        if !self.enabled
            || !list.expand2(vec2(0., SLACK)).contains(pos)
            || ui.ctx().layer_id_at(pos) != Some(ui.layer_id())
        {
            return None;
        }
        let gap = self.drawn.iter().filter(|r| r.center().y < pos.y).count();
        let to = if gap > from { gap - 1 } else { gap };
        let to = Move::new(self.rows, from, to);
        if ui.input(|i| i.pointer.primary_released()) {
            DragAndDrop::clear_payload(ui.ctx());
            return to;
        }
        let p = theme::palette(ui.ctx());
        ui.painter().rect_filled(self.drawn[from], 4, p.wash(0.06));
        if to.is_some() {
            let y = match self.drawn.get(gap) {
                Some(next) => next.top(),
                None => self.drawn[gap - 1].bottom(),
            };
            let x = self.drawn[from].x_range();
            ui.painter().hline(x, y, (2., p.primary));
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let past = (list.top() + EDGE - pos.y).max(0.) - (pos.y - list.bottom() + EDGE).max(0.);
        if past != 0. {
            let step = past.clamp(-EDGE, EDGE) * ui.input(|i| i.stable_dt.min(0.05)) * 30.;
            let at_once = egui::style::ScrollAnimation::none();
            ui.scroll_with_delta_animation(vec2(0., step), at_once);
            ui.ctx().request_repaint();
        }
        None
    }
}

#[cfg(test)]
mod tests;
