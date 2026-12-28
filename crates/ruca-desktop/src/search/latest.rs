//! An answer that takes too long to work out while a frame is drawn.
use crate::job::Job;
use eframe::egui;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// A small workspace is answered in the frame that asks, as if there were no worker.
const AT_ONCE: Duration = Duration::from_millis(5);
/// How long Enter and the arrows wait for the answer they are meant for.
const FOR_A_KEY: Duration = Duration::from_millis(if cfg!(test) { 3_000 } else { 500 });

/// Whether an answer is still wanted, for the worker to look at now and then.
pub(crate) struct Wanted(Weak<()>);

impl Wanted {
    /// Wanted as long as the first of the two is kept.
    pub fn new() -> (Arc<()>, Self) {
        let kept = Arc::new(());
        let wanted = Self(Arc::downgrade(&kept));
        (kept, wanted)
    }

    pub fn still(&self) -> bool {
        self.0.strong_count() > 0
    }
}

/// The answer to the latest question, worked out on a worker. Another question ends the work on
/// the one before, whose answer never arrives.
pub(crate) struct Latest<Q, A> {
    working: Option<(Q, Job<A>, Arc<()>)>,
    /// The last question answered, which stays until the next one is.
    known: Option<(Q, A)>,
}

impl<Q, A> Default for Latest<Q, A> {
    fn default() -> Self {
        Self {
            working: None,
            known: None,
        }
    }
}

impl<Q: PartialEq, A: Default + Send + 'static> Latest<Q, A> {
    /// Asks `question` unless that is done, and tells whether [`Self::known`] answers it by now.
    /// `work` gives what the worker does. With `key`, a key was pressed that acts on the answer.
    pub fn ask<W>(
        &mut self,
        ctx: &egui::Context,
        question: Q,
        key: bool,
        work: impl FnOnce() -> W,
    ) -> bool
    where
        W: FnOnce(&Wanted) -> A + Send + 'static,
    {
        if self.known.as_ref().is_some_and(|(of, _)| *of == question) {
            self.working = None;
            return true;
        }
        let mut wait = Duration::ZERO;
        if self.working.as_ref().is_none_or(|(of, ..)| *of != question) {
            let (kept, wanted) = Wanted::new();
            let work = work();
            let job = Job::start(ctx, move || Ok(work(&wanted)));
            self.working = Some((question, job, kept));
            wait = AT_ONCE;
        }
        if key {
            wait = FOR_A_KEY;
        }
        let (_, job, _) = self.working.as_ref().expect("started above");
        let Some(answer) = job.settle(wait) else {
            return false;
        };
        let (question, ..) = self.working.take().expect("answered above");
        self.known = Some((question, answer.unwrap_or_default()));
        true
    }

    /// Asks `question` of a worker that answers what the test sends it.
    #[cfg(test)]
    pub fn hold(&mut self, ctx: &egui::Context, question: Q) -> std::sync::mpsc::Sender<A> {
        let (answer, answered) = std::sync::mpsc::channel();
        let job = Job::start(ctx, move || answered.recv().map_err(std::io::Error::other));
        self.working = Some((question, job, Arc::new(())));
        answer
    }

    /// The last answer, and the question it is for.
    pub fn known(&self) -> Option<&(Q, A)> {
        self.known.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_later_question_ends_the_one_before_and_only_its_own_answer_arrives() {
        let ctx = egui::Context::default();
        let mut latest = Latest::<&str, u8>::default();
        let (go, wait) = mpsc::channel::<()>();
        let (tell, told) = mpsc::channel();
        assert!(!latest.ask(&ctx, "a", false, || move |wanted: &Wanted| {
            let _ = wait.recv();
            tell.send(wanted.still()).unwrap();
            1
        }));
        assert!(latest.known().is_none());
        // A busy computer can take longer than a key waits.
        while !latest.ask(&ctx, "ab", true, || |_: &Wanted| 2) {}
        go.send(()).unwrap();
        assert!(!told.recv().unwrap(), "nobody wants the first any more");
        assert_eq!(latest.known(), Some(&("ab", 2)));

        // While the next one is worked out the last answer stays, under its own question.
        let (_go, wait) = mpsc::channel::<()>();
        let slow = move |_: &Wanted| wait.recv().map_or(0, |()| 3);
        assert!(!latest.ask(&ctx, "abc", false, || slow));
        assert_eq!(latest.known(), Some(&("ab", 2)));
        // Asked once, however many frames ask.
        assert!(!latest.ask(&ctx, "abc", false, || -> fn(&Wanted) -> u8 {
            panic!("asked again")
        }));
        // Back to the answered one: nothing to work out.
        assert!(latest.ask(&ctx, "ab", false, || -> fn(&Wanted) -> u8 {
            panic!("asked again")
        }));
        assert!(latest.working.is_none());
    }
}
