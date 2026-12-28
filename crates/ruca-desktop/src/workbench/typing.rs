//! What the source editor's keys do beyond a plain text field, as in Orca: Enter keeps the
//! indentation, brackets and quotes close themselves, and the lines of a selection are moved,
//! indented, commented, duplicated and deleted. Without a selection, a whole line is copied,
//! cut and pasted.
//!
//! They are taken from the input before egui's field is drawn, and each is one step of the
//! field's own undo. Everything else is left to egui: pasted text, and all that an input
//! method composes, together with the keys pressed meanwhile.
mod language;

use super::{
    Path, egui,
    note_links::{NoteIndex, Offer},
};
use crate::document::Text;
use egui::{
    Context, Event, EventFilter, Id, ImeEvent, Key, TextEdit, Ui,
    text::{CCursor, CCursorRange},
    text_edit::TextEditOutput,
    text_selection::LabelSelectionState,
};
use language::Language;
use std::ops::Range;

/// A key that means more here than to egui.
#[derive(Clone, Copy, PartialEq)]
enum Aid {
    Enter,
    Indent,
    Outdent,
    Comment,
    /// A bracket or a quote.
    Type(char),
    Backspace,
    /// The lines go up, or down.
    Move(bool),
    /// The caret stays in the upper copy, or goes to the lower one.
    Duplicate(bool),
    Delete,
    /// A new line comes in above the caret's, or below it, wherever in it the caret is.
    Insert(bool),
    IndentLines,
    SelectLine,
    /// These two take the whole line when nothing is selected.
    Copy,
    Cut,
    /// The line these took comes in above the caret's.
    PasteLine,
    /// One for the list of notes below the caret.
    Note(Key),
}

/// What has become of a key.
enum Done {
    /// It is the field's own.
    Left,
    Nothing,
    /// The text changed, or the caret went over a character that is there already.
    Edited,
}

/// What an input method has in the field.
#[derive(Clone, Copy, Default, PartialEq)]
enum Composed {
    #[default]
    Nothing,
    /// Text it is composing, which is selected.
    Open,
    /// The same after it was switched off. It commits this text next, or gave it up.
    Left,
}

impl Aid {
    fn of(event: &Event) -> Option<Self> {
        if let Event::Text(text) = event {
            let mut typed = text.chars();
            let c = typed.next().filter(|c| "()[]{}\"'`".contains(*c))?;
            return typed.next().is_none().then_some(Self::Type(c));
        }
        match event {
            Event::Copy => return Some(Self::Copy),
            Event::Cut => return Some(Self::Cut),
            _ => {}
        }
        let Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            return None;
        };
        let command = modifiers.command || modifiers.ctrl;
        Some(match key {
            Key::Enter if !command => Self::Enter,
            Key::Enter if modifiers.command && !modifiers.alt => Self::Insert(modifiers.shift),
            Key::Tab if modifiers.shift => Self::Outdent,
            Key::Tab => Self::Indent,
            Key::Backspace if modifiers.is_none() => Self::Backspace,
            // Shift is part of typing `/` on many keyboards.
            Key::Slash if modifiers.command && !modifiers.alt => Self::Comment,
            Key::ArrowUp | Key::ArrowDown if modifiers.alt && !command => {
                let up = *key == Key::ArrowUp;
                if modifiers.shift {
                    Self::Duplicate(up)
                } else {
                    Self::Move(up)
                }
            }
            Key::K if modifiers.command && modifiers.shift && !modifiers.alt => Self::Delete,
            // With Alt these write a bracket on many keyboards.
            Key::CloseBracket if modifiers.command && !modifiers.alt && !modifiers.shift => {
                Self::IndentLines
            }
            Key::OpenBracket if modifiers.command && !modifiers.alt && !modifiers.shift => {
                Self::Outdent
            }
            // Only comes here once no command has it: by default it is the right sidebar's.
            Key::L if modifiers.command && !modifiers.alt && !modifiers.shift => Self::SelectLine,
            _ => return None,
        })
    }
}

/// What an editor keeps of its keys while it has the keyboard.
#[derive(Clone, Default)]
struct State {
    composed: Composed,
    /// Keys that came in one frame with something egui has to do first.
    waiting: Vec<Event>,
    /// The pass this is from. Only the next one goes on with it.
    pass: u64,
    /// The caret behind indentation that Enter put in, until anything else is done.
    blank: Option<usize>,
    /// The pairs closed here that the caret is still in, the outermost first: how many
    /// characters are before and behind each.
    pairs: Vec<[usize; 2]>,
    /// When a key last changed the text.
    edited: Option<f64>,
    /// Text was typed in this frame.
    typed: bool,
    offer: Offer,
    /// The marked row of the list was pressed with the pointer.
    chosen: bool,
}

