//! Orca's Tidy-up when the owner asks for one: the Source Control agent proposes what to
//! merge, reword or forget on a run of its own without tools, and only the lines the owner
//! ticks are saved. History undoes each of them.
use super::{controls, theme};
use crate::{
    chat::{hidden, naming},
    job::Job,
    review::{self, CommitAgent},
};
use eframe::egui::{self, Context, RichText, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::memory::tidy::{Change, Snapshot},
};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[cfg(test)]
pub(super) mod tests;

/// The runs whose agents have not ended, also of those stopped and forgotten.
static LIVE: AtomicUsize = AtomicUsize::new(0);

pub(super) struct Live;

impl Live {
    pub(super) fn new() -> Self {
        LIVE.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Release);
    }
}

/// Stops its agent when dropped.
pub(super) struct Run<T = (Snapshot, Vec<Change>)> {
    pub(super) job: Job<T>,
    pub(super) stop: Arc<AtomicBool>,
}

impl<T> Drop for Run<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Review {
    seen: Arc<Snapshot>,
    /// Each line, and whether the owner accepts it.
    lines: Vec<(Change, bool)>,
    saving: Option<Job<bool>>,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Running(Run),
    Review(Review),
}

#[derive(Default)]
pub(super) struct Tidy {
    state: State,
    note: Option<String>,
    error: Option<String>,
}

pub(super) fn propose(
    store: &Store,
    bot: Uuid,
    agent: &CommitAgent,
    stop: &AtomicBool,
) -> io::Result<(Snapshot, Vec<Change>)> {
    let chats = store.chats()?;
    let seen = chats.tidy_snapshot(bot)?;
    // Codex takes settings, such as a file to read, from the repository it runs in.
    let empty = tempfile::tempdir()?;
    let cwd = match agent.id {
        "codex" => empty.path().to_owned(),
        _ => chats.bot(bot)?.cwd,
    };
    let args = naming::run_args(agent.id);
    let prompt = seen.prompt()?;
    let answer = review::run_headless_until(&cwd, agent, args, prompt, "a tidy-up", stop)?;
    let changes = seen
        .parse(&review::cleaned(&answer))
        .and_then(|changes| {
            // The owner has to see every word that new chats are given.
            let hides = |text: &str| hidden::strip(text, None, None).0 != text;
            if changes.iter().filter_map(Change::text).any(hides) {
                return Err(io::Error::other("It writes hidden characters."));
            }
            Ok(changes)
        })
        .map_err(|e| io::Error::other(format!("{}’s answer can’t be used. {e}", agent.id)))?;
    Ok((seen, changes))
}

impl Tidy {
    fn start(&mut self, ctx: &Context, sessions: &Store, bot: Uuid, agent: &CommitAgent) {
        let stop = Arc::new(AtomicBool::new(false));
        let (store, agent, stopped) = (sessions.clone(), agent.clone(), stop.clone());
        let live = Live::new();
        let job = Job::start(ctx, move || {
            let _live = live;
            propose(&store, bot, &agent, &stopped)
        });
        *self = Self {
            state: State::Running(Run { job, stop }),
            ..Self::default()
        };
    }

    /// Stops a run whose page is no longer shown. Unanswered proposals stay.
    pub(super) fn leave(&mut self) {
        if matches!(self.state, State::Running(_)) {
            self.state = State::Idle;
            self.note = Some("The tidy-up stopped when you left it. Nothing was changed.".into());
        }
    }

    /// Whether the memory was changed, so that it is read again.
    pub(super) fn poll(&mut self) -> bool {
        match &mut self.state {
            State::Idle => {}
            State::Running(run) => match run.job.poll() {
                None => {}
                Some(Ok((_, changes))) if changes.is_empty() => {
                    self.state = State::Idle;
                    self.note = Some("Nothing to tidy up.".into());
                }
                Some(Ok((seen, changes))) => {
                    self.state = State::Review(Review {
                        seen: Arc::new(seen),
                        lines: changes.into_iter().map(|change| (change, false)).collect(),
                        saving: None,
                    });
                }
                Some(Err(e)) => {
                    self.state = State::Idle;
                    self.error = Some(format!("Nothing was changed. Couldn’t tidy up: {e}"));
                }
            },
            State::Review(review) => {
                let Some(result) = review.saving.as_ref().and_then(Job::poll) else {
                    return false;
                };
                review.saving = None;
                match result {
                    Ok(true) => {
                        let count = review
                            .lines
                            .iter()
                            .filter(|(_, accepted)| *accepted)
                            .count();
                        let changes = if count == 1 { "change" } else { "changes" };
                        self.note = Some(format!("Saved {count} {changes}. Undo them in History."));
                        self.state = State::Idle;
                    }
                    Ok(false) => {
                        self.error = Some(
                            "This bot’s facts changed after the tidy-up read them, so nothing was saved. Start again to get a new proposal.".into(),
                        );
                        self.state = State::Idle;
                    }
                    Err(e) => self.error = Some(format!("Nothing was saved. {e}")),
                }
                return true;
            }
        }
        false
    }

