//! Chat drafts stay plain text. Markdown affects only their layout and the
//! editing keys that run before a message is sent.

mod code;
mod composition;
mod lines;
mod spelling;
mod style;

use composition::{Phase, Styling};
use eframe::egui::{
    self, Event, EventFilter, Id, ImeEvent, Key, Modifiers, Ui,
    text::{CCursor, CCursorRange},
};
use std::ops::Range;

/// Room for the send button, the context ring and the narrowest model picker. With less, they go
/// on a line of their own.
pub(super) const PICKERS_WIDTH: f32 = 140.0;

/// The `@` and `/` list over a message box.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum List {
    Closed,
    /// It only says that nothing was found. Escape closes it.
    Empty,
    /// Enter, Tab and the arrows are for its rows too.
    Open,
}

#[derive(Clone, Copy)]
pub(super) enum Field<'a> {
    Message {
        pane: f32,
        images: bool,
        picker: List,
        command: bool,
    },
    /// A group room's message, in a pane this high.
    Room {
        pane: f32,
        picker: List,
    },
    QueueEdit,
    /// What the agent is told with an answer. The words say so while it is empty.
    Answer(&'a str),
}

impl Field<'_> {
    fn height(self, line: f32) -> f32 {
        match self {
            Self::QueueEdit | Self::Answer(_) => line * 8.0 + 8.0,
            Self::Room { pane, .. } => (pane * 0.4).clamp(48.0, 12.0 * line + 8.0),
            Self::Message { pane, images, .. } => {
                // Orca's chat dock: half the pane including its chrome.
                // On short panes leave space for the transcript and images.
                let target = (pane * 0.5 - 100.0).clamp(8.0 * line + 8.0, 20.0 * line + 8.0);
                target.min((pane * 0.6 - if images { 170.0 } else { 100.0 }).max(48.0))
            }
        }
    }
}

pub(super) fn has_preedit(ui: &Ui, id: Id) -> bool {
    Phase::get(ui, id) == Phase::Preedit
}

/// An IME can send its Enter in a frame between Preedit and Commit.
pub(super) fn composing(ui: &Ui, id: Id) -> bool {
    let focused = ui.memory(|m| m.has_focus(id));
    let mut phase = if focused {
        Phase::get(ui, id)
    } else {
        Phase::Idle
    };
    let mut busy = phase == Phase::Preedit;
    if focused {
        crate::text_menu::enter_acts(ui.ctx());
        ui.input(|i| {
            for event in &i.events {
                match event {
                    Event::Ime(ime) => {
                        busy = true;
                        phase = match ime {
                            ImeEvent::Preedit(s) if !s.is_empty() => Phase::Preedit,
                            ImeEvent::Enabled | ImeEvent::Preedit(_) => Phase::Waiting,
                            ImeEvent::Commit(_) | ImeEvent::Disabled => Phase::Idle,
                        };
                    }
                    // Some hosts signal Enabled when changing languages,
                    // then deliver plain input without a matching Disabled.
                    Event::Text(_)
                    | Event::Paste(_)
                    | Event::Cut
                    | Event::Key {
                        pressed: true,
                        key: Key::Backspace | Key::Delete | Key::Tab | Key::Enter,
                        ..
                    } if phase == Phase::Waiting => phase = Phase::Idle,
                    _ => (),
                }
            }
        });
    }
    phase.save(ui, id);
    busy
}

fn byte_at(text: &str, index: usize) -> usize {
    let mut chars = text.chars();
    if let Some(last) = index.checked_sub(1) {
        // This skips a long text in blocks, unlike `char_indices`.
        chars.nth(last);
    }
    text.len() - chars.as_str().len()
}

/// The byte the cursor stands at. None while text is selected, which what is being `composed` is
/// too, up to the frame that ends it.
pub(super) fn caret(ui: &Ui, id: Id, text: &str, composed: bool) -> Option<usize> {
    match selected(ui, id) {
        Some(range) if !range.is_empty() && !composed => None,
        Some(range) => Some(byte_at(text, range.as_sorted_char_range().end)),
        None => Some(text.len()),
    }
}

pub(super) fn selected(ui: &Ui, id: Id) -> Option<CCursorRange> {
    egui::TextEdit::load_state(ui.ctx(), id).and_then(|state| state.cursor.char_range())
}

