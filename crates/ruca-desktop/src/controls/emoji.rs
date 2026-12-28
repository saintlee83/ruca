//! Orca's Add emoji button: a search over a grid. The keyboard stays in the search, as in every
//! searched list, and the arrows move a mark through the grid.

use super::{Icon, ime_navigation, keep_ime_focus, name, say_label, say_row};
use crate::theme;
use eframe::egui::{self, Id, Key, Modifiers, Rect, Sense, Shape, Ui, WidgetInfo, WidgetType};

/// The open picker from one frame to the next.
#[derive(Clone, Default)]
struct Picker {
    frame: u64,
    search: String,
    composing: bool,
    /// The mark is in the grid, where all arrows move it. Before, those to the sides move the
    /// cursor of the search.
    inside: bool,
    marked: usize,
    /// Where the emoji are.
    grid: Vec<Rect>,
}

impl Picker {
    /// Takes the keys before the search sees them. Tells whether Enter was among them.
    fn keys(&mut self, ui: &Ui) -> bool {
        let take = |key| ui.input_mut(|i| i.count_and_consume_key(Modifiers::NONE, key));
        let back = ui.input_mut(|i| i.count_and_consume_key(Modifiers::SHIFT, Key::Tab));
        for (key, times) in [
            (Key::Tab, take(Key::Tab)),
            (Key::ArrowDown, take(Key::ArrowDown)),
            (Key::ArrowUp, take(Key::ArrowUp)),
        ] {
            (0..times).for_each(|_| self.step(key));
        }
        if self.inside {
            for key in [Key::ArrowLeft, Key::ArrowRight] {
                (0..take(key)).for_each(|_| self.step(key));
            }
        }
        if back > 0 {
            self.leave();
        }
        take(Key::Enter) > 0
    }

    fn leave(&mut self) {
        (self.inside, self.marked) = (false, 0);
    }

    fn step(&mut self, key: Key) {
        let Some(from) = self.grid.get(self.marked).copied() else {
            return;
        };
        if !self.inside {
            self.inside = key != Key::ArrowUp;
            // The first one is only marked already if something was searched for.
            if !self.inside || self.search.trim().is_empty() {
                return;
            }
        }
        let far = |rect: &Rect| {
            let way = rect.center() - from.center();
            way.y.abs() * 100. + way.x.abs()
        };
        let nearest = |there: &dyn Fn(&Rect) -> bool| {
            let rows = self.grid.iter().enumerate().filter(|(_, r)| there(r));
            let nearest = rows.min_by(|a, b| far(a.1).total_cmp(&far(b.1)));
            nearest.map(|(at, _)| at)
        };
        let to = match key {
            Key::ArrowLeft => self.marked.checked_sub(1),
            Key::ArrowDown => nearest(&|r| r.center().y > from.bottom()),
            Key::ArrowUp => match nearest(&|r| r.center().y < from.top()) {
                Some(above) => Some(above),
                None => return self.leave(),
            },
            _ => Some(self.marked + 1).filter(|next| *next < self.grid.len()),
        };
        self.marked = to.unwrap_or(self.marked);
    }

    /// Reports the emoji picked.
    fn show(&mut self, ui: &mut Ui, field: Id) -> Option<&'static str> {
        let frame = ui.ctx().cumulative_frame_nr();
        if self.frame + 1 < frame {
            *self = Self::default();
        }
        self.frame = frame;
        let owns = ui.memory(|m| m.has_focus(field) || m.focused().is_none());
        let composing = ime_navigation(ui, &mut self.composing, owns);
        let before = (self.inside, self.marked);
        let enter = !composing && self.keys(ui);
        // Taken here, it closes nothing that is under the picker.
        let close = !composing && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if close {
            ui.close();
        }
        let search = ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .id(field)
                .lock_focus(true)
                .hint_text("Search emoji")
                .desired_width(260.0),
        );
        name(&search, "Search emoji");
        keep_ime_focus(&search, self.composing);
        if !close && !search.has_focus() {
            search.request_focus();
        }
        if search.changed() {
            self.leave();
        }
        let needle = self.search.trim().to_lowercase();
        let found: Vec<&'static emojis::Emoji> = emojis::iter()
            .filter(|e| {
                needle.is_empty()
                    || e.name().contains(&needle)
                    || e.shortcodes().any(|code| code.contains(&needle))
            })
            .take(96)
            .collect();
        self.marked = self.marked.min(found.len().saturating_sub(1));
        // Enter picks nothing that nobody asked for.
        let marks = self.inside || !needle.is_empty();
        if found.is_empty() {
            let none = "No emoji found";
            let label = ui.label(egui::RichText::new(none).size(12.0).weak());
            say_label(&label, ui, none);
        } else if marks {
            let marked = found[self.marked].name();
            say_row(ui, field, marked, self.marked, found.len());
        }
        let accent = theme::palette(ui.ctx()).accent;
        let mut picked = None;
        self.grid.clear();
        ui.set_max_width(270.0);
        let moved = before != (self.inside, self.marked) || search.changed();
        // The grid scrolls in a window too low for it, under the search.
        let tall = (ui.ctx().screen_rect().height() - 80.0).max(60.0);
        let grid = egui::ScrollArea::vertical().max_height(tall);
        let shown = |ui: &mut Ui| {
            for (at, emoji) in found.into_iter().enumerate() {
                let marked = marks && at == self.marked;
                let behind = ui.painter().add(Shape::Noop);
                let pick = ui.add(
                    egui::Button::new(egui::RichText::new(emoji.as_str()).size(18.0))
                        .frame(false)
                        .selected(marked)
                        // The keyboard stays in the search.
                        .sense(Sense::CLICK),
                );
                self.grid.push(pick.rect);
                if marked {
                    let mark = Shape::rect_filled(pick.rect.expand(2.), 4, accent);
                    ui.painter().set(behind, mark);
                    super::marked_edge(ui, pick.rect.expand(2.));
                    if moved {
                        pick.scroll_to_me(None);
                    }
                }
                pick.widget_info(|| {
                    WidgetInfo::selected(WidgetType::Button, true, marked, emoji.name())
                });
                let pick = pick.on_hover_text(emoji.shortcode().unwrap_or(emoji.name()));
                if pick.clicked() || marked && enter {
                    picked = Some(emoji.as_str());
                }
            }
        };
        grid.show(ui, |ui| ui.horizontal_wrapped(shown));
        picked
    }
}

/// Orca's Add emoji button: a searchable grid whose pick is added to `text`.
pub fn emoji_picker(ui: &mut Ui, text: &mut String) {
    let button =
        super::small_icon_button_tip(ui, Icon::Smile, "Add emoji", "Add emoji (or type :)");
    egui::Popup::menu(&button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let id = button.id.with("search");
            let mut picker: Picker = ui.data(|d| d.get_temp(id)).unwrap_or_default();
            if let Some(emoji) = picker.show(ui, id) {
                text.push_str(emoji);
                ui.close();
            }
            ui.data_mut(|d| d.insert_temp(id, picker));
        });
}

#[cfg(test)]
mod tests;
