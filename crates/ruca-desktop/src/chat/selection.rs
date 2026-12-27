//! Text selected in a chat, on its way into the message box as a quote: Orca's "Add to chat"
//! beside the selection, the same in the context menu of the text, and a key.
//!
//! egui selects across labels and does not say what. It paints the selection into their rows,
//! though, and there it is read, so that what is quoted is what is highlighted.

use super::{composer, controls, quote};
use crate::{icons::Icon, toast};
use eframe::{
    egui::{
        self, Align, Align2, Area, Context, Frame, Id, Key, KeyboardShortcut, Layout, Modifiers,
        Order, PointerButton, PointerState, Popup, PopupAnchor, PopupKind, Rangef, Rect,
        SetOpenCommand, Shape, Ui,
        containers::menu::menu_style,
        layers::{PaintList, ShapeIdx},
        text_selection::LabelSelectionState,
        vec2,
    },
    epaint::{
        WHITE_UV,
        text::{Glyph, PlacedRow, Row},
    },
};
use std::sync::Arc;

/// The keys that note the selected lines of a diff do here what stands beside the selection.
const KEYS: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::A);
/// The most that one selection adds. A whole message takes 128 KiB, one to a group 64 KiB.
const LIMIT: usize = 32 * 1024;
const TOO_LONG: &str = "The selection is longer than 32 KiB. Select less of it to add it.";
const LABEL: &str = "Add to chat";

struct Selected {
    text: String,
    /// The highlighted rows on the screen, as far as they are in view.
    rows: Vec<Rect>,
}

#[derive(Clone, Default)]
struct State {
    /// The chat that is being drawn, by its message box.
    drawn: Option<Id>,
    /// The chat with the selection, and the pass in which that was last looked at.
    chat: Option<Id>,
    pass: u64,
    now: Option<Arc<Selected>>,
    /// The chat whose text was last found highlighted, and when.
    seen: Option<(Id, u64)>,
    /// When the selection was last found in two chats. It is for neither then.
    torn: Option<u64>,
    takes: bool,
    /// The row where the pointer let go, and how far from its left.
    at: (usize, f32),
    /// The control is pressed, for which egui drops the selection.
    held: bool,
    /// From before a right click on the selection, which egui takes for the start of a new one.
    kept: Option<LabelSelectionState>,
    /// Chosen in a menu.
    chosen: bool,
    /// Waits for an input method to leave the message box.
    quote: Option<String>,
}

impl State {
    fn id() -> Id {
        Id::new("chat-selection")
    }

    fn load(ctx: &Context) -> Self {
        ctx.data(|d| d.get_temp(Self::id())).unwrap_or_default()
    }

    fn store(self, ctx: &Context) {
        ctx.data_mut(|d| d.insert_temp(Self::id(), self));
    }

    /// Whether the selection is in this chat, which was drawn all along.
    fn of(&self, chat: Id, pass: u64) -> bool {
        self.chat == Some(chat) && self.pass + 1 >= pass
    }

    /// The button beside the selection, above the row where the pointer let go.
    fn control(&mut self, ctx: &Context, chat: Id, now: &Selected) -> bool {
        // Not while the selection is drawn out.
        if !self.held && ctx.input(|i| i.pointer.any_down() && !i.pointer.any_pressed()) {
            return false;
        }
        if !self.held
            && let Some(at) = ctx.input(|i| {
                let let_go = i.pointer.primary_released();
                i.pointer.interact_pos().filter(|_| let_go)
            })
        {
            let near = now.rows.iter().enumerate().min_by(|(_, a), (_, b)| {
                let [a, b] = [a, b].map(|row| row.distance_sq_to_pos(at));
                a.total_cmp(&b)
            });
            if let Some((index, row)) = near {
                self.at = (index, at.x - row.left());
            }
        }
        let row = now.rows.get(self.at.0).or(now.rows.last());
        let Some(row) = row.filter(|row| row.is_positive()) else {
            self.held = false;
            return false;
        };
        let along = self.at.1.clamp(0., row.width());
        let button = Area::new(chat.with("add-selection"))
            .order(Order::Foreground)
            .pivot(Align2::LEFT_BOTTOM)
            .fixed_pos(row.left_top() + vec2(along, -6.))
            .show(ctx, |ui| {
                let frame = Frame::popup(ui.style()).inner_margin(2);
                frame.show(ui, |ui| {
                    menu_style(ui.style_mut());
                    controls::menu_item(ui, Icon::Quote, LABEL)
                        .on_hover_text(ui.ctx().format_shortcut(&KEYS))
                })
            })
            .inner
            .inner;
        self.held = button.is_pointer_button_down_on();
        button.clicked()
    }
}

