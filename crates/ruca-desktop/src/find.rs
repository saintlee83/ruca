//! The editor's find bar: step through matches, replace them, or jump to a line.

use crate::controls;
use crate::icons::Icon;
use crate::theme;
use eframe::egui::{
    self, Color32, Pos2, Rect, Shape, Ui,
    epaint::text::PlacedRow,
    text::{CCursor, CCursorRange, LayoutJob},
};
use std::ops::Range;
use std::sync::{Arc, Weak};
use unicode_normalization::{
    UnicodeNormalization,
    char::{compose, is_combining_mark},
};

mod ask;
pub(crate) mod drawn;
mod removed;
pub(crate) use ask::{Ask, Place, ask, asked, in_front, offer, page_field};
pub(crate) use removed::{Gone, Removed};

/// The longest text that is taken from the document into the query, in bytes. A file can be a
/// single line.
pub const LONGEST: usize = 2_000;
/// Behind a match, and around the one gone to.
pub(crate) const HIGHLIGHT: Color32 = Color32::from_rgb(0xfa, 0xcc, 0x15);

/// A search, by what it asked for and the layout of the text it was made in.
#[derive(Clone)]
struct Search {
    asked: (String, [bool; 4]),
    text: Weak<LayoutJob>,
    found: Arc<Vec<Range<usize>>>,
}

#[derive(Clone, Default)]
pub struct Find {
    pub query: String,
    pub replacement: String,
    /// What the editor has selected, or where its cursor is, in bytes of the document.
    pub cursor: Range<usize>,
    /// Orca's Match Case, Match Whole Word, Use Regular Expression and Preserve Case.
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    pub preserve_case: bool,
    /// The query was taken from the text, in which `:42` is no line to go to.
    literal: bool,
    /// The field to give the keyboard to next: the replacement's, or the query's.
    pub focus: Option<bool>,
    last: Option<Search>,
    /// The matches in what a file's Changes view shows beside its text.
    pub(crate) removed: Removed,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Step {
    Next,
    Previous,
    Replace,
    ReplaceAll,
    Close,
}

/// A replacement with each numbered group braced, so `$1` ends at its digits as in Orca: the
/// regex crate would read `$1y` as a group named `1y`.
fn braced(replacement: &str) -> String {
    let mut out = String::new();
    let mut chars = replacement.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c != '$' || !chars.peek().is_some_and(char::is_ascii_digit) {
            continue;
        }
        let mut digits = String::new();
        while let Some(d) = chars.next_if(char::is_ascii_digit) {
            digits.push(d);
        }
        out.push('{');
        out.push_str(&digits);
        out.push('}');
    }
    out
}

/// The replacement written as the text it takes the place of is cased: all capitals, all
/// small letters, or a capital first.
fn cased(found: &str, replacement: &str) -> String {
    let letters: Vec<char> = found.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.is_empty() {
        return replacement.to_owned();
    }
    if letters.iter().all(|c| c.is_uppercase()) && letters.len() > 1 {
        replacement.to_uppercase()
    } else if letters.iter().all(|c| c.is_lowercase()) {
        replacement.to_lowercase()
    } else if letters[0].is_uppercase() {
        let mut chars = replacement.chars();
        chars.next().map_or_else(String::new, |first| {
            first.to_uppercase().chain(chars).collect()
        })
    } else {
        replacement.to_owned()
    }
}

/// The line a query like `:42` names, counted from one.
pub fn line_query(query: &str) -> Option<usize> {
    let number = query.strip_prefix(':')?.trim().parse().ok()?;
    (number > 0).then_some(number)
}

/// The byte where line `number` starts. A number past the end names the last line.
pub fn line_start(text: &str, number: usize) -> usize {
    text.match_indices('\n')
        .map(|(at, _)| at + 1)
        .take(number - 1)
        .last()
        .unwrap_or(0)
}

