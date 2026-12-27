//! The matches in the lines that a file's Changes view shows as removed. They are not in the
//! text that is edited, and stand between its own matches in the order they are seen.
use super::Find;
use std::{ops::Range, sync::Arc};

/// A match in a removed line.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Gone {
    /// Its line, counted from one in the text before.
    pub line: u32,
    /// The characters of that line.
    pub at: Range<usize>,
    /// The byte of the edited text that the line stands before.
    pub before: usize,
}

#[derive(Clone, Default)]
pub(crate) struct Removed {
    /// What `found` was searched for and in.
    pub key: Option<eframe::egui::Id>,
    pub found: Arc<Vec<Gone>>,
    /// The one gone to last.
    at: Option<usize>,
    /// It is to be shown.
    pub reveal: bool,
}

impl Removed {
    /// Takes the matches of another search, or in other lines.
    pub fn take(&mut self, found: Vec<Gone>) {
        let now = self.at.and_then(|at| self.found.get(at));
        self.at = now.and_then(|now| found.iter().position(|gone| gone == now));
        self.found = Arc::new(found);
    }
}

impl Find {
    /// The match in a removed line that is the current one, until the cursor is put elsewhere.
    pub(crate) fn gone(&self) -> Option<usize> {
        let gone = self.removed.found.get(self.removed.at?)?;
        let here = self.cursor == (gone.before..gone.before);
        self.removed.at.filter(|_| here)
    }

    /// Which match is the current one, on either side, and how many there are.
    pub(super) fn tally(&self, found: &[Range<usize>]) -> (Option<usize>, usize) {
        let gone = &self.removed.found;
        let at = match self.gone() {
            Some(at) => Some(at + found.partition_point(|m| m.start < gone[at].before)),
            None => self.current(found).map(|at| {
                let above = gone.partition_point(|m| m.before <= found[at].start);
                at + above
            }),
        };
        (at, found.len() + gone.len())
    }

    /// [`Find::step`] through both sides. Of a removed line, the place it stands before is
    /// selected.
    pub(crate) fn go(&mut self, found: &[Range<usize>], forward: bool) -> Option<Range<usize>> {
        self.removed.at = self.gone();
        let gone = &self.removed.found;
        if gone.is_empty() {
            return self.step(found, forward);
        }
        let Range { start, end } = self.cursor;
        // How many are behind this place, on each side.
        let (behind, text) = match (self.removed.at, forward) {
            (Some(at), true) => (at + 1, found.partition_point(|m| m.start < start)),
            (Some(at), false) => (at, found.partition_point(|m| m.start < start)),
            (None, true) => {
                let above = |m: &Gone| m.before < start || m.before == start && start < end;
                (
                    gone.partition_point(above),
                    found.partition_point(|m| m.start < end),
                )
            }
            (None, false) => (
                gone.partition_point(|m| m.before <= start),
                found.partition_point(|m| m.end <= start),
            ),
        };
        let side = |gone: Option<usize>, text: Option<usize>| match (gone, text) {
            (Some(at), Some(to))
                if (self.removed.found[at].before <= found[to].start) != forward =>
            {
                Some(Err(to))
            }
            (Some(at), _) => Some(Ok(at)),
            (None, to) => to.map(Err),
        };
        let within = |at: usize, count: usize| (at < count).then_some(at);
        let next = if forward {
            side(within(behind, gone.len()), within(text, found.len()))
                .or_else(|| side(within(0, gone.len()), within(0, found.len())))
        } else {
            side(behind.checked_sub(1), text.checked_sub(1))
                .or_else(|| side(gone.len().checked_sub(1), found.len().checked_sub(1)))
        }?;
        (self.removed.at, self.cursor) = match next {
            Ok(at) => (Some(at), gone[at].before..gone[at].before),
            Err(at) => (None, found[at].clone()),
        };
        self.removed.reveal = next.is_ok();
        Some(self.cursor.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_go_through_both_sides_in_the_order_they_are_seen() {
        // "x" is at 0, 10 and 20. Removed lines stand before the first line, before the one at
        // 10 with two matches, and below the last.
        let found = [0..1, 10..11, 20..21];
        let gone = [(1, 0, 0), (4, 0, 10), (4, 3, 10), (9, 2, 30)].map(|(line, at, before)| Gone {
            line,
            at: at..at + 1,
            before,
        });
        let mut find = Find {
            query: "x".into(),
            ..Default::default()
        };
        find.removed.take(gone.to_vec());
        let mut seen = vec![];
        for _ in 0..8 {
            find.go(&found, true).unwrap();
            let (at, total) = find.tally(&found);
            assert_eq!(total, 7);
            seen.push(at.unwrap());
        }
        // From a cursor at the top the removed line there is the first.
        assert_eq!(seen, [0, 1, 2, 3, 4, 5, 6, 0]);
        for expected in [6, 5, 4, 3, 2, 1, 0, 6] {
            find.go(&found, false).unwrap();
            assert_eq!(find.tally(&found).0, Some(expected));
        }
        // From where the cursor is put.
        find.cursor = 12..12;
        find.go(&found, true);
        assert_eq!((find.cursor.clone(), find.removed.at), (20..21, None));
        find.cursor = 12..12;
        find.go(&found, false);
        assert_eq!((find.cursor.clone(), find.removed.at), (10..11, None));
        find.go(&found, false);
        assert_eq!(find.gone(), Some(2));
        // Only removed lines have it.
        find.go(&[], false);
        assert_eq!(find.gone(), Some(1));
        assert_eq!(find.tally(&[]), (Some(1), 4));
        // It stays the current one when others come or go, until the cursor moves on.
        find.removed.take(gone[1..].to_vec());
        assert_eq!(find.tally(&[]), (Some(0), 3));
        find.cursor = 12..12;
        assert_eq!(find.tally(&[]), (None, 3));
    }
}