/// What a chat draws from [`begin`] on.
pub(super) struct Region {
    chat: Id,
    takes: bool,
    from: ShapeIdx,
    pointer: Option<PointerState>,
    add: bool,
}

/// A menu or a dialog has the keys and the pointer.
fn covered(ctx: &Context) -> bool {
    Popup::is_any_open(ctx) || ctx.memory(|m| m.top_modal_layer().is_some())
}

/// Called before the text of a chat is drawn, and before its message box, which would take the
/// keys. `takes` says whether that box can have a quote, and `active` whether the keys are for
/// this chat: beside it, they may be for a terminal or for the lines of a diff.
pub(super) fn begin(ui: &Ui, chat: Id, takes: bool, active: bool) -> Region {
    let ctx = ui.ctx();
    let layer = ui.layer_id();
    let mut region = Region {
        chat,
        takes,
        from: ctx.graphics(|g| g.get(layer).map_or(ShapeIdx(0), PaintList::next_idx)),
        pointer: None,
        add: false,
    };
    let mut state = State::load(ctx);
    state.drawn = Some(chat);
    if state.of(chat, ctx.cumulative_pass_nr()) {
        // egui has let go of it since. An end that went out of view was missing from it by then.
        let stays = state.held || state.chosen || state.kept.is_some() || covered(ctx);
        if !stays && !LabelSelectionState::load(ctx).has_selection() {
            state.now = None;
        }
        let [pressed, down, released] = ctx.input(|i| {
            let button = PointerButton::Secondary;
            [
                i.pointer.button_pressed(button),
                i.pointer.button_down(button),
                i.pointer.button_released(button),
            ]
        });
        if pressed && !covered(ctx) {
            let on = state.now.as_ref().is_some_and(|now| {
                let mut rows = now.rows.iter();
                rows.any(|row| ctx.rect_contains_pointer(layer, *row))
            });
            state.kept = on.then(|| LabelSelectionState::load(ctx));
            if !on {
                state.now = None;
            }
        }
        if let Some(kept) = &state.kept {
            kept.clone().store(ctx);
            if down {
                // The labels would select from here on for as long as the button is down.
                region.pointer = Some(ctx.input_mut(|i| std::mem::take(&mut i.pointer)));
            } else if !released {
                state.kept = None;
            }
        }
        region.add = takes
            && active
            && state.now.is_some()
            && !covered(ctx)
            && ctx.input_mut(|i| !i.modifiers.alt && i.consume_shortcut(&KEYS));
    }
    state.store(ctx);
    region
}

