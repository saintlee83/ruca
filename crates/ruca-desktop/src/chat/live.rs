//! What the agents of the chat are writing right now: see `ruca_sessions::chat::live`. A thread
//! follows each running turn for as long as it is on screen, and asks for a frame when there is
//! more. Each turn is drawn as if it already had what is not in it yet.
use super::{Job, Store, Turn, Uuid, egui, steps::Step};
use egui::{Context, mutex::Mutex};
use ruca_sessions::chat::live::{Live, Reader};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
    thread,
    time::{Duration, Instant},
};

/// The worker writes no faster.
const EVERY: Duration = Duration::from_millis(100);
/// How often the free space of the disk is looked at.
const ROOM_EVERY: Duration = Duration::from_secs(3);
/// With less than this, what an agent says can fail to fit at any time.
const LITTLE_ROOM: u64 = 16 << 20;
/// So long a turn is followed after it was last on screen.
const LASTING: Duration = Duration::from_secs(2);

struct Desk {
    live: Arc<Live>,
    /// The bytes that are free on its disk, while they are few.
    room: Option<u64>,
    shown: Instant,
    left: bool,
}

struct Watch {
    desk: Arc<Mutex<Desk>>,
    /// What was there when the turns were read last, and what they are shown with.
    next: Arc<Live>,
    live: Arc<Live>,
}

impl Watch {
    fn start(ctx: &Context, sessions: &Store, turn: Uuid, live: Arc<Live>) -> Self {
        let desk = Arc::new(Mutex::new(Desk {
            live: live.clone(),
            room: None,
            shown: Instant::now(),
            left: false,
        }));
        let (ctx, reader, weak) = (
            ctx.clone(),
            Reader::new(sessions, turn),
            Arc::downgrade(&desk),
        );
        let follow = move || follow(&ctx, turn, reader, &weak);
        // Without it the turn shows each message once it is whole.
        let _ = thread::Builder::new()
            .name("live-chat".into())
            .spawn(follow);
        Self {
            desk,
            next: live.clone(),
            live,
        }
    }

    /// Whether something that is shown went out of the live file, so that only its turn has it.
    fn moved(&self) -> bool {
        self.next.kept != self.live.kept || self.next.is_empty() && !self.live.is_empty()
    }
}

/// What stands in for the free space of the real disk, by turn.
#[cfg(test)]
static DISK: std::sync::Mutex<std::collections::BTreeMap<Uuid, u64>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn little_room(_turn: Uuid, reader: &Reader) -> Option<u64> {
    let free = reader.room();
    #[cfg(test)]
    let free = DISK.lock().unwrap().get(&_turn).copied().or(free);
    free.filter(|free| *free < LITTLE_ROOM)
}

fn follow(ctx: &Context, turn: Uuid, mut reader: Reader, desk: &Weak<Mutex<Desk>>) {
    let (mut room, mut looked) = (None, None::<Instant>);
    while desk.strong_count() > 0 {
        let more = reader.read().then(|| Arc::new(reader.live().clone()));
        if looked.is_none_or(|at| at.elapsed() >= ROOM_EVERY) {
            looked = Some(Instant::now());
            room = little_room(turn, &reader);
        }
        let Some(desk) = desk.upgrade() else { return };
        let mut desk = desk.lock();
        if desk.room != room {
            desk.room = room;
            ctx.request_repaint();
        }
        if let Some(more) = more {
            desk.live = more;
            ctx.request_repaint();
        }
        if desk.shown.elapsed() > LASTING {
            desk.left = true;
            return;
        }
        drop(desk);
        thread::sleep(EVERY);
    }
}

#[derive(Default)]
pub(super) struct Lives {
    watches: HashMap<Uuid, Watch>,
    /// What the turns that broke off had not finished, as far as it is known.
    broken: HashMap<Uuid, Arc<Live>>,
    unread: Vec<Uuid>,
    reading: Option<Job<Vec<(Uuid, Live)>>>,
    /// The turns with what is not in them.
    shown: HashMap<Uuid, Turn>,
    /// The turns were read again.
    pub(super) stale: bool,
}

impl Lives {
    /// Fetches what is new. Tells whether something that was live is in its turn now, which has to
    /// be read again before `update` shows this.
    pub(super) fn fetch(&mut self) -> bool {
        let mut moved = false;
        for watch in self.watches.values_mut() {
            let next = watch.desk.lock().live.clone();
            let new = !Arc::ptr_eq(&next, &watch.next);
            watch.next = next;
            moved |= new && watch.moved();
        }
        moved
    }

