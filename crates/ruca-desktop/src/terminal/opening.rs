//! A terminal of a saved strip stands in its place at once, and a worker reads its session. All
//! that was done to its tab meanwhile stays. A key pressed in it waits for the session, so that
//! it neither gets lost nor goes elsewhere.

use super::{Attachment, Instant, Terminal, background, io, keyboard};
use eframe::egui::{self, Event, ImeEvent, Rect, Ui};
use ruca_sessions::{Store, Uuid};
use std::{path::Path, sync::mpsc};

pub(crate) enum Found {
    Here(Box<Terminal>),
    /// It is no session of this strip any more.
    Gone,
    Unreadable(io::Error),
}

/// Where the worker leaves a session for the terminal that stands for it.
pub(crate) struct Seat {
    pub id: Uuid,
    /// It showed its chat.
    pub chat: bool,
    pub found: mpsc::Sender<Found>,
}

pub(super) struct Opening {
    found: mpsc::Receiver<Found>,
    chat: bool,
    /// Why it does not come: an error, or none when it is gone.
    missing: Option<Option<io::Error>>,
    /// The worker ended without it: the next visit tries again.
    lost: bool,
}

/// Attaches to a session of a saved strip, with Orca's note when it was `restored`. One that ended
/// keeps its place with its output and the card to start it again.
pub(crate) fn reopen(
    sessions: &Store,
    id: Uuid,
    rows: usize,
    restored: bool,
    chat_in: Option<&Path>,
) -> io::Result<Terminal> {
    let mut terminal = Terminal::attach_with_scrollback(sessions.open(id)?, rows)?;
    if restored {
        terminal.note = Some(("--- session restored ---", Instant::now()));
        if let Some(workspace) = chat_in {
            // The terminal shows without it.
            let _ = terminal.show_chat(workspace);
        }
    }
    Ok(terminal)
}

impl Terminal {
    pub(crate) fn opening(id: Uuid, workspace: &Path, chat: bool) -> Self {
        let session = Attachment::unread(id, workspace);
        let mut terminal = Self::over(session, workspace.to_owned(), 0, "Shell".into());
        terminal.opening = Some(Opening {
            found: mpsc::channel().1,
            chat,
            missing: None,
            lost: false,
        });
        terminal
    }

    pub(crate) fn is_opening(&self) -> bool {
        self.opening.is_some()
    }

    /// A new place for the worker to leave its session in.
    pub(crate) fn seat(&mut self) -> Option<Seat> {
        let id = self.id();
        let opening = self.opening.as_mut()?;
        let (tx, rx) = mpsc::channel();
        opening.found = rx;
        opening.lost = false;
        Some(Seat {
            id,
            chat: opening.chat,
            found: tx,
        })
    }

    /// Whether it shows its chat, or will.
    pub(crate) fn keeps_chat(&self) -> bool {
        self.chat_visible() || self.opening.as_ref().is_some_and(|opening| opening.chat)
    }

    /// Why nothing will come here.
    pub(crate) fn missing(&mut self) -> Option<Option<io::Error>> {
        self.opening.as_mut()?.missing.take()
    }

    /// Takes in its session if that was read, or once it is with `wait`. Whether it is here.
    pub(crate) fn arrive(&mut self, wait: bool) -> bool {
        let Some(opening) = &mut self.opening else {
            return true;
        };
        let found = if wait {
            opening.found.recv().map_err(Into::into)
        } else {
            opening.found.try_recv()
        };
        match found {
            Ok(Found::Here(terminal)) => {
                let stood = std::mem::replace(self, *terminal);
                // The chat's field is another one than the terminal's.
                self.focus = stood.focus || stood.focused && stood.input_id() != self.input_id();
                self.name = stood.name;
                self.naming = stood.naming;
                self.expanded = stood.expanded;
                self.last_active = stood.last_active;
                self.focused = stood.focused;
                self.flash = stood.flash;
                self.find = stood.find;
                self.find_focus = stood.find_focus;
                self.find_case = stood.find_case;
                self.find_regex = stood.find_regex;
                return true;
            }
            Ok(Found::Gone) => opening.missing = Some(None),
            Ok(Found::Unreadable(e)) => opening.missing = Some(Some(e)),
            Err(mpsc::TryRecvError::Disconnected) => opening.lost = opening.missing.is_none(),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        false
    }

    /// Before it is drawn: something typed here has its session come first.
    pub(crate) fn come(&mut self, ctx: &egui::Context) {
        if self.is_opening() {
            let here = ctx.memory(|m| m.has_focus(self.input_id()));
            let typed = |event: &Event| {
                matches!(
                    event,
                    Event::Key { pressed: true, .. }
                        | Event::Text(_)
                        | Event::Paste(_)
                        | Event::Ime(ImeEvent::Preedit(_) | ImeEvent::Commit(_))
                )
            };
            if here && ctx.input(|i| i.events.iter().any(typed)) {
                self.arrive(true);
            }
        }
    }

    /// The empty terminal until then, which takes the keyboard as it will.
    pub(super) fn stand_in(&mut self, ui: &mut Ui) -> egui::Response {
        let (_, rect) = ui.allocate_space(ui.available_size());
        let response = ui.interact(rect, self.input_id(), egui::Sense::click_and_drag());
        ui.painter().rect_filled(rect, 0, background(ui.ctx()));
        if self.opening.as_ref().is_some_and(|opening| opening.lost) {
            let text = "This terminal could not be opened again. Open its workspace once more.";
            let ink = crate::theme::palette(ui.ctx()).muted_foreground;
            let at = rect.center();
            let font = egui::FontId::proportional(13.0);
            ui.painter()
                .text(at, egui::Align2::CENTER_CENTER, text, font, ink);
        }
        if response.clicked() || std::mem::take(&mut self.focus) {
            response.request_focus();
        }
        self.focused = response.has_focus();
        if self.focused {
            keyboard::ime::before_input(ui.ctx(), Some(response.id));
            self.hold_keys(ui, response.id);
            let cursor_rect = Rect::from_min_size(rect.min, egui::vec2(2.0, 16.0));
            ui.output_mut(|o| o.ime = Some(egui::output::IMEOutput { rect, cursor_rect }));
        }
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Terminal"));
        response
    }
}
