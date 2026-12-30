//! One thread for each window reads what its terminals' sessions wrote. The window neither waits
//! for their files nor draws a frame only to look at them: it is woken when there is something.

use eframe::egui;
use ruca_sessions::{
    Info, Replay, Session, State, Store, TypedLine, Uuid,
    agent_report::{Report, Reports},
};
use std::{
    io,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, Thread},
    time::{Duration, Instant},
};

/// How long a terminal out of view waits for the next look, and how long one in view counts as
/// busy after something happened in it.
const SECOND: Duration = Duration::from_secs(1);
/// How soon a terminal in view is looked at again: while the answer to a key is awaited, while it
/// prints, and else.
const TYPED: Duration = Duration::from_millis(15);
const BUSY: Duration = Duration::from_millis(50);
const QUIET: Duration = Duration::from_millis(200);
const CHATS: Duration = Duration::from_secs(3);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How far a window has come with a session's output.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Cursor {
    pub revision: u64,
    pub position: u64,
    pub reset_at: Option<u64>,
}

/// What a session wrote since `from`. How it stands was read before that, so that a session that
/// ended is shown with all it printed.
pub(super) struct Read {
    pub from: Cursor,
    pub replay: io::Result<Option<Replay>>,
    pub info: io::Result<Info>,
}

/// How a session stands, or why that cannot be read.
type Standing = Result<(State, Option<u32>, Option<String>), String>;

impl Read {
    fn standing(&self) -> Standing {
        match (&self.replay, &self.info) {
            (Err(e), _) | (_, Err(e)) => Err(e.to_string()),
            (Ok(_), Ok(info)) => Ok((info.state, info.exit_code, info.error.clone())),
        }
    }
}

/// What the agent in a session reports.
pub(crate) struct Told {
    pub report: Option<Report>,
    /// A report came in, and whether that is news. See [`Reports::poll`].
    pub news: Option<bool>,
    pub written: Instant,
}

/// A session, which its terminal and the reader take turns with: one connection for both, as a
/// program has only so many open files.
pub(super) struct Followed {
    pub id: Uuid,
    /// None while it only stands for one that is not read yet.
    source: Mutex<Option<(Session, Reports)>>,
    pub codex_threads: AtomicBool,
    mail: Mutex<Mail>,
}

/// What the reader and the terminal leave for each other.
#[derive(Default)]
struct Mail {
    reader: Weak<Reader>,
    /// Where to read on. None while the terminal is not through with what was read last.
    cursor: Option<Cursor>,
    read: Option<Read>,
    /// The standing that was last left here.
    standing: Option<Standing>,
    told: Option<Told>,
    /// The pass it was last drawn in, and the same as a chat that shows what waits to be sent.
    drawn: Option<u64>,
    chat: Option<u64>,
    waits: Option<(bool, Option<TypedLine>)>,
    /// When something was typed that nothing was printed for yet, and when anything happened.
    typed: Option<Instant>,
    active: Option<Instant>,
    looked: Option<Instant>,
}

impl Followed {
    pub fn open(session: Session) -> Arc<Self> {
        Self::over(session.id(), Some((session, Reports::default())))
    }

    pub fn unread(id: Uuid) -> Arc<Self> {
        Self::over(id, None)
    }

