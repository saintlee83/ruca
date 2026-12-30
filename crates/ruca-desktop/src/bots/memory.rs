//! What a bot remembers, under the bot in Settings as in Orca: its facts, and
//! every change to them with Undo. Changes are made by the owner here and never start the bot.
use super::{Icon, controls, theme};
use crate::{job::Job, review::CommitAgent};
use eframe::egui::{self, Context, RichText, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::{
        memory::{Entry, Fact, Receipt},
        schedule::tidy_up::TidyUp,
    },
};
use std::{collections::HashSet, io};

pub(super) mod nightly;
#[cfg(test)]
mod tests;
pub(super) mod tidy;

const PAGE: u16 = 50;
const ALREADY: &str = "That fact is already in memory.";

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Facts,
    History,
}

struct Read {
    facts: Vec<Fact>,
    history: Vec<Entry>,
    /// More facts, and more changes, than were read.
    more: [bool; 2],
    upkeep: TidyUp,
}

enum Write {
    Add,
    Reword,
    /// Forgetting a fact and undoing a change leave what is typed alone.
    Other,
}

struct Editing {
    fact: String,
    version: u64,
    before: String,
    text: String,
}

impl Memory {
    pub(super) fn editing_or_busy(&self) -> bool {
        self.unsent()
            || self.saving.is_some()
            || self
                .editing
                .as_ref()
                .is_some_and(|edit| edit.text != edit.before)
    }
    #[cfg(test)]
    pub(super) fn type_draft(&mut self, text: &str) {
        self.adding = text.into();
    }
    pub(super) fn unsent(&self) -> bool {
        let edited = |edit: &Editing| edit.text != edit.before && !edit.text.trim().is_empty();
        !self.adding.trim().is_empty() || self.editing.as_ref().is_some_and(edited)
    }
}

#[derive(Default)]
pub(super) struct Memory {
    /// A closed view keeps what is typed until Settings shows it again.
    pub open: bool,
    tab: Tab,
    pages: [usize; 2],
    reading: Option<Job<Read>>,
    read: Option<Read>,
    adding: String,
    editing: Option<Editing>,
    saving: Option<(Write, Job<Receipt>)>,
    note: Option<&'static str>,
    error: Option<String>,
    tidy: tidy::Tidy,
    upkeep: nightly::Upkeep,
}

fn read(store: &Store, bot: Uuid, pages: [usize; 2]) -> io::Result<Read> {
    let chats = store.chats()?;
    let mut facts = Vec::new();
    let mut history = Vec::new();
    let mut more = [true; 2];
    for _ in 0..pages[0] {
        let before = facts.last().map(|fact: &Fact| fact.version);
        let page = chats.memory_facts(bot, before, PAGE)?;
        more[0] = page.len() == usize::from(PAGE);
        facts.extend(page);
        if !more[0] {
            break;
        }
    }
    for _ in 0..pages[1] {
        let before = history.last().map(|entry: &Entry| entry.seq);
        let page = chats.memory_history(bot, before, PAGE)?;
        more[1] = page.len() == usize::from(PAGE);
        history.extend(page);
        if !more[1] {
            break;
        }
    }
    Ok(Read {
        facts,
        history,
        more,
        upkeep: chats.tidy_up(bot)?,
    })
}

/// Why a fact can't be saved as typed.
fn problem(text: &str) -> Option<&'static str> {
    if text.trim().is_empty() {
        Some("Add some words first.")
    } else if text.trim().contains(char::is_control) {
        Some("Write the fact on one line.")
    } else {
        (!super::manage::fits(text.trim(), 1000)).then_some("Use up to 1,000 characters.")
    }
}

fn made_at(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map(|at| at.to_zoned(jiff::tz::TimeZone::system()))
        .map(|at| at.strftime("%b %-d, %H:%M").to_string())
        .unwrap_or_default()
}

fn change(ui: &mut Ui, entry: &Entry) {
    let summary = match (&entry.old, &entry.new) {
        (None, Some(new)) => format!("Added: {new}"),
        (Some(_), Some(new)) => format!("Edited: {new}"),
        (Some(old), None) => format!("Forgot: {old}"),
        (None, None) => return,
    };
    ui.add(egui::Label::new(summary).wrap());
    if let (Some(old), Some(_)) = (&entry.old, &entry.new) {
        ui.add(egui::Label::new(RichText::new(format!("Before: {old}")).weak()).wrap());
    }
}

