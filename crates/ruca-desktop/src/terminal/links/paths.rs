//! Has a worker look where the text under the pointer leads. The window never waits for a disk:
//! until the answer is there, the text is no link and a click on it does nothing.
use super::{Scope, at, target};
use crate::job::Job;
use crate::terminal::{Link, cells::Line};
use eframe::egui::Context;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long an answer keeps the next question waiting.
const PATIENCE: Duration = Duration::from_secs(2);
/// Workers a pane leaves behind, as on disks that do not answer.
// shortcut: with so many of them the pane asks no more until one ends, count them for all panes if threads ever run out.
const STUCK: usize = 3;

type Answer = Option<(Range<usize>, Link)>;

#[derive(Clone, PartialEq)]
pub(in crate::terminal) enum Text {
    /// A printed line, and the column pointed at.
    Printed(Line, usize),
    /// The columns of a program's own link, and its target.
    Given(Range<usize>, String),
}

impl Text {
    pub(in crate::terminal) fn leads(&self, scope: Option<&Scope>) -> Answer {
        match self {
            Self::Printed(line, column) => at(line, *column, scope),
            Self::Given(columns, uri) => Some((columns.clone(), target(uri, scope)?)),
        }
    }

    /// Whether the answer to `self` is one to `other` too, as along the whole of a link.
    fn covers(&self, other: &Self, answer: &Answer) -> bool {
        match (self, other, answer) {
            (Self::Printed(line, _), Self::Printed(now, column), Some((columns, _))) => {
                columns.contains(column) && line == now
            }
            _ => self == other,
        }
    }
}

/// A text, and the folder that relative paths in it start from.
type Question = (Text, PathBuf);

struct Known {
    question: Question,
    answer: Answer,
    /// A frame showed it.
    shown: bool,
}

#[derive(Default)]
pub(in crate::terminal) struct Paths {
    known: Option<Known>,
    asked: Option<(Question, Job<Answer>, Instant)>,
    stuck: Vec<Job<Answer>>,
}

impl Paths {
    /// The disk is asked again when the command key is held the next time.
    pub(in crate::terminal) fn forget(&mut self) {
        self.known = None;
        // What a worker still finds out is as old as that.
        self.stuck.extend(self.asked.take().map(|(_, job, _)| job));
    }

