//! The index of what was said in Ruca's chats, and in the sessions outside Ruca if the user wants
//! that too: whether it is on, and the work on it. All of that runs on workers, so the window never
//! waits for it.
use super::{
    Job, thousands,
    transcripts::{EVERY, Root, outside},
};
use crate::theme;
use eframe::egui::{self, Context, RichText, Ui};
use ruca_sessions::{Store, chat::Chats};
use serde_json::Value;
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// How soon to look again where another window works on the copy.
const AWAITED: Duration = Duration::from_secs(5);

/// What the store says about the index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Status {
    pub on: bool,
    messages: u64,
    /// It lacks more than a search brings in by itself, or an ended one is not all removed.
    behind: bool,
    /// The messages of the sessions outside Ruca, if they are searched too.
    outside: Option<u64>,
}

impl Status {
    pub fn read(chats: &Chats) -> io::Result<Self> {
        Ok(Self::with(chats, &chats.vault_search_status()?))
    }

    fn with(chats: &Chats, status: &Value) -> Self {
        Self {
            on: status["enabled"].as_bool().unwrap_or(false),
            messages: status["messagesIndexed"].as_u64().unwrap_or(0),
            behind: status["phase"] == "indexing",
            // The work on a copy that cannot be read says so. Here it is one to turn off.
            outside: chats.outside_messages().unwrap_or(Some(0)),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Look,
    Turn(bool),
    Outside(bool),
    Clear,
}

#[derive(Default)]
pub struct Index {
    pub status: Option<Status>,
    asked: Option<(Ask, Job<Status>)>,
    build: Option<Job<bool>>,
    /// How far `build` is, or the first `sweep`.
    percent: Arc<AtomicU64>,
    /// The look at the agents' own files, and when the last one ended.
    sweep: Option<Job<outside::Swept>>,
    swept: Option<Instant>,
    /// One of them brought in all there was.
    whole: bool,
    /// The copy as the last one left it.
    copy: Option<(String, u64)>,
    /// A search can find something else since then.
    pub fresh: bool,
    /// While there is one, nothing is tried again by itself.
    pub error: Option<String>,
}

impl Index {
    /// Whether messages are searched, not only titles.
    pub fn searched(&self) -> bool {
        self.status.is_some_and(|status| status.on) && !self.asks(Ask::Turn(false))
    }

    /// On or off, as the user last chose it here; none before the store was asked.
    pub fn on(&self) -> Option<bool> {
        match self.asked {
            Some((Ask::Turn(on), _)) => Some(on),
            _ => self.status.map(|status| status.on),
        }
    }

    /// The same for the sessions outside Ruca.
    pub fn outside(&self) -> bool {
        match self.asked {
            Some((Ask::Outside(on), _)) => on,
            _ => self.searched() && self.status.is_some_and(|status| status.outside.is_some()),
        }
    }

    /// Looks at the agents' own files again.
    pub fn again(&mut self) {
        self.swept = None;
    }

    /// Whether sessions outside Ruca can be missing in what a search finds.
    pub fn sweeping(&self) -> bool {
        self.outside() && !self.whole && self.error.is_none()
    }

    /// Whether messages can be missing in what a search finds.
    pub fn incomplete(&self) -> bool {
        self.asks(Ask::Turn(true))
            || self.searched() && (self.build.is_some() || self.status.is_some_and(|s| s.behind))
    }

    fn asks(&self, what: Ask) -> bool {
        self.asked.as_ref().is_some_and(|(ask, _)| *ask == what)
    }

    /// Whether a change waits for the store; another one has to wait for it.
    pub fn changing(&self) -> bool {
        self.asked
            .as_ref()
            .is_some_and(|(ask, _)| *ask != Ask::Look)
    }

    pub fn building(&self) -> bool {
        self.build.is_some()
    }

    pub fn loading(&self) -> bool {
        self.asked.is_some() || self.building() || self.sweep.is_some()
    }

    /// How much is indexed, for the line on the search.
    pub fn state(&self) -> String {
        if !self.incomplete() && !self.sweeping() {
            let messages = self.status.map_or(0, |status| {
                status.messages + status.outside.unwrap_or_default()
            });
            return format!("{} msgs", thousands(messages as usize));
        }
        format!("indexing {}%", self.percent.load(Ordering::Relaxed))
    }

    pub fn turn(&mut self, ctx: &Context, store: &Store, on: bool) {
        if !self.building() {
            self.percent.store(0, Ordering::Relaxed);
        }
        self.ask(ctx, store, Ask::Turn(on), move |chats| {
            Ok(Status::with(chats, &chats.configure_vault_search(on)?))
        });
    }

    /// Searches the sessions outside Ruca too, or takes the copy of them off the disk.
    pub fn turn_outside(&mut self, ctx: &Context, store: &Store, on: bool) {
        self.ask(ctx, store, Ask::Outside(on), move |chats| {
            chats.search_outside(on)?;
            Status::read(chats)
        });
    }

    pub fn clear(&mut self, ctx: &Context, store: &Store) {
        self.ask(ctx, store, Ask::Clear, |chats| {
            chats.clear_search_index()?;
            Status::read(chats)
        });
    }

    /// Asks the store once, where no list was read that says it.
    pub fn look(&mut self, ctx: &Context, store: &Store) {
        if self.status.is_none() && self.asked.is_none() && self.error.is_none() {
            self.ask(ctx, store, Ask::Look, Status::read);
        }
    }

    fn ask(
        &mut self,
        ctx: &Context,
        store: &Store,
        what: Ask,
        work: impl FnOnce(&Chats) -> io::Result<Status> + Send + 'static,
    ) {
        if self.changing() {
            return;
        }
        self.error = None;
        let store = store.clone();
        let job = Job::start(ctx, move || work(&store.chats()?));
        self.asked = Some((what, job));
    }

    /// A search found the index behind, as after it was cleared.
    pub fn found_behind(&mut self) {
        if let Some(status) = &mut self.status {
            status.behind = true;
        }
    }

    /// Takes in what ended, and builds what is missing. True if a list or a search that was read
    /// before no longer holds.
    pub fn poll(&mut self, ctx: &Context, store: &Store, roots: &[Root]) -> bool {
        let mut changed = false;
        let answer = (self.asked.as_ref()).and_then(|(ask, job)| Some((*ask, job.poll()?)));
        if let Some((ask, answer)) = answer {
            self.asked = None;
            changed = ask != Ask::Look;
            if changed {
                // What still works on the copy of before ends by itself.
                (self.sweep, self.swept, self.whole) = (None, None, false);
            }
            match (ask, answer) {
                (_, Ok(status)) => {
                    self.status = Some(status);
                    if ask == Ask::Clear {
                        crate::toast::info(ctx, "Search data cleared.");
                    }
                }
                (Ask::Look, Err(e)) => self.failed("The search could not be looked at", &e),
                (Ask::Turn(true), Err(e)) => self.failed("Could not enable search", &e),
                (Ask::Turn(false), Err(e)) => self.failed("Could not turn off search", &e),
                (Ask::Outside(true), Err(e)) => {
                    self.failed("Could not search sessions from outside Ruca", &e);
                }
                (Ask::Outside(false), Err(e)) => {
                    self.failed(
                        "Could not remove the copy of sessions from outside Ruca",
                        &e,
                    );
                }
                (Ask::Clear, Err(e)) => self.failed("Could not clear search data", &e),
            }
        }
        if let Some(ended) = self.build.as_ref().and_then(Job::poll) {
            self.build = None;
            changed = true;
            match ended {
                // Whether it is complete, turned off or cleared by now, the store knows.
                Ok(_) if self.asked.is_none() => {
                    self.ask(ctx, store, Ask::Look, Status::read);
                }
                Ok(_) => {}
                Err(e) => self.failed("Ruca's chats could not be indexed", &e),
            }
        }
        if let Some(ended) = self.sweep.as_ref().and_then(Job::poll) {
            self.sweep = None;
            self.swept = Some(Instant::now());
            match ended {
                Ok(swept) => {
                    self.whole = swept.whole;
                    self.fresh |= swept.state != self.copy;
                    self.copy = swept.state;
                    if let Some(status) = &mut self.status {
                        status.outside = swept.messages;
                    }
                }
                Err(e) => {
                    // At once when the user says so.
                    self.swept = None;
                    self.failed("Sessions from outside Ruca could not be indexed", &e);
                }
            }
        }
        let behind = self.status.is_some_and(|status| status.behind);
        let idle = self.asked.is_none() && self.build.is_none() && self.error.is_none();
        let every = if self.whole { EVERY } else { AWAITED };
        let due = self.swept.is_none_or(|at| at.elapsed() >= every);
        if idle && !behind && due && self.outside() && self.sweep.is_none() {
            self.percent = Default::default();
            let (store, roots) = (store.clone(), roots.to_vec());
            let percent = self.percent.clone();
            self.sweep = Some(Job::start(ctx, move || {
                outside::sweep(&store, &roots, &percent)
            }));
        }
        if behind && idle && self.sweep.is_none() {
            self.percent = Default::default();
            let (store, percent) = (store.clone(), self.percent.clone());
            self.build = Some(Job::start(ctx, move || {
                store.chats()?.index_messages(|left, all| {
                    percent.store((all - left) * 100 / all, Ordering::Relaxed);
                    true
                })
            }));
        }
        if self.building() || self.sweeping() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        changed
    }

    fn failed(&mut self, what: &str, error: &io::Error) {
        self.error = Some(format!("{what}: {error}"));
    }

    /// What went wrong, with a button to go on.
    pub fn problem(&mut self, ui: &mut Ui) {
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            if ui.small_button("Try again").clicked() {
                self.error = None;
            }
        }
    }

    /// Below the field for the search: what is searched, and how to search the messages. True if
    /// the user wants to see the settings for the sessions outside Ruca.
    pub fn line(&mut self, ui: &mut Ui, store: &Store) -> bool {
        let mut settings = false;
        let ink = theme::palette(ui.ctx()).muted_foreground;
        let quiet = |text: &str| RichText::new(text).size(11.5).color(ink);
        match self.on() {
            Some(true) => {
                let what = match self.outside() {
                    true => "all sessions",
                    false => "Ruca's chats",
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(quiet(&format!(
                        "Titles, and inside {what} · {}",
                        self.state()
                    )));
                    settings = !self.outside()
                        && (ui.small_button("Terminal sessions too…"))
                            .on_hover_text("Search what was said in sessions from outside Ruca")
                            .clicked();
                });
            }
            Some(false) => {
                ui.horizontal(|ui| {
                    ui.label(quiet("Titles only · search off"));
                    let enable = egui::Button::new("Enable").small();
                    if ui.add_enabled(!self.changing(), enable).clicked() {
                        self.turn(ui.ctx(), store, true);
                    }
                });
            }
            None => {}
        }
        self.problem(ui);
        settings
    }
}

#[cfg(test)]
mod tests;
