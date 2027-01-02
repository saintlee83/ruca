//! A shared conversation is read explicitly, one part of a finished turn at
//! a time. Navigation state contains only identifiers and byte offsets.
mod questions;
mod read;
pub(super) use read::fetch;

use super::{Action, Display, Reply, egui};
use ruca_remote::agent_chat::Part;
use ruca_sessions::Uuid;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

const PAGE: usize = 8;
const CHANGED: &str = "The chat, permission or host changed. Refresh the chat list.";
const INVALID: &str = "The host returned an invalid chat response.";
const DENIED: &str = "Check that the host shares this personal chat and the requested details.";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, PartialEq, Eq)]
struct Host {
    runtime: String,
    binding: [u8; 32],
}

#[derive(Clone, PartialEq, Eq)]
struct Identity {
    id: Uuid,
    workspace: String,
    provider: &'static str,
    created: u64,
}

#[derive(Clone)]
struct Message {
    chat: Identity,
    turn: u64,
    state: &'static str,
    version: String,
    content_version: Option<String>,
    part: Part,
    offsets: Vec<usize>,
}

#[derive(Clone)]
enum Page {
    List,
    Programs,
    Chat(Identity),
    Servers(Identity),
    Questions(Identity),
    Skip(Identity, String),
    Message(Message),
    Await(Identity, Arc<AtomicBool>),
}

