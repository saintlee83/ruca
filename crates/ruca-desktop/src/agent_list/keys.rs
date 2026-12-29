//! The arrows and Enter of the search field, as in Orca: they go through the rows while the
//! keyboard stays in the field.
use crate::controls;
use eframe::egui::{Context, Event, Id, Key, Modifiers, Response, TextEdit, Ui};
use ruca_sessions::Uuid;

#[derive(Default)]
pub(crate) struct Keys {
    /// The field holds an unfinished syllable.
    composing: bool,
    /// The field has the keyboard, which marks a row.
    active: bool,
    enter: bool,
    /// The row an arrow went to; without one Enter opens the first.
    at: Option<Uuid>,
    /// Something is searched for: the first row is what that found.
    typed: bool,
    /// The rows as last drawn.
    rows: Vec<Uuid>,
    scroll: bool,
}

const FIELD: &str = "Search sessions";

fn field_id() -> Id {
    Id::new("agent-search")
}

impl Keys {
    /// Draws the search field and takes the keys that are for the rows.
    pub(crate) fn field(&mut self, ui: &mut Ui, search: &mut String) -> Response {
        let owns = ui.memory(|m| m.has_focus(field_id()));
        self.composing &= owns;
        // An Enter that ends a syllable opens nothing.
        let ime = controls::ime_navigation(ui, &mut self.composing, owns);
        // Before the field sees them: it would put the cursor before the text, or after it.
        let step = ui.input_mut(|i| {
            let mut pressed = |key| owns.then(|| i.count_and_consume_key(Modifiers::NONE, key));
            let [down, up] = [Key::ArrowDown, Key::ArrowUp].map(|key| pressed(key).unwrap_or(0));
            down as isize - up as isize
        });
        let field = ui.add(
            TextEdit::singleline(search)
                .id(field_id())
                .hint_text(FIELD)
                .desired_width(f32::INFINITY),
        );
        controls::keep_ime_focus(&field, self.composing);
        controls::name(&field, FIELD);
        // An Enter that is held down since it ended a syllable opens nothing either.
        self.enter = false;
        if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            self.enter = ui.input(|i| {
                i.events.iter().any(|event| {
                    matches!(
                        event,
                        Event::Key {
                            key: Key::Enter,
                            pressed: true,
                            repeat: false,
                            ..
                        }
                    )
                })
            });
            if !self.enter {
                field.request_focus();
            }
        }
        self.active = field.has_focus() || self.enter;
        self.typed = !search.trim().is_empty();
        if field.changed() {
            self.at = None;
        }
        if step != 0 && !ime && !self.rows.is_empty() {
            let marked = self.rows.iter().position(|row| Some(*row) == self.at);
            let to = marked.unwrap_or(0).saturating_add_signed(step);
            self.at = Some(self.rows[to.min(self.rows.len() - 1)]);
            self.scroll = true;
        }
        field
    }

    /// Whether Enter would open this row.
    pub(crate) fn marks(&self, row: Uuid) -> bool {
        self.active && marked(self.at, &self.rows) == Some(row)
    }

    /// The row an arrow went to. It stays marked when others come in before it.
    pub(crate) fn chosen(&self) -> Option<Uuid> {
        self.at
    }

    /// Tells a screen reader the row an arrow went to or a search found first, as the keyboard
    /// stays in the field. Not the first of all: an agent at work changes which one that is.
    pub(crate) fn tell(&self, ui: &Ui, row: Uuid, words: impl FnOnce() -> String) {
        if self.marks(row)
            && (self.typed || self.at == Some(row))
            && let Some(at) = self.rows.iter().position(|shown| *shown == row)
        {
            controls::say_row(ui, field_id(), &words(), at, self.rows.len());
        }
    }

    /// Whether the marked row has to come into view.
    pub(crate) fn take_scroll(&mut self) -> bool {
        std::mem::take(&mut self.scroll)
    }

    /// Takes in the rows that were drawn, and gives the one Enter opens now.
    pub(crate) fn finish(&mut self, ctx: &Context, rows: Vec<Uuid>) -> Option<Uuid> {
        if rows != self.rows {
            self.rows = rows;
            ctx.request_repaint();
        }
        let enter = std::mem::take(&mut self.enter);
        if enter {
            // Until what opens takes the keyboard, and again after a dialog that is closed.
            ctx.memory_mut(|m| m.request_focus(field_id()));
        }
        marked(self.at, &self.rows).filter(|_| enter)
    }
}

/// The row an arrow went to while it is listed, else the first.
fn marked(at: Option<Uuid>, rows: &[Uuid]) -> Option<Uuid> {
    at.filter(|at| rows.contains(at))
        .or_else(|| rows.first().copied())
}
