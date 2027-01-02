//! A paired worker opens in this window as one read-only conversation.
//! Navigation remembers identifiers and page cursors, never answer text.
mod read;
pub(super) use read::fetch;

use super::{Action, Display, Reply, egui};
use ruca_remote::{Query, orchestration::Part};
use ruca_sessions::Uuid;
use std::time::{Duration, Instant, SystemTime};

const PAGE: usize = 8;
const EXPIRE: Duration = Duration::from_secs(50);
const CHANGED: &str = "The worker or host changed. Select the worktree again.";
const INVALID: &str = "The host returned an invalid worker response.";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    dispatch: Uuid,
    session: Uuid,
    turn: u64,
}

#[derive(Clone)]
struct Chat {
    key: Key,
    identity: Option<(Uuid, String)>,
    part: Option<Part>,
    offsets: Vec<usize>,
}

#[derive(Clone)]
struct Dock {
    run: Uuid,
    cursors: Vec<u64>,
    chat: Option<Chat>,
}

#[derive(Clone)]
pub(super) struct Request {
    visit: Uuid,
    worktree: String,
    runtime: String,
    binding: Option<[u8; 32]>,
    cursors: Vec<u64>,
    dock: Option<Dock>,
}

impl Request {
    pub(super) fn first(worktree: &str, runtime: &str) -> Self {
        Self {
            visit: Uuid::new_v4(),
            worktree: worktree.to_owned(),
            runtime: runtime.to_owned(),
            binding: None,
            cursors: Vec::new(),
            dock: None,
        }
    }

    fn go(&self, dock: Option<Dock>) -> Action {
        Action::Workers(Box::new(Self {
            visit: Uuid::new_v4(),
            dock,
            worktree: self.worktree.clone(),
            runtime: self.runtime.clone(),
            binding: self.binding,
            cursors: self.cursors.clone(),
        }))
    }
}

struct Run {
    id: Uuid,
    objective: String,
    status: &'static str,
    selected: bool,
}

struct Worker {
    key: Key,
    name: String,
    status: &'static str,
    available: bool,
    kept: bool,
}

struct Page {
    text: String,
    next: Option<usize>,
}

struct Conversation {
    chat: Uuid,
    workspace: String,
    name: String,
    status: &'static str,
    prompt: bool,
    answer: bool,
    page: Option<Page>,
}

enum Content {
    Runs(Vec<Run>, Option<u64>),
    Workers(String, Vec<Worker>, Option<u64>),
    Chat(Conversation),
    Lost,
}

pub(super) struct View {
    visit: Uuid,
    binding: [u8; 32],
    content: Content,
    checked: (Instant, SystemTime),
}

impl View {
    pub(super) fn current(&self, ctx: &egui::Context) -> bool {
        let Ok(wall) = self.checked.1.elapsed() else {
            return false;
        };
        let age = wall.max(self.checked.0.elapsed());
        if age >= EXPIRE {
            return false;
        }
        ctx.request_repaint_after(EXPIRE - age);
        true
    }
}

/// Return a different cursor stack only on an explicit page change.
fn pager<T: Copy>(ui: &mut egui::Ui, before: &[T], next: Option<T>) -> Option<Vec<T>> {
    if before.is_empty() && next.is_none() {
        return None;
    }
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(!before.is_empty(), egui::Button::new("Previous"))
            .clicked()
        {
            return Some(before[..before.len() - 1].to_vec());
        }
        ui.weak(format!("Page {}", before.len() + 1));
        if ui
            .add_enabled(next.is_some(), egui::Button::new("Next"))
            .clicked()
            && let Some(cursor) = next
        {
            let mut after = before.to_vec();
            after.push(cursor);
            return Some(after);
        }
        None
    })
    .inner
}

pub(super) struct Reader(Request);

impl Reader {
    pub(super) fn new(request: &Request) -> Self {
        Self(request.clone())
    }