    /// Takes over what was fetched, once the turns are read. Tells whether an ended turn has more
    /// to show than before.
    pub(super) fn update(&mut self, ctx: &Context, sessions: &Store, turns: &[Turn]) -> bool {
        let read = std::mem::take(&mut self.stale);
        let mut changed = read;
        if read {
            let there = |turn: &Uuid| turns.iter().any(|t| t.session == *turn);
            self.watches.retain(|turn, _| there(turn));
            self.broken.retain(|turn, _| there(turn));
        }
        for turn in turns {
            let id = turn.session;
            match turn.state.as_str() {
                "running" => {
                    let start = |live| Watch::start(ctx, sessions, id, live);
                    let watch = self.watches.entry(id);
                    let watch = watch.or_insert_with(|| start(Arc::default()));
                    let mut desk = watch.desk.lock();
                    desk.shown = Instant::now();
                    let left = desk.left;
                    drop(desk);
                    if left {
                        *watch = start(watch.next.clone());
                        changed = true;
                    }
                    // The store can be busy. Then what moved stays until its turn is read.
                    if read || !watch.moved() {
                        changed |= !Arc::ptr_eq(&watch.next, &watch.live);
                        watch.live = watch.next.clone();
                    }
                }
                "completed" | "queued" => {
                    changed |= self.watches.remove(&id).is_some();
                }
                _ if !self.broken.contains_key(&id) => {
                    // Its worker can have written more since.
                    self.unread.push(id);
                    let known = self.watches.remove(&id).map(|watch| watch.live);
                    self.broken.insert(id, known.unwrap_or_default());
                    changed = true;
                }
                _ => {}
            }
        }
        let ended = self.read_broken(ctx, sessions);
        if changed || ended {
            let shown = |turn: &Turn| {
                let watch = self.watches.get(&turn.session).map(|watch| &watch.live);
                let live = watch.or_else(|| self.broken.get(&turn.session))?;
                Some((turn.session, with(turn, live)?))
            };
            self.shown = turns.iter().filter_map(shown).collect();
        }
        ended
    }

    fn read_broken(&mut self, ctx: &Context, sessions: &Store) -> bool {
        let mut more = false;
        if let Some(read) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            for (turn, live) in read.into_iter().flatten() {
                more |= self.broken.get(&turn).is_some_and(|known| **known != live);
                self.broken.insert(turn, Arc::new(live));
            }
        }
        if self.reading.is_none() && !self.unread.is_empty() {
            let (turns, sessions) = (std::mem::take(&mut self.unread), sessions.clone());
            self.reading = Some(Job::start(ctx, move || {
                let read = |turn| {
                    let mut reader = Reader::new(&sessions, turn);
                    reader.read();
                    (turn, reader.live().clone())
                };
                Ok(turns.into_iter().map(read).collect())
            }));
        }
        more
    }

    /// Says why a running turn may stand still: its worker waits until what the agent said fits on
    /// the disk, and nothing in the store can tell that.
    pub(super) fn room(&self, ui: &mut egui::Ui, turn: Uuid) {
        let watch = self.watches.get(&turn);
        if let Some(free) = watch.and_then(|watch| watch.desk.lock().room) {
            let free = ruca_sessions::chat::files::size(free);
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!("The disk has only {free} left. If what the agent says no longer fits, the turn waits until there is room. Free some space before you stop it, or what is not saved yet is lost."),
            );
        }
    }

    /// The turn with what is not in it, if there is something.
    pub(super) fn of(&self, turn: &Turn) -> Option<&Turn> {
        self.shown.get(&turn.session)
    }

    /// Whether an ended turn has an unfinished message in its answer.
    pub(super) fn cut(&self, turn: &Turn) -> bool {
        let live = self.broken.get(&turn.session);
        live.is_some_and(|live| live.cut(&turn.answer))
    }
}

fn with(turn: &Turn, live: &Live) -> Option<Turn> {
    if live.is_empty() {
        return None;
    }
    let answer = live.reply(&turn.answer);
    let thinking = live.thinking(&turn.steps);
    let mut steps = turn.steps.clone();
    let known = fill(&mut steps, live);
    if answer.is_none() && thinking.is_none() && !known {
        return None;
    }
    steps.extend(thinking);
    Some(Turn {
        answer: answer.unwrap_or_else(|| turn.answer.clone()),
        steps,
        ..turn.clone()
    })
}

/// Gives the steps that are still at work the words and the output they have so far, also those of
/// subagents. Tells whether there was one.
fn fill(steps: &mut [Step], live: &Live) -> bool {
    let mut known = false;
    for step in steps {
        if let Some(agent) = &mut step.agent {
            known |= fill(&mut agent.steps, live);
        }
        if let Some(more) = live.step(step) {
            *step = more;
            known = true;
        }
    }
    known
}

#[cfg(test)]
mod tests;
