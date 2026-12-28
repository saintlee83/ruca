//! Manual moves are between bot identities, independent of the number of
//! conversation previews each row happens to show.
use super::{
    Preferences,
    catalog::{Listed, Sort},
};
use crate::{controls::menu_row, icons::Icon};
use eframe::egui::{self, Response, Ui};
use ruca_sessions::Uuid;

struct Drag(Uuid);

pub(super) struct Move {
    from: Uuid,
    to: Uuid,
    after: bool,
}

impl Move {
    pub(super) fn pointer(ui: &mut Ui, row: &Response, target: Uuid) -> Option<Self> {
        let primary = egui::PointerButton::Primary;
        if row.drag_started_by(primary) {
            row.dnd_set_drag_payload(Drag(target));
        }
        let from = row.dnd_hover_payload::<Drag>()?.0;
        if from == target || ui.input(|i| !i.focused || i.key_pressed(egui::Key::Escape)) {
            return None;
        }
        let pos = ui.input(|i| i.pointer.interact_pos())?;
        if !ui.clip_rect().contains(pos) || ui.ctx().layer_id_at(pos) != Some(ui.layer_id()) {
            return None;
        }
        let after = pos.y >= row.rect.center().y;
        let y = if after {
            row.rect.bottom()
        } else {
            row.rect.top()
        };
        ui.painter().hline(
            row.rect.x_range(),
            y,
            (1.5, crate::theme::palette(ui.ctx()).primary),
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        if ui.input(|i| i.pointer.button_released(primary))
            && row.dnd_release_payload::<Drag>().is_some()
        {
            Some(Self {
                from,
                to: target,
                after,
            })
        } else {
            None
        }
    }

    /// The items of a bot's menu that move it past the one shown above or below it.
    pub(super) fn items(ui: &mut Ui, shown: &[Uuid], at: usize) -> Option<Self> {
        let mut chosen = None;
        for (icon, label, to, after) in [
            (Icon::ArrowUp, "Move up", at.checked_sub(1), false),
            (Icon::ArrowDown, "Move down", Some(at + 1), true),
        ] {
            let to = to.and_then(|to| shown.get(to));
            let item = ui.add_enabled(to.is_some(), menu_row(ui, icon, label));
            if let Some(to) = to.filter(|_| item.clicked()) {
                chosen = Some(Self {
                    from: shown[at],
                    to: *to,
                    after,
                });
                ui.close();
            }
        }
        chosen
    }

    pub(super) fn apply(self, prefs: &mut Preferences, rows: &[Listed], visible: &[usize]) {
        if prefs.sort != Sort::Manual {
            return;
        }
        let mut ids = visible.iter().map(|i| rows[*i].bot.id).collect::<Vec<_>>();
        let Some(from) = ids.iter().position(|id| *id == self.from) else {
            return;
        };
        ids.remove(from);
        let Some(to) = ids.iter().position(|id| *id == self.to) else {
            return;
        };
        let at = to + usize::from(self.after);
        if from == at {
            return;
        }
        ids.insert(at, self.from);
        let mut all = (0..rows.len()).collect::<Vec<_>>();
        prefs.manual_sort(rows, &mut all);
        // Refill just the visible positions so filters never push a hidden
        // bot to the bottom of the list.
        let mut ordered = ids.into_iter();
        let shown: std::collections::HashSet<_> = visible.iter().copied().collect();
        prefs.order = all
            .into_iter()
            .map(|i| {
                if shown.contains(&i) {
                    ordered.next().expect("one slot per visible bot")
                } else {
                    rows[i].bot.id
                }
            })
            .collect();
    }
}

impl Preferences {
    pub(super) fn manual_sort(&self, rows: &[Listed], shown: &mut [usize]) {
        let positions: std::collections::HashMap<_, _> = self
            .order
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i + 1))
            .collect();
        // New registrations appear first, in the store's creation order.
        shown.sort_by_key(|i| positions.get(&rows[*i].bot.id).copied().unwrap_or(0));
    }
}
