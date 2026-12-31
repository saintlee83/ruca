//! What Orca's editor does by a key of its own: Find and Replace, the steps through the
//! matches, Word Wrap and Copy Context. The gutter's menu names lines the same way.
use super::{
    Command, Desktop, Page, Tab, editor_view, egui, go_to_line, is_markdown, preview_find,
    text_layout, typing, ui_focus_release,
};
use crate::{
    diff,
    document::Document,
    find::{self, Ask, Find, Step},
    shortcuts, text_menu, toast,
};
use egui::{
    Context, Event, Id, Key, Popup, TextEdit, Ui,
    text::{CCursorRange, LayoutJob},
};
use std::{
    ops::{Range, RangeInclusive},
    path::Path,
    sync::Arc,
};

/// Where the search of the editor `id` is kept while its bar is closed.
fn searched(id: Id) -> Id {
    id.with("searched")
}

fn recall(ctx: &Context, id: Id) -> Find {
    ctx.data(|d| d.get_temp(searched(id))).unwrap_or_default()
}

/// How many matches the keys go forward, or back if it is negative.
fn steps(id: Id) -> Id {
    id.with("find-steps")
}

/// What the find bar leaves to do for the rest of the frame.
#[derive(Default)]
pub(super) struct Shown {
    pub found: Arc<Vec<Range<usize>>>,
    pub current: Option<Range<usize>>,
    /// The place to show, which is selected then.
    pub reveal: Option<Range<usize>>,
    pub edited: bool,
    /// The text gets the keyboard.
    pub focus: bool,
}

/// Draws the find bar of the editor `id`, if it is open, and does what was asked for in it or
/// by a key. It changes the text before that is laid out. `laid` is the last layout, if the
/// text is still the same.
pub(super) fn find_bar(
    ui: &mut Ui,
    id: Id,
    view: &mut editor_view::View,
    doc: &mut Document,
    laid: Option<&Arc<LayoutJob>>,
    focused: bool,
) -> Shown {
    let mut keys = ui.data_mut(|d| d.remove_temp::<isize>(steps(id)));
    // What else was typed in this frame moves the matches or the cursor first.
    if let Some(count) = keys
        && ui.input(|i| i.events.iter().any(typing::acts))
    {
        ui.data_mut(|d| d.insert_temp(steps(id), count));
        ui.ctx().request_repaint();
        keys = None;
    }
    let mut shown = Shown::default();
    let Some(find) = &mut view.find else {
        return shown;
    };
    let (ctx, source) = (ui.ctx().clone(), id.with("source"));
    let idle = ctx.memory(|m| m.focused().is_none());
    let asked = find.asked();
    let mut found = find.found_in(&doc.text, laid);
    let step = find.bar(ui, &found, focused);
    // A search through a large file is slow: not twice for the same question.
    if find.asked() != asked {
        found = find.found_in(&doc.text, laid);
    }
    let steps = match step {
        Some(Step::Next) => 1,
        Some(Step::Previous) => -1,
        _ => keys.unwrap_or(0),
    };
    let replace = matches!(step, Some(Step::Replace | Step::ReplaceAll));
    if steps != 0 || replace {
        // Where the cursor is now, which is not always where it was last drawn.
        find.cursor = typing::selected_exactly(&ctx, source, &doc.text);
    }
    for _ in 0..steps.unsigned_abs() {
        shown.reveal = match find.line() {
            Some(line) => {
                let at = find::line_start(&doc.text, line);
                Some(at..at)
            }
            None => find.go(&found, steps > 0),
        };
    }
    if keys.is_some() && idle {
        // Only text with the keyboard shows what is selected in it.
        shown.focus = true;
    }
    match step {
        Some(Step::Replace | Step::ReplaceAll) if doc.read_only => {
            toast::info(&ctx, "This file is read-only: it was opened anyway.");
        }
        // A match that is not selected yet is only shown, so nothing unseen is replaced.
        Some(Step::Replace) => {
            let current = find.current(&found).map_or(0..0, |at| at..at + 1);
            let changes = find.replacements(&doc.text, &found[current]);
            // The next match is selected by the same step, so that one Undo takes it back.
            if let Some((range, with)) = changes.first() {
                let mut text = doc.text.to_string();
                text.replace_range(range.clone(), with);
                let end = range.start + with.len();
                find.cursor = end..end;
                found = find.found_in(&text, None);
            }
            shown.reveal = find.step(&found, true);
            let select = Some(find.cursor.clone());
            shown.edited = typing::change(&ctx, source, &mut doc.text, changes, select);
        }
        Some(Step::ReplaceAll) => {
            let changes = find.replacements(&doc.text, &found);
            shown.edited = typing::change(&ctx, source, &mut doc.text, changes, None);
            if shown.edited {
                find.cursor = typing::selected_exactly(&ctx, source, &doc.text);
                found = find.found_in(&doc.text, None);
            }
        }
        Some(Step::Close) => {
            let list = typing::lists(&ctx, source);
            // Closing the bar gives the editor the keyboard back.
            shown.focus = !(list && ui.input(|i| i.key_pressed(Key::Escape)));
            if shown.focus {
                find.forget();
                // The keys go on with it, and the bar opens with it again.
                let closed = find.clone();
                ui.data_mut(|d| d.insert_temp(searched(id), closed));
                view.find = None;
                return shown;
            }
        }
        _ => {}
    }
    shown.current = find.current(&found).map(|at| found[at].clone());
    shown.found = found;
    shown
}