/// The bytes that are selected, or where the cursor stands. Without one it is the end.
pub(super) fn bytes(text: &str, selection: Option<CCursorRange>) -> Range<usize> {
    let end = text.len();
    selection.map_or(end..end, |selection| {
        let range = selection.as_sorted_char_range();
        byte_at(text, range.start)..byte_at(text, range.end)
    })
}

/// Whether the byte `at`, where the cursor stands or a selection begins, is in code.
pub(super) fn in_code(ui: &Ui, text: &str, at: usize) -> bool {
    style::read(ui, text).in_code(text, at)
}

/// One undo goes back to `text`, and to what is selected in it.
pub(super) fn undo_point(ui: &Ui, id: Id, text: &str) {
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    let before = state.cursor.char_range();
    let before = before.unwrap_or_else(|| CCursorRange::one(CCursor::new(text.chars().count())));
    let mut undo = state.undoer();
    undo.add_undo(&(before, text.to_owned()));
    state.set_undoer(undo);
    state.store(ui.ctx(), id);
}

/// Takes the characters of `range` out of `text`.
pub(super) fn cut(text: &mut String, range: Range<usize>) {
    let bytes = byte_at(text, range.start)..byte_at(text, range.end);
    text.replace_range(bytes, "");
}

/// Deletes the selection as typing over it does: undo brings it back.
pub(super) fn remove(ui: &Ui, id: Id, text: &mut String, selection: CCursorRange) {
    let range = bytes(text, Some(selection));
    replace(ui, id, text, range, "");
}

/// Puts `new` in place of the bytes `at`, with the cursor behind it. One undo takes it back.
pub(super) fn replace(ui: &Ui, id: Id, text: &mut String, at: Range<usize>, new: &str) {
    undo_point(ui, id, text);
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    let end = at.start + new.len();
    text.replace_range(at, new);
    let after = CCursorRange::one(CCursor::new(text[..end].chars().count()));
    state.cursor.set_char_range(Some(after));
    state.store(ui.ctx(), id);
    ui.data_mut(|d| d.insert_temp(id.with("markdown-reveal"), true));
    ui.ctx().request_repaint();
}

/// egui moves the focus along for a Tab before any widget sees the key. The field that took it
/// gets the focus back in the next frame.
pub(super) fn keep_focus(ui: &Ui, id: Id) {
    let pass = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|d| d.insert_temp(id.with("indent-focus"), pass));
}

/// Whether the cursor stands in the first and in the last line on screen, as last drawn.
pub(super) fn at_edges(ui: &Ui, id: Id) -> (bool, bool) {
    ui.data(|d| d.get_temp(id.with("edges")))
        .unwrap_or_default()
}

fn change(
    ui: &Ui,
    id: Id,
    text: &mut String,
    selection: CCursorRange,
    key: Option<Key>,
    shift: bool,
    plain_break: bool,
) -> bool {
    let bytes = bytes(text, Some(selection));
    let Some(edit) = key
        .and_then(|key| lines::key(text, bytes.clone(), key, shift))
        .or_else(|| plain_break.then(|| lines::Edit::single(bytes.clone(), "\n".into())))
    else {
        return false;
    };
    make(ui, id, text, Some(selection), edit);
    ui.data_mut(|d| d.insert_temp(id.with("markdown-reveal"), true));
    true
}

/// Makes the edit, with the selection where it was in the text. One undo takes it back.
fn make(ui: &Ui, id: Id, text: &mut String, selection: Option<CCursorRange>, edit: lines::Edit) {
    undo_point(ui, id, text);
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    let range = bytes(text, selection);
    let after = edit.apply(text, range);
    let cursor = |at| CCursor::new(text[..at].chars().count());
    let mut next = CCursorRange::two(cursor(after.start), cursor(after.end));
    if selection.is_some_and(|s| s.primary.index < s.secondary.index) {
        std::mem::swap(&mut next.primary, &mut next.secondary);
    }
    state.cursor.set_char_range(Some(next));
    state.store(ui.ctx(), id);
    ui.ctx().request_repaint();
}