    /// Where the text leads, and whether the user could read that before this frame. `ask` has
    /// a worker find out.
    pub(in crate::terminal) fn lead(
        &mut self,
        ctx: &Context,
        question: Question,
        ask: impl FnOnce(Question) -> Job<Answer>,
    ) -> Option<(Range<usize>, Link, bool)> {
        self.stuck.retain(|job| job.poll().is_none());
        if let Some((asked, job, since)) = self.asked.take() {
            if let Some(answer) = job.poll() {
                self.known = Some(Known {
                    question: asked,
                    answer: answer.ok().flatten(),
                    shown: false,
                });
            } else if asked != question && since.elapsed() >= PATIENCE {
                self.stuck.push(job);
            } else {
                self.asked = Some((asked, job, since));
            }
        }
        if let Some(known) = &mut self.known
            && known.question.1 == question.1
            && known.question.0.covers(&question.0, &known.answer)
        {
            let (columns, link) = known.answer.clone()?;
            return Some((columns, link, std::mem::replace(&mut known.shown, true)));
        }
        if self.asked.is_none() && self.stuck.len() < STUCK {
            self.asked = Some((question.clone(), ask(question), Instant::now()));
            // The pointer can come to rest on another path meanwhile.
            ctx.request_repaint_after(PATIENCE);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::cells::sample;
    use std::sync::mpsc;

    fn link(name: &str) -> Link {
        Link::Url(name.into())
    }

    /// Asks until the worker's answer is in.
    fn settle(paths: &mut Paths, ctx: &Context, question: &Question) {
        let until = Instant::now() + Duration::from_secs(30);
        while paths.asked.is_some() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
            paths.lead(ctx, question.clone(), |_| panic!("asked twice"));
        }
    }

    #[test]
    fn one_question_covers_a_whole_link_and_is_told_before_it_can_be_clicked() {
        let ctx = Context::default();
        let mut paths = Paths::default();
        let line = |column| -> Question {
            (
                Text::Printed(sample("see src/a.rs now"), column),
                "/w".into(),
            )
        };
        let answer = |_| Job::start(&ctx, || Ok(Some((4..12, link("a")))));
        assert_eq!(paths.lead(&ctx, line(5), answer), None);
        let until = Instant::now() + Duration::from_secs(30);
        // The frame that gets the answer is the first to show it.
        let first = loop {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
            if let Some(found) = paths.lead(&ctx, line(5), |_| panic!("asked twice")) {
                break found;
            }
        };
        assert_eq!(first, (4..12, link("a"), false));
        let again = paths.lead(&ctx, line(11), |_| panic!("asked again"));
        assert_eq!(again, Some((4..12, link("a"), true)));

        // Another place, another folder or the key pressed again are other questions.
        let asked = std::cell::Cell::new(0);
        let count = |_| {
            asked.set(asked.get() + 1);
            Job::start(&ctx, || Ok(None))
        };
        assert_eq!(paths.lead(&ctx, line(12), count), None);
        settle(&mut paths, &ctx, &line(12));
        assert_eq!(paths.lead(&ctx, line(12), |_| panic!("asked again")), None);
        let mut moved = line(12);
        moved.1 = "/w/src".into();
        paths.lead(&ctx, moved.clone(), count);
        settle(&mut paths, &ctx, &moved);
        paths.forget();
        paths.lead(&ctx, moved, count);
        assert_eq!(asked.get(), 3);
    }

    #[test]
    fn what_was_asked_before_the_key_was_let_go_is_asked_again() {
        let ctx = Context::default();
        let mut paths = Paths::default();
        let question = || (Text::Given(0..4, "a".into()), PathBuf::from("/w"));
        let mut held = vec![];
        for _ in 0..STUCK {
            let (free, wait) = mpsc::channel::<()>();
            held.push(free);
            let old = |_| {
                Job::start(&ctx, move || {
                    let _ = wait.recv();
                    Ok(Some((0..4, link("old"))))
                })
            };
            assert_eq!(paths.lead(&ctx, question(), old), None);
            paths.forget();
        }
        // The key pressed again and again does not pile up workers either.
        paths.lead(&ctx, question(), |_| panic!("too many workers"));
        held.clear();
        let until = Instant::now() + Duration::from_secs(30);
        let new = |_| Job::start(&ctx, || Ok(Some((0..4, link("new")))));
        let found = loop {
            assert!(Instant::now() < until);
            if let Some((_, found, _)) = paths.lead(&ctx, question(), new) {
                break found;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(found, link("new"));
    }

    #[test]
    fn a_disk_that_does_not_answer_holds_up_neither_the_window_nor_the_next_path() {
        let ctx = Context::default();
        let mut paths = Paths::default();
        let on = |uri: &str| (Text::Given(0..4, uri.into()), PathBuf::from("/w"));
        let mut held = vec![];
        let mut hang = |_| {
            let (free, wait) = mpsc::channel::<()>();
            held.push(free);
            Job::start(&ctx, move || {
                let _ = wait.recv();
                Ok(None)
            })
        };
        let begun = Instant::now();
        for turn in 0..STUCK {
            let here = on(&format!("dead {turn}"));
            assert_eq!(paths.lead(&ctx, here.clone(), &mut hang), None);
            // It gets its time, and no second worker while the pointer rests on it.
            paths.asked.as_mut().unwrap().2 -= PATIENCE;
            paths.lead(&ctx, here, |_| panic!("asked twice"));
            paths.asked.as_mut().unwrap().2 = Instant::now();
            paths.lead(&ctx, on("next"), |_| panic!("did not wait"));
            paths.asked.as_mut().unwrap().2 -= PATIENCE;
        }
        // The last of them was given up too: no more are left behind.
        paths.lead(&ctx, on("next"), |_| panic!("too many workers"));
        assert!(begun.elapsed() < PATIENCE);
        assert_eq!(paths.stuck.len(), STUCK);
        held.clear();
        let until = Instant::now() + Duration::from_secs(30);
        let done = |_| Job::start(&ctx, || Ok(Some((0..4, link("next")))));
        while paths.lead(&ctx, on("next"), done).is_none() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