impl Page {
    fn chat(&self) -> Option<&Identity> {
        match self {
            Self::Chat(id)
            | Self::Servers(id)
            | Self::Questions(id)
            | Self::Skip(id, _)
            | Self::Await(id, _) => Some(id),
            Self::Message(m) => Some(&m.chat),
            Self::List | Self::Programs => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct Request {
    visit: Uuid,
    host: Option<Host>,
    page: Page,
    first: usize,
}

impl Request {
    pub(super) fn list() -> Self {
        Self {
            visit: Uuid::new_v4(),
            host: None,
            page: Page::List,
            first: 0,
        }
    }

    fn go(&self, page: Page) -> Action {
        Action::Chats(Box::new(Self {
            visit: Uuid::new_v4(),
            host: self.host.clone(),
            page,
            first: self.first,
        }))
    }
}

struct Summary {
    chat: Identity,
    title: Option<String>,
    latest: Option<(u64, &'static str)>,
}

impl Summary {
    fn label(&self, ui: &mut egui::Ui) {
        let id = self.chat.id.simple().to_string();
        let name = self.title.as_deref().unwrap_or("Untitled chat");
        ui.add(egui::Label::new(egui::RichText::new(name).strong()).wrap());
        let last = self.latest.map_or_else(
            || "No turns".to_owned(),
            |(n, state)| format!("Turn {n} · {state}"),
        );
        ui.weak(format!("{} · {} · {last}", self.chat.provider, &id[..8]));
    }
}

struct Turn {
    number: u64,
    state: &'static str,
    version: Option<String>,
    prompt: bool,
    answer: bool,
}

struct Conversation {
    summary: Summary,
    turns: Vec<Turn>,
    earlier: bool,
    servers: bool,
    questions: bool,
    completed: Option<(u64, &'static str)>,
}

struct Text {
    text: String,
    content_version: String,
    end: usize,
    more: bool,
}

enum Body {
    List(Vec<Summary>),
    Programs(Vec<(&'static str, &'static str)>),
    Chat(Conversation),
    Servers(Option<(u64, &'static str)>, Option<Vec<&'static str>>),
    Text(Text),
    Questions(Option<questions::Card>),
    Skipped,
}

pub(super) struct View {
    host: Host,
    visit: Uuid,
    checked: (Instant, SystemTime),
    body: Body,
}

impl View {
    pub(super) fn current(&self, ctx: &egui::Context) -> bool {
        super::current_snapshot(self.checked, ctx)
    }
}

pub(super) struct Reader {
    request: Request,
    confirming: Option<String>,
}

impl Reader {
    pub(super) fn new(request: &Request) -> Self {
        Self {
            request: request.clone(),
            confirming: None,
        }
    }
    pub(super) fn received(&mut self, view: &View) {
        if self.request.visit != view.visit {
            return;
        }
        self.request.host = Some(view.host.clone());
        // Keep the first page's identity for Next, Previous and Refresh,
        // even after returning to byte zero. Do not retain its text.
        if let (Page::Message(message), Body::Text(page)) = (&mut self.request.page, &view.body) {
            message.content_version = Some(page.content_version.clone());
        }
        if let Page::Await(id, _) = &self.request.page {
            self.request.page = Page::Chat(id.clone());
        }
    }

    pub(super) fn skipping(&self) -> bool {
        matches!(self.request.page, Page::Skip(..))
    }

    pub(super) fn waiting(&self) -> Option<&'static str> {
        match &self.request.page {
            Page::Await(_, ready) if ready.load(Ordering::Acquire) => {
                Some("Waiting for the next completion (up to 3 minutes)…")
            }
            Page::Await(..) => Some("Starting completion watch…"),
            Page::Skip(..) => Some("Waiting for the host to confirm the skip…"),
            _ => None,
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, reply: Option<&Reply>) -> Option<Action> {
        let request = &self.request;
        let mut next = None;
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if !matches!(request.page, Page::List) && ui.button("Back to chats").clicked() {
                next = Some(request.go(Page::List));
            }
            if let Some(id) = request.page.chat()
                && !matches!(request.page, Page::Chat(_))
                && ui.button("Back to turns").clicked()
            {
                next = Some(request.go(Page::Chat(id.clone())));
            }
            let target = match &request.page {
                Page::Await(id, _) => Page::Chat(id.clone()),
                // Refresh always reads the latest card. Never resubmit a skip.
                Page::Skip(id, _) => Page::Questions(id.clone()),
                page => page.clone(),
            };
            if ui.button("Refresh").clicked() {
                next = Some(request.go(target));
            }
            if matches!(request.page, Page::List) && ui.button("Chat programs…").clicked() {
                next = Some(request.go(Page::Programs));
            }
        });
        let body = match reply {
            Some(Ok(Display::Chats(view)))
                if view.visit == request.visit && request.host.as_ref() == Some(&view.host) =>
            {
                &view.body
            }
            Some(Err(reason)) => {
                ui.colored_label(ui.visuals().error_fg_color, *reason);
                return next;
            }
            None => {
                ui.weak("Request cancelled. The host’s work continues.");
                return next;
            }
            _ => {
                ui.weak(CHANGED);
                return next;
            }
        };
        match (body, &request.page) {
            (Body::List(rows), Page::List) => {
                ui.strong("Shared chats");
                ui.weak("Personal conversations selected by the host");
                if rows.is_empty() {
                    ui.label("No shared personal chats.");
                    return next;
                }
                let first = request.first.min((rows.len() - 1) / PAGE * PAGE);
                let end = (first + PAGE).min(rows.len());
                if rows.len() > PAGE {
                    let mut offset = first;
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("{}–{} of {}", first + 1, end, rows.len()));
                        if ui
                            .add_enabled(first > 0, egui::Button::new("Previous"))
                            .clicked()
                        {
                            offset = first.saturating_sub(PAGE);
                        }
                        if ui
                            .add_enabled(end < rows.len(), egui::Button::new("Next"))
                            .clicked()
                        {
                            offset = end;
                        }
                    });
                    if offset != first {
                        self.request.first = offset;
                        ui.scroll_to_cursor(Some(egui::Align::Min));
                        return next;
                    }
                }
                for row in &rows[first..end] {
                    ui.separator();
                    row.label(ui);
                    if ui
                        .push_id(row.chat.id, |ui| ui.button("View turns").clicked())
                        .inner
                    {
                        next = Some(request.go(Page::Chat(row.chat.clone())));
                    }
                }
            }
            (Body::Chat(chat), Page::Chat(id)) if *id == chat.summary.chat => {
                chat.summary.label(ui);
                if let Some((n, outcome)) = chat.completed {
                    ui.label(format!("Turn {n} finished · {outcome}"));
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Watch next completion").clicked() {
                        next = Some(
                            request.go(Page::Await(id.clone(), Arc::new(AtomicBool::new(false)))),
                        );
                    }
                    if chat.questions && ui.button("Async questions…").clicked() {
                        next = Some(request.go(Page::Questions(id.clone())));
                    }
                    if chat.servers && ui.button("MCP report…").clicked() {
                        next = Some(request.go(Page::Servers(id.clone())));
                    }
                });
                ui.weak("A watch reports a new completion after it connects. Refresh to check for missed changes.");
                if chat.earlier {
                    ui.weak("Showing the latest eight turns.");
                }
                for turn in chat.turns.iter().rev() {
                    ui.separator();
                    ui.push_id(turn.number, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(format!("Turn {}", turn.number));
                            ui.label(turn.state);
                            if let Some(version) = &turn.version {
                                for (label, show, part) in [
                                    ("Read request", turn.prompt, Part::Prompt),
                                    ("Read answer", turn.answer, Part::Answer),
                                ] {
                                    if show && ui.button(label).clicked() {
                                        next = Some(request.go(Page::Message(Message {
                                            chat: id.clone(),
                                            turn: turn.number,
                                            state: turn.state,
                                            version: version.clone(),
                                            content_version: None,
                                            part,
                                            offsets: Vec::new(),
                                        })));
                                    }
                                }
                            }
                        });
                    });
                }
            }
            (Body::Text(page), Page::Message(m)) => {
                let start = m.offsets.last().copied().unwrap_or(0);
                let part = match m.part {
                    Part::Prompt => "Request",
                    Part::Answer => "Answer",
                };
                ui.strong(format!("{} · Turn {} · {part}", m.chat.provider, m.turn));
                if page.text.is_empty() {
                    ui.weak("No visible text in this message.");
                    return next;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.weak(format!("Bytes {}–{}", start + 1, page.end));
                    if ui
                        .add_enabled(start > 0, egui::Button::new("Previous"))
                        .clicked()
                    {
                        let mut before = m.clone();
                        before.offsets.pop();
                        next = Some(request.go(Page::Message(before)));
                    }
                    if ui
                        .add_enabled(page.more, egui::Button::new("Next"))
                        .clicked()
                    {
                        let mut after = m.clone();
                        after.offsets.push(page.end);
                        next = Some(request.go(Page::Message(after)));
                    }
                });
                ui.add(egui::Label::new(&page.text).wrap().selectable(true));
            }
            (Body::Servers(latest, rows), Page::Servers(id)) => {
                ui.strong(format!("{} · MCP report", id.provider));
                if let Some((n, state)) = latest {
                    ui.label(format!("Latest turn {n} · {state}"));
                    ui.weak("Saved status. No live connection check.");
                } else {
                    ui.weak("No turns in the current context.");
                }
                match rows {
                    None => {
                        ui.label("The agent did not report server status.");
                    }
                    Some(rows) if rows.is_empty() => {
                        ui.label("The report listed no servers.");
                    }
                    Some(rows) => {
                        for (index, state) in rows.iter().enumerate() {
                            ui.label(format!("Server {} · {state}", index + 1));
                        }
                    }
                }
            }
            (Body::Questions(None), Page::Questions(_)) => {
                ui.label("No async question is waiting in this chat.");
            }
            (Body::Questions(Some(card)), Page::Questions(id)) => {
                next = next.or_else(|| card.show(ui, request, id, &mut self.confirming));
            }
            (Body::Skipped, Page::Skip(..)) => {
                ui.label("Questions skipped through the reviewed card. No answer was sent.");
                ui.weak("Refresh to check for a later question.");
            }
            (Body::Programs(programs), Page::Programs) => {
                ui.strong("Shared chat programs");
                ui.weak("Only approved launchers are checked. Availability does not confirm sign-in or service health.");
                for (program, status) in programs {
                    ui.label(format!("{program} · {status}"));
                }
            }
            _ => {
                ui.weak(CHANGED);
            }
        }
        next
    }
}

#[cfg(test)]
mod tests;
