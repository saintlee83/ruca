//! Page through bot activity without loading transcripts into the sidebar.
use super::{Visit, catalog::POLL, controls, sidebar::activity_line, theme};
use crate::job::Job;
use eframe::egui::{self, RichText, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::bots::{
        Bot,
        inbox::{Filter, Page},
    },
};
use std::{path::PathBuf, time::Instant};

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum View {
    #[default]
    All,
    Threads,
    Unread,
}

pub(super) struct History {
    bot: Uuid,
    folder: PathBuf,
    title: String,
    view: View,
    query: String,
    applied: String,
    cursors: Vec<Uuid>,
    pending: Option<Job<Page>>,
    page: Option<std::io::Result<Page>>,
    read: Instant,
}

impl History {
    pub(super) fn open(bot: &Bot, ctx: &egui::Context, sessions: &Store) -> Self {
        let mut history = Self {
            bot: bot.id,
            folder: bot.cwd.clone(),
            title: bot.role.name.clone(),
            view: View::All,
            query: String::new(),
            applied: String::new(),
            cursors: vec![],
            pending: None,
            page: None,
            read: Instant::now(),
        };
        history.reload(ctx, sessions);
        history
    }

    fn reload(&mut self, ctx: &egui::Context, sessions: &Store) {
        self.page = None;
        self.start(ctx, sessions);
    }

    fn start(&mut self, ctx: &egui::Context, sessions: &Store) {
        let sessions = sessions.clone();
        let (bot, view, query, cursor) = (
            self.bot,
            self.view,
            self.applied.clone(),
            self.cursors.last().copied(),
        );
        self.pending = Some(Job::start(ctx, move || {
            let filter = match view {
                View::All if !query.is_empty() => Filter::Search(&query),
                View::All => Filter::All,
                View::Threads => Filter::Threads,
                View::Unread => Filter::Unseen,
            };
            sessions.chats()?.bot_activity(bot, filter, cursor, 50)
        }));
    }

    fn poll(&mut self) {
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            self.read = Instant::now();
            self.page = Some(result);
        }
    }

    pub(super) fn show(&mut self, ctx: &egui::Context, sessions: &Store) -> (bool, Option<Visit>) {
        self.poll();
        let mut visit = None;
        let modal = egui::Modal::new(egui::Id::new(("bot-history", self.bot)))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 60.).clamp(280., 560.));
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Chats and runs").size(16.).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if controls::small_icon_button(ui, super::Icon::Close, "Close bot history")
                            .clicked()
                        {
                            ui.close();
                        }
                    });
                });
                ui.label(&self.title);
                let height = (ctx.screen_rect().height() - 255.).clamp(100., 430.);
                visit = self.body(ui, sessions, None, |_| height);
            });
        (modal.should_close() || visit.is_some(), visit)
    }

    /// The same list inside the bot panel, kept current while it shows.
    pub(super) fn panel(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        current: Option<Uuid>,
    ) -> Option<Visit> {
        self.poll();
        if self.pending.is_none() {
            let wait = POLL.saturating_sub(self.read.elapsed());
            if wait.is_zero() {
                self.start(ui.ctx(), sessions);
            } else {
                ui.ctx().request_repaint_after(wait);
            }
        }
        // Leave a row for the page buttons under the list.
        self.body(ui, sessions, current, |ui| {
            (ui.available_height() - 36.).max(60.)
        })
    }

    fn body(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        current: Option<Uuid>,
        height: impl FnOnce(&Ui) -> f32,
    ) -> Option<Visit> {
        let ctx = &ui.ctx().clone();
        let p = theme::palette(ctx);
        let mut visit = None;
        ui.horizontal_wrapped(|ui| {
            let before = self.view;
            for (view, name) in [
                (View::All, "All"),
                (View::Threads, "Threads"),
                (View::Unread, "Unseen"),
            ] {
                ui.selectable_value(&mut self.view, view, name);
            }
            if self.view != before {
                self.cursors.clear();
                self.applied.clear();
                self.query.clear();
                self.reload(ctx, sessions);
            }
            if controls::small_icon_button(ui, super::Icon::Refresh, "Refresh history").clicked() {
                self.reload(ctx, sessions);
            }
        });
        if self.view == View::All {
            ui.horizontal_wrapped(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .char_limit(200)
                        .hint_text("Search all titles")
                        .desired_width((ui.available_width() - 112.).max(96.)),
                );
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let search = ui.button("Search").clicked();
                let clear = ui.button("Clear").clicked();
                if clear {
                    self.query.clear();
                }
                if clear || enter || search {
                    self.applied = self.query.trim().to_owned();
                    self.cursors.clear();
                    self.reload(ctx, sessions);
                }
            });
        }
        let mut next = None;
        let height = height(ui);
        egui::ScrollArea::vertical()
            .id_salt((
                "bot-history-page",
                self.bot,
                self.cursors.last(),
                &self.applied,
            ))
            .max_height(height)
            .show(ui, |ui| match &self.page {
                Some(Ok(page)) => {
                    let now = crate::sidebar::now_ms();
                    if page.entries.is_empty() {
                        ui.weak("No matching conversations.");
                    }
                    for row in &page.entries {
                        if activity_line(ui, &p, row, current == Some(row.session_id), now, 0.) {
                            visit = Some(Visit::existing(self.bot, &self.folder, row));
                        }
                    }
                    next = page.next_after;
                }
                Some(Err(error)) => {
                    ui.colored_label(p.destructive, error.to_string());
                }
                None => {
                    crate::motion::spinner(ui);
                }
            });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.cursors.is_empty(), egui::Button::new("Previous"))
                .clicked()
            {
                self.cursors.pop();
                self.reload(ctx, sessions);
            }
            ui.weak(format!("Page {}", self.cursors.len() + 1));
            if ui
                .add_enabled(next.is_some(), egui::Button::new("Next"))
                .clicked()
                && let Some(next) = next
            {
                self.cursors.push(next);
                self.reload(ctx, sessions);
            }
        });
        visit
    }
}
