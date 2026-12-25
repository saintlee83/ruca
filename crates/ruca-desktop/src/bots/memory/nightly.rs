//! Orca's Memory upkeep: the tidy-up Ruca runs by itself at night for the bots whose owner turned
//! it on, and what its last run did, with one undo for all of it.
use super::{
    change, controls, made_at, theme,
    tidy::{Live, Run, propose},
};
use crate::{Desktop, job::Job, review::CommitAgent};
use eframe::egui::{Context, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::schedule::tidy_up::{FAILURES, TidyUp},
};
use std::{
    io,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant, SystemTime},
};

#[cfg(test)]
mod tests;

/// How long the computer has to be awake. One that only wakes for a moment at night would sleep
/// again during the run.
const AWAKE: Duration = Duration::from_secs(120);

/// The bot that was tidied, and what its owner has to know.
type Ended = (Uuid, Option<String>);

#[derive(Default)]
pub(in crate::bots) struct Nightly {
    run: Option<Run<Option<Ended>>>,
    /// Since when the computer is awake, on the clock that stops in sleep and on the wall clock.
    awake: Option<(Instant, SystemTime)>,
}

impl Nightly {
    // shortcut: on Windows both clocks go on in sleep, so only the start of Ruca counts there.
    fn settled(&mut self, now: Instant, wall: SystemTime) -> bool {
        let (since, at) = *self.awake.get_or_insert((now, wall));
        let awake = now - since;
        let passed = wall.duration_since(at).unwrap_or_default();
        if passed.abs_diff(awake) > Duration::from_secs(5) {
            self.awake = Some((now, wall));
            return false;
        }
        awake >= AWAKE
    }
}

/// Tidies the memory of one bot that owes a night at `at`.
fn tidy_one(
    store: &Store,
    agent: &CommitAgent,
    at: u64,
    stop: &AtomicBool,
) -> io::Result<Option<Ended>> {
    let chats = store.chats()?;
    let Some(night) = chats.claim_tidy_up(at)? else {
        return Ok(None);
    };
    let proposed = propose(store, night.bot, agent, stop).map_err(|error| match error.kind() {
        io::ErrorKind::Interrupted => {
            "Ruca was closed during the last tidy-up, so nothing changed.".to_owned()
        }
        _ => format!("The last tidy-up failed, so nothing changed. {error}"),
    });
    let error = chats.finish_tidy_up(&night, proposed)?;
    Ok(Some((night.bot, error)))
}

impl Desktop {
    pub(crate) fn start_nightly_tidy_up(&mut self, ctx: &Context) {
        if self
            .bot_list
            .nightly
            .settled(Instant::now(), SystemTime::now())
        {
            self.tidy_up_at(ctx, crate::sidebar::now_ms());
        }
    }

    fn tidy_up_at(&mut self, ctx: &Context, at: u64) {
        if self.bot_list.nightly.run.is_some() {
            return;
        }
        // Without an agent the night stays owed. Nobody watches at night, and Ruca can't limit
        // what a custom command does.
        let agent = self.commit_agent();
        let Some(agent) = agent.filter(|agent| agent.command.is_none()) else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (store, stopped, live) = (self.sessions.clone(), stop.clone(), Live::new());
        let job = Job::start(ctx, move || {
            let _live = live;
            tidy_one(&store, &agent, at, &stopped)
        });
        self.bot_list.nightly.run = Some(Run { job, stop });
    }

    pub(crate) fn finish_nightly_tidy_up(&mut self, ctx: &Context) {
        let nightly = &mut self.bot_list.nightly;
        let Some(result) = nightly.run.as_ref().and_then(|run| run.job.poll()) else {
            return;
        };
        nightly.run = None;
        let error = match result {
            Ok(None) => return,
            Ok(Some((bot, error))) => {
                let open = self.bot_list.panel.memories.get_mut(&bot);
                if let Some(memory) = open.filter(|memory| memory.open) {
                    memory.load(ctx, &self.sessions, bot);
                }
                let row = self.bot_list.rows.iter().find(|row| row.bot.id == bot);
                let name = row.map_or("a bot", |row| row.bot.role.name.as_str());
                error.map(|error| format!("Memory upkeep of {name}: {error}"))
            }
            Err(error) => Some(format!("Memory upkeep: {error}")),
        };
        // Settings keeps it too, so it does not take the place of another error.
        self.error = self.error.take().or(error);
    }
}

/// The section in a bot's memory.
#[derive(Default)]
pub(super) struct Upkeep {
    /// Ends with what to tell the owner, if anything.
    writing: Option<Job<Option<String>>>,
    note: Option<String>,
    error: Option<String>,
    reviewing: bool,
    confirming: bool,
}