/// The line last copied without a selection, as it went to the clipboard.
fn copied_line() -> Id {
    Id::new("editor-copied-line")
}

/// Does the keys of this frame that are not left to the field. Tells whether one was an edit.
/// Of a text that is `read_only` they can only copy and select.
pub(super) fn keys(ui: &mut Ui, id: Id, path: &Path, text: &mut Text, read_only: bool) -> bool {
    let kept = id.with("typing");
    let state = ui.data_mut(|d| d.remove_temp::<State>(kept));
    // Behind a dialog the keys are the dialog's, whose Enter must not be lost.
    if !ui.memory(|m| m.has_focus(id) && m.top_modal_layer().is_none()) {
        return false;
    }
    let pass = ui.ctx().cumulative_pass_nr();
    let mut state = state
        .filter(|state| state.pass + 1 == pass)
        .unwrap_or_default();
    state.pass = pass;
    let mut events = std::mem::take(&mut state.waiting);
    ui.input_mut(|i| events.append(&mut i.events));

    let mut left = vec![];
    if crate::text_menu::changes(ui.ctx(), id) {
        left.append(&mut events);
    }
    if !state.pairs.is_empty() {
        let (caret, length) = (caret(ui.ctx(), id, text), text.chars().count());
        let caret = caret.as_sorted_char_range();
        state
            .pairs
            .retain(|[before, behind]| *before < caret.start && caret.end + behind < length);
    }
    let (mut busy, mut changed) = (false, false);
    if std::mem::take(&mut state.chosen) {
        // Before all that follows, and also when an input method has not ended its syllable.
        state.composed = Composed::Nothing;
        let done = Aid::Note(Key::Enter).run(ui, id, path, text, &mut state);
        changed = matches!(done, Done::Edited);
    }
    // An input method sent something in this frame, and has committed what it composed.
    let (mut method, mut committed) = (false, false);
    let mut events = events.into_iter();
    while let Some(mut event) = events.next() {
        // macOS commits a Korean syllable together with the character typed after it, in two
        // pieces. The second one is that character, which may close a bracket here.
        if committed
            && state.composed == Composed::Nothing
            && let Event::Ime(ImeEvent::Commit(text)) = &mut event
        {
            event = Event::Text(std::mem::take(text));
            // The input method came on for that piece alone. Left on, egui would take what is
            // composed next before the character.
            left.pop_if(|event| *event == Event::Ime(ImeEvent::Enabled));
        }
        if let Event::Ime(ime) = &event {
            state.composed = match ime {
                ImeEvent::Preedit(text) if !text.is_empty() => Composed::Open,
                ImeEvent::Preedit(_) | ImeEvent::Commit(_) => Composed::Nothing,
                ImeEvent::Disabled if state.composed == Composed::Open => Composed::Left,
                _ => state.composed,
            };
            method = true;
            committed |= matches!(ime, ImeEvent::Commit(_));
            left.push(event);
            continue;
        }
        if state.composed == Composed::Open {
            left.push(event);
            continue;
        }
        let aid = state.offer.takes(&event).map(Aid::Note);
        let aid = aid.or_else(|| match &event {
            Event::Paste(text) => {
                let line = ui.data(|d| d.get_temp::<String>(copied_line()));
                (line.as_ref() == Some(text)).then_some(Aid::PasteLine)
            }
            event => Aid::of(event),
        });
        let aid = match aid {
            Some(Aid::Copy | Aid::Cut) if read_only => Some(Aid::Copy),
            aid => aid.filter(|aid| !read_only || *aid == Aid::SelectLine),
        };
        let aid = aid.filter(|_| state.composed == Composed::Nothing);
        // egui takes what an input method sent before any other key of a frame, and drops some
        // of those. Before a key here it must have done all others: it alone knows where the
        // caret will be. Only Backspace, held down, would fall behind by that.
        if method && is_key(&event) && acts(&event)
            || busy && aid.is_some_and(|aid| aid != Aid::Backspace)
        {
            let (keys, others): (Vec<_>, _) =
                std::iter::once(event).chain(&mut events).partition(is_key);
            state.waiting = keys;
            left.extend(others);
            ui.ctx().request_repaint();
            break;
        }
        let aid = aid.filter(|_| !busy);
        match aid.map_or(Done::Left, |aid| aid.run(ui, id, path, text, &mut state)) {
            Done::Left => {
                if acts(&event) {
                    busy = true;
                    state.composed = Composed::Nothing;
                }
                left.push(event);
            }
            Done::Nothing => {}
            Done::Edited => {
                changed = true;
                state.typed |= matches!(aid, Some(Aid::Type(_)));
            }
        }
    }
    if left.iter().any(acts) {
        state.blank = None;
    }
    state.typed |= left.iter().any(|event| {
        matches!(event, Event::Text(text) | Event::Ime(ImeEvent::Preedit(text) | ImeEvent::Commit(text))
            if !text.is_empty())
    });
    ui.input_mut(|i| i.events = left);

    let now = ui.input(|i| i.time);
    if changed {
        state.edited = Some(now);
    }
    // egui shows the caret at once only after an edit of its own.
    let blink = ui.visuals().text_cursor.on_duration;
    match state.edited.map(|at| blink - (now - at) as f32) {
        Some(left) if left > 0. => {
            ui.visuals_mut().text_cursor.blink = false;
            ui.ctx().request_repaint_after_secs(left);
        }
        _ => state.edited = None,
    }
    ui.data_mut(|d| d.insert_temp(kept, state));
    changed
}

