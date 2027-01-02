//! A paired terminal is a short-lived, read-only screen inside the remote
//! window. No local tab, input route, terminal owner or session is created.
mod follow;
mod wire;

use super::{Action, Display, Reply, egui, inspect};
use ruca_remote::{Offer, Query, RuntimeRequest, terminal_follow::screen_binding};
use ruca_sessions::Uuid;
use serde_json::Value;
use std::{
    cell::RefCell,
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::watch;

const MAX_ROWS: u16 = 64;
const PAGE: usize = 8;
const EXPIRE: Duration = Duration::from_secs(50);
const CHANGED: &str = "The host or terminal changed. Choose the original worktree again.";
const EXPIRED: &str = "The permission check expired. Read the terminal again.";
const UNAVAILABLE: &str = "The connection ended. Check the host and its access link.";
const STALLED: &str = "New output could not be received. Retry to recover this terminal.";
const DENIED: &str = "The host must approve recovery of this exact terminal.";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy)]
struct Checked(Instant, SystemTime);

impl Checked {
    fn now() -> Self {
        Self(Instant::now(), SystemTime::now())
    }

    fn remaining(self) -> Result<Duration> {
        let elapsed = self.0.elapsed().max(self.1.elapsed().map_err(|_| EXPIRED)?);
        if elapsed >= EXPIRE {
            return Err(EXPIRED);
        }
        Ok(EXPIRE - elapsed)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Starting,
    Running,
    Exited,
    Stopped,
    Failed,
    Lost,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            Self::Starting => "Starting",
            Self::Running => "Running",
            Self::Exited => "Exited",
            Self::Stopped => "Stopped",
            Self::Failed => "Failed",
            Self::Lost => "Owner lost",
        }
    }
}

#[derive(Clone)]
struct Terminal {
    id: Uuid,
    worktree_id: String,
    title: String,
    state: State,
    binding: [u8; 32],
}

#[derive(Clone)]
pub(super) struct Request {
    visit: Uuid,
    worktree: String,
    runtime: String,
    selected: Option<Terminal>,
    page: usize,
}

impl Request {
    pub(super) fn first(worktree: &str, runtime: &str) -> Self {
        Self {
            visit: Uuid::new_v4(),
            worktree: worktree.into(),
            runtime: runtime.into(),
            selected: None,
            page: 0,
        }
    }

    fn action(&self, selected: Option<Terminal>, page: usize) -> Action {
        Action::Panes(Box::new(Self {
            visit: Uuid::new_v4(),
            selected,
            page,
            ..self.clone()
        }))
    }
}

struct List {
    rows: Vec<Terminal>,
    total: usize,
    checked: Checked,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Observation {
    state: State,
    first: u64,
    end: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Current,
    Waiting,
    Finalizing,
}

#[derive(Clone)]
struct Frame {
    status: Observation,
    text: Arc<str>,
    clipped: bool,
    phase: Phase,
    // Next journal byte actually rendered, independent of access probes.
    position: u64,
    checked: Checked,
}

type Update = Option<Result<Frame>>;

enum Content {
    List(List),
    Screen(watch::Receiver<Update>),
    Closed(&'static str),
}

pub(super) struct View {
    visit: Uuid,
    // Dropping the receiver cancels its socket and drops the last screen.
    content: RefCell<Content>,
}

pub(super) struct Reader {
    request: Request,
    page: usize,
}

impl Reader {
    pub(super) fn new(request: &Request) -> Self {
        Self {
            request: request.clone(),
            page: request.page,
        }
    }