#[cfg(test)]
thread_local! {
    pub(crate) static SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static PLACES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What a bar says of a pattern that is none.
pub(crate) const INVALID: &str = "Invalid regular expression";

/// Gives the field `id` the keyboard. What is typed next takes the place of its `text`.
pub(crate) fn enter(ctx: &egui::Context, id: egui::Id, text: &str) {
    ctx.memory_mut(|m| m.request_focus(id));
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let all = [0, text.chars().count()].map(CCursor::new);
    let all = CCursorRange::two(all[0], all[1]);
    state.cursor.set_char_range(Some(all));
    state.store(ctx, id);
}

/// Paints a match behind the text, as the editor does. The current one is outlined: a stronger
/// fill would hide it.
pub(crate) fn mark(shapes: &mut Vec<Shape>, at: Rect, current: bool) {
    let fill = HIGHLIGHT.gamma_multiply(0.25);
    shapes.push(Shape::rect_filled(at, 2.0, fill));
    if current {
        let outside = egui::StrokeKind::Outside;
        shapes.push(Shape::rect_stroke(at, 2.0, (1.0, HIGHLIGHT), outside));
    }
}

/// Where some characters of a line are in one of its rows, which was laid out from `corner` on.
/// They are counted from the line's first one, of which `before` are in the rows above.
pub(crate) fn place(
    (row, before): (&PlacedRow, usize),
    corner: Pos2,
    at: &Range<usize>,
) -> Option<Rect> {
    #[cfg(test)]
    PLACES.set(PLACES.get() + 1);
    let end = row.glyphs.len();
    let within = |at: usize| at.saturating_sub(before).min(end);
    let (from, to) = (within(at.start), within(at.end));
    let band = row.rect().translate(corner.to_vec2());
    let x = |at: usize| band.left() + row.x_offset(at);
    (from < to).then(|| Rect::from_x_y_ranges(x(from)..=x(to), band.y_range()))
}

/// Which of a line's `matches` one of its rows shows within `clip`, and where. A line can have
/// all that a search finds, and thousands of rows, so no other one is looked at.
pub(crate) fn in_view<T>(
    (row, before): (&PlacedRow, usize),
    corner: Pos2,
    clip: Rect,
    matches: &[T],
    chars: impl Fn(&T) -> Option<Range<usize>>,
) -> Vec<(usize, Rect)> {
    if !row.rect().translate(corner.to_vec2()).intersects(clip) {
        return vec![];
    }
    let left = corner.x + row.pos.x;
    let from = row
        .glyphs
        .partition_point(|glyph| left + glyph.max_x() < clip.left());
    let to = row
        .glyphs
        .partition_point(|glyph| left + glyph.pos.x <= clip.right());
    // Those that a side does not have come first.
    let first = matches.partition_point(|m| chars(m).is_none_or(|at| at.end <= before + from));
    (matches.iter().enumerate().skip(first))
        .map_while(|(i, m)| Some((i, chars(m).filter(|at| at.start < before + to)?)))
        .filter_map(|(i, at)| Some((i, place((row, before), corner, &at)?)))
        .collect()
}

/// Whether the last letter of a match goes on behind it, written in parts: 가 is not in 각, nor e
/// in é. To replace it would change the other letter.
fn goes_on(text: &str, found: &regex::Match<'_>) -> bool {
    let after = &text[found.end()..];
    if after.bytes().next().is_none_or(|b| b.is_ascii()) {
        return false;
    }
    let Some(letter) = found.as_str().nfc().last() else {
        return false;
    };
    let hangul = |c| matches!(c, '\u{1160}'..='\u{11ff}');
    let mut parts = after
        .chars()
        .take_while(|c| hangul(*c) || is_combining_mark(*c));
    // No letter has as many, but a text can.
    (parts.by_ref().take(8)).any(|part| hangul(part) || compose(letter, part).is_some())
}

impl Find {
    /// The pattern the query stands for with the options on, or why it stands for none.
    pub(crate) fn pattern(&self) -> Result<regex::Regex, regex::Error> {
        let body = if self.regex {
            self.query.clone()
        } else {
            crate::search::literal(&self.query)
        };
        let body = if self.word {
            // As the search through files does it: `call()` ends where no word goes on, too.
            format!(r"\b{{start-half}}(?:{body})\b{{end-half}}")
        } else {
            body
        };
        regex::RegexBuilder::new(&body)
            .case_insensitive(!self.case)
            .multi_line(true)
            .crlf(true)
            .size_limit(1 << 20)
            .build()
    }

    /// What finds a text elsewhere in a file: as a word of its own and written the same, or
    /// also inside others and with or without capitals.
    pub(crate) fn elsewhere(text: &str, word: bool, case: bool) -> Option<regex::Regex> {
        let find = Self {
            query: text.to_owned(),
            word,
            case,
            ..Self::default()
        };
        find.pattern().ok()
    }

    /// Searches for `text`, which was selected in the document.
    pub fn take(&mut self, text: &str) {
        self.query = if self.regex {
            regex::escape(text)
        } else {
            text.to_owned()
        };
        self.literal = true;
    }

    /// The line to go to that was typed instead of a text.
    pub fn line(&self) -> Option<usize> {
        line_query(&self.query).filter(|_| !self.literal)
    }

    /// The byte ranges of `text` the query finds; none for a line query or a pattern that
    /// does not compile.
    pub fn found(&self, text: &str) -> Vec<Range<usize>> {
        if self.query.is_empty() || self.line().is_some() {
            return vec![];
        }
        let Ok(pattern) = self.pattern() else {
            return vec![];
        };
        #[cfg(test)]
        SEARCHES.set(SEARCHES.get() + 1);
        self.matches(&pattern, text).map(|m| m.range()).collect()
    }

    /// What `pattern`, made from the query, finds in `text`.
    pub(crate) fn matches<'t>(
        &self,
        pattern: &regex::Regex,
        text: &'t str,
    ) -> impl Iterator<Item = regex::Match<'t>> {
        pattern
            .find_iter(text)
            .filter(|m| !m.is_empty() && (self.regex || !goes_on(text, m)))
    }

    /// What decides which matches there are, apart from the text.
    pub fn asked(&self) -> (String, [bool; 4]) {
        let options = [self.case, self.word, self.regex, self.literal];
        (self.query.clone(), options)
    }

    /// The same, kept while neither the question nor the text changes. `laid` is the
    /// layout of `text`, if it has one yet.
    pub fn found_in(
        &mut self,
        text: &str,
        laid: Option<&Arc<LayoutJob>>,
    ) -> Arc<Vec<Range<usize>>> {
        let asked = self.asked();
        if let (Some(laid), Some(last)) = (laid, &self.last)
            && last.asked == asked
            && last.text.as_ptr() == Arc::as_ptr(laid)
        {
            return last.found.clone();
        }
        let found = Arc::new(self.found(text));
        self.last = laid.map(|laid| Search {
            asked,
            text: Arc::downgrade(laid),
            found: found.clone(),
        });
        found
    }

    /// Drops the last search's matches, for a file that is no longer in front.
    pub fn forget(&mut self) {
        self.last = None;
        self.removed = Removed::default();
    }

    /// What replaces the match at `range` of `text`: a regular expression's groups filled in,
    /// and the match's casing kept with Preserve Case. The groups are read from the whole
    /// text there, so what the pattern reads around its match still holds.
    /// `pattern` is the search compiled once for the whole replacement; none for plain text.
    fn replacement_for(
        &self,
        pattern: Option<&regex::Regex>,
        text: &str,
        range: Range<usize>,
    ) -> String {
        let matched = &text[range.clone()];
        let plain = match pattern {
            Some(pattern) => {
                let with = braced(&self.replacement);
                match pattern
                    .captures_at(text, range.start)
                    .filter(|c| c.get(0).map(|m| m.range()) == Some(range.clone()))
                {
                    Some(groups) => {
                        let mut out = String::new();
                        groups.expand(&with, &mut out);
                        out
                    }
                    None => self.replacement.clone(),
                }
            }
            _ => self.replacement.clone(),
        };
        if self.preserve_case {
            cased(matched, &plain)
        } else {
            plain
        }
    }

    /// Which of the matches is the one selected in the document.
    pub fn current(&self, found: &[Range<usize>]) -> Option<usize> {
        let at = found.binary_search_by_key(&self.cursor.start, |m| m.start);
        at.ok().filter(|at| found[*at] == self.cursor)
    }

    /// Moves to the match after or before what is selected, and wraps around at the ends.
    pub fn step(&mut self, found: &[Range<usize>], forward: bool) -> Option<Range<usize>> {
        let next = if forward {
            let next = found.partition_point(|m| m.start < self.cursor.end);
            found.get(next).or(found.first())
        } else {
            let next = found.partition_point(|m| m.end <= self.cursor.start);
            found[..next].last().or(found.last())
        }?;
        self.cursor = next.clone();
        Some(next.clone())
    }

    /// What `matches` of `text` are replaced with. Each is read from the text as it is, before
    /// any of them is replaced.
    pub fn replacements(
        &self,
        text: &str,
        matches: &[Range<usize>],
    ) -> Vec<(Range<usize>, String)> {
        let pattern = self.regex.then(|| self.pattern().ok()).flatten();
        let with = |range: &Range<usize>| {
            let with = self.replacement_for(pattern.as_ref(), text, range.clone());
            (range.clone(), with)
        };
        matches.iter().map(with).collect()
    }

    /// Draws the first row of a bar: the query, its options, what `count` says of the matches,
    /// and the buttons.
    pub(crate) fn row(
        &mut self,
        ui: &mut Ui,
        id: egui::Id,
        hint: &str,
        count: impl FnOnce(&Self) -> String,
    ) -> (egui::Response, Option<Step>) {
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(id)
                .hint_text(hint)
                .desired_width((ui.available_width() - 260.0).clamp(60.0, 180.0)),
        );
        controls::name(&field, hint);
        self.literal &= !field.changed();
        // Orca's toggles beside the field.
        for (on, short, name) in [
            (&mut self.case, "Aa", "Match Case"),
            (&mut self.word, "ab", "Match Whole Word"),
            (&mut self.regex, ".*", "Use Regular Expression"),
        ] {
            let short = egui::RichText::new(short).monospace().size(11.0);
            let toggle = ui.toggle_value(on, short).on_hover_text(name);
            controls::name(&toggle, name);
        }
        let count = count(self);
        let said = egui::RichText::new(&count).size(12.0).weak();
        let said = ui.add_sized([64.0, 18.0], egui::Label::new(said).selectable(false));
        controls::say_label(&said, ui, &count);
        let mut pressed = None;
        for (icon, name, step) in [
            (Icon::ArrowUp, "Previous match", Step::Previous),
            (Icon::ChevronDown, "Next match", Step::Next),
            (Icon::Close, "Close find", Step::Close),
        ] {
            if controls::small_icon_button(ui, icon, name).clicked() {
                pressed = Some(step);
            }
        }
        (field, pressed)
    }

    /// Draws the bar over the editor and reports what was asked for.
    pub fn bar(&mut self, ui: &mut Ui, found: &[Range<usize>], focused: bool) -> Option<Step> {
        let p = theme::palette(ui.ctx());
        // The editor below is part of the same column. A menu above has closed already.
        let elsewhere =
            crate::focus::elsewhere(ui.ctx(), ui.max_rect()) || crate::focus::in_menu(ui.ctx());
        let list = crate::focus::claimed(ui.ctx());
        let query_id = ui.make_persistent_id("find-query");
        let replace_id = ui.make_persistent_id("find-replacement");
        if !focused {
            ui.memory_mut(|m| {
                m.surrender_focus(query_id);
                m.surrender_focus(replace_id);
            });
        }
        if let Some(replacement) = self.focus.take()
            && focused
        {
            let (id, text) = if replacement {
                (replace_id, &self.replacement)
            } else {
                (query_id, &self.query)
            };
            enter(ui.ctx(), id, text);
        }
        let mut step = None;
        controls::bar(ui, 30.0, 8.0, p.card, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let enter = focused && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let back = ui.input(|i| i.modifiers.shift);
            let (field, pressed) = self.row(ui, query_id, "Find, or :line", |find| {
                match find.tally(found) {
                    _ if find.query.is_empty() || find.line().is_some() => String::new(),
                    _ if find.regex && find.pattern().is_err() => INVALID.into(),
                    (_, 0) => "No results".into(),
                    (Some(at), total) => format!("{} of {total}", at + 1),
                    (None, total) => format!("{total} found"),
                }
            });
            // The bar opens with the keyboard in it, and Enter keeps it there.
            if field.lost_focus() && enter {
                step = Some(if back { Step::Previous } else { Step::Next });
                field.request_focus();
            } else if focused && !list && ui.memory(|m| m.focused().is_none()) {
                field.request_focus();
            }
            step = pressed.or(step);
            if !elsewhere && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                step = Some(Step::Close);
            }
        });
        // Replace on a row of its own, as Orca's find widget has it.
        controls::bar(ui, 30.0, 8.0, p.card, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let enter = focused && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.replacement)
                    .id(replace_id)
                    .hint_text("Replace with")
                    .desired_width(140.0),
            );
            if field.lost_focus() && enter {
                step = Some(Step::Replace);
                field.request_focus();
            }
            ui.toggle_value(
                &mut self.preserve_case,
                egui::RichText::new("AB").monospace().size(11.0),
            )
            .on_hover_text("Preserve Case");
            let any = !found.is_empty();
            if controls::ghost_button(ui, any, "Replace").clicked() {
                step = Some(Step::Replace);
            }
            if controls::ghost_button(ui, any, "Replace all").clicked() {
                step = Some(Step::ReplaceAll);
            }
        });
        step.filter(|_| focused)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Text;

    /// Where the matches begin and end.
    fn places(find: &Find, text: &str) -> Vec<(usize, usize)> {
        let found = find.found(text);
        found.iter().map(|at| (at.start, at.end)).collect()
    }

    fn replace_all(find: &Find, text: &mut Text) -> usize {
        let all = find.replacements(text, &find.found(text));
        let count = all.len();
        let ctx = egui::Context::default();
        crate::workbench::typing::change(&ctx, egui::Id::NULL, text, all, None);
        count
    }

    #[test]
    fn matches_step_from_the_selection_and_wrap() {
        let text = "Añ one\nONE two\none\n";
        let mut find = Find {
            query: "one".into(),
            ..Default::default()
        };
        let found = find.found(text);
        // Offsets are bytes: `ñ` takes two.
        assert_eq!(found, [4..7, 8..11, 16..19]);
        find.cursor = 9..9;
        assert_eq!(find.current(&found), None);
        assert_eq!(find.step(&found, true), Some(16..19));
        assert_eq!(find.current(&found), Some(2));
        assert_eq!(find.step(&found, true), Some(4..7));
        assert_eq!(find.step(&found, false), Some(16..19));
        assert_eq!(find.step(&found, false), Some(8..11));
        // It goes on from wherever the cursor is put meanwhile, on either side of a selection.
        find.cursor = 5..17;
        assert_eq!(find.clone().step(&found, true), Some(4..7));
        assert_eq!(find.step(&found, false), Some(16..19));
        assert_eq!(find.step(&[], true), None);
        find.query.clear();
        assert!(find.found(text).is_empty());
    }

    #[test]
    fn a_whole_word_can_begin_or_end_with_a_sign() {
        let mut find = Find {
            query: "call()".into(),
            word: true,
            ..Default::default()
        };
        assert_eq!(places(&find, "call(); recall() call()x"), [(0, 6)]);
        find.query = "$call".into();
        assert_eq!(places(&find, "$call $calls 1$call"), [(0, 5)]);
        find.query = "한글".into();
        assert_eq!(places(&find, "한글, 한글을"), [(0, 6)]);
    }

    #[test]
    fn a_word_is_found_however_its_syllables_and_accents_are_written() {
        let apart = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af} cafe\u{301}";
        let mut find = Find {
            query: "한글".into(),
            ..Default::default()
        };
        assert_eq!(places(&find, apart), [(0, 18)]);
        find.query = "CAFÉ".into();
        assert_eq!(places(&find, apart), [(19, 25)]);
        find.query = "\u{1112}\u{1161}\u{11ab}".into();
        assert_eq!(places(&find, "한글"), [(0, 3)]);
        // A syllable is not found in another one that it begins, or replacing it would change that.
        find.query = "하".into();
        assert!(find.found(apart).is_empty() && find.found("한").is_empty());
        // Nor is a letter in one with more accents, in whatever order they are written.
        for (query, longer) in [
            ("cafe", "cafe\u{301}"),
            ("ê", "e\u{302}\u{301}"),
            ("a", "a\u{327}\u{301}"),
        ] {
            find.query = query.into();
            assert!(find.found(longer).is_empty(), "{longer}");
        }
        // A mark that makes no other letter stays outside of the match.
        for (query, text, end) in [("❤", "❤\u{fe0f}", 3), ("क", "की", 3), ("x", "x\u{301}", 1)]
        {
            find.query = query.into();
            assert_eq!(places(&find, text), [(0, end)]);
        }
        // The longest one that is taken still makes a pattern.
        for longest in ["한", "ệ", "\u{1112}\u{1161}\u{11ab}"] {
            let longest = longest.repeat(LONGEST / longest.len());
            find.take(&longest);
            assert_eq!(find.found(&longest).len(), 1);
        }
    }

    #[test]
    fn replacing_a_word_written_in_parts_leaves_all_beside_it_as_it_was() {
        let han = "\u{1112}\u{1161}\u{11ab}";
        let mut find = Find {
            query: "한é".into(),
            replacement: "x".into(),
            ..Default::default()
        };
        let beside = [
            "👩\u{200d}💻",
            "\u{301}",
            "\u{1112}\u{1161}",
            "\u{11ab}",
            "e\u{301}",
            "한",
            "\r\n",
        ];
        for word in [false, true] {
            find.word = word;
            for before in beside {
                for after in ["", "\r\n", "👩\u{200d}💻", " 가e\u{301}"] {
                    // A word goes on from letters and marks.
                    let whole = before.ends_with(['💻', '\n']);
                    let count = if whole || !word { 2 } else { 0 };
                    let all = |a: &str, b: &str| format!("{before}{a}{after} {before}{b}{after}");
                    let was = all("한é", &format!("{han}e\u{301}"));
                    let mut text = Text::from(&*was);
                    assert_eq!(replace_all(&find, &mut text), count, "{was:?}");
                    let expected = was.replace("한é", "x");
                    let expected = expected.replace(&format!("{han}e\u{301}"), "x");
                    assert_eq!(text, if count == 0 { was } else { expected });
                }
            }
        }
        // Many matches with a long run of marks behind each of them take no time.
        find = Find {
            query: "\u{301}".into(),
            ..Default::default()
        };
        let marks = "\u{301}".repeat(crate::document::MAX_BYTES / 2);
        let start = std::time::Instant::now();
        assert_eq!(find.found(&marks).len(), marks.len() / 2);
        assert!(start.elapsed() < std::time::Duration::from_secs(20));
    }

    #[test]
    fn a_text_taken_from_the_document_is_found_as_it_is() {
        let mut find = Find::default();
        find.take(":80");
        assert_eq!(find.line(), None);
        assert_eq!(places(&find, "host:80"), [(4, 7)]);
        find.regex = true;
        find.take("a.b(");
        assert_eq!(places(&find, "axb( a.b("), [(5, 9)]);
        // The longest one that is taken still makes a pattern.
        find.regex = false;
        let longest = "Kß".repeat(LONGEST / 3);
        find.take(&longest);
        assert_eq!(find.found(&longest).len(), 1);
    }

    #[test]
    fn orca_s_find_options_narrow_matches_and_shape_replacements() {
        let text = "Error error ERROR errors\n";
        let mut find = Find {
            query: "error".into(),
            ..Default::default()
        };
        assert_eq!(find.found(text).len(), 4);
        find.case = true;
        assert_eq!(find.found(text), [6..11, 18..23]);
        find.case = false;
        find.word = true;
        assert_eq!(find.found(text).len(), 3);
        find.word = false;
        find.regex = true;
        find.query = "err(or)s?$".into();
        assert_eq!(find.found(text), vec![18..24]);
        find.query = "(".into();
        assert!(find.found(text).is_empty());
        // Groups fill in, and Preserve Case keeps each match's casing.
        let mut text = Text::from("Error error ERROR");
        find.query = "e(rr)or".into();
        find.replacement = "f$1y".into();
        find.preserve_case = true;
        assert_eq!(replace_all(&find, &mut text), 3);
        assert_eq!(text, "Frry frry FRRY");
        // A pattern that reads around its match keeps that reading when it replaces.
        find.preserve_case = false;
        find.query = r"\B(foo)".into();
        find.replacement = "bar".into();
        let mut text = Text::from("xfoo foo");
        assert_eq!(replace_all(&find, &mut text), 1);
        assert_eq!(text, "xbar foo");
    }

    #[test]
    fn replacing_many_matches_in_a_large_file_takes_one_pass() {
        let mut text = Text::from("a ".repeat(crate::document::MAX_BYTES / 4));
        let find = Find {
            query: "a".into(),
            replacement: "bcd".into(),
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let count = replace_all(&find, &mut text);
        assert_eq!(count, crate::document::MAX_BYTES / 4);
        assert_eq!(text, "bcd ".repeat(count));
        // One move of the rest for each match took minutes.
        assert!(start.elapsed() < std::time::Duration::from_secs(20));
    }

    #[test]
    fn a_line_s_end_is_found_before_either_line_ending() {
        let find = Find {
            query: "(one).*$".into(),
            regex: true,
            replacement: "$1".into(),
            ..Default::default()
        };
        let mut text = Text::from("one x\r\none y\n");
        assert_eq!(replace_all(&find, &mut text), 2);
        assert_eq!(text, "one\r\none\n");
    }

    #[test]
    fn a_colon_query_names_a_line() {
        assert_eq!(line_query(":3"), Some(3));
        assert_eq!(line_query(":0"), None);
        assert_eq!(line_query("3"), None);
        let text = "a\nbb\nccc";
        assert_eq!(line_start(text, 1), 0);
        assert_eq!(line_start(text, 3), 5);
        assert_eq!(line_start(text, 99), 5);
    }
}
