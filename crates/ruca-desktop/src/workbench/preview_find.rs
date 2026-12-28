//! Find in a rendered Markdown pane. Search, keyboard ownership and scroll
//! history are independent of the source editor, even in the same tab.
mod layout;
mod notes;

use super::{Icon, controls, editor_view, egui, theme};
use crate::markdown::{
    self,
    page::{Page, Site},
    parsed::Parsed,
};
use egui::{
    Context, Id, Key, Modifiers, TextEdit, Ui, Vec2,
    text::{CCursor, CCursorRange},
};
use egui_commonmark::CommonMarkCache;
use layout::{Hits, Reading};

pub(super) struct Content<'a> {
    pub parsed: &'a Parsed,
    /// The whole text that it is of.
    pub source: &'a str,
    pub path: Option<&'a str>,
    /// The front matter, unless it is hidden.
    pub front: Option<&'a str>,
    pub scroll_to: Option<usize>,
}

#[derive(Default, Clone)]
struct Search {
    query: String,
    index: usize,
    matches: Hits,
    focus: bool,
    reveal: bool,
    composing: bool,
    before: Vec2,
    reading: Option<Reading>,
    owned: Option<Id>,
}

pub(super) fn field(id: Id) -> Id {
    id.with("preview-find-input")
}
pub(super) fn body(id: Id) -> Id {
    id.with("preview-body")
}

/// A code block or selectable label can also own the preview's keyboard.
pub(super) fn owns(ctx: &Context, id: Id) -> bool {
    let Some(active) = ctx.memory(|m| m.focused()) else {
        return false;
    };
    active == field(id)
        || active == body(id)
        || ctx
            .read_response(body(id))
            .zip(ctx.read_response(active))
            .is_some_and(|(pane, control)| {
                pane.layer_id == control.layer_id
                    && pane.rect.contains(control.interact_rect.center())
            })
}

pub(super) fn open(ctx: &Context, id: Id) {
    ctx.data_mut(|d| {
        let before = d.get_temp(id.with("preview-scroll")).unwrap_or_default();
        let reading = d.get_temp(id.with("preview-position"));
        let search = d.get_temp_mut_or_insert_with(id.with("preview-find"), || Search {
            before,
            reading,
            ..Default::default()
        });
        search.focus = true;
    });
    ctx.request_repaint();
}

pub(super) fn is_open(ctx: &Context, id: Id) -> bool {
    ctx.data(|d| d.get_temp::<Search>(id.with("preview-find")).is_some())
}

/// Goes on by `steps` matches in an open search, or back if it is negative.
pub(super) fn step(ctx: &Context, id: Id, steps: isize) {
    ctx.data_mut(|d| {
        if let Some(mut search) = d.remove_temp::<Search>(id.with("preview-find")) {
            for _ in 0..steps.unsigned_abs() {
                search.step(steps > 0);
            }
            d.insert_temp(id.with("preview-find"), search);
        }
    });
    ctx.request_repaint();
}

impl Search {
    fn step(&mut self, forward: bool) {
        let count = self.matches.count;
        if count > 0 {
            self.index = (self.index + if forward { 1 } else { count - 1 }) % count;
            self.reveal = true;
        }
    }

