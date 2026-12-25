//! The editor's find bar: step through matches, replace them, or jump to a line.

use crate::controls;
use crate::icons::Icon;
use crate::theme;
use eframe::egui::{self, Ui, text::LayoutJob};
use std::ops::Range;
use std::sync::{Arc, Weak};

/// A search, by what it asked for and the layout of the text it was made in.
#[derive(Clone)]
struct Search {
    asked: (String, [bool; 3]),
    text: Weak<LayoutJob>,
    found: Arc<Vec<Range<usize>>>,
}

#[derive(Clone, Default)]
pub struct Find {
    pub query: String,
    pub replacement: String,
    /// The match stepped to last, as a byte range of the document.
    pub current: Option<Range<usize>>,
    /// The byte the editor's cursor was at when it was last drawn.
    pub cursor: usize,
    /// Orca's Match Case, Match Whole Word, Use Regular Expression and Preserve Case.
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    pub preserve_case: bool,
    last: Option<Search>,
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
}

impl Find {
    /// The pattern the query stands for with the options on, or why it stands for none.
    fn pattern(&self) -> Result<regex::Regex, regex::Error> {
        let body = if self.regex {
            self.query.clone()
        } else {
            regex::escape(&self.query)
        };
        let body = if self.word {
            format!(r"\b(?:{body})\b")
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

    /// The byte ranges of `text` the query finds; none for a line query or a pattern that
    /// does not compile.
    pub fn found(&self, text: &str) -> Vec<Range<usize>> {
        if self.query.is_empty() || line_query(&self.query).is_some() {
            return vec![];
        }
        let Ok(pattern) = self.pattern() else {
            return vec![];
        };
        #[cfg(test)]
        SEARCHES.set(SEARCHES.get() + 1);
        pattern
            .find_iter(text)
            .filter(|m| !m.is_empty())
            .map(|m| m.range())
            .collect()
    }

    /// The same, kept while neither the question nor the text changes. `laid` is the
    /// layout of `text`, if it has one yet.
    pub fn found_in(
        &mut self,
        text: &str,
        laid: Option<&Arc<LayoutJob>>,
    ) -> Arc<Vec<Range<usize>>> {
        let asked = (self.query.clone(), [self.case, self.word, self.regex]);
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
    }

    /// What a match is replaced with: a regular expression's groups filled in, and the
    /// match's casing kept with Preserve Case.
    /// What replaces the match at `range` of `text`. A regex's groups are read from the
    /// whole text there, so what the pattern reads around its match still holds.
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

    /// Moves to the match after or before the current one, or the cursor when no match is
    /// current, and wraps around at the ends.
    pub fn step(&mut self, found: &[Range<usize>], forward: bool) -> Option<Range<usize>> {
        let from = match &self.current {
            Some(current) if found.contains(current) => {
                if forward {
                    current.end
                } else {
                    current.start
                }
            }
            _ => self.cursor,
        };
        let next = if forward {
            found.iter().find(|m| m.start >= from).or(found.first())
        } else {
            found.iter().rev().find(|m| m.end <= from).or(found.last())
        };
        self.current = next.cloned();
        self.current.clone()
    }

    /// Replaces the current match and moves to the next one. Without a current match it only
    /// moves, so the first press shows what the second will change.
    pub fn replace(&mut self, text: &mut String) -> Option<Range<usize>> {
        let found = self.found(text);
        if let Some(current) = self.current.take().filter(|c| found.contains(c)) {
            let pattern = self.regex.then(|| self.pattern().ok()).flatten();
            let with = self.replacement_for(pattern.as_ref(), text, current.clone());
            text.replace_range(current.clone(), &with);
            self.cursor = current.start + with.len();
        }
        let found = self.found(text);
        self.step(&found, true)
    }

    /// Replaces every match and reports how many there were.
    pub fn replace_all(&mut self, text: &mut String) -> usize {
        let found = self.found(text);
        // Each replacement is read from the text as it was, before any of them is made.
        let pattern = self.regex.then(|| self.pattern().ok()).flatten();
        let replaced: Vec<String> = found
            .iter()
            .map(|range| self.replacement_for(pattern.as_ref(), text, range.clone()))
            .collect();
        // In one pass: moving the rest of a large file for each match would freeze the window.
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for (range, with) in found.iter().zip(replaced) {
            out.push_str(&text[at..range.start]);
            out.push_str(&with);
            at = range.end;
        }
        out.push_str(&text[at..]);
        *text = out;
        self.current = None;
        found.len()
    }

    /// Draws the bar over the editor and reports what was asked for.
    pub fn bar(&mut self, ui: &mut Ui, found: &[Range<usize>], focused: bool) -> Option<Step> {
        let p = theme::palette(ui.ctx());
        let query_id = ui.make_persistent_id("find-query");
        let replace_id = ui.make_persistent_id("find-replacement");
        if !focused {
            ui.memory_mut(|m| {
                m.surrender_focus(query_id);
                m.surrender_focus(replace_id);
            });
        }
        let mut step = None;
        controls::bar(ui, 30.0, 8.0, p.card, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let enter = focused && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let back = ui.input(|i| i.modifiers.shift);
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .id(query_id)
                    .hint_text("Find, or :line")
                    .desired_width(180.0),
            );
            // Orca's toggles beside the field.
            let mut changed = field.changed();
            for (on, short, name) in [
                (&mut self.case, "Aa", "Match Case"),
                (&mut self.word, "ab", "Match Whole Word"),
                (&mut self.regex, ".*", "Use Regular Expression"),
            ] {
                changed |= ui
                    .toggle_value(on, egui::RichText::new(short).monospace().size(11.0))
                    .on_hover_text(name)
                    .changed();
            }
            if changed {
                self.current = None;
            }
            // The bar opens with the keyboard in it, and Enter keeps it there.
            if field.lost_focus() && enter {
                step = Some(if back { Step::Previous } else { Step::Next });
                field.request_focus();
            } else if focused && !field.has_focus() && ui.memory(|m| m.focused().is_none()) {
                field.request_focus();
            }
            let position = self
                .current
                .as_ref()
                .and_then(|current| found.iter().position(|m| m == current));
            let count = match (position, found.len()) {
                _ if self.query.is_empty() || line_query(&self.query).is_some() => String::new(),
                _ if self.regex && self.pattern().is_err() => "Invalid regular expression".into(),
                (_, 0) => "No results".into(),
                (Some(at), total) => format!("{} of {total}", at + 1),
                (None, total) => format!("{total} found"),
            };
            ui.add_sized(
                [64.0, 18.0],
                egui::Label::new(egui::RichText::new(count).size(12.0).weak()).selectable(false),
            );
            if controls::small_icon_button(ui, Icon::ArrowUp, "Previous match").clicked() {
                step = Some(Step::Previous);
            }
            if controls::small_icon_button(ui, Icon::ChevronDown, "Next match").clicked() {
                step = Some(Step::Next);
            }
            if controls::small_icon_button(ui, Icon::Close, "Close find").clicked()
                || ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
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

    #[test]
    fn matches_step_wrap_and_are_replaced_one_at_a_time_or_all_at_once() {
        let mut text = String::from("Añ one\nONE two\none\n");
        let mut find = Find {
            query: "one".into(),
            replacement: "three".into(),
            ..Default::default()
        };
        let found = find.found(&text);
        // Offsets are bytes: `ñ` takes two.
        assert_eq!(found, [4..7, 8..11, 16..19]);
        find.cursor = 9;
        assert_eq!(find.step(&found, true), Some(16..19));
        assert_eq!(find.step(&found, true), Some(4..7));
        assert_eq!(find.step(&found, false), Some(16..19));
        assert_eq!(find.step(&[], true), None);

        // The first press only shows the match; the next one changes it and moves on.
        find.cursor = 0;
        assert_eq!(find.replace(&mut text), Some(4..7));
        assert_eq!(text, "Añ one\nONE two\none\n");
        assert_eq!(find.replace(&mut text), Some(10..13));
        assert_eq!(text, "Añ three\nONE two\none\n");
        assert_eq!(find.replace_all(&mut text), 2);
        assert_eq!(text, "Añ three\nthree two\nthree\n");
        find.query.clear();
        assert!(find.found(&text).is_empty());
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
        let mut text = String::from("Error error ERROR");
        find.query = "e(rr)or".into();
        find.replacement = "f$1y".into();
        find.preserve_case = true;
        assert_eq!(find.replace_all(&mut text), 3);
        assert_eq!(text, "Frry frry FRRY");
        // A pattern that reads around its match keeps that reading when it replaces.
        find.preserve_case = false;
        find.query = r"\B(foo)".into();
        find.replacement = "bar".into();
        let mut text = String::from("xfoo foo");
        assert_eq!(find.replace_all(&mut text), 1);
        assert_eq!(text, "xbar foo");
        let mut text = String::from("xfoo");
        find.replace(&mut text);
        find.replace(&mut text);
        assert_eq!(text, "xbar");
    }

    #[test]
    fn replacing_many_matches_in_a_large_file_takes_one_pass() {
        let mut text = "a ".repeat(crate::document::MAX_BYTES / 4);
        let mut find = Find {
            query: "a".into(),
            replacement: "bcd".into(),
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let count = find.replace_all(&mut text);
        assert_eq!(count, crate::document::MAX_BYTES / 4);
        assert_eq!(text, "bcd ".repeat(count));
        // One move of the rest for each match took minutes.
        assert!(start.elapsed() < std::time::Duration::from_secs(20));
    }

    #[test]
    fn a_line_s_end_is_found_before_either_line_ending() {
        let mut find = Find {
            query: "(one).*$".into(),
            regex: true,
            replacement: "$1".into(),
            ..Default::default()
        };
        let mut text = String::from("one x\r\none y\n");
        assert_eq!(find.replace_all(&mut text), 2);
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