impl Memory {
    pub(super) fn show(&mut self, ctx: &Context, sessions: &Store, bot: Uuid) {
        self.open = true;
        self.pages = [1; 2];
        self.load(ctx, sessions, bot);
    }

    fn load(&mut self, ctx: &Context, sessions: &Store, bot: Uuid) {
        let (store, pages) = (sessions.clone(), self.pages);
        self.reading = Some(Job::start(ctx, move || read(&store, bot, pages)));
    }

    /// Stops a tidy-up that is no longer shown.
    pub(super) fn leave(&mut self) {
        self.tidy.leave();
    }

    fn poll(&mut self, ctx: &Context, sessions: &Store, bot: Uuid) {
        if self.tidy.poll() | self.upkeep.poll() {
            self.load(ctx, sessions, bot);
        }
        if let Some(result) = self.saving.as_ref().and_then(|(_, job)| job.poll()) {
            let (write, _) = self.saving.take().expect("a write was under way");
            match result {
                Ok(receipt) => match write {
                    Write::Add => {
                        self.adding.clear();
                        self.note = (!receipt.changed).then_some(ALREADY);
                    }
                    Write::Reword => self.editing = None,
                    Write::Other => {}
                },
                Err(error) => self.error = Some(error.to_string()),
            }
            // A refused change means the list shown is out of date.
            self.load(ctx, sessions, bot);
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            match result {
                Ok(read) => self.read = Some(read),
                Err(error) => self.error = Some(format!("Couldn’t read this memory. {error}")),
            }
        }
    }

    fn write(
        &mut self,
        ctx: &Context,
        sessions: &Store,
        kind: Write,
        change: impl FnOnce(&ruca_sessions::chat::Chats) -> io::Result<Receipt> + Send + 'static,
    ) {
        let store = sessions.clone();
        self.error = None;
        self.note = None;
        let job = Job::start(ctx, move || change(&store.chats()?));
        self.saving = Some((kind, job));
    }

    pub(super) fn ui(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        bot: Uuid,
        agent: Option<&CommitAgent>,
    ) {
        self.poll(ui.ctx(), sessions, bot);
        let tabs = [(Tab::Facts, "What it knows"), (Tab::History, "History")];
        if let Some(tab) = controls::segmented(ui, self.tab, &tabs) {
            self.tab = tab;
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
            if self.read.is_none() && self.reading.is_none() && ui.button("Retry").clicked() {
                self.error = None;
                self.load(ui.ctx(), sessions, bot);
            }
        }
        let Some(read) = self.read.take() else {
            if self.reading.is_some() {
                crate::motion::spinner(ui);
            }
            return;
        };
        ui.add_enabled_ui(self.saving.is_none(), |ui| match self.tab {
            Tab::Facts => {
                self.tidy
                    .ui(ui, sessions, bot, agent, !read.facts.is_empty());
                self.upkeep.ui(ui, sessions, bot, agent, &read.upkeep);
                self.facts(ui, sessions, bot, &read);
            }
            Tab::History => self.history(ui, sessions, bot, &read),
        });
        self.read = Some(read);
    }