    fn bar(&mut self, ui: &mut Ui, id: Id, focused: bool) -> bool {
        let input = field(id);
        if !focused {
            ui.memory_mut(|m| m.surrender_focus(input));
            self.composing = false;
        } else if std::mem::take(&mut self.focus) {
            ui.memory_mut(|m| m.request_focus(input));
            if let Some(mut state) = TextEdit::load_state(ui.ctx(), input) {
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(self.query.chars().count()),
                )));
                state.store(ui.ctx(), input);
            }
        }
        let keyboard = focused
            && ui.memory(|m| m.top_modal_layer().is_none())
            && !egui::Popup::is_any_open(ui.ctx());
        let typing = keyboard
            && ui.memory(|m| {
                m.has_focus(input) || (m.focused().is_none() && m.had_focus_last_frame(input))
            });
        let escape_here = keyboard
            && (typing
                || owns(ui.ctx(), id)
                || ui.memory(|m| {
                    m.focused().is_none()
                        && self.owned.is_some_and(|last| m.had_focus_last_frame(last))
                }));
        let composing = controls::ime_navigation(ui, &mut self.composing, typing);
        let mut close = escape_here
            && !composing
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if typing && !composing {
            if ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter)) {
                self.step(false);
            } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                self.step(true);
            }
        }

        controls::bar(ui, 32.0, 8.0, theme::palette(ui.ctx()).card, |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let field = ui.add(
                TextEdit::singleline(&mut self.query)
                    .id(input)
                    .hint_text("Find in preview")
                    .desired_width((ui.available_width() - 158.).clamp(42., 248.)),
            );
            ui.ctx()
                .accesskit_node_builder(input, |node| node.set_label("Find in markdown preview"));
            controls::keep_ime_focus(&field, self.composing);
            if field.changed() {
                self.index = 0;
                self.reveal = true;
            }
            let n = self.matches.count;
            let text = if self.query.is_empty() {
                "0/0".to_owned()
            } else if n == 0 {
                "No results".to_owned()
            } else {
                format!(
                    "{}/{n}{}",
                    self.index + 1,
                    if self.matches.truncated { " +" } else { "" }
                )
            };
            let count = ui.weak(&text);
            if !self.query.is_empty() {
                controls::say_label(&count, ui, &text);
            }
            ui.add_enabled_ui(n > 0, |ui| {
                for (forward, icon, label, hint) in [
                    (
                        false,
                        Icon::ChevronUp,
                        "Previous match",
                        "Previous match (Shift+Enter)",
                    ),
                    (true, Icon::ChevronDown, "Next match", "Next match (Enter)"),
                ] {
                    if controls::small_icon_button_tip(ui, icon, label, hint).clicked() {
                        self.step(forward);
                        field.request_focus();
                    }
                }
            });
            close |= controls::small_icon_button_tip(
                ui,
                Icon::Close,
                "Close search",
                "Close search (Esc)",
            )
            .clicked();
        });
        close
    }
}

impl Content<'_> {
    /// The document, whose folded sections all open while it is searched.
    fn page(&self, id: Id, unfold: bool) -> Page {
        Page {
            id,
            site: Site::Workspace,
            first: 0,
            unfold,
        }
    }

    /// Returns a request to hide the metadata header and any submitted note.
    pub(super) fn show(
        &self,
        ui: &mut Ui,
        id: Id,
        focused: bool,
        cache: &mut CommonMarkCache,
    ) -> (bool, Option<crate::diff::Note>) {
        let key = id.with("preview-find");
        let scroll = id.with("preview-scroll");
        let rect = ui.available_rect_before_wrap();
        let root = ui.interact(rect, body(id), egui::Sense::focusable_noninteractive());
        root.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Markdown preview")
        });
        if focused && ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(rect) {
            root.request_focus();
        }
        let mut search = ui.data_mut(|d| d.remove_temp::<Search>(key));
        if let Some(find) = &mut search
            && find.bar(ui, id, focused)
        {
            ui.data_mut(|d| {
                d.insert_temp(scroll, find.before);
                // The contents panel may have changed the wrap width while searching.
                if let Some(reading) = find.reading {
                    d.insert_temp(id.with("preview-position"), reading);
                } else {
                    d.remove::<Reading>(id.with("preview-position"));
                }
            });
            root.request_focus();
            search = None;
            ui.ctx().request_repaint();
        }
        // TextEdit and selectable labels otherwise treat this chord as
        // Select All and replace the quotation before we can read it.
        let add_note = focused
            && self.path.is_some()
            && owns(ui.ctx(), id)
            && ui.memory(|m| !m.has_focus(field(id)) && m.top_modal_layer().is_none())
            && !egui::Popup::is_any_open(ui.ctx())
            && super::markdown_notes::shortcut(ui);
        let result = editor_view::scroll(
            ui,
            scroll,
            egui::ScrollArea::vertical().animated(false),
            |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(24, 16))
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width().min(820.0));
                        let bounds = ui.available_rect_before_wrap();
                        let unfold = search.as_ref().is_some_and(|s| !s.query.is_empty());
                        let page = self.page(id, unfold);
                        let geometry = markdown::show(
                            ui,
                            page,
                            cache,
                            self.parsed,
                            self.front,
                            self.scroll_to,
                        );
                        let jumping = search.as_ref().is_some_and(|s| s.reveal);
                        Reading::maintain(
                            ui,
                            id,
                            bounds,
                            &geometry,
                            self.scroll_to.is_some() || jumping,
                        );
                        if let Some(search) = &mut search {
                            search.highlight(ui, id, cache, self, bounds, &geometry);
                        }
                        let note = if focused {
                            self.annotate(ui, page, add_note, cache, bounds, &geometry)
                        } else {
                            None
                        };
                        (geometry.hide_front, note)
                    })
                    .inner
            },
        );
        if let Some(mut search) = search {
            search.owned = if focused && owns(ui.ctx(), id) {
                ui.memory(|m| m.focused())
            } else {
                None
            };
            ui.data_mut(|d| d.insert_temp(key, search));
        }
        result
    }
}