impl Upkeep {
    /// Whether something was written, so that the memory is read again.
    pub(super) fn poll(&mut self) -> bool {
        let Some(result) = self.writing.as_ref().and_then(Job::poll) else {
            return false;
        };
        self.writing = None;
        match result {
            Ok(note) => self.note = note,
            Err(error) => self.error = Some(error.to_string()),
        }
        true
    }

    fn write(
        &mut self,
        ctx: &Context,
        sessions: &Store,
        write: impl FnOnce(&ruca_sessions::chat::Chats) -> io::Result<Option<String>> + Send + 'static,
    ) {
        let store = sessions.clone();
        self.note = None;
        self.error = None;
        self.writing = Some(Job::start(ctx, move || write(&store.chats()?)));
    }

    pub(super) fn ui(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        bot: Uuid,
        agent: Option<&CommitAgent>,
        upkeep: &TidyUp,
    ) {
        let red = theme::palette(ui.ctx()).destructive;
        ui.separator();
        let mut on = upkeep.on;
        ui.add_enabled_ui(self.writing.is_none(), |ui| {
            controls::switch_row(ui, &mut on, "Memory upkeep")
        });
        if on != upkeep.on {
            self.write(ui.ctx(), sessions, move |chats| {
                chats.set_tidy_up(bot, on)?;
                Ok(None)
            });
        }
        ui.weak("Merges, rewords or forgets facts and saves that without asking. You can undo a whole run here.");
        ui.weak(match agent {
            Some(agent) if agent.command.is_some() => "It does not run while the Source Control agent is a custom command, because Ruca can’t limit what that does. Choose Claude or Codex in Settings → Git & Source Control.".to_owned(),
            Some(agent) => format!(
                "Each night after 3 AM when there are new facts, or once Ruca and this computer are on again. Starts {}, the Source Control agent, without tools, sends it these facts and spends its tokens.",
                agent.id
            ),
            None => "It needs an agent: install Claude or Codex, or choose the Source Control agent in Settings.".to_owned(),
        });
        if upkeep.gave_up {
            ui.colored_label(
                red,
                format!("Turned off after {FAILURES} tidy-ups in a row failed."),
            );
        }
        if let Some(error) = &upkeep.error {
            ui.colored_label(red, error);
        }
        if upkeep.running {
            ui.weak("Tidying…");
        }
        match &upkeep.last {
            Some(last) => {
                let count = last.changes.len();
                let changes = if count == 1 { "change" } else { "changes" };
                let undone = if last.undone { " · Undone" } else { "" };
                ui.horizontal_wrapped(|ui| {
                    ui.weak(format!(
                        "Last tidied {} · {count} {changes}{undone}",
                        made_at(last.at_ms)
                    ));
                    let label = if self.reviewing {
                        "Hide changes"
                    } else {
                        "Review"
                    };
                    if controls::ghost_button(ui, true, label).clicked() {
                        self.reviewing = !self.reviewing;
                        self.confirming = false;
                    }
                });
                if self.reviewing {
                    self.review(ui, sessions, bot, last);
                }
            }
            None if upkeep.on && upkeep.error.is_none() && !upkeep.running => {
                ui.weak("Not tidied yet.");
            }
            None => {}
        }
        if let Some(note) = &self.note {
            ui.weak(note);
        }
        if let Some(error) = &self.error {
            ui.colored_label(red, error);
        }
        ui.separator();
    }

    fn review(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        bot: Uuid,
        last: &ruca_sessions::chat::schedule::tidy_up::Tidied,
    ) {
        ui.push_id("last-tidy-up", |ui| {
            ui.indent("changes", |ui| {
                for entry in &last.changes {
                    change(ui, entry);
                }
            });
        });
        if last.undone {
            return;
        }
        let free = self.writing.is_none();
        if !self.confirming {
            self.confirming = controls::ghost_button(ui, free, "Undo tidy-up").clicked();
            return;
        }
        ui.label("These facts go back as they were. Facts changed since then stay as they are.");
        let (undo, cancel) = ui
            .horizontal(|ui| {
                (
                    controls::primary_button(ui, free, "Undo all of it").clicked(),
                    controls::ghost_button(ui, free, "Keep changes").clicked(),
                )
            })
            .inner;
        if undo {
            let first = last.first;
            self.write(ui.ctx(), sessions, move |chats| {
                Ok(match chats.undo_tidy_up(bot, first)? {
                    0 => None,
                    1 => Some("1 fact changed since then and was left as it is.".to_owned()),
                    left => Some(format!(
                        "{left} facts changed since then and were left as they are."
                    )),
                })
            });
        }
        if undo || cancel {
            self.confirming = false;
        }
    }
}