/// The last line a selection has something of: none of the one at whose beginning it ends.
fn last_line(selected: &str, last: usize) -> usize {
    last - usize::from(selected.ends_with('\n'))
}

/// `3`, or `3-5` for several.
pub(super) fn said(lines: &RangeInclusive<usize>) -> String {
    let (first, last) = (lines.start(), lines.end());
    if first == last {
        first.to_string()
    } else {
        format!("{first}-{last}")
    }
}

/// The lines the gutter's menu on `line` is for: all selected ones, if it is one of them.
pub(super) fn gutter_lines(
    laid: &text_layout::Layout,
    selected: Option<CCursorRange>,
    line: usize,
) -> RangeInclusive<usize> {
    let lines = selected.filter(|range| !range.is_empty()).map(|range| {
        let [first, last] = range.sorted_cursors().map(|at| laid.place(at.index));
        let text = &laid.text()[first.byte..last.byte];
        first.line..=last_line(text, last.line)
    });
    let lines = lines.filter(|lines| lines.contains(&line));
    lines.unwrap_or(line..=line)
}

/// Selected code as Orca copies it, for a person or an agent: the file, the lines and the code,
/// whose own back quotes cannot end the fence around it.
fn context(file: &Path, text: &str, selected: Range<usize>) -> Option<String> {
    let code = &text[selected.clone()];
    if code.trim().is_empty() {
        return None;
    }
    let first = text[..selected.start].matches('\n').count() + 1;
    let last = last_line(code, first + code.matches('\n').count());
    let label = if first == last { "Line" } else { "Lines" };
    let lines = said(&(first..=last));
    let code = code.replace("\r\n", "\n");
    let code = code.strip_suffix('\n').unwrap_or(&code);
    let fence = "`".repeat((text_menu::longest(code, '`') + 1).max(3));
    let language = file.extension().and_then(|e| e.to_str());
    let language = language.filter(|e| e.chars().all(char::is_alphanumeric));
    let language = language.unwrap_or_default();
    Some(format!(
        "File: {}\n{label}: {lines}\n\n{fence}{language}\n{code}\n{fence}",
        crate::slash_path(file)
    ))
}

impl Desktop {
    /// The document of the file in front, and its editor.
    fn front_file(&self) -> Option<(Id, &Document)> {
        let (file, id) = self.front_editor()?;
        let documents = &self.explorer.as_ref()?.documents;
        let doc = documents.iter().find(|doc| doc.path == file)?;
        Some((id, doc))
    }

    /// Whether the front file is in a tab of its own. The conflict review only has its source.
    fn in_own_tab(&self) -> bool {
        matches!(self.front_tab(), Some(Tab::File(_)))
    }

    /// Whether the front file is compared with the committed one.
    fn front_changes(&self, file: &Path) -> bool {
        let tabs = self.workspace.as_ref().and_then(|w| self.benches.get(w));
        self.in_own_tab() && tabs.is_some_and(|tabs| tabs.changes.contains_key(file))
    }

    /// The file in front, unless a preview is shown in the place of its source.
    fn front_source(&self) -> Option<&Document> {
        let (_, doc) = self.front_file()?;
        let rendered = is_markdown(&doc.path)
            && self.in_own_tab()
            && self.previews.contains(&doc.path)
            && !self.front_changes(&doc.path);
        (!rendered).then_some(doc)
    }

    fn diff_in_front(&self) -> bool {
        let tab = self.front_tab();
        matches!(tab, Some(Tab::Changes | Tab::Diff(_) | Tab::CommitDiff(_)))
    }

    /// Whether one of these commands has something to act on.
    pub(super) fn has_editor_target(&self, command: Command) -> bool {
        let source = self.front_source();
        match command {
            Command::GoToDefinition => {
                self.in_own_tab() && source.is_some_and(crate::search::symbols::supported)
            }
            Command::SymbolBack => source.is_some() && !self.symbol_history.is_empty(),
            Command::ReplaceInEditor => source.is_some_and(|doc| !doc.read_only),
            Command::ToggleWordWrap => source.is_some() || self.diff_in_front(),
            _ => source.is_some(),
        }
    }

