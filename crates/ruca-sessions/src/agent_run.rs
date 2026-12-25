//! Follows the agent of an automation's run from the worker of its terminal session, which goes
//! on without any window, and keeps the run's state in the history.
use crate::{
    Session, Store,
    agent_report::{self, Reports, State, TERMINAL_AGENT},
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
    time::{Duration, Instant},
};
use uuid::Uuid;

const LOOK_EVERY: Duration = Duration::from_millis(250);

/// How long the word that the agent is done has to stand, as in Orca. A hook of the user's can
/// send it on, and so can the end of a command it left in the background.
const HOLD: Duration = Duration::from_secs(30);

/// Tests do not wait that long. A release knows no other.
fn hold() -> Duration {
    let test = std::env::var("RUCA_TEST_RUN_END_MS").ok();
    let test = test.filter(|_| cfg!(debug_assertions));
    test.and_then(|ms| ms.parse().ok())
        .map_or(HOLD, Duration::from_millis)
}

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

/// The run as far as the agent has told it.
#[derive(Default)]
struct Run {
    state: Option<&'static str>,
    /// How it ended, and when the agent said so.
    end: Option<(&'static str, Instant)>,
}

impl Run {
    fn hear(&mut self, state: State, failed: bool, at: Instant) {
        self.state = Some(match state {
            // Started, and nothing to do yet.
            State::Idle => return,
            State::Working | State::Waiting => {
                self.end = None;
                match state {
                    State::Waiting => "waiting",
                    _ => "running",
                }
            }
            // The first one counts: Codex says that a turn failed, and then that it is done.
            State::Done => {
                let end = if failed { "failed" } else { "completed" };
                self.end.get_or_insert((end, at));
                "running"
            }
        });
    }

    /// The state to keep. An end counts once it has stood for `hold`.
    fn known(&self, now: Instant, hold: Duration) -> Option<&'static str> {
        let end = self.end.filter(|(_, at)| now.duration_since(*at) >= hold);
        end.map(|(end, _)| end).or(self.state)
    }
}

impl Watch {
    /// Follows the agent this session was started with. The sender takes what the terminal prints.
    pub(crate) fn start(
        profile: &Path,
        id: Uuid,
        agent: Option<&'static str>,
    ) -> io::Result<(Self, Sender<Vec<u8>>)> {
        let store = Store::at(profile)?;
        let session = store.open(id)?;
        let ended = Arc::new(AtomicBool::new(false));
        let (send, printed) = channel();
        let stop = ended.clone();
        let thread = thread::Builder::new()
            .name("ruca-automation-run".into())
            .spawn(move || follow(&store, &session, agent, &printed, &stop))?;
        Ok((Self { ended, thread }, send))
    }

    /// Call before the session is said to have ended: the run then takes that for its own end.
    pub(crate) fn finish(self) {
        self.ended.store(true, Ordering::Release);
        let _ = self.thread.join();
    }
}

fn follow(
    store: &Store,
    session: &Session,
    agent: Option<&'static str>,
    printed: &Receiver<Vec<u8>>,
    ended: &AtomicBool,
) {
    // Both releases report under the same name.
    let agent = agent.map(|id| if id == "opencode2" { "opencode" } else { id });
    let hold = hold();
    let mut reports = Reports::default();
    let (rows, cols) = (NonZeroU16::new(24).unwrap(), NonZeroU16::new(80).unwrap());
    let mut parser = Parser::new_with_callbacks(rows, cols, 0, Said::default());
    let (mut known, mut run) = (None, Run::default());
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
        let printed = std::mem::take(&mut parser.callbacks_mut().0);
        // Only the run's own agent speaks for it: it can start another one, whose end is not its.
        let said = if agent == Some(TERMINAL_AGENT) {
            printed
        } else {
            let news = reports.poll(session).and_then(|_| reports.current());
            let own = news.filter(|report| Some(report.agent) == agent);
            own.map(|r| (r.state, r.failed)).into_iter().collect()
        };
        let now = Instant::now();
        for (state, failed) in said {
            run.hear(state, failed, now);
        }
        let heard = run.known(now, if last { Duration::ZERO } else { hold });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_end_counts_only_once_it_has_stood() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut run = Run::default();
        let known = |run: &Run, seconds| run.known(at(seconds), HOLD);
        run.hear(State::Idle, false, at(0));
        assert_eq!(known(&run, 100), None);
        run.hear(State::Working, false, at(100));
        // The user's own hook sends it back to work.
        run.hear(State::Done, false, at(101));
        assert_eq!(known(&run, 130), Some("running"));
        run.hear(State::Working, false, at(130));
        assert_eq!(known(&run, 500), Some("running"));
        run.hear(State::Waiting, false, at(500));
        assert_eq!(known(&run, 600), Some("waiting"));
        // The first word of an end counts, from when it was said.
        run.hear(State::Done, true, at(600));
        run.hear(State::Done, false, at(629));
        run.hear(State::Idle, false, at(629));
        assert_eq!(known(&run, 629), Some("running"));
        assert_eq!(known(&run, 630), Some("failed"));
        // The terminal ends.
        run.hear(State::Working, false, at(700));
        run.hear(State::Done, false, at(701));
        assert_eq!(run.known(at(701), Duration::ZERO), Some("completed"));
    }
}