/// What is kept for the field `id`. One that is not drawn any more keeps its last state.
fn kept(ctx: &Context, id: Id) -> Option<State> {
    let state = ctx.data(|d| d.get_temp::<State>(id.with("typing")));
    state.filter(|state| state.pass + 1 >= ctx.cumulative_pass_nr())
}

/// Whether an input method has text in the field `id` that it can still change.
pub(crate) fn composing(ctx: &Context, id: Id) -> bool {
    kept(ctx, id).is_some_and(|state| state.composed == Composed::Open)
}

/// Whether the list of notes is shown in the field `id`, which takes Escape before others do.
pub(super) fn lists(ctx: &Context, id: Id) -> bool {
    kept(ctx, id).is_some_and(|state| state.offer.is_shown())
}

/// Shows below the caret what a `[[` just typed in the document `own` can lead to: the notes of
/// `index` in the workspace `root`, or headings.
pub(super) fn offer(
    ui: &Ui,
    output: &TextEditOutput,
    text: &str,
    index: &mut NoteIndex,
    [root, own]: [&Path; 2],
) {
    let id = output.response.id;
    let kept = id.with("typing");
    let Some(mut state) = ui.data_mut(|d| d.remove_temp::<State>(kept)) else {
        return;
    };
    let typed = std::mem::take(&mut state.typed);
    if typed || state.offer.is_open() {
        let range = output.state.cursor.char_range();
        let range = range.map(|range| range.sorted_cursors().map(|at| byte(text, at.index)));
        let caret = match range {
            // What an input method composes is selected.
            Some([start, end]) if start == end || state.composed != Composed::Nothing => Some(end),
            _ => None,
        };
        let composing = state.composed != Composed::Nothing;
        let input = [typed, composing];
        let offer = &mut state.offer;
        offer.update(ui.ctx(), text, caret, input, index, [root, own]);
        if state.offer.show(ui, output) {
            state.chosen = true;
            ui.ctx().request_repaint();
        }
        if state.offer.is_shown() {
            // egui would take the keyboard from the field on Escape.
            let keys = EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            };
            ui.memory_mut(|m| m.set_focus_lock_filter(id, keys));
        }
    }
    ui.data_mut(|d| d.insert_temp(kept, state));
}

/// Where a place in the text is once `range` was replaced by something `length` long: behind it
/// if it was there, and else at the same character.
pub(super) fn moved(at: usize, range: &Range<usize>, length: usize) -> usize {
    if at < range.start {
        at
    } else {
        at.max(range.end) - range.len() + length
    }
}

/// Puts `with` in the place of `range`, which nobody typed, as a step of the field's own undo.
/// The caret goes behind it if it was there.
pub(super) fn insert(ctx: &Context, id: Id, text: &mut Text, range: Range<usize>, with: &str) {
    let before = caret(ctx, id, text);
    let [anchor, head] =
        [before.secondary, before.primary].map(|c| moved(byte(text, c.index), &range, with.len()));
    let edit = Edit {
        range,
        with: with.to_owned(),
        select: anchor.min(head)..anchor.max(head),
    };
    apply(ctx, id, text, edit, head < anchor);
}

/// Does `changes`, which are in the order of the text, as one step of the field's own undo.
/// What is selected stays with its text, unless `select` names something else in the new one.
/// Tells whether the text is another one now.
pub(crate) fn change(
    ctx: &Context,
    id: Id,
    text: &mut Text,
    changes: Vec<(Range<usize>, String)>,
    select: Option<Range<usize>>,
) -> bool {
    if changes.is_empty() {
        return false;
    }
    let changes = Changes(changes);
    let select = select.unwrap_or_else(|| {
        let (select, _) = selected(ctx, id, text);
        let end = changes.moved(select.end, !select.is_empty());
        changes.moved(select.start, false)..end
    });
    let edit = changes.select(text, select);
    apply(ctx, id, text, edit, false)
}

