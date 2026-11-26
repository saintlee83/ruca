//! The editor's find bar: step through matches, replace them, or jump to a line.

use crate::controls;
use crate::icons::Icon;
use crate::theme;
use eframe::egui::{self, Ui};
use std::ops::Range;

#[derive(Default)]
pub struct Find {
    pub query: String,
    pub replacement: String,
    /// The match stepped to last, as a byte range of the document.
    pub current: Option<Range<usize>>,
    /// The byte the editor's cursor was at when it was last drawn.
    pub cursor: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Step {
    Next,
    Previous,
    Replace,
    ReplaceAll,
    Close,
}

/// The byte ranges where `query` occurs in `text`, ignoring ASCII case.
pub fn occurrences(text: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return vec![];
    }
    // ASCII lowercasing keeps every byte offset where it was.
    let (text, query) = (text.to_ascii_lowercase(), query.to_ascii_lowercase());
    text.match_indices(&query)
        .map(|(at, found)| at..at + found.len())
        .collect()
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

impl Find {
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
        let found = occurrences(text, &self.query);
        if let Some(current) = self.current.take().filter(|c| found.contains(c)) {
            text.replace_range(current.clone(), &self.replacement);
            self.cursor = current.start + self.replacement.len();
        }
        self.step(&occurrences(text, &self.query), true)
    }

    /// Replaces every match and reports how many there were.
    pub fn replace_all(&mut self, text: &mut String) -> usize {
        let found = occurrences(text, &self.query);
        for range in found.iter().rev() {
            text.replace_range(range.clone(), &self.replacement);
        }
        self.current = None;
        found.len()
    }

    /// Draws the bar over the editor and reports what was asked for.
    pub fn bar(&mut self, ui: &mut Ui, found: &[Range<usize>]) -> Option<Step> {
        let p = theme::palette(ui.ctx());
        let mut step = None;
        controls::bar(ui, 30.0, 8.0, p.card, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            let back = ui.input(|i| i.modifiers.shift);
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Find, or :line")
                    .desired_width(180.0),
            );
            if field.changed() {
                self.current = None;
            }
            // The bar opens with the keyboard in it, and Enter keeps it there.
            if field.lost_focus() && enter {
                step = Some(if back { Step::Previous } else { Step::Next });
                field.request_focus();
            } else if !field.has_focus() && ui.memory(|m| m.focused().is_none()) {
                field.request_focus();
            }
            let position = self
                .current
                .as_ref()
                .and_then(|current| found.iter().position(|m| m == current));
            let count = match (position, found.len()) {
                _ if self.query.is_empty() || line_query(&self.query).is_some() => String::new(),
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
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.replacement)
                    .hint_text("Replace with")
                    .desired_width(140.0),
            );
            if field.lost_focus() && enter {
                step = Some(Step::Replace);
                field.request_focus();
            }
            let any = !found.is_empty();
            if controls::ghost_button(ui, any, "Replace").clicked() {
                step = Some(Step::Replace);
            }
            if controls::ghost_button(ui, any, "Replace all").clicked() {
                step = Some(Step::ReplaceAll);
            }
            if controls::small_icon_button(ui, Icon::Close, "Close find").clicked()
                || ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                step = Some(Step::Close);
            }
        });
        step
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
        let found = occurrences(&text, &find.query);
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
        assert!(occurrences(&text, "").is_empty());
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