    pub(super) fn received(&mut self, view: &View) {
        if self.0.visit != view.visit {
            return;
        }
        self.0.binding = Some(view.binding);
        if let Content::Chat(conversation) = &view.content
            && let Some(chat) = self.0.dock.as_mut().and_then(|dock| dock.chat.as_mut())
        {
            // Pin the original conversation for refreshes and later pages.
            chat.identity = Some((conversation.chat, conversation.workspace.clone()));
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, reply: Option<&Reply>) -> Option<Action> {
        let request = &self.0;
        ui.separator();
        let mut next = None;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Back to worktrees").clicked() {
                next = Some(Action::Catalog(Query::Worktrees));
            }
            if let Some(dock) = &request.dock {
                if dock.chat.is_some() && ui.button("Back to workers").clicked() {
                    next = Some(request.go(Some(Dock {
                        chat: None,
                        ..dock.clone()
                    })));
                }
                if ui.button("Back to runs").clicked() {
                    next = Some(request.go(None));
                }
            }
            if ui.button("Refresh").clicked() {
                next = Some(request.go(request.dock.clone()));
            }
        });
        if next.is_some() {
            return next;
        }
        ui.add(egui::Label::new(egui::RichText::new(&request.worktree).monospace()).wrap());
        let view = match reply {
            Some(Ok(Display::Workers(view))) if view.visit == request.visit => &view.content,
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, *error);
                return None;
            }
            _ => {
                ui.weak("Reading cancelled.");
                return None;
            }
        };
        match (view, request.dock.as_ref()) {
            (Content::Runs(rows, more), None) => {
                ui.heading("Shared runs");
                if let Some(cursors) = pager(ui, &request.cursors, *more) {
                    next = Some(Action::Workers(Box::new(Request {
                        visit: Uuid::new_v4(),
                        cursors,
                        ..request.clone()
                    })));
                }
                if rows.is_empty() {
                    ui.weak("No runs on this page.");
                }
                for run in rows {
                    ui.separator();
                    ui.add(egui::Label::new(egui::RichText::new(&run.objective).strong()).wrap());
                    ui.horizontal_wrapped(|ui| {
                        ui.weak(if run.selected {
                            format!("{} · Current", run.status)
                        } else {
                            run.status.to_owned()
                        });
                        if ui.button("View workers").clicked() {
                            next = Some(request.go(Some(Dock {
                                run: run.id,
                                cursors: vec![],
                                chat: None,
                            })));
                        }
                    });
                }
            }
            (Content::Workers(objective, rows, more), Some(dock)) => {
                ui.heading("Workers");
                ui.add(egui::Label::new(objective).wrap());
                if let Some(cursors) = pager(ui, &dock.cursors, *more) {
                    next = Some(request.go(Some(Dock {
                        cursors,
                        ..dock.clone()
                    })));
                }
                if rows.is_empty() {
                    ui.weak("No workers on this page.");
                }
                for worker in rows {
                    ui.separator();
                    ui.add(egui::Label::new(egui::RichText::new(&worker.name).strong()).wrap());
                    ui.horizontal_wrapped(|ui| {
                        ui.weak(format!("{} · Turn {}", worker.status, worker.key.turn));
                        if worker.kept {
                            ui.weak("Kept open");
                        }
                        if worker.available && ui.button("Open chat").clicked() {
                            let chat = Chat {
                                key: worker.key,
                                identity: None,
                                part: None,
                                offsets: vec![],
                            };
                            next = Some(request.go(Some(Dock {
                                chat: Some(chat),
                                ..dock.clone()
                            })));
                        }
                    });
                }
            }
            (Content::Chat(conversation), Some(dock)) => {
                return self.conversation(ui, conversation, dock.chat.clone()?);
            }
            (Content::Lost, _) => {
                ui.weak("This worker no longer has an open chat. Go back to the worker list.");
            }
            _ => {
                ui.weak(CHANGED);
            }
        }
        next
    }

    fn conversation(
        &self,
        ui: &mut egui::Ui,
        conversation: &Conversation,
        mut chat: Chat,
    ) -> Option<Action> {
        let dock = self.0.dock.as_ref()?;
        ui.heading("Worker chat");
        ui.add(egui::Label::new(egui::RichText::new(&conversation.name).strong()).wrap());
        ui.weak(format!(
            "{} · Original turn {} · Read only",
            conversation.status, chat.key.turn
        ));
        ui.add(
            egui::Label::new(egui::RichText::new(conversation.chat.to_string()).monospace())
                .wrap()
                .selectable(true),
        );
        let open = |chat| {
            self.0.go(Some(Dock {
                chat: Some(chat),
                ..dock.clone()
            }))
        };
        let mut part = None;
        ui.horizontal_wrapped(|ui| {
            if conversation.prompt && ui.button("Original message").clicked() {
                part = Some(Part::Prompt);
            }
            if conversation.answer && ui.button("View result").clicked() {
                part = Some(Part::Answer);
            }
        });
        if let Some(part) = part {
            chat.part = Some(part);
            chat.offsets.clear();
            return Some(open(chat));
        }
        if let (Some(page), Some(part)) = (&conversation.page, chat.part) {
            ui.separator();
            ui.strong(match part {
                Part::Prompt => "Request",
                Part::Answer => "Worker response",
            });
            if let Some(offsets) = pager(ui, &chat.offsets, page.next) {
                chat.offsets = offsets;
                return Some(open(chat));
            }
            if page.text.is_empty() {
                ui.weak("No text in this part.");
            } else {
                ui.add(egui::Label::new(&page.text).wrap().selectable(true));
            }
        } else if !conversation.answer && !conversation.prompt {
            ui.weak("Only chat details are available. Completed answers require the host’s output permission.");
        }
        None
    }
}

#[cfg(test)]
mod tests;