    fn over(id: Uuid, source: Option<(Session, Reports)>) -> Arc<Self> {
        Arc::new(Self {
            id,
            source: Mutex::new(source),
            codex_threads: AtomicBool::new(false),
            mail: Mutex::default(),
        })
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut Session) -> io::Result<T>) -> io::Result<T> {
        self.both(|session, _| f(session))
    }

    fn both<T>(
        &self,
        f: impl FnOnce(&mut Session, &mut Reports) -> io::Result<T>,
    ) -> io::Result<T> {
        match &mut *lock(&self.source) {
            Some((session, reports)) => f(session, reports),
            None => Err(io::Error::other(
                "This terminal could not be opened again. Open its workspace once more.",
            )),
        }
    }

    pub fn read(&self, from: Cursor) -> Read {
        #[cfg(test)]
        READS.with(|reads| reads.set(reads.get() + 1));
        let found = self.with(|session| {
            let info = session.info();
            let replay = session.replay_since(from.revision, from.position, from.reset_at);
            let sized = |replay: &Option<Replay>| {
                replay
                    .as_ref()
                    .is_none_or(|r| r.screen.rows > 0 && r.screen.cols > 0)
            };
            Ok((
                info,
                match replay {
                    Ok(replay) if !sized(&replay) => Err(io::Error::other("invalid saved size")),
                    replay => replay,
                },
            ))
        });
        let (info, replay) =
            found.unwrap_or_else(|e| (Err(io::Error::other(e.to_string())), Err(e)));
        Read { from, replay, info }
    }

    /// Looks for a report of its agent and leaves it in the mail. Whether there was something.
    pub fn ask(&self) -> bool {
        let found = self.both(|session, reports| {
            let before = reports.current();
            let news = reports
                .poll_with_codex_threads(session, self.codex_threads.load(Ordering::Acquire));
            let report = reports.current();
            if news.is_none() && report == before {
                return Ok(false);
            }
            let now = Instant::now();
            let written = now.checked_sub(reports.age()).unwrap_or(now);
            // Before the session is let go of, or an older report could get there after a newer one.
            let mut mail = lock(&self.mail);
            mail.told = Some(match (news, mail.told.take()) {
                // The terminal did not come to that one yet.
                (None, Some(told)) => Told { report, ..told },
                _ => Told {
                    report,
                    news,
                    written,
                },
            });
            Ok(true)
        });
        found.unwrap_or(false)
    }

    /// From now on `reader` reads, and this only takes what it found.
    pub fn follow(self: &Arc<Self>, reader: &Arc<Reader>, cursor: Cursor) {
        let mut mail = lock(&self.mail);
        if mail.reader.as_ptr() == Arc::as_ptr(reader) {
            return;
        }
        mail.reader = Arc::downgrade(reader);
        mail.cursor = Some(cursor);
        drop(mail);
        lock(&reader.panes).push(Arc::downgrade(self));
        reader.wake();
    }

    pub fn followed(&self) -> bool {
        lock(&self.mail).reader.strong_count() > 0
    }

    /// What was read for a terminal that stands at `at`. Nothing more is until it went on.
    pub fn take(&self, at: Cursor) -> Option<Read> {
        let mut mail = lock(&self.mail);
        let read = mail.read.take()?;
        if read.from != at {
            // Read before something that is on the screen already. How it stood goes with it, so
            // that is news again.
            (mail.cursor, mail.standing) = (Some(at), None);
            return None;
        }
        mail.cursor = None;
        Some(read)
    }

    pub fn waiting(&self) -> bool {
        lock(&self.mail).read.is_some()
    }

    /// The terminal has taken in all it was given, and stands here.
    pub fn went_on(&self, cursor: Cursor) {
        lock(&self.mail).cursor = Some(cursor);
    }

    /// What its agent reported since the last ask, looked for `now` or as the reader found it.
    pub fn told(&self, now: bool) -> Option<Told> {
        if now || !self.followed() {
            self.ask();
        }
        lock(&self.mail).told.take()
    }

    pub fn in_view(&self, pass: u64) -> bool {
        lock(&self.mail).drawn.is_some_and(|last| last + 1 >= pass)
    }

    pub fn drawn(&self, pass: u64, chat: bool) {
        let mut mail = lock(&self.mail);
        let before = mail.drawn.replace(pass);
        if chat {
            mail.chat = Some(pass);
        }
        // It came into view, with what it printed since the last look at it.
        let reader = mail.reader.clone();
        drop(mail);
        if before.is_none_or(|last| last + 1 < pass)
            && let Some(reader) = reader.upgrade()
        {
            reader.wake();
        }
    }

    /// Something was sent to it, whose answer is to show soon: for a key, sooner still.
    pub fn stir(&self, typed: bool) {
        let mut mail = lock(&self.mail);
        let now = Some(Instant::now());
        mail.active = now;
        if typed {
            mail.typed = now;
        }
        let reader = mail.reader.upgrade();
        drop(mail);
        if let Some(reader) = reader {
            reader.wake();
        }
    }

    /// One look of the reader's, if it is time for one. `pass` is the window's newest, none when
    /// nobody sees it. Tells what is new and, for a terminal in view, when to look again.
    fn look(&self, now: Instant, pass: Option<u64>, second: bool) -> (News, Option<Duration>) {
        let mut mail = lock(&self.mail);
        let near = |drawn: Option<u64>| {
            pass.zip(drawn)
                .is_some_and(|(pass, drawn)| drawn + 1 >= pass)
        };
        let ended = matches!(&mail.standing, Some(Ok((state, ..)))
            if !matches!(state, State::Running | State::Starting));
        let in_view = near(mail.drawn) && !ended;
        let chat = near(mail.chat) && !ended;
        let since = |at: Option<Instant>| at.map(|at| now.saturating_duration_since(at));
        let within = |at| since(at).is_some_and(|age| age < SECOND);
        let pace = if within(mail.typed) {
            TYPED
        } else if within(mail.active) {
            BUSY
        } else {
            QUIET
        };
        let wait = since(mail.looked).map_or(Duration::ZERO, |age| pace.saturating_sub(age));
        if !(second || mail.looked.is_none() || in_view && wait.is_zero()) {
            return (News::default(), in_view.then_some(wait));
        }
        mail.looked = Some(now);
        let from = if mail.read.is_none() {
            mail.cursor.take()
        } else {
            None
        };
        drop(mail);

        let read = from.map(|from| self.read(from));
        // As often as the window asked before: whether its program still runs costs more.
        let told = !ended && (second || chat) && self.ask();
        let waits = chat
            .then(|| {
                self.with(|session| {
                    Ok((
                        session.terminal_chat_input_pending()?,
                        session.typed_line()?,
                    ))
                })
                .ok()
            })
            .flatten();

        let mut mail = lock(&self.mail);
        let mut news = News::default();
        if let Some(read) = read {
            let standing = read.standing();
            let printed = matches!(&read.replay, Ok(Some(_)));
            if printed {
                mail.active = Some(now);
                mail.typed = None;
            }
            if printed || mail.standing.as_ref() != Some(&standing) {
                news.shown = in_view;
                news.hidden = !in_view;
                mail.standing = Some(standing);
                mail.read = Some(read);
            } else {
                mail.cursor.get_or_insert(read.from);
            }
        }
        news.hidden |= told;
        if waits.is_some() && mail.waits != waits {
            news.shown |= mail.waits.is_some();
            mail.waits = waits;
        }
        (news, in_view.then_some(pace))
    }
}