    fn list(&mut self, ui: &mut egui::Ui, list: &List) -> Option<Action> {
        let mut next = None;
        if list.rows.is_empty() {
            ui.weak("No shared terminals in this worktree.");
            return None;
        }
        ui.weak("Recovery needs separate approval for the selected terminal.");
        if list.total > list.rows.len() {
            ui.weak(format!(
                "Showing {} of {} terminals.",
                list.rows.len(),
                list.total
            ));
        }
        let pages = list.rows.len().div_ceil(PAGE);
        self.page = self.page.min(pages - 1);
        if pages > 1 {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(self.page > 0, egui::Button::new("Previous"))
                    .clicked()
                {
                    self.page -= 1;
                }
                ui.weak(format!("Page {} of {pages}", self.page + 1));
                if ui
                    .add_enabled(self.page + 1 < pages, egui::Button::new("Next"))
                    .clicked()
                {
                    self.page += 1;
                }
            });
        }
        for row in list.rows.iter().skip(self.page * PAGE).take(PAGE) {
            ui.push_id(row.id, |ui| {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.strong(&row.title);
                    ui.weak(row.state.label());
                });
                ui.add(
                    egui::Label::new(egui::RichText::new(row.id.to_string()).monospace()).wrap(),
                );
                if ui
                    .add_enabled(
                        row.state != State::Starting,
                        egui::Button::new("Recover pane"),
                    )
                    .clicked()
                {
                    next = Some(self.request.action(Some(row.clone()), self.page));
                }
            });
        }
        next
    }

    fn screen(&mut self, ui: &mut egui::Ui, frame: &Frame) -> bool {
        let live = frame.status.state == State::Running || frame.phase != Phase::Current;
        ui.horizontal_wrapped(|ui| {
            if frame.phase == Phase::Waiting {
                ui.strong("Waiting for terminal output · Read only");
            } else if frame.phase == Phase::Finalizing {
                ui.strong("Checking final status · Read only");
            } else if live {
                ui.strong("Live · Read only");
            } else {
                ui.strong("Saved history · Read only");
                ui.weak(frame.status.state.label());
            }
        });
        if frame.status.state == State::Lost {
            ui.weak("The owner is gone. The command’s outcome is unknown.");
        }
        if ui
            .button(if live { "Disconnect" } else { "Close history" })
            .clicked()
        {
            return true;
        }
        if frame.phase == Phase::Waiting {
            return false;
        }
        if frame.clipped {
            ui.weak("Only the latest part of this screen is shown.");
        }
        if frame.text.is_empty() {
            ui.weak("No visible terminal text.");
        } else {
            ui.add(
                egui::Label::new(egui::RichText::new(&*frame.text).monospace())
                    .selectable(true)
                    .wrap(),
            );
        }
        false
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, reply: Option<&Reply>) -> Option<Action> {
        ui.separator();
        let mut next = None;
        let selected = self.request.selected.as_ref();
        ui.horizontal_wrapped(|ui| {
            if ui.button("Back to worktrees").clicked() {
                next = Some(Action::Catalog(Query::Worktrees));
            }
            if ui
                .button(if selected.is_some() {
                    "Back to terminals"
                } else {
                    "Refresh terminals"
                })
                .clicked()
            {
                next = Some(self.request.action(None, self.page));
            }
        });
        if next.is_some() {
            return next;
        }
        ui.heading("Shared terminals");
        ui.add(egui::Label::new(egui::RichText::new(&self.request.worktree).monospace()).wrap());
        if let Some(row) = selected {
            ui.strong(&row.title);
            ui.add(egui::Label::new(egui::RichText::new(row.id.to_string()).monospace()).wrap());
        }
        let error = match reply {
            Some(Ok(Display::Panes(view))) if view.visit == self.request.visit => {
                let mut content = view.content.borrow_mut();
                let why = match &mut *content {
                    Content::List(list) if self.request.selected.is_none() => {
                        match list.checked.remaining() {
                            Ok(left) => {
                                ui.ctx().request_repaint_after(left);
                                return self.list(ui, list);
                            }
                            Err(error) => error,
                        }
                    }
                    Content::Screen(rx) if self.request.selected.is_some() => {
                        let closed = rx.has_changed().is_err();
                        let current = rx.borrow_and_update().clone();
                        match current {
                            Some(Ok(frame)) if !closed => match frame.checked.remaining() {
                                Ok(left) => {
                                    ui.ctx().request_repaint_after(left);
                                    if !self.screen(ui, &frame) {
                                        return None;
                                    }
                                    "Disconnected. The host terminal was left untouched."
                                }
                                Err(e) => e,
                            },
                            Some(Err(e)) => e,
                            _ => UNAVAILABLE,
                        }
                    }
                    Content::Closed(e) => *e,
                    _ => CHANGED,
                };
                *content = Content::Closed(why);
                why
            }
            Some(Ok(Display::Panes(view))) => {
                *view.content.borrow_mut() = Content::Closed(CHANGED);
                CHANGED
            }
            Some(Err(why)) => *why,
            None => "Reading cancelled.",
            _ => CHANGED,
        };
        ui.weak(error);
        if self.request.selected.is_some() && ui.button("Retry").clicked() {
            return Some(
                self.request
                    .action(self.request.selected.clone(), self.page),
            );
        }
        None
    }
}

async fn query(offer: Offer, ssh: &str, request: RuntimeRequest) -> Result<Value> {
    if ssh.is_empty() {
        ruca_remote::inspect(offer, request).await
    } else {
        ruca_remote::ssh::inspect_via_ssh(ssh, offer, request).await
    }
    .map_err(|_| UNAVAILABLE)
}

pub(super) async fn fetch(
    request: Request,
    offer: Offer,
    ssh: &str,
    ctx: &egui::Context,
    path: &Path,
) -> Result<View> {
    let checked = Checked::now();
    let content = if let Some(selected) = request.selected {
        if selected.binding != screen_binding(&offer) {
            return Err(CHANGED);
        }
        let rx = follow::open(selected, request.runtime, offer, ssh, path, ctx).await?;
        Content::Screen(rx)
    } else {
        let op = wire::listing(&request.worktree);
        let data = query(offer.clone(), ssh, op).await?;
        Content::List(wire::list(
            &request,
            &data,
            screen_binding(&offer),
            checked,
        )?)
    };
    Ok(View {
        visit: request.visit,
        content: RefCell::new(content),
    })
}

#[cfg(test)]
mod tests;