    /// Whether the keys pressed now are for the file or the diff in front. A shell, any other
    /// field, a menu and a syllable that is not finished have their own use of them.
    pub(super) fn editor_has_keyboard(&self, ctx: &Context) -> bool {
        let no_field = || {
            let focused = ctx.memory(|m| m.focused());
            focused.is_none_or(|id| TextEdit::load_state(ctx, id).is_none())
        };
        self.tab_ime_owner.is_none()
            && (self.line_shortcut_available(ctx)
                || self.diff_in_front() && !Popup::is_any_open(ctx) && no_field())
    }

    pub(super) fn run_in_editor(&mut self, ctx: &Context, command: Command) {
        match command {
            Command::GoToDefinition => self.definition(ctx, None),
            Command::SymbolBack => self.symbol_back(),
            Command::ReplaceInEditor => self.open_find(ctx, true),
            Command::ToggleWordWrap => {
                let source = self.front_source();
                let wrap = if source.is_some_and(|doc| !self.front_changes(&doc.path)) {
                    &mut self.settings.word_wrap
                } else {
                    &mut self.settings.diff_word_wrap
                };
                *wrap = !*wrap;
            }
            Command::CopyContext => {
                let Some((id, doc)) = self.front_file() else {
                    return;
                };
                let (selected, _) = typing::selected(ctx, id.with("source"), &doc.text);
                // With the keyboard in the preview beside it, nothing in the source looks selected.
                let selected = Some(selected).filter(|_| !preview_find::owns(ctx, id));
                match selected.and_then(|at| context(&doc.path, &doc.text, at)) {
                    Some(text) => toast::copy(ctx, text, "context"),
                    None => toast::info(ctx, "Select the code to copy first."),
                }
            }
            _ => {}
        }
    }

    /// Whether a search is for the rendered text of the file in front.
    fn searches_preview(&self, ctx: &Context, id: Id, file: &Path) -> bool {
        self.in_own_tab()
            && !self.front_changes(file)
            && (self.previews.contains(file)
                || self.side_previews.contains(file) && preview_find::owns(ctx, id))
    }

    /// What is selected in the source in front, if it is in one line. Monaco takes no more
    /// than that into Find.
    fn selected_in_line(&self, ctx: &Context) -> Option<String> {
        let (id, doc) = self.front_file()?;
        let source = id.with("source");
        // What an input method composes is selected too, but not for this.
        if typing::composing(ctx, source) {
            return None;
        }
        let (selected, _) = typing::selected(ctx, source, &doc.text);
        let text = &doc.text[selected];
        let one_line =
            !text.is_empty() && text.len() <= find::LONGEST && !text.contains(['\n', '\r']);
        one_line.then(|| text.to_owned())
    }

    /// Opens the search of the file in front with the text that is selected, or with the last
    /// one. For Replace the keyboard goes to the replacement once there is something to find.
    pub(super) fn open_find(&mut self, ctx: &Context, replace: bool) {
        let Some((id, doc)) = self.front_file() else {
            return;
        };
        let preview = !replace && self.searches_preview(ctx, id, &doc.path);
        self.activate_editor(ctx, id);
        if preview {
            ui_focus_release(ctx);
            preview_find::open(ctx, id);
            return;
        }
        if preview_find::owns(ctx, id) {
            ui_focus_release(ctx);
        }
        let searching = go_to_line::in_find(ctx, id);
        let selected = self.selected_in_line(ctx).filter(|_| !searching);
        let find = self.find.get_or_insert_with(|| recall(ctx, id));
        if let Some(text) = &selected {
            find.take(text);
        }
        let known = (searching || selected.is_some()) && !find.query.is_empty();
        find.focus = Some(replace && known);
        ctx.request_repaint();
    }

    /// Whether a terminal beside the tab in front has the keyboard, or an input method that
    /// writes in some tab.
    fn keys_elsewhere(&self, ctx: &Context) -> bool {
        if self.page != Page::Workbench {
            return false;
        }
        let tabs = self.workspace.as_ref().and_then(|w| self.benches.get(w));
        let mut panes = (tabs.into_iter())
            .flat_map(|tabs| tabs.terminals())
            .flat_map(|split| split.leaves());
        let typing = panes.any(|pane| ctx.memory(|m| m.has_focus(pane.input_id())));
        typing || self.tab_ime_owner.is_some()
    }

    /// Passes a request on to the page or the tab in front, whose search takes it: that of a
    /// diff, or the field of a list.
    pub(super) fn find_in_front(&self, ctx: &Context, ask: Ask) {
        if !self.keys_elsewhere(ctx) {
            find::ask(ctx, find::Place::Front, ask);
        }
    }