/// How the user sent the message: with Enter, or with Cmd/Ctrl+Enter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Submit {
    Enter,
    Chord,
}

/// Return something only for a submit. Process Enter after TextEdit has applied
/// any text events in the same frame, using the resulting cursor and draft.
pub(super) fn show(
    ui: &mut Ui,
    id: Id,
    text: &mut String,
    editable: bool,
    field: Field<'_>,
    ime: bool,
    markdown: bool,
) -> Option<Submit> {
    let queued = matches!(field, Field::QueueEdit);
    let list = match field {
        Field::Message { picker, .. } | Field::Room { picker, .. } => picker,
        Field::QueueEdit | Field::Answer(_) => List::Closed,
    };
    let picker = list != List::Closed;
    // A handled Tab is an indent. egui schedules traversal before widgets
    // see the key, so reclaim focus on the next frame for that edit only.
    let pass = ui.ctx().cumulative_pass_nr();
    let taken = ui.data(|d| d.get_temp::<u64>(id.with("indent-focus")));
    if editable && taken.is_some_and(|taken| taken < pass) {
        ui.data_mut(|d| d.remove::<u64>(id.with("indent-focus")));
        ui.memory_mut(|m| m.request_focus(id));
    }
    let focused = editable && ui.memory(|m| m.has_focus(id));
    let command = !ime
        && editable
        && !queued
        && (focused
            || matches!(field, Field::Message { command: true, .. })
                && ui.memory(|m| m.focused().is_none()))
        && ui.input_mut(|i| {
            !i.modifiers.shift && !i.modifiers.alt && i.consume_key(Modifiers::COMMAND, Key::Enter)
        });
    let enter = if focused && !ime && !command {
        ui.input_mut(|i| {
            if i.consume_key(Modifiers::SHIFT, Key::Enter) {
                Some(true)
            } else if i.modifiers.is_none() && i.consume_key(Modifiers::NONE, Key::Enter) {
                Some(false)
            } else {
                None
            }
        })
    } else {
        None
    };

    // Leave arrows and Tab to egui unless the markdown edit applies.
    if focused
        && !ime
        && !picker
        && enter.is_none()
        && !command
        && let Some((key, shift)) = ui.input(|i| {
            if i.key_pressed(Key::Tab) && (i.modifiers.is_none() || i.modifiers == Modifiers::SHIFT)
            {
                Some((Key::Tab, i.modifiers.shift))
            } else {
                [Key::ArrowDown, Key::ArrowRight]
                    .into_iter()
                    .find(|k| i.modifiers.is_none() && i.key_pressed(*k))
                    .map(|key| (key, false))
            }
        })
        && let Some(selection) = selected(ui, id)
        && change(ui, id, text, selection, Some(key), shift, false)
    {
        ui.input_mut(|i| {
            i.consume_key(
                if shift {
                    Modifiers::SHIFT
                } else {
                    Modifiers::NONE
                },
                key,
            )
        });
        if key == Key::Tab {
            keep_focus(ui, id);
        }
    }
    // The key opens the list of languages of the code that the cursor is in.
    let (modifiers, key) = code::KEY;
    let pressed = |i: &egui::InputState| i.modifiers.matches_exact(modifiers) && i.key_pressed(key);
    let asks = focused && !ime && !picker && markdown && ui.input(pressed);
    let list_of = asks
        .then(|| bytes(text, selected(ui, id)).start)
        .and_then(|at| {
            let source = style::read(ui, text);
            let mut blocks = source.blocks.iter();
            blocks.position(|b| (b.range.start..=b.range.end).contains(&at))
        });
    if list_of.is_some() {
        ui.input_mut(|i| i.consume_key(modifiers, key));
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    let height = field.height(ui.fonts(|f| f.row_height(&font)));
    let held = (ime || Phase::get(ui, id) == Phase::Waiting).then(|| Styling::hold(ui, id));
    let mut colors = code::Highlights::load(ui, id);
    let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, width: f32| {
        let text = text.as_str();
        let mut job = Styling::layout(held.as_ref(), ui, text, width, markdown, &mut colors);
        if held.is_none() && super::behavior::current(ui).spelling {
            spelling::underline(ui, &mut job);
        }
        ui.fonts(|f| f.layout_job(job))
    };
    let (cursor, chosen) = egui::ScrollArea::vertical()
        .id_salt(id.with("markdown-scroll"))
        .auto_shrink([false, true])
        .min_scrolled_height(height)
        .max_height(height)
        .scroll_source(egui::scroll_area::ScrollSource {
            drag: false,
            ..Default::default()
        })
        .show(ui, |ui| {
            let output = ui
                .add_enabled_ui(editable, |ui| {
                    egui::TextEdit::multiline(text)
                        .id(id)
                        .hint_text(match field {
                            Field::QueueEdit => "",
                            Field::Answer(hint) => hint,
                            Field::Room { .. } => "Message the group, @ to mention a bot",
                            Field::Message { .. } => {
                                "Ask anything, @ to mention files, / for commands"
                            }
                        })
                        .font(font)
                        .layouter(&mut layouter)
                        .margin(egui::Margin::symmetric(4, 4))
                        .frame(matches!(field, Field::QueueEdit | Field::Answer(_)))
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .return_key(None)
                        .show(ui)
                })
                .inner;
            crate::text_menu::drawn(&output, markdown, false);
            if picker {
                // Else egui takes the focus away for Tab and Escape before the list sees them.
                // Shift+Tab goes back, as does Tab onward from a list without a row.
                // shortcut: egui asks before it reads the frame's keys, so a Shift+Tab whose Shift
                // came in the same frame is lost, use its filter for modifiers once it has one.
                let keys = EventFilter {
                    tab: list == List::Open && !ui.input(|i| i.modifiers.shift),
                    escape: true,
                    vertical_arrows: true,
                    horizontal_arrows: true,
                };
                ui.memory_mut(|m| m.set_focus_lock_filter(id, keys));
            }
            if matches!(field, Field::Message { .. }) {
                let cursor = output.cursor_range.filter(CCursorRange::is_empty);
                let edges = cursor.map_or((false, false), |cursor| {
                    let row = output.galley.layout_from_cursor(cursor.primary).row;
                    (row == 0, row + 1 >= output.galley.rows.len())
                });
                ui.data_mut(|d| d.insert_temp(id.with("edges"), edges));
            }
            Styling::remember(ui, id, held.as_ref(), &output.galley.job);
            if ui
                .data_mut(|d| d.remove_temp::<bool>(id.with("markdown-reveal")))
                .is_some()
                && let Some(cursor) = output.cursor_range
            {
                let at = output.galley.pos_from_cursor(cursor.primary);
                ui.scroll_to_rect(at.translate(output.galley_pos.to_vec2()), None);
            }
            let chosen = (editable && markdown)
                .then(|| {
                    let source = style::read(ui, text);
                    code::languages(ui, id, text, &output, &source.blocks, list_of)
                })
                .flatten();
            (output.cursor_range, chosen)
        })
        .inner;
    colors.store(ui, id);
    if let Some((range, language)) = chosen {
        let edit = lines::Edit::single(range, language.to_owned());
        make(ui, id, text, selected(ui, id), edit);
        ui.memory_mut(|m| m.request_focus(id));
    }
    if let (Some(shift), Some(selection)) = (enter, cursor) {
        if change(
            ui,
            id,
            text,
            selection,
            (!picker).then_some(Key::Enter),
            shift,
            shift || queued,
        ) {
            return None;
        }
        return (!shift && !queued).then_some(Submit::Enter);
    }
    command.then_some(Submit::Chord)
}

/// What Enter does with the message, and what Cmd/Ctrl+Enter does.
pub(super) fn hint(ctx: &egui::Context, enter: &str, command: &str) -> String {
    let chord = ctx.format_shortcut(&egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter));
    format!(
        "Enter to {enter} · Shift+Enter for a new line or list item\nInside a code block, Enter adds a line. {chord} to {command}."
    )
}