/// The characters selected in the field `id`, in bytes of its text, and the end that moves.
pub(super) fn selected(ctx: &Context, id: Id, text: &str) -> (Range<usize>, usize) {
    let range = caret(ctx, id, text);
    let [start, end] = range.sorted_cursors().map(|c| byte(text, c.index));
    (start..end, byte(text, range.primary.index))
}

/// [`selected`], but an end in the middle of a `\r\n` stays there: a match can end there, too.
pub(super) fn selected_exactly(ctx: &Context, id: Id, text: &str) -> Range<usize> {
    let [start, end] = caret(ctx, id, text)
        .sorted_cursors()
        .map(|c| exact(text, c.index));
    start..end
}

/// Whether egui's field may do something with the event that a later key depends on.
pub(super) fn acts(event: &Event) -> bool {
    match event {
        // Without a modifier it is the text after it that is typed.
        Event::Key {
            key,
            pressed,
            modifiers,
            ..
        } => {
            let typed = (Key::Colon..=Key::Z).contains(key);
            *pressed && !(typed && !modifiers.command && !modifiers.ctrl)
        }
        Event::PointerMoved(_)
        | Event::MouseMoved(_)
        | Event::PointerGone
        | Event::MouseWheel { .. }
        | Event::WindowFocused(_) => false,
        _ => true,
    }
}

fn is_key(event: &Event) -> bool {
    matches!(
        event,
        Event::Key { .. }
            | Event::Text(_)
            | Event::Paste(_)
            | Event::Copy
            | Event::Cut
            | Event::Ime(_)
    )
}

/// A replacement in the text, in bytes, and what is selected after it.
pub(super) struct Edit {
    pub range: Range<usize>,
    pub with: String,
    pub select: Range<usize>,
}

fn caret(ctx: &Context, id: Id, text: &str) -> CCursorRange {
    let field = TextEdit::load_state(ctx, id);
    field
        .and_then(|field| field.cursor.char_range())
        // Where egui has the caret of a field nobody clicked.
        .unwrap_or_else(|| CCursorRange::one(CCursor::new(text.chars().count())))
}

impl Aid {
    fn run(self, ui: &Ui, id: Id, path: &Path, text: &mut Text, state: &mut State) -> Done {
        if self == Self::Backspace && state.pairs.is_empty() {
            return Done::Left;
        }
        let before = caret(ui.ctx(), id, text);
        let [anchor, head] = [before.secondary, before.primary].map(|c| byte(text, c.index));
        let select = anchor.min(head)..anchor.max(head);
        if matches!(self, Self::Copy | Self::Cut) {
            // A label can have a selection while the keyboard is here, and is copied then.
            if !select.is_empty() || LabelSelectionState::load(ui.ctx()).has_selection() {
                ui.data_mut(|d| d.remove_temp::<String>(copied_line()));
                return Done::Left;
            }
            let line = text[line_at(text, head)].to_owned() + "\n";
            ui.data_mut(|d| d.insert_temp(copied_line(), line.clone()));
            ui.ctx().copy_text(line);
        }
        let language = Language::of(path);
        let blank = state.blank.take() == Some(before.primary.index);
        let edit = match self {
            Self::Enter => enter(text, select, &language, blank),
            Self::Indent => indent(text, select, Step::of(text, &language)),
            Self::Outdent => outdent(text, select, Step::of(text, &language)),
            Self::Comment => comment(text, select, &language),
            Self::Move(up) => move_lines(text, select, up),
            Self::Duplicate(up) => duplicate_lines(text, select, up),
            Self::Delete => delete_lines(text, select, head),
            Self::Cut => {
                let edit = delete_lines(text, select, head);
                Edit {
                    select: edit.range.start..edit.range.start,
                    ..edit
                }
            }
            Self::Copy => return Done::Nothing,
            Self::PasteLine => {
                let line = ui.data(|d| d.get_temp::<String>(copied_line()));
                // Over a selection it is text like any other.
                let Some(line) = line.filter(|_| select.is_empty()) else {
                    return Done::Left;
                };
                let start = line_start(text, head);
                let with = line.trim_end_matches('\n').to_owned() + newline(text, head);
                Edit {
                    range: start..start,
                    select: head + with.len()..head + with.len(),
                    with,
                }
            }
            Self::Insert(above) => {
                let line = line_at(text, head);
                let end = if above {
                    line.start.checked_sub(1).map(|at| line_at(text, at).end)
                } else {
                    Some(line.end)
                };
                match end {
                    Some(end) => enter(text, end..end, &language, blank && !above),
                    None => Edit {
                        range: 0..0,
                        with: newline(text, 0).to_owned(),
                        select: 0..0,
                    },
                }
            }
            Self::IndentLines => indent_lines(text, select, Step::of(text, &language)),
            Self::SelectLine => {
                let end = next_line(text, select.end).unwrap_or(text.len());
                Changes(vec![]).select(text, line_start(text, select.start)..end)
            }
            Self::Type(c) if select.is_empty() => {
                let at = select.start;
                let behind = text[at..].chars().count();
                let next = text[at..].chars().next();
                let escaped = is_quote(c) && text[..at].ends_with('\\');
                if next == Some(c)
                    && !escaped
                    && state.pairs.last().is_some_and(|pair| pair[1] + 1 == behind)
                {
                    state.pairs.pop();
                    Edit {
                        range: at..at + 1,
                        with: c.into(),
                        select: at + 1..at + 1,
                    }
                } else if let Some(close) = closes(path, text, at, c, &language) {
                    state.pairs.push([text[..at].chars().count(), behind]);
                    Edit {
                        range: select,
                        with: format!("{c}{close}"),
                        select: at + 1..at + 1,
                    }
                } else {
                    return Done::Left;
                }
            }
            Self::Type(c) => match surround(text, select, c, &language) {
                Some(edit) => edit,
                None => return Done::Left,
            },
            Self::Backspace => {
                let at = select.start;
                let (behind, caret) = (text[at..].chars().count(), before.primary.index);
                let here = select.is_empty()
                    && state
                        .pairs
                        .last()
                        .is_some_and(|pair| [pair[0] + 1, pair[1] + 1] == [caret, behind]);
                // Another program may have written the file since.
                let open = text[..at].chars().last().filter(|_| here);
                let Some(close) = open.and_then(closer) else {
                    return Done::Left;
                };
                if !text[at..].starts_with(close) {
                    return Done::Left;
                }
                Edit {
                    range: at - 1..at + 1,
                    with: String::new(),
                    select: at - 1..at - 1,
                }
            }
            Self::Note(key) => match state.offer.press(key, text, select) {
                Some(edit) => edit,
                None => return Done::Nothing,
            },
        };
        // Two equal lines change places, too, and the caret goes along.
        let backwards = head < anchor && self != Self::SelectLine;
        let changed = apply(ui.ctx(), id, text, edit, backwards);
        if matches!(self, Self::Enter | Self::Insert(_)) {
            state.blank = Some(caret(ui.ctx(), id, text).primary.index);
        }
        if changed || matches!(self, Self::Type(_)) {
            Done::Edited
        } else {
            Done::Nothing
        }
    }
}