/// What the window has to draw, and what it has to look at even if it does not draw it.
#[derive(Default)]
struct News {
    shown: bool,
    hidden: bool,
}

#[derive(Default)]
pub(crate) struct Reader {
    panes: Mutex<Vec<Weak<Followed>>>,
    thread: OnceLock<Thread>,
    /// There is something for the window's look at all terminals.
    came: AtomicBool,
    /// Something was written about the chats.
    chats: AtomicBool,
    seen: AtomicBool,
}

/// When the terminals out of view and the chats were last looked at.
#[derive(Default)]
struct Round {
    second: Option<Instant>,
    chats: Option<(Instant, ChatsStamp)>,
}
type ChatsStamp = [Option<(std::time::SystemTime, u64)>; 2];

impl Reader {
    /// It ends once the window drops it.
    pub fn start(self: &Arc<Self>, ctx: &egui::Context, sessions: &Store) {
        self.thread.get_or_init(|| {
            let (reader, ctx, sessions) = (Arc::downgrade(self), ctx.clone(), sessions.clone());
            let run = move || {
                let mut round = Round::default();
                while let Some(this) = reader.upgrade() {
                    let wait = this.look(&ctx, &sessions, &mut round);
                    drop(this);
                    thread::park_timeout(wait);
                }
            };
            thread::spawn(run).thread().clone()
        });
    }

    fn wake(&self) {
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
    }

    /// Whether the window can be seen. What was printed meanwhile shows at once when it can again.
    pub fn sighted(&self, now: bool) {
        if self.seen.swap(now, Ordering::Relaxed) != now {
            self.wake();
        }
    }

    /// Whether the terminals need a look now, and not only within the second.
    pub fn take_came(&self) -> bool {
        self.came.swap(false, Ordering::Relaxed)
    }

    /// The next frame looks at them again.
    pub fn look_again(&self) {
        self.came.store(true, Ordering::Relaxed);
    }

    pub fn take_chats(&self) -> bool {
        self.chats.swap(false, Ordering::Relaxed)
    }

    fn look(&self, ctx: &egui::Context, sessions: &Store, round: &mut Round) -> Duration {
        // Before any lock of its own is held: the window can hold the context while it waits.
        let pass = crate::status_bar::in_sight(ctx).then(|| ctx.cumulative_pass_nr());
        let now = Instant::now();
        let left = |at: Instant, every: Duration| (at + every).saturating_duration_since(now);
        let second = round.second.is_none_or(|at| left(at, SECOND).is_zero());
        if second {
            round.second = Some(now);
        }
        // Not held while they are read: the window adds a terminal to it.
        let panes: Vec<_> = {
            let mut panes = lock(&self.panes);
            panes.retain(|pane| pane.strong_count() > 0);
            panes.iter().filter_map(Weak::upgrade).collect()
        };
        let mut wait = CHATS;
        if !panes.is_empty() {
            wait = round.second.map_or(SECOND, |at| left(at, SECOND));
        }
        let mut news = News::default();
        for pane in panes {
            let (one, again) = pane.look(now, pass, second);
            news.shown |= one.shown;
            news.hidden |= one.hidden;
            wait = wait.min(again.unwrap_or(wait));
        }
        if news.hidden {
            self.look_again();
        }
        let looked = round.chats;
        if looked.is_none_or(|(at, _)| left(at, CHATS).is_zero()) {
            let stamp = sessions.chats_stamp();
            // Windows gives a file its new time only once it is closed.
            if cfg!(windows) || looked.is_none_or(|(_, before)| before != stamp) {
                self.chats.store(true, Ordering::Relaxed);
                news.shown = true;
            }
            round.chats = Some((now, stamp));
        }
        if news.shown || news.hidden {
            ctx.request_repaint();
        }
        wait
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.wake();
    }
}

#[cfg(test)]
thread_local! {
    /// How often this thread itself read a session.
    pub(crate) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests;
