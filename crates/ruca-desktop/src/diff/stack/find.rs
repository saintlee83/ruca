//! Find on the page of all changed files. What is not read yet is read for the search alone, and
//! only its text is kept.
use super::{
    super::{
        find::{Source, Spot, Text},
        preferences,
    },
    Goal, Patch, Place, READS, Search, Section, Stack, patch_of,
};
use crate::job::Job;
use eframe::egui::{Context, Ui, Vec2};
use ruca_workspace::comparison::whole::Whole;
use std::{path::Path, sync::Arc};

/// The files one job reads, each with a Git command of its own.
const FILES: usize = 8;

fn text<'a>(whole: &Whole, section: &'a Section) -> Text<'a> {
    // GitHub is asked for what its list leaves out only on request.
    let asks = || {
        matches!(whole, Whole::Pull(_))
            && section.file.patch.is_none()
            && !crate::workbench::is_picture(Path::new(&section.file.path))
    };
    match (&section.patch, &section.view, section.bar) {
        // What changed since is read again, for the view only once it is near.
        (Patch::Read { .. }, ..) if section.stale && !asks() => Text::Unread,
        (Patch::Read { truncated }, Some(view), _) => Text::Shown(&view.text, view.id, *truncated),
        (Patch::Unread, _, None) if !asks() => Text::Unread,
        // What was said about such a file is not searched either.
        (Patch::Unread, _, Some(bar)) if !bar.opens && section.cards.is_empty() => Text::Nothing,
        _ => Text::Withheld,
    }
}

impl Stack {
    /// Draws the bar while it is open, and goes to the match asked for.
    pub(super) fn find(&mut self, ui: &mut Ui, active: bool) {
        // Taken out, as it asks the rest of the page.
        let mut search = std::mem::take(&mut self.search);
        search.unlisted = (self.unlisted, self.truncated);
        let gone = self.find_with(&mut search, ui, active);
        self.search = search;
        if let Some((i, spot)) = gone {
            self.go(i, spot.hit.line as usize, 0);
            let place = Place::Found(spot);
            self.goal = Some(Goal { section: i, place });
        }
    }

    fn find_with(&self, search: &mut Search, ui: &mut Ui, active: bool) -> Option<(usize, Spot)> {
        let count = self.sections.len();
        let text = |i: usize| text(&self.whole, &self.sections[i]);
        if !search.show(ui, active, count, &text) {
            return None;
        }
        let looked = self.looked_at();
        let top = || {
            let looked = looked.map(|goal| (goal.section, goal.place));
            let (i, place) = looked.unwrap_or((0, Place::Distance(0.0)));
            let line = match place {
                Place::Distance(distance) => self.line_at(i, distance).map(|(line, _)| line),
                Place::Line(line) | Place::Below(line, ..) => Some(line),
                Place::Found(spot) => Some(spot.hit.line as usize),
            };
            let view = &self.sections[i].view;
            (
                i,
                view.as_ref()
                    .zip(line)
                    .map_or((0, 0, 0), |(view, line)| view.row_of(line)),
            )
        };
        let gone = search.step(top, &text);
        // First what a step waits for and what comes after it, or what is in view.
        let first = looked.map_or(0, |goal| goal.section);
        let (first, forward) = search.waits(&text).unwrap_or((first, true));
        let order = move || {
            let way = move |n| if forward { n } else { count - n };
            (0..count).map(move |n| (first + way(n)) % count)
        };
        let cards = |i: usize| self.sections[i].cards.clone();
        search.work(ui.ctx(), order(), &text, &cards);
        // One turn stays for the files in view.
        while Arc::strong_count(&self.reads) < READS {
            let files = search.unread(order(), &text, FILES);
            if files.is_empty() {
                break;
            }
            let job = self.read_for_search(ui.ctx(), &files);
            search.reads(files, job);
        }
        gone
    }

    fn read_for_search(&self, ctx: &Context, files: &[usize]) -> Job<Vec<std::io::Result<Source>>> {
        let (worktree, whole) = (self.worktree.clone(), self.whole.clone());
        let files: Vec<_> = (files.iter())
            .map(|i| self.sections[*i].file.clone())
            .collect();
        let (turn, whitespace) = (self.reads.clone(), preferences::show_whitespace(ctx));
        Job::start(ctx, move || {
            let _turn = turn;
            let read = |file| {
                let patch = patch_of(&worktree, &whole, file)?;
                Ok(Source::new(patch.text, patch.truncated, whitespace))
            };
            Ok(files.iter().map(read).collect())
        })
    }

    /// How far below its start a file is to be scrolled for a match: to the middle of the view,
    /// unless it is in there already.
    pub(super) fn found_at(&mut self, ui: &Ui, i: usize, spot: Spot, size: Vec2) -> f64 {
        self.fit(ui, i, size.x);
        let line = spot.hit.line as usize;
        if (self.sections[i].view.as_mut()).is_some_and(|view| view.uncover(line)) {
            self.sections[i].fitted = None;
            self.fit(ui, i, size.x);
        }
        let view = self.sections[i].view.as_ref();
        let top = view.and_then(|view| match spot.hit.card() {
            Some(key) => view.card_top(key),
            None => view.spot(&spot.hit),
        });
        let Some(top) = top else {
            return 0.0;
        };
        let (top, height) = (f64::from(top), f64::from(size.y));
        let now = self.offset - self.tops[i];
        if (now..=now + height - f64::from(self.row)).contains(&top) {
            now
        } else {
            top - height / 2.0
        }
    }

    /// Whether the text a match was found in is still to be read for the view.
    pub(super) fn awaits(&self, i: usize, place: Place) -> bool {
        let section = &self.sections[i];
        let Place::Found(spot) = place else {
            return false;
        };
        (section.view.as_ref()).is_some_and(|view| view.id != spot.text)
            && (section.stale || self.reading.iter().any(|(reading, _)| *reading == i))
    }
}