/// Does `edit` as one step of the field's own undo, and selects what it says, from its end if
/// `backwards`. Tells whether the text is another one now.
fn apply(ctx: &Context, id: Id, text: &mut Text, edit: Edit, backwards: bool) -> bool {
    let same = text[edit.range.clone()] == edit.with;
    let old = (caret(ctx, id, text), text.to_string());
    if !same {
        text.replace_range(edit.range, &edit.with);
    }
    let [start, end] =
        [edit.select.start, edit.select.end].map(|at| CCursor::new(text[..at].chars().count()));
    let after = if backwards {
        CCursorRange::two(end, start)
    } else {
        CCursorRange::two(start, end)
    };
    let mut field = TextEdit::load_state(ctx, id).unwrap_or_default();
    field.cursor.set_char_range(Some(after));
    if !same {
        let new = (after, text.to_string());
        // shortcut: copies up to a hundred texts, 6 ms at 1 MB and 40 ms at 4 MB. Keep the
        // changes only once larger files can be edited.
        let mut undo = field.undoer();
        undo.add_undo(&old);
        // Fed first, it forgets what could be done again.
        undo.feed_state(ctx.input(|i| i.time), &new);
        undo.add_undo(&new);
        field.set_undoer(undo);
    }
    field.store(ctx, id);
    !same
}

/// Where a character begins.
fn exact(text: &str, char: usize) -> usize {
    let mut chars = text.chars();
    if char > 0 {
        chars.nth(char - 1);
    }
    text.len() - chars.as_str().len()
}

/// The same, or the `\r\n` it would otherwise be in the middle of.
fn byte(text: &str, char: usize) -> usize {
    let at = exact(text, char);
    let split = text[..at].ends_with('\r') && text[at..].starts_with('\n');
    at - usize::from(split)
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |newline| newline + 1)
}

/// How a line is indented.
fn lead(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// The lines a selection is on, without their line breaks. The one at whose beginning it ends
/// is not selected.
fn lines(text: &str, select: &Range<usize>) -> Vec<Range<usize>> {
    let mut start = line_start(text, select.start);
    let mut lines = vec![];
    loop {
        let end = text[start..].find('\n').map_or(text.len(), |n| start + n);
        let cr = text[start..end].ends_with('\r');
        lines.push(start..end - usize::from(cr));
        start = end + 1;
        if end == text.len() || start >= select.end {
            return lines;
        }
    }
}

/// The line break of the line at `at`, or of the one before if it has none.
fn newline(text: &str, at: usize) -> &'static str {
    let end = text[at..].find('\n').map(|n| at + n);
    let end = end.or_else(|| text[..at].rfind('\n'));
    if end.is_some_and(|end| text[..end].ends_with('\r')) {
        "\r\n"
    } else {
        "\n"
    }
}

