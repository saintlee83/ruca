//! The index of what was said in Ruca's chats: whether it is on, and the work on it. All of that
//! runs on workers, so the window never waits for it.
use super::Job;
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
    time::Duration,
};

/// What the store says about the index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Status {
    pub on: bool,
    messages: u64,
    /// It lacks more than a search brings in by itself, or an ended one is not all removed.
    behind: bool,
}

impl From<Value> for Status {
    fn from(status: Value) -> Self {
        Self {
            on: status["enabled"].as_bool().unwrap_or(false),
            messages: status["messagesIndexed"].as_u64().unwrap_or(0),
            behind: status["phase"] == "indexing",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Look,
    Turn(bool),
    Clear,
}

#[derive(Default)]
pub struct Index {
    pub status: Option<Status>,
    asked: Option<(Ask, Job<Status>)>,
    build: Option<Job<bool>>,
    /// How far `build` is.
    percent: Arc<AtomicU64>,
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
        self.asked.is_some() || self.building()
    }

    /// How much is indexed, for the line on the search.
    pub fn state(&self) -> String {
        if !self.incomplete() {
            return format!("{} msgs", self.status.map_or(0, |status| status.messages));
        }
        format!("indexing {}%", self.percent.load(Ordering::Relaxed))
    }

    pub fn turn(&mut self, ctx: &Context, store: &Store, on: bool) {
        if !self.building() {
            self.percent.store(0, Ordering::Relaxed);
        }
        self.ask(ctx, store, Ask::Turn(on), move |chats| {
            chats.configure_vault_search(on)
        });
    }

    pub fn clear(&mut self, ctx: &Context, store: &Store) {
        self.ask(ctx, store, Ask::Clear, |chats| {
            chats.clear_search_index()?;
            chats.vault_search_status()
        });
    }

    /// Asks the store once, where no list was read that says it.
    pub fn look(&mut self, ctx: &Context, store: &Store) {
        if self.status.is_none() && self.asked.is_none() && self.error.is_none() {
            self.ask(ctx, store, Ask::Look, Chats::vault_search_status);
        }
    }

    fn ask(
        &mut self,
        ctx: &Context,
        store: &Store,
        what: Ask,
        work: impl FnOnce(&Chats) -> io::Result<Value> + Send + 'static,
    ) {
        if self.changing() {
            return;
        }
        self.error = None;
        let store = store.clone();
        let job = Job::start(ctx, move || Ok(work(&store.chats()?)?.into()));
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
    pub fn poll(&mut self, ctx: &Context, store: &Store) -> bool {
        let mut changed = false;
        let answer = (self.asked.as_ref()).and_then(|(ask, job)| Some((*ask, job.poll()?)));
        if let Some((ask, answer)) = answer {
            self.asked = None;
            changed = ask != Ask::Look;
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
                (Ask::Clear, Err(e)) => self.failed("Could not clear search data", &e),
            }
        }
        if let Some(ended) = self.build.as_ref().and_then(Job::poll) {
            self.build = None;
            changed = true;
            match ended {
                // Whether it is complete, turned off or cleared by now, the store knows.
                Ok(_) if self.asked.is_none() => {
                    self.ask(ctx, store, Ask::Look, Chats::vault_search_status);
                }
                Ok(_) => {}
                Err(e) => self.failed("Ruca's chats could not be indexed", &e),
            }
        }
        let behind = self.status.is_some_and(|status| status.behind);
        if behind && !self.loading() && self.error.is_none() {
            self.percent = Default::default();
            let (store, percent) = (store.clone(), self.percent.clone());
            self.build = Some(Job::start(ctx, move || {
                store.chats()?.index_messages(|left, all| {
                    percent.store((all - left) * 100 / all, Ordering::Relaxed);
                    true
                })
            }));
        }
        if self.building() {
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

    /// Below the field for the search: what is searched, and how to search the messages.
    pub fn line(&mut self, ui: &mut Ui, store: &Store) {
        let ink = theme::palette(ui.ctx()).muted_foreground;
        let quiet = |text: &str| RichText::new(text).size(11.5).color(ink);
        match self.on() {
            Some(true) => {
                ui.label(quiet(&format!(
                    "Titles, and inside Ruca's chats · {}",
                    self.state()
                )));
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
    }
}

#[cfg(test)]
mod tests;