    fn facts(&mut self, ui: &mut Ui, sessions: &Store, bot: Uuid, read: &Read) {
        ui.weak("New chats with this bot start with these facts, newest first.");
        let field = egui::TextEdit::singleline(&mut self.adding)
            .hint_text("Remember something new…")
            .desired_width(f32::INFINITY);
        let field = ui.add(controls::name_edit(("add-memory", bot), field));
        field.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Add memory")
        });
        if !self.adding.is_empty() {
            let wrong = problem(&self.adding);
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let save = controls::primary_button(ui, wrong.is_none(), "Save memory").clicked();
            if let Some(wrong) = wrong {
                ui.weak(wrong);
            } else if save || entered {
                let text = self.adding.trim().to_owned();
                self.write(ui.ctx(), sessions, Write::Add, move |chats| {
                    chats.edit_memory(bot, None, Some(&text), None)
                });
            }
        }
        if let Some(note) = self.note {
            ui.weak(note);
        }
        if read.facts.is_empty() {
            ui.weak("No facts saved yet.");
        }
        // A fact changed elsewhere still shows its open edit, so the words are not lost.
        let gone = self
            .editing
            .as_ref()
            .is_some_and(|edit| !read.facts.iter().any(|fact| fact.id == edit.fact));
        if gone {
            ui.weak("This fact was removed meanwhile. Copy your text to add it again.");
            self.editor(ui, sessions, bot, None);
        }
        for fact in &read.facts {
            if self.editing.as_ref().is_some_and(|e| e.fact == fact.id) {
                self.editor(ui, sessions, bot, Some(fact));
                continue;
            }
            ui.push_id(&fact.id, |ui| {
                ui.separator();
                ui.add(egui::Label::new(&fact.text).wrap());
                ui.horizontal(|ui| {
                    // One open edit at a time: opening another must not drop its text.
                    let free = self.editing.is_none();
                    let edit = ui.add_enabled_ui(free, |ui| {
                        let name = format!("Edit {}", fact.text);
                        controls::small_icon_button_tip(ui, Icon::Pencil, &name, "Edit")
                    });
                    if edit.inner.clicked() {
                        self.editing = Some(Editing {
                            fact: fact.id.clone(),
                            version: fact.version,
                            before: fact.text.clone(),
                            text: fact.text.clone(),
                        });
                    }
                    let name = format!("Forget {}", fact.text);
                    let forget = controls::small_icon_button_tip(ui, Icon::Trash2, &name, "Forget");
                    if forget.clicked() {
                        let (text, version) = (fact.text.clone(), fact.version);
                        self.write(ui.ctx(), sessions, Write::Other, move |chats| {
                            chats.edit_memory(bot, Some(&text), None, Some(version))
                        });
                    }
                });
            });
        }
        if read.more[0] && ui.button("Show more facts").clicked() {
            self.pages[0] += 1;
            self.load(ui.ctx(), sessions, bot);
        }
    }

    fn editor(&mut self, ui: &mut Ui, sessions: &Store, bot: Uuid, fact: Option<&Fact>) {
        let Some(edit) = &mut self.editing else {
            return;
        };
        let field = egui::TextEdit::multiline(&mut edit.text)
            .id_salt(("fact", &edit.fact))
            .desired_rows(2)
            .desired_width(f32::INFINITY);
        let caption = ui.weak("Reword this fact");
        ui.add(field).labelled_by(caption.id);
        // Someone else reworded it: show their words, and save over them only after they were seen.
        if let Some(fact) = fact.filter(|fact| fact.version != edit.version) {
            ui.weak(format!("It now reads: {}", fact.text));
            if ui.button("Replace the new text").clicked() {
                edit.version = fact.version;
                edit.before.clone_from(&fact.text);
            }
        }
        let current = fact.is_some_and(|fact| fact.version == edit.version);
        let wrong = problem(&edit.text);
        if let Some(wrong) = wrong {
            ui.weak(wrong);
        }
        let changed = edit.text.trim() != edit.before;
        let (save, cancel) = ui
            .horizontal(|ui| {
                let ready = current && wrong.is_none() && changed;
                (
                    controls::primary_button(ui, ready, "Save").clicked(),
                    controls::ghost_button(ui, true, "Cancel").clicked(),
                )
            })
            .inner;
        if save {
            let (old, new, version) = (
                edit.before.clone(),
                edit.text.trim().to_owned(),
                edit.version,
            );
            self.write(ui.ctx(), sessions, Write::Reword, move |chats| {
                chats.edit_memory(bot, Some(&old), Some(&new), Some(version))
            });
        } else if cancel {
            self.editing = None;
            self.error = None;
        }
    }

    fn history(&mut self, ui: &mut Ui, sessions: &Store, bot: Uuid, read: &Read) {
        if read.history.is_empty() {
            ui.weak("No changes yet.");
        }
        let undone: HashSet<_> = read.history.iter().filter_map(|e| e.undo_of).collect();
        for entry in &read.history {
            ui.push_id(entry.seq, |ui| {
                ui.separator();
                change(ui, entry);
                ui.horizontal(|ui| {
                    ui.weak(made_at(entry.at_ms));
                    if entry.undo_of.is_some() {
                        ui.weak("Undo");
                    } else if undone.contains(&entry.seq) {
                        ui.weak("Undone");
                    } else if controls::ghost_button(ui, true, "Undo").clicked() {
                        let seq = entry.seq;
                        self.write(ui.ctx(), sessions, Write::Other, move |chats| {
                            chats.undo_memory(bot, seq)
                        });
                    }
                });
            });
        }
        if read.more[1] && ui.button("Show more changes").clicked() {
            self.pages[1] += 1;
            self.load(ui.ctx(), sessions, bot);
        }
    }
}
