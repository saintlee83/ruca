//! A short-lived, read-only view of the selected worktree's publications.
mod read;
pub(super) use read::{fetch, runtime};

use super::{Action, Display, Pending, Reply, egui, inspect};
use ruca_remote::Query;
use serde::Deserialize;
use std::{
    path::Path,
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::oneshot::error::TryRecvError;

const PAGE_SIZE: usize = 8;
const PREVIEW_LIMIT: usize = 512 * 1024;
const RECHECK: Duration = Duration::from_secs(30);
const EXPIRE: Duration = Duration::from_secs(50);
const EXPIRED: &str = "The last permission check expired. Refresh the list.";

/// Some platforms pause the monotonic clock while asleep. Never let sleep,
/// a clock adjustment or a delayed reply extend a publication's lifetime.
#[derive(Clone, Copy)]
pub(super) struct Checked {
    monotonic: Instant,
    wall: SystemTime,
}

impl Checked {
    fn now() -> Self {
        Self {
            monotonic: Instant::now(),
            wall: SystemTime::now(),
        }
    }

    fn age(self, now: Self) -> Result<Duration, &'static str> {
        let elapsed = now
            .monotonic
            .checked_duration_since(self.monotonic)
            .ok_or(EXPIRED)?;
        let wall = now.wall.duration_since(self.wall).map_err(|_| EXPIRED)?;
        let age = elapsed.max(wall);
        if age >= EXPIRE {
            return Err(EXPIRED);
        }
        Ok(age)
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Row {
    slug: String,
    revision: u64,
    file_name: String,
    title: Option<String>,
    content_type: String,
    byte_size: u64,
    created_at: String,
    updated_at: String,
}

impl Row {
    fn title(&self) -> &str {
        self.title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.file_name)
    }

    fn detail(&self, ui: &mut egui::Ui) {
        let kind = if self.content_type == "text/html" {
            "HTML"
        } else {
            "Markdown"
        };
        let bytes = ruca_sessions::chat::files::size(self.byte_size);
        let info = format!("{kind} · {bytes} · Revision {}", self.revision);
        if self.title() != self.file_name {
            ui.add(egui::Label::new(&self.file_name).wrap());
        }
        ui.add(egui::Label::new(egui::RichText::new(info).weak()).wrap());
    }
}

#[derive(Clone)]
struct Location {
    worktree: String,
    runtime: String,
    cursors: Vec<String>,
}

enum Mode {
    List,
    Open(Box<Row>),
    Check(Box<Row>),
}

pub(super) struct Request {
    location: Location,
    mode: Mode,
}

impl Request {
    pub(super) fn first(worktree: &str, runtime: &str) -> Self {
        Self {
            location: Location {
                worktree: worktree.to_owned(),
                runtime: runtime.to_owned(),
                cursors: vec![],
            },
            mode: Mode::List,
        }
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Page {
    rows: Vec<Row>,
    next: Option<String>,
}

pub(super) struct Document {
    selected: Row,
    pages: Vec<String>,
    clipped: bool,
}

pub(super) enum View {
    List(Page),
    Document(Box<Document>),
    Current,
}

pub(super) struct Reader {
    location: Location,
    text_page: usize,
    verified: Checked,
    checking: Option<Pending>,
}

impl Reader {
    pub(super) fn new(request: &Request) -> Self {
        Self {
            location: request.location.clone(),
            text_page: 0,
            verified: Checked::now(),
            checking: None,
        }
    }

    pub(super) fn received(&mut self, checked: Checked) {
        self.verified = checked;
        self.stop_checking();
    }

    pub(super) fn stop_checking(&mut self) {
        self.checking = None;
    }

    fn request(&self, mode: Mode) -> Action {
        Action::Artifacts(Request {
            location: self.location.clone(),
            mode,
        })
    }

    /// Verify the displayed revision without fetching its text again.
    /// Drop the view if the host refuses, the page changes, or a check stalls.
    pub(super) fn check(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        ssh: &str,
        key: &str,
        content: &View,
    ) -> Result<(), &'static str> {
        // A suspended window can have a stale success waiting in the channel.
        let mut age = self.verified.age(Checked::now())?;
        if let Some(pending) = &mut self.checking {
            match pending.receiver.try_recv() {
                Ok(Ok((host, Display::Artifacts(next, checked)))) if host == key => {
                    let same = match (content, *next) {
                        (View::List(old), View::List(fresh)) => old == &fresh,
                        (View::Document(_), View::Current) => true,
                        _ => false,
                    };
                    if !same {
                        return Err(read::CHANGED);
                    }
                    age = checked.age(Checked::now())?;
                    self.received(checked);
                }
                Err(TryRecvError::Empty) => (),
                Ok(Err(error)) => return Err(error),
                _ => return Err(read::CHANGED),
            }
        }
        if age >= RECHECK && self.checking.is_none() {
            let mode = match content {
                View::List(_) => Mode::List,
                View::Document(doc) => Mode::Check(Box::new(doc.selected.clone())),
                View::Current => return Err(read::CHANGED),
            };
            self.checking = Some(inspect::start(
                ctx,
                path,
                ssh,
                Some(key.to_owned()),
                self.request(mode),
            ));
        }
        let next = if self.checking.is_some() {
            EXPIRE
        } else {
            RECHECK
        };
        ctx.request_repaint_after(next.saturating_sub(age));
        Ok(())
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, reply: Option<&Reply>) -> Option<Action> {
        ui.separator();
        let mut next = None;
        let view = match reply {
            Some(Ok(Display::Artifacts(view, _))) => Some(view.as_ref()),
            _ => None,
        };
        ui.horizontal_wrapped(|ui| {
            if ui.button("Back to worktrees").clicked() {
                next = Some(Action::Catalog(Query::Worktrees));
            }
            let list = if matches!(view, Some(View::Document(_))) {
                "Back to artifacts"
            } else {
                "Refresh list"
            };
            if ui.button(list).clicked() {
                next = Some(self.request(Mode::List));
            }
        });
        ui.heading("Shared artifacts");
        ui.add(egui::Label::new(egui::RichText::new(&self.location.worktree).monospace()).wrap());
        match view {
            Some(View::List(page)) => {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !self.location.cursors.is_empty(),
                            egui::Button::new("Previous"),
                        )
                        .clicked()
                    {
                        let mut location = self.location.clone();
                        location.cursors.pop();
                        next = Some(Action::Artifacts(Request {
                            location,
                            mode: Mode::List,
                        }));
                    }
                    ui.weak(format!("Page {}", self.location.cursors.len() + 1));
                    if ui
                        .add_enabled(page.next.is_some(), egui::Button::new("Next"))
                        .clicked()
                        && let Some(cursor) = &page.next
                    {
                        let mut location = self.location.clone();
                        location.cursors.push(cursor.clone());
                        next = Some(Action::Artifacts(Request {
                            location,
                            mode: Mode::List,
                        }));
                    }
                });
                if page.rows.is_empty() {
                    ui.weak("No shared artifacts on this page.");
                }
                for row in &page.rows {
                    ui.separator();
                    ui.add(egui::Label::new(egui::RichText::new(row.title()).strong()).wrap());
                    row.detail(ui);
                    if row.byte_size > PREVIEW_LIMIT as u64 {
                        ui.weak("Over the 512 KiB desktop preview limit.");
                    } else if ui.button("Preview").clicked() {
                        next = Some(self.request(Mode::Open(Box::new(row.clone()))));
                    }
                }
            }
            Some(View::Document(doc)) => {
                ui.separator();
                ui.add(egui::Label::new(egui::RichText::new(doc.selected.title()).strong()).wrap());
                doc.selected.detail(ui);
                ui.weak("Static text · Scripts, links and external resources are disabled.");
                if doc.clipped {
                    ui.weak("Preview shortened to fit the desktop limit.");
                }
                if doc.pages.len() > 1 {
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(self.text_page > 0, egui::Button::new("Previous"))
                            .clicked()
                        {
                            self.text_page -= 1;
                        }
                        ui.weak(format!(
                            "Page {} of {}",
                            self.text_page + 1,
                            doc.pages.len()
                        ));
                        if ui
                            .add_enabled(
                                self.text_page + 1 < doc.pages.len(),
                                egui::Button::new("Next"),
                            )
                            .clicked()
                        {
                            self.text_page += 1;
                        }
                    });
                }
                if let Some(text) = doc.pages.get(self.text_page) {
                    ui.add(egui::Label::new(text).selectable(true).wrap());
                } else {
                    ui.weak("No static text to preview.");
                }
            }
            _ => {
                let error = reply
                    .and_then(|r| r.as_ref().err())
                    .copied()
                    .unwrap_or("Reading cancelled.");
                ui.colored_label(ui.visuals().error_fg_color, error);
                return next;
            }
        }
        ui.weak("Access is checked every 30 seconds while this view is open.");
        next
    }
}

#[cfg(test)]
mod tests;