    /// How many matches the keys pressed now go forward, or back if it is negative. A command
    /// the user gave one of them keeps it, and so does Source Control, whose key on a Mac is one
    /// of them, until the search is `open`.
    fn steps_pressed(&self, ctx: &Context, open: bool) -> isize {
        let chords = &self.settings.shortcuts;
        let mut count = 0;
        for &(_, modifiers, key) in shortcuts::STEPS {
            let gives_way = |command| {
                open && command == Command::SourceControl && !shortcuts::modified(chords, command)
            };
            if shortcuts::holders(chords, modifiers, Some(key)).all(gives_way) {
                let pressed = shortcuts::take(ctx, modifiers, key) as isize;
                count += if modifiers.shift { -pressed } else { pressed };
            }
        }
        count
    }

    /// The same keys in a diff, on this page or another one.
    fn step_in_diff(&self, ctx: &Context) {
        let open = diff::open_find(ctx);
        let other = ctx.memory(|m| m.focused()).filter(|id| Some(*id) != open);
        let typing = other.is_some_and(|id| TextEdit::load_state(ctx, id).is_some());
        if typing || self.keys_elsewhere(ctx) || Popup::is_any_open(ctx) {
            return;
        }
        let count = self.steps_pressed(ctx, open.is_some());
        if count != 0 {
            self.find_in_front(ctx, Ask::Step(count));
        }
    }

    /// Monaco's keys for the next and the previous match. They need no open bar, and leave the
    /// keyboard where it is.
    pub(super) fn step_keys(&mut self, ctx: &Context) {
        // Seldom, so that nothing below costs a frame anything.
        let key = |event: &Event| {
            matches!(
                event,
                Event::Key {
                    key: Key::F3 | Key::G,
                    ..
                }
            )
        };
        if !ctx.input(|i| i.events.iter().any(key)) || self.tab_ime_owner.is_some() {
            return;
        }
        if self.page != Page::Workbench || self.diff_in_front() {
            return self.step_in_diff(ctx);
        }
        let Some((id, doc)) = self.front_file() else {
            return;
        };
        let preview = self.searches_preview(ctx, id, &doc.path);
        // The text of a preview can have the keyboard as well.
        let reading = preview && preview_find::owns(ctx, id) && !Popup::is_any_open(ctx);
        if !self.line_shortcut_available(ctx) && !reading {
            return;
        }
        self.activate_editor(ctx, id);
        let open = if preview {
            preview_find::is_open(ctx, id)
        } else {
            self.find.is_some()
        };
        if preview && !open {
            return;
        }
        let count = self.steps_pressed(ctx, open);
        if count == 0 {
            return;
        }
        if preview {
            return preview_find::step(ctx, id, count);
        }
        let selected = self.selected_in_line(ctx);
        let find = self.find.get_or_insert_with(|| recall(ctx, id));
        if find.query.is_empty() {
            let Some(text) = selected else {
                // Nothing to look for yet: it is asked for.
                find.focus = Some(false);
                return;
            };
            find.take(&text);
        }
        ctx.data_mut(|d| *d.get_temp_mut_or_default::<isize>(steps(id)) += count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_code_names_its_lines_and_stays_in_its_fence() {
        let file = Path::new("src/main.rs");
        let copied = |text: &str, code: &str| {
            let at = text.find(code).unwrap();
            context(file, text, at..at + code.len())
        };
        let text = "one\ntwo\r\n한글 three\n\nlast";
        // A selection that ends at the beginning of a line has nothing of it.
        for code in ["two\r\n한글 three\n", "two\r\n한글 three"] {
            assert_eq!(
                copied(text, code).unwrap(),
                "File: src/main.rs\nLines: 2-3\n\n```rs\ntwo\n한글 three\n```"
            );
        }
        // One without a line break at its end, and a part of one.
        assert_eq!(
            copied(text, "last").unwrap(),
            "File: src/main.rs\nLine: 5\n\n```rs\nlast\n```"
        );
        assert_eq!(
            copied(text, "글 thr").unwrap(),
            "File: src/main.rs\nLine: 3\n\n```rs\n글 thr\n```"
        );
        // The empty line at the end was selected as well.
        assert_eq!(
            copied(text, "three\n\n").unwrap(),
            "File: src/main.rs\nLines: 3-4\n\n```rs\nthree\n\n```"
        );
        assert_eq!(copied(text, "\n\n"), None);
        assert_eq!(context(file, text, 2..2), None);

        let code = "````md\n```\n````";
        assert_eq!(
            context(Path::new("a b/no`te.m`d"), code, 0..code.len()).unwrap(),
            format!("File: a b/no`te.m`d\nLines: 1-3\n\n`````\n{code}\n`````")
        );
    }
}