/// One step of indentation.
#[derive(Clone, Copy)]
struct Step {
    tab: bool,
    size: usize,
}

impl Step {
    /// What the file is indented with, found the way Monaco does it.
    fn of(text: &str, language: &Language) -> Self {
        let mut step = Self {
            tab: language.tabs,
            size: language.size,
        };
        if step.tab {
            return step;
        }
        let (mut tabs, mut spaces, mut before) = (0, 0, 0);
        let mut changes = [0; 9];
        for line in text.lines().take(10_000) {
            let lead = lead(line);
            if lead.len() == line.len() {
                continue;
            }
            if lead.contains('\t') {
                tabs += 1;
                continue;
            }
            spaces += usize::from(lead.len() > 1);
            if let Some(count) = changes.get_mut(lead.len().abs_diff(before)) {
                *count += 1;
            }
            before = lead.len();
        }
        step.tab = tabs > spaces;
        let most = [2, 4, 6, 8, 3, 5, 7]
            .into_iter()
            .rev()
            .max_by_key(|size| changes[*size]);
        if let Some(size) = most.filter(|size| !step.tab && changes[*size] > 0) {
            // Lines two steps apart look like one wide step.
            let two = size == 4 && changes[2] * 2 >= changes[4];
            step.size = if two { 2 } else { size };
        }
        step
    }

    /// One step more on a line that is indented with `lead`.
    fn after(self, lead: &str) -> String {
        if self.tab || lead.contains('\t') {
            "\t".into()
        } else {
            " ".repeat(self.size)
        }
    }

    /// From `column` of a line that is indented with `lead` to where the next step begins.
    fn to_next(self, lead: &str, column: usize) -> String {
        let mut step = self.after(lead);
        if !step.starts_with('\t') {
            step.truncate(self.size - column % self.size);
        }
        step
    }
}

/// Changes in the order of the text, each of which puts something in or takes something out.
struct Changes(Vec<(Range<usize>, String)>);

impl Changes {
    /// Where a place in the text is afterwards: `behind` what is put in right there, or before.
    fn moved(&self, at: usize, behind: bool) -> usize {
        let (mut added, mut removed) = (0, 0);
        for (range, with) in &self.0 {
            if range.start > at || range.start == at && !behind {
                break;
            }
            added += with.len();
            removed += range.end.min(at) - range.start;
        }
        at + added - removed
    }

    fn select(self, text: &str, select: Range<usize>) -> Edit {
        let start = self.0.first().map_or(0, |(range, _)| range.start);
        let (mut with, mut at) = (String::new(), start);
        for (range, new) in &self.0 {
            with += &text[at..range.start];
            with += new;
            at = range.end;
        }
        Edit {
            range: start..at,
            with,
            select,
        }
    }
}

fn enter(text: &str, select: Range<usize>, language: &Language, blank: bool) -> Edit {
    let start = line_start(text, select.start);
    let before = &text[start..select.start];
    let rest = text[select.end..].split('\n').next().unwrap_or_default();
    let lead = lead(before);
    let mut with = newline(text, select.end).to_owned();
    with += lead;
    let mut range = select;
    // Indentation that Enter put in and nothing was typed after is not left on an empty line.
    if blank && range.is_empty() && lead == before && rest.trim_end_matches('\r').is_empty() {
        range.start = start;
    }
    let mut caret = range.start + with.len();
    if language.opens(before) {
        let step = Step::of(text, language).after(lead);
        let next = rest.trim_start_matches([' ', '\t']);
        let pair = matches!(
            (before.trim_end().chars().last(), next.chars().next()),
            (Some('('), Some(')')) | (Some('['), Some(']')) | (Some('{'), Some('}'))
        );
        caret += step.len();
        if pair {
            let closer = with.clone();
            range.end += rest.len() - next.len();
            with = with + &step + &closer;
        } else {
            with += &step;
        }
    }
    Edit {
        range,
        with,
        select: caret..caret,
    }
}

fn indent(text: &str, select: Range<usize>, step: Step) -> Edit {
    if select.is_empty() {
        let before = &text[line_start(text, select.start)..select.start];
        let column = before.chars().fold(0, |column, c| match c {
            '\t' => (column / step.size + 1) * step.size,
            _ => column + 1,
        });
        let with = step.to_next(lead(before), column);
        let caret = select.start + with.len();
        return Edit {
            range: select,
            with,
            select: caret..caret,
        };
    }
    indent_lines(text, select, step)
}