/// Called once the chat is drawn. Hands over a quote for the end of what its message box holds.
pub(super) fn end(ui: &Ui, region: Region) -> Option<String> {
    let ctx = ui.ctx();
    if let Some(pointer) = region.pointer {
        ctx.input_mut(|i| i.pointer = pointer);
    }
    let pass = ctx.cumulative_pass_nr();
    let mut state = State::load(ctx);
    let mine = state.of(region.chat, pass);
    // What was highlighted when the user chose.
    let offered = state.now.clone().filter(|_| mine);
    let covered = covered(ctx);
    // An open menu and a pressed control stay with the text that they are for.
    if !(mine && (covered || state.held || state.kept.is_some())) {
        let selected = LabelSelectionState::load(ctx).has_selection();
        if let Some(selected) = selected.then(|| read(ui, region.from)).flatten() {
            let other = |&(chat, at): &(Id, u64)| chat != region.chat && at + 1 >= pass;
            if state.seen.as_ref().is_some_and(other) {
                state.torn = Some(pass);
            }
            state.seen = Some((region.chat, pass));
            if !mine {
                state = State {
                    drawn: state.drawn,
                    chat: Some(region.chat),
                    seen: state.seen,
                    torn: state.torn,
                    ..Default::default()
                };
            }
            let whole = state.torn.is_none_or(|at| at + 1 < pass);
            state.now = whole.then(|| Arc::new(selected));
        } else if mine {
            state.now = None;
        } else {
            state.drawn = None;
            state.store(ctx);
            return None;
        }
    }
    state.pass = pass;
    state.takes = region.takes;
    let mut add = region.add | std::mem::take(&mut state.chosen);
    match state.now.clone().filter(|_| region.takes && !covered) {
        Some(now) => add |= state.control(ctx, region.chat, &now),
        None => state.held = false,
    }
    // The menu of a message has the same rows. What stands beside the messages has only these.
    let asked = state.kept.is_some() && !covered && ctx.input(|i| i.pointer.secondary_clicked());
    if add
        && region.takes
        && let Some(offered) = offered
    {
        if offered.text.len() > LIMIT {
            toast::info(ctx, TOO_LONG);
        } else {
            clear(ctx, region.chat);
            state.now = None;
            // What is written next is no part of the quote.
            state.quote = Some(format!("{}\n", quote(&offered.text)));
        }
    }
    let mut ready = None;
    if state.quote.is_some() {
        if composer::composing(ui, region.chat) {
            ctx.memory_mut(|m| m.surrender_focus(region.chat));
            ctx.request_repaint();
        } else {
            ready = state.quote.take();
        }
    }
    state.store(ctx);
    let menu = region.chat.with("selection-menu");
    Popup::new(menu, ctx.clone(), PopupAnchor::PointerFixed, ui.layer_id())
        .kind(PopupKind::Menu)
        .layout(Layout::top_down_justified(Align::Min))
        .style(menu_style)
        .open_memory(asked.then_some(SetOpenCommand::Bool(true)))
        .show(rows);
    // A menu of what is drawn next is not for this text.
    let mut state = State::load(ctx);
    state.drawn = None;
    state.store(ctx);
    ready
}

/// Whether text of this chat is selected, which new output then does not push away.
pub(super) fn live(ctx: &Context, chat: Id) -> bool {
    let state = State::load(ctx);
    state.of(chat, ctx.cumulative_pass_nr()) && state.now.is_some()
}

/// Lets go of the text that is selected in this chat.
pub(super) fn clear(ctx: &Context, chat: Id) {
    if live(ctx, chat) {
        let mut selection = LabelSelectionState::load(ctx);
        selection.clear_selection();
        selection.store(ctx);
    }
}

/// The rows for the selected text in a context menu of the chat that is being drawn.
pub(super) fn rows(ui: &mut Ui) {
    let mut state = State::load(ui.ctx());
    if state.drawn != state.chat {
        return;
    }
    let Some(now) = state.now.clone() else {
        return;
    };
    if state.takes {
        let row = controls::menu_row(ui, Icon::Quote, LABEL)
            .shortcut_text(ui.ctx().format_shortcut(&KEYS));
        if ui.add(row).clicked() {
            state.chosen = true;
            state.store(ui.ctx());
            ui.ctx().request_repaint();
            ui.close();
        }
    }
    if controls::menu_item(ui, Icon::Copy, "Copy").clicked() {
        toast::copy(ui.ctx(), now.text.clone(), "selection");
        ui.close();
    }
}

/// How far a row is highlighted, from its left: egui's `paint_text_selection` puts one
/// rectangle at the end of its vertices and in front of its glyphs.
fn marked(row: &Row) -> Option<Rangef> {
    let mesh = &row.visuals.mesh;
    let first = *mesh.indices.get(row.visuals.glyph_index_start)? as usize;
    let [from, a, b, to] = mesh.vertices.get(first..)? else {
        return None;
    };
    let plain = [from, a, b, to].iter().all(|v| v.uv == WHITE_UV);
    let high = from.pos.y == 0. && to.pos.y == row.size.y;
    (plain && high).then(|| Rangef::new(from.pos.x, to.pos.x))
}

/// The highlighted characters of a row. An accent or joiner has no width of its own and goes
/// with the character before it.
fn glyphs(row: &Row, marked: Rangef) -> impl Iterator<Item = char> + '_ {
    let joined = |g: &Glyph, x: f32| g.pos.x == x && g.pos.x > 0. && g.advance_width == 0.;
    row.glyphs
        .iter()
        .skip_while(move |g| g.pos.x < marked.min || joined(g, marked.min))
        .take_while(move |g| g.pos.x < marked.max || joined(g, marked.max))
        .map(|g| g.chr)
}