    pub(super) fn ui(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        bot: Uuid,
        agent: Option<&CommitAgent>,
        any: bool,
    ) {
        if let Some(error) = &self.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
        }
        if let Some(note) = &self.note {
            ui.weak(note);
        }
        match &mut self.state {
            State::Idle if !any => {}
            State::Idle => {
                let label = if self.error.is_some() {
                    "Start again"
                } else {
                    "Tidy up"
                };
                if controls::ghost_button(ui, agent.is_some(), label).clicked()
                    && let Some(agent) = agent
                {
                    self.start(ui.ctx(), sessions, bot, agent);
                }
                ui.weak(match agent {
                    Some(agent) => format!(
                        "Starts {}, the Source Control agent, sends it these facts and uses its tokens. It proposes what to merge, reword or forget, and you choose what is saved.",
                        agent.id
                    ),
                    None => "Tidying up needs an agent: install Claude or Codex, or choose the Source Control agent in Settings.".to_owned(),
                });
            }
            State::Running(_) => {
                let cancel = ui
                    .horizontal(|ui| {
                        crate::motion::spinner(ui);
                        ui.weak("An agent is reading the facts…");
                        controls::ghost_button(ui, true, "Cancel tidy-up").clicked()
                    })
                    .inner;
                if cancel {
                    self.state = State::Idle;
                    self.note = Some("Tidy-up canceled. Nothing was changed.".into());
                }
            }
            State::Review(review) => {
                if review.ui(ui, sessions, bot) {
                    self.state = State::Idle;
                    self.error = None;
                    self.note = Some("Proposal discarded. Nothing was changed.".into());
                }
            }
        }
    }
}

impl Review {
    /// Whether the owner discards it.
    fn ui(&mut self, ui: &mut Ui, sessions: &Store, bot: Uuid) -> bool {
        ui.label(RichText::new("Proposed changes").strong());
        ui.weak("Tick the ones to save. The rest change nothing.");
        if self.seen.more {
            let count = self.seen.facts.len();
            ui.weak(format!("Only the newest {count} facts were read."));
        }
        let busy = self.saving.is_some();
        ui.add_enabled_ui(!busy, |ui| {
            for (at, (change, accepted)) in self.lines.iter_mut().enumerate() {
                let change = &*change;
                let before = change.facts().iter().filter_map(|id| {
                    let fact = self.seen.facts.iter().find(|fact| fact.id == *id);
                    fact.map(|fact| fact.text.as_str())
                });
                let (label, before): (String, Vec<&str>) = match change {
                    Change::Merge { facts, text } => (
                        format!("Merge {} facts: {text}", facts.len()),
                        before.collect(),
                    ),
                    Change::Reword { text, .. } => (format!("Reword: {text}"), before.collect()),
                    Change::Drop { .. } => (
                        format!("Forget: {}", before.collect::<String>()),
                        Vec::new(),
                    ),
                };
                ui.push_id(("tidy", at), |ui| {
                    ui.add(egui::Checkbox::new(accepted, label));
                    ui.indent("before", |ui| {
                        for text in before {
                            let text = RichText::new(format!("Before: {text}")).weak();
                            ui.add(egui::Label::new(text).wrap());
                        }
                    });
                });
            }
        });
        let accepted: Vec<Change> = self
            .lines
            .iter()
            .filter(|(_, accepted)| *accepted)
            .map(|(change, _)| change.clone())
            .collect();
        let (save, discard) = ui
            .horizontal(|ui| {
                let ready = !busy && !accepted.is_empty();
                (
                    controls::primary_button(ui, ready, "Save ticked changes").clicked(),
                    controls::ghost_button(ui, !busy, "Discard proposal").clicked(),
                )
            })
            .inner;
        if save {
            let (store, seen) = (sessions.clone(), self.seen.clone());
            self.saving = Some(Job::start(ui.ctx(), move || {
                store.chats()?.apply_tidy(bot, &seen, &accepted)
            }));
        }
        discard
    }
}

/// Waits for stopped runs to end their agents, as the app is about to exit.
pub(in crate::bots) fn finish() {
    let deadline = Instant::now() + Duration::from_secs(2);
    while LIVE.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}