fn indent_lines(text: &str, select: Range<usize>, step: Step) -> Edit {
    // Empty lines are left alone, but not the one the caret is in.
    let caret = select.is_empty();
    shift(text, select, |line| {
        let lead = lead(line);
        let with = step.to_next(lead, lead.len());
        (caret || !line.is_empty()).then_some((0, with))
    })
}

fn outdent(text: &str, select: Range<usize>, step: Step) -> Edit {
    shift(text, select, |line| {
        let spaces = line.len() - line.trim_start_matches(' ').len();
        let tab = line[spaces..].starts_with('\t') && spaces < step.size;
        let over = if spaces == 0 || tab {
            spaces + usize::from(tab)
        } else {
            (spaces - 1) % step.size + 1
        };
        (over > 0).then(|| (over, String::new()))
    })
}

/// Replaces at the beginning of each line as many bytes as `change` tells.
fn shift(
    text: &str,
    select: Range<usize>,
    change: impl Fn(&str) -> Option<(usize, String)>,
) -> Edit {
    let lines = lines(text, &select);
    let changes = lines.iter().filter_map(|line| {
        let (over, with) = change(&text[line.clone()])?;
        Some((line.start..line.start + over, with))
    });
    let changes = Changes(changes.collect());
    let [mut start, end] = [select.start, select.end].map(|at| changes.moved(at, true));
    // A selection that begins in the indentation still holds all of the line's text.
    let first = &text[lines[0].clone()];
    if !select.is_empty() && select.start <= lines[0].start + lead(first).len() {
        start = start.min(select.start);
    }
    changes.select(text, start..end)
}

fn comment(text: &str, select: Range<usize>, language: &Language) -> Edit {
    let lines = lines(text, &select);
    if let Some(token) = language.line {
        return comment_lines(text, select, &lines, token);
    }
    let Some([open, close]) = language.block else {
        return Changes(vec![]).select(text, select);
    };
    let (first, last) = (&lines[0], &lines[lines.len() - 1]);
    let start = first.start + lead(&text[first.clone()]).len();
    let end = start + text[start..last.end].trim_end().len();
    let inner = text[start..end].strip_prefix(open);
    let inner = inner.and_then(|inner| inner.strip_suffix(close));
    let changes = match inner.filter(|inner| is_one_comment(inner, open, close)) {
        Some(inner) => {
            let rest = inner.strip_prefix(' ').unwrap_or(inner);
            let body = rest.strip_suffix(' ').unwrap_or(rest);
            let from = start + open.len() + inner.len() - rest.len();
            Changes(vec![
                (start..from, String::new()),
                (from + body.len()..end, String::new()),
            ])
        }
        None => Changes(vec![
            (start..start, format!("{open} ")),
            (end..end, format!(" {close}")),
        ]),
    };
    // The caret stays in the text, and so inside the comment.
    let [start, end] = [select.start, select.end].map(|at| {
        if start == end && at == start {
            start + changes.0[0].1.len()
        } else {
            changes.moved(at, at < end)
        }
    });
    changes.select(text, start..end)
}

fn comment_lines(text: &str, select: Range<usize>, lines: &[Range<usize>], token: &str) -> Edit {
    let line = |line: &Range<usize>| {
        let text = &text[line.clone()];
        text.split_at(lead(text).len())
    };
    // Empty lines are left alone, unless there is nothing else.
    let empty = lines.iter().all(|at| line(at).1.is_empty());
    let lines = lines.iter().filter(|at| empty || !line(at).1.is_empty());
    let commented = |body: &str| {
        let rest = body.strip_prefix(token)?;
        // `REMOTE` is no comment.
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        (!word(token.chars().last()) || !word(rest.chars().next()))
            .then(|| token.len() + usize::from(rest.starts_with(' ')))
    };
    let changes = if lines.clone().all(|at| commented(line(at).1).is_some()) {
        let removed = lines.filter_map(|at| {
            let (lead, body) = line(at);
            let start = at.start + lead.len();
            Some((start..start + commented(body)?, String::new()))
        });
        removed.collect()
    } else {
        let column = lines.clone().map(|at| line(at).0.len()).min();
        let column = column.unwrap_or_default();
        let added = lines.map(|at| {
            let start = at.start + column;
            (start..start, format!("{token} "))
        });
        added.collect()
    };
    let changes = Changes(changes);
    // A caret stays with the text it is in front of.
    let start = changes.moved(select.start, select.is_empty());
    let end = changes.moved(select.end, true);
    changes.select(text, start..end)
}

/// Whether a comment opened before `inner` is only closed behind it.
fn is_one_comment(inner: &str, open: &str, close: &str) -> bool {
    let (mut rest, mut depth) = (inner, 0);
    while let Some(end) = rest.find(close) {
        match rest[..end].find(open) {
            Some(start) => {
                depth += 1;
                rest = &rest[start + open.len()..];
            }
            None if depth == 0 => return false,
            None => {
                depth -= 1;
                rest = &rest[end + close.len()..];
            }
        }
    }
    true
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | '`')
}