#[cfg(test)]
mod tests {
    mod code;
    mod ime;
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    struct Draft {
        hidden: bool,
        text: String,
        sent: Vec<String>,
        field: Field<'static>,
        height: f32,
    }

    fn message(pane: f32, images: bool) -> Field<'static> {
        Field::Message {
            pane,
            images,
            picker: List::Closed,
            command: true,
        }
    }
    fn field_id() -> Id {
        Id::new("draft")
    }

    fn editor(initial: &str) -> Harness<'static, Draft> {
        let mut h = Harness::builder()
            .with_size(egui::vec2(680.0, 710.0))
            .build_ui_state(
                |ui, d: &mut Draft| {
                    if d.hidden {
                        return;
                    }
                    let top = ui.cursor().top();
                    let id = field_id();
                    let ime = composing(ui, id);
                    if show(ui, id, &mut d.text, true, d.field, ime, true).is_some() {
                        d.sent.push(d.text.clone());
                    }
                    d.height = ui.cursor().top() - top - ui.spacing().item_spacing.y;
                },
                Draft {
                    hidden: false,
                    text: initial.to_owned(),
                    sent: vec![],
                    field: message(660.0, false),
                    height: 0.0,
                },
            );
        h.ctx.memory_mut(|m| m.request_focus(field_id()));
        h.run_steps(3);
        h
    }

    #[test]
    fn enter_edits_fences_shift_enter_continues_lists_and_a_send_keeps_the_source() {
        let mut h = editor("- [x] **완료**");
        h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().text, "- [x] **완료**\n- [ ] ");
        assert!(h.state().sent.is_empty());
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run_steps(2);
        assert_eq!(h.state().text, "- [x] **완료**");
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().sent, ["- [x] **완료**"]);

        let mut h = editor("```py\n  print('🦀')");
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().text, "```py\n  print('🦀')\n  ");
        assert!(h.state().sent.is_empty());
        h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().sent, ["```py\n  print('🦀')\n  "]);

        let mut h = editor("a");
        h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().text, "a\n");
        assert!(h.state().sent.is_empty());
        h.state_mut().field = Field::QueueEdit;
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().text, "a\n\n");
        assert!(h.state().sent.is_empty());
    }

    #[test]
    fn the_context_menu_formats_the_draft() {
        use crate::text_menu::tests::{choose, right_click};
        let mut h = editor("one");
        crate::text_menu::install(&h.ctx);
        h.run_steps(2);
        let field = h.ctx.read_response(field_id()).unwrap().rect;
        right_click(&mut h, field.left_top() + egui::vec2(12.0, 12.0));
        choose(&mut h, "Format");
        h.run_steps(3);
        choose(&mut h, "Checklist");
        h.run_steps(3);
        assert_eq!(h.state().text, "- [ ] one");
        assert!(h.state().sent.is_empty());
    }

    #[test]
    fn tab_indents_the_code_and_keeps_the_composer_focused() {
        let mut h = editor("```rs\nx");
        h.key_press(Key::Tab);
        h.run_steps(4);
        assert_eq!(h.state().text, "```rs\nx  ");
        assert!(h.ctx.memory(|m| m.has_focus(field_id())));
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().text, "```rs\nx  \n");
        let mut h = editor("- one\n- two");
        h.key_press(Key::Tab);
        h.run_steps(3);
        assert_eq!(h.state().text, "- one\n  - two");
        h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
        h.run_steps(3);
        assert_eq!(h.state().text, "- one\n- two");
    }

    #[test]
    fn enter_in_quoted_fenced_code_never_submits_the_draft() {
        let mut h = editor("> ```rust\n> let x = 1;");
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert!(h.state().sent.is_empty());
        assert_eq!(h.state().text, "> ```rust\n> let x = 1;\n> ");
        h.input_mut().events.push(egui::Event::Text("```".into()));
        h.run_steps(2);
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().sent, ["> ```rust\n> let x = 1;\n> ```"]);
    }

    #[test]
    fn a_just_typed_fence_governs_enter_in_the_same_frame() {
        let mut h = editor("intro\n");
        h.input_mut().events.extend([
            egui::Event::Text("```rust".into()),
            egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.run_steps(3);
        assert_eq!(h.state().text, "intro\n```rust\n");
        assert!(h.state().sent.is_empty());
    }

    #[test]
    fn a_markdown_edit_does_not_replace_the_picker_choice() {
        let mut h = editor("- @file");
        h.state_mut().field = Field::Message {
            pane: 660.0,
            images: false,
            picker: List::Open,
            command: true,
        };
        h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().text, "- @file\n");
        assert!(h.state().sent.is_empty());
    }

    #[test]
    fn composition_enter_is_not_a_send_or_markdown_edit() {
        let mut h = editor("draft ");
        h.input_mut().events.extend([
            egui::Event::Ime(egui::ImeEvent::Enabled),
            egui::Event::Ime(egui::ImeEvent::Preedit("한".into())),
        ]);
        h.run_steps(2);
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert!(h.state().sent.is_empty());
        assert_eq!(h.state().text, "draft 한");
        h.input_mut()
            .events
            .push(egui::Event::Ime(egui::ImeEvent::Commit("한".into())));
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert!(h.state().sent.is_empty());
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().sent, ["draft 한"]);
    }

    #[test]
    fn selections_in_unicode_code_are_replaced_on_character_boundaries() {
        let mut h = editor("~~~\n  한글🦀!\n~~~");
        let mut state = egui::TextEdit::load_state(&h.ctx, field_id()).unwrap();
        state
            .cursor
            .set_char_range(Some(CCursorRange::two(CCursor::new(7), CCursor::new(9))));
        state.store(&h.ctx, field_id());
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().text, "~~~\n  한\n  !\n~~~");
        let state = egui::TextEdit::load_state(&h.ctx, field_id()).unwrap();
        assert_eq!(
            state.cursor.char_range().unwrap().as_sorted_char_range(),
            10..10
        );
        assert!(h.state().sent.is_empty());
    }

    #[test]
    fn dock_height_tracks_the_pane_while_short_drafts_stay_short() {
        assert_eq!(message(500.0, false).height(20.0), 168.0);
        assert_eq!(message(740.0, false).height(20.0), 270.0);
        assert_eq!(message(1800.0, false).height(20.0), 408.0);
        assert_eq!(message(300.0, false).height(20.0), 80.0);
        assert_eq!(message(300.0, true).height(20.0), 48.0);
        assert_eq!(Field::QueueEdit.height(20.0), 168.0);
        let mut h = editor("short");
        assert!(h.state().height < 80.0);
        h.state_mut().text = "the quick brown fox\n".repeat(75);
        h.run_steps(4);
        assert!(
            (h.state().height - 230.0).abs() < 2.0,
            "{}",
            h.state().height
        );
        h.state_mut().field = message(300.0, true);
        h.run_steps(4);
        assert!(
            (h.state().height - 48.0).abs() < 2.0,
            "{}",
            h.state().height
        );
    }

    #[test]
    fn queue_button_still_submits_the_verbatim_code_draft() -> std::io::Result<()> {
        use crate::chat::{Chat, Provider, Store, Turn, Uuid};
        use std::time::Instant;
        let tmp = tempfile::tempdir()?;
        let cwd = tmp.path().to_owned();
        let store = Store::at(&cwd)?;
        let chats = store.chats()?;
        let id = chats.create(&cwd, Provider::Codex)?;
        let mut chat = Chat::of(id);
        chat.load(&store, &cwd)?;
        chat.turns.push(Turn {
            number: 1,
            session: Uuid::new_v4(),
            state: "running".into(),
            prompt: "prior".into(),
            image_attachments: vec![],
            answer: String::new(),
            error: None,
            created_ms: 0,
            steps: vec![],
            finished_ms: None,
            context_cleared: false,
        });
        let mut width = String::new();
        let mut h = Harness::builder()
            .with_size(egui::vec2(850.0, 680.0))
            .build_ui_state(
                move |ui, chat: &mut Chat| {
                    chat.updated = Some(Instant::now());
                    chat.show(ui, &store, &cwd, &mut width, None);
                },
                chat,
            );
        h.run_steps(3);
        h.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        h.run_steps(2);
        h.input_mut()
            .events
            .push(egui::Event::Paste("```rs\nlet a = 1;".into()));
        h.run_steps(3);
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert!(chats.queue_list(id)?.is_empty());
        assert_eq!(h.state().composer(), "```rs\nlet a = 1;\n");
        h.get_by_label("Queue").click();
        h.run_steps(4);
        assert_eq!(chats.queue_list(id)?[0].prompt, "```rs\nlet a = 1;\n");
        assert_eq!(h.state().composer(), "");
        Ok(())
    }
}
