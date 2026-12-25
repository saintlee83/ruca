//! Follows the agent of an automation's run from the worker of its terminal session, which goes
//! on without any window, and keeps the run's state in the history.
//!
//! The session also keeps what the agent does between runs, so that the next run of the
//! automation can be sent to it, see [`Session::offer`].
use crate::{
    Connection, OptionalExtension, Session, Store, TransactionBehavior,
    agent_report::{self, Report, Reports, State, TERMINAL_AGENT},
    db_err, io, now, params, terminal_chat,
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
    time::{Duration, Instant, UNIX_EPOCH},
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
struct Said(Vec<Option<(State, bool)>>);

impl Callbacks for Said {
    fn unhandled_osc(&mut self, _: &mut Screen, params: &[&[u8]]) {
        if let [b"7501", body] = params
            && let Some(state) = agent_report::said_in_terminal(body)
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

/// What became of a prompt offered to the agent of an earlier run.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    Sent,
    /// It is known to work, or to ask the user something.
    Busy,
    /// Nobody can say that it is at its prompt, with nothing typed there.
    Unknown,
}

/// `state` is what the agent last said, `keys` whether the user pressed any since it last
/// started to work, and `line` whether some of that is not sent yet: 2 if it was there before
/// the agent asked something, whose answer is typed too. `entered` is when the
/// prompt of `run` was sent: nothing the agent said before is about that run.
pub(crate) fn record(db: &Connection, run: Uuid) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE followed_agent(id INTEGER PRIMARY KEY CHECK(id=1), run TEXT NOT NULL, state TEXT,
            keys INTEGER NOT NULL DEFAULT 0, line INTEGER NOT NULL DEFAULT 0, entered INTEGER);",
    )
    .map_err(db_err)?;
    db.execute(
        "INSERT INTO followed_agent(id,run,entered) VALUES(1,?,0)",
        [run.to_string()],
    )
    .map_err(db_err)?;
    terminal_chat::order_prompts(db)
}

/// What the user typed: whether that were keys, and whether some of it is not sent yet.
#[derive(Clone, Copy)]
pub(crate) struct Typed {
    keys: bool,
    line: bool,
}

/// What there is to note of these bytes, which are the next ones the user typed.
pub(crate) fn typed(line: &mut terminal_chat::InputLine, bytes: &[u8]) -> Option<Typed> {
    let changed = line.feed(bytes).is_some();
    let keys = std::mem::take(&mut line.keys);
    (keys || changed).then(|| Typed {
        keys,
        line: line.pending(),
    })
}

impl Typed {
    pub(crate) fn note(self, db: &Connection) -> rusqlite::Result<()> {
        db.execute(
            "UPDATE followed_agent SET keys=max(keys,?1),line=iif(line=2,2,?2)",
            params![self.keys, self.line],
        )?;
        Ok(())
    }
}

/// The Enter of a run's prompt is about to be sent.
pub(crate) fn entering(db: &Connection) -> io::Result<()> {
    db.execute("UPDATE followed_agent SET entered=?", [now()])
        .map_err(db_err)?;
    Ok(())
}

impl Session {
    /// Whether this session keeps what its agent does. One of an earlier Ruca does not.
    pub(crate) fn follows_agent(&self) -> io::Result<bool> {
        self.db.table_exists(None, "followed_agent").map_err(db_err)
    }

    /// Whether the agent last said that it works or asks something.
    pub(crate) fn agent_works(&self) -> io::Result<bool> {
        if !self.follows_agent()? {
            return Ok(false);
        }
        let sql =
            "SELECT EXISTS(SELECT 1 FROM followed_agent WHERE state IN ('working','waiting'))";
        self.db.query_row(sql, [], |r| r.get(0)).map_err(db_err)
    }