fn closer(c: char) -> Option<char> {
    match c {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        c => is_quote(c).then_some(c),
    }
}

/// What is put in behind `c` when it is typed at `at`, by Monaco's rules.
fn closes(path: &Path, text: &str, at: usize, c: char, language: &Language) -> Option<char> {
    let close = closer(c)?;
    let quote = is_quote(c);
    if let Some(next) = text[at..].chars().next()
        && !next.is_ascii_whitespace()
        && !";:.,=}])>".contains(next)
        && (quote || !is_quote(next))
    {
        return None;
    }
    if !quote {
        return Some(close);
    }
    let line = &text[line_start(text, at)..at];
    let word = |last: char| last.is_alphanumeric() || last == '_';
    if !language.quotes.contains(c)
        || line.ends_with('\\')
        || c != '`' && line.ends_with(word)
        // The third one of `"""`.
        || line.ends_with(&format!("{c}{c}"))
        || line.replace(&format!("\\{c}"), "").matches(c).count() % 2 == 1
    {
        return None;
    }
    let code = super::brackets::is_code(path, text, at)
        .unwrap_or_else(|| language.line.is_none_or(|token| !line.contains(token)));
    code.then_some(close)
}

fn surround(text: &str, select: Range<usize>, c: char, language: &Language) -> Option<Edit> {
    let close = closer(c).filter(|_| !is_quote(c) || language.around.contains(c))?;
    let inner = &text[select.clone()];
    // A quote is typed over another to change it.
    let other = is_quote(c) && matches!(inner, "\"" | "'" | "`");
    if other || inner.trim().is_empty() {
        return None;
    }
    let changes = Changes(vec![
        (select.start..select.start, c.into()),
        (select.end..select.end, close.into()),
    ]);
    Some(changes.select(text, select.start + 1..select.end + 1))
}

/// Where the line after the one that ends at `end` begins.
fn next_line(text: &str, end: usize) -> Option<usize> {
    text[end..].find('\n').map(|newline| end + newline + 1)
}

fn line_at(text: &str, at: usize) -> Range<usize> {
    lines(text, &(at..at)).remove(0)
}

fn move_lines(text: &str, select: Range<usize>, up: bool) -> Edit {
    let lines = lines(text, &select);
    let (start, end) = (lines[0].start, lines[lines.len() - 1].end);
    // The line break in between stays there, so that the last line of a file still has none.
    let (upper, lower) = if up && start > 0 {
        (line_at(text, start - 1), start..end)
    } else if let Some(next) = next_line(text, end).filter(|_| !up) {
        (start..end, line_at(text, next))
    } else {
        return Changes(vec![]).select(text, select);
    };
    let between = upper.end..lower.start;
    let range = upper.start..lower.end;
    let (to, after) = if up {
        (range.start, between.len())
    } else {
        let below = next_line(text, lower.end).map_or(0, |next| next - lower.end);
        (range.end - (end - start), below)
    };
    let with = [lower, between, upper].map(|part| &text[part]).concat();
    // A selection up to the beginning of the next line still ends there, behind another line break.
    let moved = |at: usize| to + at.min(end) - start + if at > end { after } else { 0 };
    Edit {
        select: moved(select.start)..moved(select.end),
        range,
        with,
    }
}

fn duplicate_lines(text: &str, select: Range<usize>, up: bool) -> Edit {
    let lines = lines(text, &select);
    let (start, end) = (lines[0].start, lines[lines.len() - 1].end);
    let with = match next_line(text, end) {
        Some(next) => text[start..next].to_owned(),
        None => text[start..end].to_owned() + newline(text, start),
    };
    let by = if up { 0 } else { with.len() };
    Edit {
        range: start..start,
        with,
        select: select.start + by..select.end + by,
    }
}

fn delete_lines(text: &str, select: Range<usize>, head: usize) -> Edit {
    let lines = lines(text, &select);
    let (start, end) = (lines[0].start, lines[lines.len() - 1].end);
    let column = text[line_start(text, head)..head].chars().count();
    let (range, line) = match next_line(text, end) {
        Some(next) => (start..next, line_at(text, next)),
        // The line break before the last line goes with it.
        None if start > 0 => {
            let above = line_at(text, start - 1);
            (above.end..end, above)
        }
        None => (start..end, end..end),
    };
    let mut chars = text[line.clone()].char_indices();
    let at = chars
        .nth(column)
        .map_or(line.end, |(at, _)| line.start + at);
    let at = if at >= range.end {
        at - range.len()
    } else {
        at
    };
    Edit {
        range,
        with: String::new(),
        select: at..at,
    }
}