/// What stands between two highlighted rows of different labels, the first perhaps in the `cells`
/// of a table.
fn between(last: Rect, next: Rect, cells: bool) -> &'static str {
    let apart = last.height() * if cells { 1. } else { 0.5 };
    let line = last.y_range().contains(next.center().y) || next.y_range().contains(last.center().y);
    if line && (next.left() - last.right()).abs() < 1. {
        // The words of a line, and the code and links in it, touch.
        ""
    } else if line {
        " "
    } else if next.top() - last.bottom() > apart {
        "\n\n"
    } else {
        "\n"
    }
}

/// The selected text among what was drawn from `from` on.
fn read(ui: &Ui, from: ShapeIdx) -> Option<Selected> {
    let ctx = ui.ctx();
    let layer = ui.layer_id();
    // A text field paints its own selection the same way.
    let field = ctx.memory(|m| m.focused());
    let field = field.filter(|id| egui::TextEdit::load_state(ctx, *id).is_some());
    // `read_response` would take the focus from what is being pressed.
    let field = field.and_then(|id| ctx.viewport(|v| v.this_pass.widgets.get(id).copied()));
    let field = field.map(|field| field.rect.expand(1.));
    let (mut text, mut rows) = (String::new(), vec![]);
    let mut last: Option<Rect> = None;
    // Whether the last line is a row of a table, and a blank line below such a row. That one goes
    // if the table goes on: an empty cell is less high than the others.
    let (mut cells, mut gap) = (false, None);
    ctx.graphics(|graphics| {
        let Some(list) = graphics.get(layer) else {
            return;
        };
        for shape in list.all_entries().skip(from.0) {
            let Shape::Text(label) = &shape.shape else {
                continue;
            };
            if field.is_some_and(|field| field.contains_rect(shape.clip_rect)) {
                continue;
            }
            let lines: Vec<_> = (label.galley.rows.iter())
                .filter_map(|placed| Some((placed, marked(&placed.row)?)))
                .collect();
            let place = |(placed, x): &(&PlacedRow, Rangef)| {
                let at = label.pos + placed.pos.to_vec2();
                Rect::from_x_y_ranges(at.x + x.min..=at.x + x.max, at.y..=at.y + placed.row.size.y)
            };
            let words: String = (lines.iter().enumerate())
                .flat_map(|(n, (placed, x))| {
                    let breaks = placed.row.ends_with_newline && n + 1 < lines.len();
                    glyphs(&placed.row, *x).chain(breaks.then_some('\n'))
                })
                .collect();
            let (Some(first), Some(end)) = (lines.first(), lines.last()) else {
                continue;
            };
            // Markdown breaks its lines, indents its lists and keeps the cells of a table apart
            // with labels that hold nothing else.
            let apart = label.galley.text() == "  ";
            let next_cell = apart && words == "  ";
            let blank = words.chars().all(|c| c == ' ') && (apart || words.len() > 1);
            if words.chars().all(|c| c == '\n') || blank && !next_cell {
                continue;
            }
            // Text that goes on in the next line has an empty row left in this one.
            let wrapped = first.0.row.glyphs.is_empty() && !first.0.row.ends_with_newline;
            let row = |last: &Rect| (cells || next_cell) && place(first).top() < last.bottom();
            if let Some(last) = last.filter(|last| !wrapped && !row(last)) {
                let space = between(last, place(first), cells);
                if space.starts_with('\n') {
                    if cells {
                        text.truncate(text.trim_end_matches('\t').len());
                    }
                    gap = (cells && space == "\n\n").then_some(text.len());
                    cells = false;
                }
                text.push_str(space);
            }
            last = Some(place(end));
            if next_cell {
                if let Some(at) = gap.take() {
                    text.remove(at);
                }
                // One for each cell, also for the empty ones.
                text.push('\t');
                cells = true;
                continue;
            }
            text.push_str(&words);
            rows.extend(
                lines
                    .iter()
                    .map(|line| place(line).intersect(shape.clip_rect)),
            );
        }
    });
    let text = text.trim_end().trim_start_matches('\n').to_owned();
    (!text.is_empty()).then_some(Selected { text, rows })
}

#[cfg(test)]
pub(super) mod tests;
