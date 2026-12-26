//! Orca's Your messages: all the user said in the chat, with the time and the start of the reply,
//! each a way to its turn.
use super::{Quote, Uuid, appearance, as_shown, controls, egui, files, hidden, transcript};
use crate::job::Job;
use egui::{FontId, RichText, ScrollArea, Sense, TextEdit, Ui, WidgetInfo, WidgetType, vec2};
use ruca_sessions::{
    Store,
    chat::said::{Reach, Said},
};
use std::mem;

/// A message, its reply and the time in lines of their own.
const HIGH: f32 = 54.;
/// How much of a message its tooltip shows, in characters.
const HOVER: usize = 1000;

struct Row {
    turn: u64,
    part: usize,
    at_ms: u64,
    body: String,
    reply: String,
}

impl Row {
    fn new(said: Said) -> Self {
        let shown = as_shown(&said.text);
        let mut body = files::words(&said.text, Quote::split(&shown).1);
        if body.trim().is_empty() {
            body = if said.pictures { "Picture" } else { "Message" }.to_owned();
        }
        Self {
            turn: said.turn,
            part: said.part,
            at_ms: said.at_ms,
            body,
            reply: start(&said.reply),
        }
    }
}

/// The first words of a reply, without its code blocks and the marks of its Markdown.
fn start(reply: &str) -> String {
    let mut code = false;
    let lines = reply.lines().map(str::trim).filter(|line| {
        let fence = line.starts_with("```") || line.starts_with("~~~");
        code ^= fence;
        !fence && !code
    });
    let words: Vec<_> = lines
        .map(|line| line.trim_start_matches(['#', '>', '-', '*', '+', ' ']))
        .filter(|line| line.contains(char::is_alphanumeric))
        .collect();
    let words = words.join(" ").replace("**", "").replace('`', "");
    hidden::strip(&words, None, None).0
}

type Read = (u64, Vec<Row>, Reach);
/// A turn, and which of the user's messages in it.
type To = (u64, usize);

#[derive(Default)]
pub(super) struct Rail {
    pub open: bool,
    filter: String,
    chat: Option<Uuid>,
    rows: Vec<Row>,
    /// Those the filter leaves, by their place in `rows`.
    found: Vec<usize>,
    reach: Reach,
    /// Whether `rows` are the chat's, though newer ones can be missing.
    read: bool,
    stale: bool,
    work: Option<Job<Read>>,
    error: Option<String>,
    /// The message to show once its turn is loaded.
    pub to: Option<To>,
}

impl Rail {
    pub fn toggle(&mut self) {
        self.release();
        self.open = !self.open;
    }

    /// Lets go of what can be read again.
    pub fn release(&mut self) {
        *self = Self {
            open: self.open,
            filter: mem::take(&mut self.filter),
            ..Self::default()
        };
    }

    /// The chat was read again, so the list may lack something.
    pub fn changed(&mut self) {
        self.stale = true;
    }

    /// Filters the rows from `first` on.
    fn sift(&mut self, first: usize) {
        self.found
            .truncate(self.found.partition_point(|at| *at < first));
        let wanted = self.filter.to_lowercase();
        let rows = self.rows.iter().enumerate().skip(first);
        let found = rows.filter(|(_, row)| row.body.to_lowercase().contains(&wanted));
        self.found.extend(found.map(|(at, _)| at));
    }

    fn follow(&mut self, ctx: &egui::Context, sessions: &Store, chat: Option<Uuid>) {
        if self.chat != chat {
            self.release();
            self.chat = chat;
        }
        if let Some(done) = self.work.as_ref().and_then(Job::poll) {
            self.work = None;
            match done {
                Ok((from, rows, reach)) => {
                    let first = self.rows.partition_point(|row| row.turn < from);
                    self.rows.truncate(first);
                    self.rows.extend(rows);
                    (self.reach, self.read, self.error) = (reach, true, None);
                    self.sift(first);
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(chat) = chat
            && self.work.is_none()
            && (mem::take(&mut self.stale) || !self.read && self.error.is_none())
        {
            let (sessions, reach) = (sessions.clone(), self.reach);
            self.work = Some(Job::start(ctx, move || {
                let read = sessions.chats()?.said(chat, reach)?;
                let rows = read.said.into_iter().map(Row::new).collect();
                Ok((read.from, rows, read.reach))
            }));
        }
    }

    /// The list, and the message in it that was clicked.
    pub fn show(&mut self, ui: &mut Ui, sessions: &Store, chat: Option<Uuid>) -> Option<To> {
        self.follow(ui.ctx(), sessions, chat);
        ui.label(RichText::new("Your messages").strong());
        let field = TextEdit::singleline(&mut self.filter)
            .hint_text("Filter your messages")
            .desired_width(f32::INFINITY);
        if ui.add(field).changed() {
            self.sift(0);
        }
        if let Some(e) = &self.error {
            let ink = ui.visuals().error_fg_color;
            ui.colored_label(ink, format!("Your messages could not be read. {e}"));
        } else if chat.is_some() && !self.read {
            ui.weak("Reading your messages…");
        } else if self.rows.is_empty() {
            ui.weak("No messages yet");
        } else if self.found.is_empty() {
            ui.weak("No messages match");
        }
        let now = jiff::Zoned::now();
        let (rows, found) = (&self.rows, &self.found);
        let mut picked = None;
        ScrollArea::vertical()
            .id_salt(("your-messages-list", chat))
            .auto_shrink([false, false])
            // The newest are nearest to what is read.
            .stick_to_bottom(true)
            .show_rows(ui, HIGH, found.len(), |ui, shown| {
                for &at in &found[shown] {
                    let row = &rows[at];
                    if ui.push_id(at, |ui| row.show(ui, &now)).inner {
                        picked = Some((row.turn, row.part));
                    }
                }
            });
        picked
    }
}

impl Row {
    fn show(&self, ui: &mut Ui, now: &jiff::Zoned) -> bool {
        let p = appearance::palette(ui);
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), HIGH), Sense::click());
        if response.hovered() {
            ui.painter().rect_filled(rect, 4, p.accent);
        }
        let first = self.body.lines().find(|line| !line.trim().is_empty());
        let first = first.unwrap_or_default();
        let (at, whole) = transcript::local_time(self.at_ms, now).unwrap_or_default();
        let inner = rect.shrink2(vec2(6., 4.));
        let lines = [
            (first, 13., p.foreground),
            (&*self.reply, 11., p.muted_foreground),
            (&*at, 10., p.muted_foreground),
        ];
        for ((text, size, ink), y) in lines.into_iter().zip([8., 24., 39.]) {
            let left = inner.left_top() + vec2(0., y);
            controls::text(
                ui,
                left,
                inner.width(),
                text,
                FontId::proportional(size),
                ink,
            );
        }
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, first));
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_description(format!("{whole}. {}", self.reply));
        });
        let response = response.on_hover_ui(|ui| {
            let mut body: String = self.body.chars().take(HOVER).collect();
            if body.len() < self.body.len() {
                body.push('…');
            }
            ui.label(body);
            ui.weak(&whole);
        });
        response.clicked()
    }
}

#[cfg(test)]
mod tests;
