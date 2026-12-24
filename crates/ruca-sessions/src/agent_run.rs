//! Follows the agent of an automation's run from the worker of its terminal session, which goes
//! on without any window, and keeps the run's state in the history.
use crate::{
    Session, Store,
    agent_report::{self, Reports, State},
    io,
};
use ruca_terminal::{Callbacks, Parser, Screen};
use std::{
    num::NonZeroU16,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::Duration,
};
use uuid::Uuid;

const LOOK_EVERY: Duration = Duration::from_millis(250);

pub(crate) struct Watch {
    ended: Arc<AtomicBool>,
    thread: thread::JoinHandle<()>,
}

/// What the terminal's agent said in it, in order.
#[derive(Default)]
struct Said(Vec<(State, bool)>);

impl Callbacks for Said {
    fn unhandled_osc(&mut self, _: &mut Screen, params: &[&[u8]]) {
        if let [b"7501", body] = params
            && let Some(Some(state)) = agent_report::said_in_terminal(body)
        {
            self.0.push(state);
        }
    }
}

impl Watch {
    /// The sender takes what the terminal prints.
    pub(crate) fn start(profile: &Path, id: Uuid) -> io::Result<(Self, Sender<Vec<u8>>)> {
        let store = Store::at(profile)?;
        let session = store.open(id)?;
        let ended = Arc::new(AtomicBool::new(false));
        let (send, printed) = channel();
        let stop = ended.clone();
        let thread = thread::Builder::new()
            .name("ruca-automation-run".into())
            .spawn(move || follow(&store, &session, &printed, &stop))?;
        Ok((Self { ended, thread }, send))
    }

    /// Call before the session is said to have ended: the run then takes that for its own end.
    pub(crate) fn finish(self) {
        self.ended.store(true, Ordering::Release);
        let _ = self.thread.join();
    }
}

fn follow(store: &Store, session: &Session, printed: &Receiver<Vec<u8>>, ended: &AtomicBool) {
    let mut reports = Reports::default();
    let (rows, cols) = (NonZeroU16::new(24).unwrap(), NonZeroU16::new(80).unwrap());
    let mut parser = Parser::new_with_callbacks(rows, cols, 0, Said::default());
    let (mut known, mut heard) = (None, None);
    loop {
        // Read first, so that what came before the end is still looked at.
        let last = ended.load(Ordering::Acquire);
        match printed.recv_timeout(if last { Duration::ZERO } else { LOOK_EVERY }) {
            Ok(bytes) => {
                parser.process(&bytes);
                for bytes in printed.try_iter() {
                    parser.process(&bytes);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) if last => {}
            Err(RecvTimeoutError::Disconnected) => thread::sleep(LOOK_EVERY),
        }
        let mut said = std::mem::take(&mut parser.callbacks_mut().0);
        if reports.poll(session).is_some() {
            said.extend(
                reports
                    .current()
                    .map(|report| (report.state, report.failed)),
            );
        }
        for (state, failed) in said {
            // Nothing after the first end is the run's.
            if matches!(heard, Some("completed" | "failed")) {
                break;
            }
            heard = match state {
                // Started, and nothing to do yet.
                State::Idle => heard,
                State::Working => Some("running"),
                State::Waiting => Some("waiting"),
                State::Done if failed => Some("failed"),
                State::Done => Some("completed"),
            };
        }
        // A busy database is tried again at the next look.
        if let Some(state) = heard.filter(|_| heard != known) {
            let error = (state == "failed").then_some("The agent ended its turn with an error.");
            let kept = store
                .chats()
                .and_then(|chats| chats.record_terminal(session.id(), state, error));
            if kept.is_ok() {
                known = heard;
            }
        }
        if last || matches!(known, Some("completed" | "failed")) {
            return;
        }
    }
}