    /// The run whose prompt this session got last, and when.
    pub(crate) fn followed_run(&self) -> io::Result<Option<(String, Option<u64>)>> {
        if !self.follows_agent()? {
            return Ok(None);
        }
        self.db
            .query_row("SELECT run,entered FROM followed_agent", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(db_err)
    }

    /// Sends the prompt of `run` if the agent is at its prompt. That is looked at and the
    /// prompt is queued in one step, so of two senders only one finds the agent idle.
    pub(crate) fn offer(&mut self, run: Uuid, prompt: &str) -> io::Result<Offer> {
        if !self.follows_agent()? {
            return Ok(Offer::Unknown);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let (state, touched, rows, cols, screen) = tx
            .query_row(
                "SELECT a.state,a.keys OR a.line OR s.state<>'running' OR s.stop
                    OR EXISTS(SELECT 1 FROM input),s.rows,s.cols,s.screen
                 FROM followed_agent a, session s",
                [],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, bool>(1)?,
                        r.get::<_, NonZeroU16>(2)?,
                        r.get::<_, NonZeroU16>(3)?,
                        r.get::<_, Vec<u8>>(4)?,
                    ))
                },
            )
            .map_err(db_err)?;
        match state.as_deref() {
            _ if touched => return Ok(Offer::Unknown),
            Some("working" | "waiting") => return Ok(Offer::Busy),
            Some("idle" | "done") => {}
            _ => return Ok(Offer::Unknown),
        }
        let mut parser = Parser::new(rows, cols, 0);
        parser.process(&screen);
        // An agent that takes no paste shows something else than its prompt.
        if !parser.screen().bracketed_paste() {
            return Ok(Offer::Unknown);
        }
        Self::queue_prompt(&tx, &ruca_terminal::paste(prompt, true))?;
        tx.execute(
            "UPDATE followed_agent SET run=?,state='working',entered=NULL",
            [run.to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(Offer::Sent)
    }

    /// Keeps what the agent said last, `None` once it is gone. When it goes on after a question,
    /// what was typed meanwhile was the answer. When it starts to work, all before was sent.
    fn note_agent(&self, words: &[Word]) -> io::Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        for word in words {
            tx.execute(
                "UPDATE followed_agent SET state=?1,keys=iif(?1='working',0,keys),line=CASE
                    WHEN ?1='waiting' AND state<>'waiting' AND line=1 THEN 2
                    WHEN ?1='working' AND state='waiting' AND line=1 THEN 0
                    WHEN ?1='working' AND state IN ('idle','done') AND line=2 THEN 0
                    ELSE line END",
                [word.state.map(|(state, _)| state.word())],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)
    }
}

/// Something the agent said. A report has the time it was written.
struct Word {
    state: Option<(State, bool)>,
    heard: Instant,
    written: Option<u64>,
}

/// The run whose prompt the agent got last.
struct Heard {
    id: String,
    run: Run,
    known: Option<&'static str>,
}

impl Heard {
    fn take(&mut self, word: &Word, entered: Option<u64>) {
        let Some((state, failed)) = word.state else {
            return;
        };
        // Nothing from before its prompt is the run's. The terminal tells every step, so an end
        // that comes first there is that of the turn before.
        if entered.is_none_or(|entered| word.written.is_some_and(|at| at < entered))
            || state == State::Done && word.written.is_none() && self.run.state.is_none()
        {
            return;
        }
        self.run.hear(state, failed, word.heard);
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
    let mut heard: Option<Heard> = None;
    let mut words = Vec::new();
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
        let heard_at = Instant::now();
        // Only the run's own agent speaks for it: it can start another one, whose end is not its.
        if agent == Some(TERMINAL_AGENT) {
            words.extend(printed.into_iter().map(|state| Word {
                state,
                heard: heard_at,
                written: None,
            }));
        } else {
            let own = |report: &Report| Some(report.agent) == agent;
            let before = reports.current().is_some_and(|report| own(&report));
            let fresh = reports.poll(session).is_some();
            let current = reports.current();
            if fresh && current.as_ref().is_some_and(own) || before && current.is_none() {
                words.push(Word {
                    state: current.map(|report| (report.state, report.failed)),
                    heard: heard_at,
                    written: reports
                        .written()
                        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                        .map(|at| at.as_millis() as u64),
                });
            }
        }
        // A busy database is tried again at the next look. The run is read after its agent was
        // heard: its prompt is on record before the agent can answer it.
        let hold = if last { Duration::ZERO } else { hold };
        let _ = keep(store, session, &mut words, &mut heard, hold);
        if last {
            return;
        }
    }
}

fn keep(
    store: &Store,
    session: &Session,
    words: &mut Vec<Word>,
    heard: &mut Option<Heard>,
    hold: Duration,
) -> io::Result<()> {
    if !words.is_empty() {
        session.note_agent(words)?;
    }
    let Some((id, entered)) = session.followed_run()? else {
        return Ok(());
    };
    if heard.as_ref().is_none_or(|heard| heard.id != id) {
        *heard = Some(Heard {
            id,
            run: Run::default(),
            known: None,
        });
    }
    let heard = heard.as_mut().expect("just set");
    for word in words.drain(..) {
        heard.take(&word, entered);
    }
    // Nothing after its end is the run's.
    if matches!(heard.known, Some("completed" | "failed")) {
        return Ok(());
    }
    let state = heard.run.known(Instant::now(), hold);
    if let Some(word) = state.filter(|_| state != heard.known) {
        let error = (word == "failed").then_some("The agent ended its turn with an error.");
        store.chats()?.record_terminal(&heard.id, word, error)?;
        heard.known = state;
    }
    Ok(())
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
