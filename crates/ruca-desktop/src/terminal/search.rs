//! One pattern for the terminal Find counter, the cursor and the visible grid.
//! Store a cumulative count per row, so repeated hits never duplicate a row's text.
use super::{Screen, Terminal};
use regex::Regex;

const MAX_QUERY_BYTES: usize = 2 * 1024;

pub(super) struct Found {
    text: String,
    sensitive: bool,
    regex: bool,
    pub(super) pattern: Option<Regex>,
    revision: Option<u64>,
    through: Vec<usize>,
}

impl Found {
    pub(super) fn new(text: &str, sensitive: bool, regex: bool) -> Self {
        let pattern = if text.is_empty() || text.len() > MAX_QUERY_BYTES {
            None
        } else {
            let source = if regex {
                text.to_owned()
            } else {
                crate::search::literal(text)
            };
            regex::RegexBuilder::new(&source)
                .case_insensitive(!sensitive)
                .size_limit(1 << 20)
                .build()
                .ok()
        };
        Self {
            text: text.to_owned(),
            sensitive,
            regex,
            pattern,
            revision: None,
            through: Vec::new(),
        }
    }

    fn index(&mut self, revision: u64, lines: impl FnOnce(&mut dyn FnMut(&str))) {
        if self.revision == Some(revision) {
            return;
        }
        self.revision = Some(revision);
        self.through.clear();
        let Some(pattern) = &self.pattern else { return };
        let mut total = 0;
        lines(&mut |text| {
            total += pattern
                .find_iter(text)
                .filter(|hit| !hit.is_empty())
                .count();
            self.through.push(total);
        });
    }

    fn total(&self) -> usize {
        self.through.last().copied().unwrap_or(0)
    }

    pub(super) fn before(&self, row: usize) -> usize {
        if row == 0 {
            0
        } else {
            self.through.get(row - 1).copied().unwrap_or(0)
        }
    }

    fn row(&self, index: usize) -> usize {
        self.through.partition_point(|total| *total <= index)
    }

    fn step(&self, current: Option<usize>, previous: bool) -> Option<usize> {
        let n = self.total();
        if n == 0 {
            return None;
        }
        Some(match current {
            None if previous => n - 1,
            None => 0,
            Some(i) if previous => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
        })
    }
}

impl Terminal {
    #[cfg(test)]
    pub(crate) fn seed_find_rows(&mut self, text: &str) {
        self.session.feed_find_fixture(text);
    }

    pub(crate) fn open_find(&mut self) {
        self.find.get_or_insert_default();
        self.find_focus = true;
        self.defer_focus();
    }

    pub(crate) fn close_find(&mut self) {
        self.find = None;
        self.found = None;
        self.find_at = None;
        self.find_focus = false;
        self.grab_focus();
    }

    pub(crate) fn find_problem(&self) -> Option<&'static str> {
        let found = self.found.as_ref()?;
        if found.text.len() > MAX_QUERY_BYTES {
            Some("Query too long")
        } else if found.pattern.is_none() {
            Some("Invalid regex")
        } else {
            None
        }
    }

    /// Prefer a visible match when the query changes. An echo may update the
    /// screen without counting as agent activity, so use the PTY revision.
    pub fn find_count(&mut self) -> (Option<usize>, usize) {
        let Some(text) = self.find.as_deref().filter(|s| !s.is_empty()) else {
            self.found = None;
            self.find_at = None;
            return (None, 0);
        };
        let changed = self.found.as_ref().is_none_or(|found| {
            found.text != text
                || found.sensitive != self.find_case
                || found.regex != self.find_regex
        });
        if changed {
            self.found = Some(Found::new(text, self.find_case, self.find_regex));
        }
        let found = self.found.as_mut().unwrap();
        found.index(self.session.screen_revision(), |visit| {
            self.session.visit_lines(visit)
        });
        let total = found.total();
        if total == 0 {
            self.find_at = None;
        } else if changed || self.find_at.is_none_or(|at| at >= total) {
            let first = self.session.with_screen(first_visible);
            let start = found.before(first);
            let at = if start < total { start } else { 0 };
            self.find_at = Some(at);
            self.session.show_line(found.row(at));
        }
        (self.find_at.map(|at| at + 1), total)
    }

    pub fn find_step(&mut self, previous: bool) {
        self.find_count();
        let Some(found) = self.found.as_ref() else {
            return;
        };
        self.find_at = found.step(self.find_at, previous);
        if let Some(at) = self.find_at {
            self.session.show_line(found.row(at));
        }
    }
}

pub(super) fn first_visible(screen: &Screen) -> usize {
    screen.scrollback_len().saturating_sub(screen.scrollback())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::cells;

    fn index(found: &mut Found, revision: u64, lines: &[&str]) {
        found.index(revision, |visit| {
            for line in lines {
                visit(line);
            }
        });
    }

    #[test]
    fn multiple_hits_on_one_line_wrap_and_keep_their_individual_indexes() {
        let mut result = Found::new("a", false, false);
        index(&mut result, 1, &["A a", "", "aa", "a00"]);
        assert_eq!(result.total(), 5);
        assert_eq!(result.through, [2, 2, 4, 5]);
        assert_eq!(result.row(0), 0);
        assert_eq!(result.row(1), 0);
        assert_eq!(result.row(2), 2);
        assert_eq!(result.step(Some(0), true), Some(4));
        assert_eq!(result.step(Some(4), false), Some(0));
        assert_eq!(result.step(Some(0), false), Some(1));
        result.index(1, |_| panic!("the screen revision did not change"));
        index(&mut result, 2, &["no results"]);
        assert_eq!(result.total(), 0);
        assert_eq!(result.step(Some(4), true), None);
    }

    #[test]
    fn highlights_and_results_share_the_same_unicode_and_regex_rules() {
        let text = "한 ERR42 err05 Ë ë";
        let line = cells::sample(text);
        for (query, case, regex, expected) in [
            ("err", true, false, std::iter::once(9..12).collect()),
            (r"err\d+", false, true, vec![3..8, 9..14]),
            ("ë", false, false, vec![15..16, 17..18]),
            ("err.*", false, false, vec![]),
            ("^|$", false, true, vec![]),
            // A name can be pasted in parts, as macOS keeps some.
            ("e\u{308}", false, false, vec![15..16, 17..18]),
        ] {
            let mut found = Found::new(query, case, regex);
            index(&mut found, 1, &[text]);
            assert_eq!(found.total(), expected.len(), "{query}");
            assert_eq!(
                line.matches(found.pattern.as_ref().unwrap()),
                expected,
                "{query}"
            );
        }
    }

    #[test]
    fn empty_invalid_and_oversized_patterns_never_scan_the_screen() {
        for text in ["", "[", &"a".repeat(MAX_QUERY_BYTES + 1)] {
            let mut found = Found::new(text, false, true);
            found.index(1, |_| panic!("cannot search invalid pattern"));
            assert_eq!(found.total(), 0);
        }
    }
}
