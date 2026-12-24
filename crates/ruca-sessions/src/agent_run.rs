//! Follows the agent of an automation's run from the worker of its terminal session, which goes
//! on without any window, and keeps the run's state in the history.
//!
//! The session also keeps what the agent does between runs, so that the next run of the
//! automation can be sent to it, see [`Session::offer`].
use crate::{
    Connection, OptionalExtension, Session, Store, TransactionBehavior,
    agent_report::{self, Reports, State},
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
    time::{Duration, UNIX_EPOCH},
};
use uuid::Uuid;

const LOOK_EVERY: Duration = Duration::from_millis(250);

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
    at: Option<u64>,
}

/// The state of `run` as far as the agent said it.
struct Heard {
    run: String,
    state: Option<&'static str>,
    known: Option<&'static str>,
}

impl Heard {
    fn take(&mut self, word: &Word, entered: Option<u64>) {
        let Some((state, failed)) = word.state else {
            return;
        };
        // Nothing after the first end is the run's, and nothing from before its prompt.
        if matches!(self.state, Some("completed" | "failed"))
            || entered.is_none_or(|entered| word.at.is_some_and(|at| at < entered))
        {
            return;
        }
        self.state = match state {
            // Started, and nothing to do yet.
            State::Idle => self.state,
            State::Working => Some("running"),
            State::Waiting => Some("waiting"),
            // The terminal tells every step, so this ends the turn before the prompt.
            State::Done if word.at.is_none() && self.state.is_none() => None,
            State::Done if failed => Some("failed"),
            State::Done => Some("completed"),
        };
    }
}

fn follow(store: &Store, session: &Session, printed: &Receiver<Vec<u8>>, ended: &AtomicBool) {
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
        let said = std::mem::take(&mut parser.callbacks_mut().0);
        words.extend(said.into_iter().map(|state| Word { state, at: None }));
        let before = reports.current().is_some();
        let fresh = reports.poll(session).is_some();
        let current = reports.current();
        if fresh || before && current.is_none() {
            words.push(Word {
                state: current.map(|report| (report.state, report.failed)),
                at: reports
                    .written()
                    .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                    .map(|at| at.as_millis() as u64),
            });
        }
        // A busy database is tried again at the next look. The run is read after its agent was
        // heard: its prompt is on record before the agent can answer it.
        let _ = keep(store, session, &mut words, &mut heard);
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
) -> io::Result<()> {
    if !words.is_empty() {
        session.note_agent(words)?;
    }
    let Some((run, entered)) = session.followed_run()? else {
        return Ok(());
    };
    if heard.as_ref().is_none_or(|heard| heard.run != run) {
        *heard = Some(Heard {
            run,
            state: None,
            known: None,
        });
    }
    let heard = heard.as_mut().expect("just set");
    for word in words.drain(..) {
        heard.take(&word, entered);
    }
    if let Some(state) = heard.state.filter(|_| heard.state != heard.known) {
        let error = (state == "failed").then_some("The agent ended its turn with an error.");
        store.chats()?.record_terminal(&heard.run, state, error)?;
        heard.known = heard.state;
    }
    Ok(())
}
