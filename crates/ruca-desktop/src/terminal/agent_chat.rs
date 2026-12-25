//! A second view of one live, managed CLI. It never launches an agent,
//! replays a prompt or advances the chat queue when shown.
use super::{Instant, Terminal, context, egui, io, paste, request_terminal_repaint, theme};
use crate::{controls, icons::Icon};
use egui::{Align, Key, Layout, Modifiers, RichText, Ui};
use ruca_sessions::{TerminalChat, chat::Turn};
use std::path::Path;

const PAGE: u16 = 25;

pub(super) struct LinkedChat {
    source: TerminalChat,
    visible: bool,
    turns: Vec<Turn>,
    live: String,
    revision: Option<u64>,
    draft: String,
    composing: bool,
    /// The CLI owns these characters. Never clear or submit them from a
    /// different composer.
    terminal_input: bool,
    scroll: Option<f32>,
    error: Option<String>,
}

impl LinkedChat {
    pub(super) fn new(source: TerminalChat) -> Box<Self> {
        Box::new(Self {
            source,
            visible: false,
            turns: vec![],
            live: String::new(),
            revision: None,
            draft: String::new(),
            composing: false,
            terminal_input: false,
            scroll: None,
            error: None,
        })
    }

    fn composer(&mut self, ui: &mut Ui, id: egui::Id, focus: bool) -> bool {
        if focus {
            ui.memory_mut(|m| m.request_focus(id));
        }
        let owns = ui.memory(|m| m.has_focus(id));
        if owns {
            super::keyboard::ime::before_input(ui.ctx(), None);
        }
        let ime = controls::ime_navigation(ui, &mut self.composing, owns);
        let enter = owns
            && !ime
            && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter));
        let mut send = false;
        ui.horizontal(|ui| {
            let field = ui.add_sized(
                [(ui.available_width() - 70.0).max(32.0), 48.0],
                egui::TextEdit::multiline(&mut self.draft)
                    .id(id)
                    .desired_rows(2)
                    .return_key(Some(egui::KeyboardShortcut::new(
                        Modifiers::SHIFT,
                        Key::Enter,
                    )))
                    .hint_text("Message the running CLI…"),
            );
            controls::keep_ime_focus(&field, self.composing);
            let mut stripped = false;
            if field.changed()
                && !ime
                && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))))
            {
                let (clean, removed) = crate::chat::hidden::strip(&self.draft, None, None);
                if let Some(removed) = removed {
                    self.draft = clean;
                    self.error = Some(removed.notice());
                    stripped = true;
                }
            }
            let enabled =
                !ime && !stripped && !self.terminal_input && !self.draft.trim().is_empty();
            let clicked = controls::primary_button(ui, enabled, "Send")
                .on_hover_text("Send to this terminal's running agent")
                .clicked();
            send = enabled && (enter || clicked);
            if send {
                field.request_focus();
            }
        });
        send
    }

    fn transcript(&mut self, ui: &mut Ui, id: egui::Id) {
        let mut area = egui::ScrollArea::vertical()
            .id_salt(id.with("transcript"))
            .auto_shrink([false, false])
            .stick_to_bottom(true);
        if let Some(offset) = self.scroll {
            area = area.vertical_scroll_offset(offset);
        }
        let out = area.show(ui, |ui| {
            ui.set_width(ui.available_width());
            let provider = format!("{:?}", self.source.provider());
            for turn in &self.turns {
                ui.label(RichText::new("You").small().strong());
                let prompt = ruca_sessions::chat::mentions::shown(&turn.prompt);
                ui.add(egui::Label::new(&*prompt).wrap().selectable(true));
                ui.label(RichText::new(&provider).small().strong());
                ui.add(egui::Label::new(&turn.answer).wrap().selectable(true));
                if let Some(error) = &turn.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.add_space(8.0);
            }
            ui.separator();
            ui.label(RichText::new("Live terminal output").small().strong());
            ui.add(
                egui::Label::new(RichText::new(&self.live).monospace())
                    .wrap()
                    .selectable(true),
            );
        });
        let offset = out.state.offset.y;
        self.scroll =
            (offset + out.inner_rect.height() + 1.0 < out.content_size.y).then_some(offset);
    }
}

impl Terminal {
    pub(crate) fn chat_source(&self) -> Option<TerminalChat> {
        self.linked_chat.as_ref().map(|view| view.source)
    }

    pub(crate) fn chat_visible(&self) -> bool {
        self.linked_chat.as_ref().is_some_and(|view| view.visible)
    }

    pub(crate) fn switch_action(&self) -> Option<(Icon, &'static str)> {
        if self.chat_visible() {
            Some((Icon::Terminal, "Continue in terminal"))
        } else if !self.ended && self.linked_chat.is_some() {
            Some((Icon::Chat, "Continue in chat"))
        } else {
            None
        }
    }

    pub(crate) fn verify_live_chat(&self, workspace: &Path) -> io::Result<()> {
        if self.cwd != workspace.canonicalize()?
            || self.session.session.info()?.state != ruca_sessions::State::Running
            || self.session.session.terminal_chat()? != self.chat_source()
        {
            return Err(io::Error::other(
                "The conversation is no longer connected to this terminal.",
            ));
        }
        Ok(())
    }

    /// The agent can go to another conversation than the one this chat shows, with `/clear` or
    /// `/resume`. A message sent from here would end up there. Call it right after `poll`, as
    /// the title follows that report only once a second.
    fn check_not_left(&self) -> io::Result<()> {
        let told = self.told_conversation();
        let left = |source: TerminalChat| told.is_some_and(|told| told != source.thread());
        if self.chat_source().is_some_and(left) {
            return Err(io::Error::other(
                "The agent has another conversation open. Go back to this one with /resume in the terminal, then try again.",
            ));
        }
        Ok(())
    }

    pub(crate) fn show_chat(&mut self, workspace: &Path) -> io::Result<()> {
        if self.pasted.as_ref().is_some_and(|images| images.waiting()) {
            return Err(io::Error::other(
                "Wait for the image paste to finish before switching to chat.",
            ));
        }
        self.poll();
        self.check_not_left()?;
        let view = self
            .linked_chat
            .as_mut()
            .ok_or_else(|| io::Error::other("No original conversation."))?;
        if self.cwd != workspace.canonicalize()? || self.session.status()?.is_some() {
            return Err(io::Error::other(
                "This terminal is no longer running in this workspace.",
            ));
        }
        view.turns = self
            .session
            .session
            .terminal_chat_history(view.source, None, PAGE)?;
        view.terminal_input = self.session.session.terminal_chat_input_pending()?;
        view.revision = None;
        view.visible = true;
        self.keyboard.clear();
        self.preedit.clear();
        Ok(())
    }

    /// Returns the terminal, and its chat view, to the newest output.
    pub(crate) fn show_latest(&mut self) {
        self.session.scroll(isize::MIN);
        if let Some(view) = self.linked_chat.as_mut() {
            view.scroll = Some(f32::MAX);
        }
    }

    pub(crate) fn hide_chat(&mut self) {
        if let Some(view) = self.linked_chat.as_mut() {
            view.visible = false;
            view.composing = false;
        }
    }

    fn submit(
        session: &mut super::Attachment,
        source: TerminalChat,
        message: &str,
    ) -> io::Result<()> {
        // As in Orca, preserve ordinary short text. Long input can be
        // split across PTY reads and line breaks require paste framing.
        let framed = message.len() > 512 || message.contains(['\r', '\n', '\t']);
        if framed && !session.with_screen(|s| s.bracketed_paste()) {
            return Err(io::Error::other(
                "Switch to the terminal to enter long or multiline input without bracketed paste.",
            ));
        }
        session
            .session
            .submit_terminal_chat(source, &paste(message, framed))?;
        session.active_at = Instant::now();
        Ok(())
    }

    pub(crate) fn draw_chat(&mut self, ui: &mut Ui) -> egui::Response {
        let id = self.input_id();
        self.poll();
        self.unseen = false;
        self.shown_at = Some(Instant::now());
        let current = self.check_not_left();
        let Some(view) = self.linked_chat.as_mut() else {
            return ui.allocate_response(ui.available_size(), egui::Sense::hover());
        };
        if view.revision != Some(self.session.screen_revision()) {
            view.live = self
                .session
                .with_screen(context::transcript)
                .unwrap_or_default();
            view.revision = Some(self.session.screen_revision());
        }
        if !self.ended {
            // A different client can start or finish typing while the
            // composer is visible. Admission rechecks under the FIFO lock.
            view.terminal_input = self
                .session
                .session
                .terminal_chat_input_pending()
                .unwrap_or(true);
            request_terminal_repaint(ui.ctx(), self.session.active_at.elapsed());
        }
        let mut sent = String::new();
        let response = egui::Frame::new()
            .fill(theme::palette(ui.ctx()).background)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    if self.ended {
                        ui.label("The CLI has ended. Return to the terminal to view its exit status.");
                        if !view.draft.is_empty() {
                            ui.add(egui::Label::new(&view.draft).wrap().selectable(true));
                        }
                    } else if view.composer(ui, id, std::mem::take(&mut self.focus)) {
                        let sending = current.and_then(|()| {
                            Self::submit(&mut self.session, view.source, &view.draft)
                        });
                        match sending {
                            Ok(()) => {
                                sent = std::mem::take(&mut view.draft);
                                view.error = None;
                                view.scroll = None;
                            }
                            Err(error) => view.error = Some(error.to_string()),
                        }
                    }
                    if view.terminal_input && !self.ended {
                        ui.label("Finish or cancel the current terminal input before sending a chat message.");
                    }
                    if let Some(error) = &view.error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    ui.separator();
                    ui.with_layout(Layout::top_down(Align::Min), |ui| view.transcript(ui, id));
                });
            })
            .response;
        if !sent.is_empty() {
            let mut message = super::paste(&sent, true);
            message.push(b'\r');
            self.note_input(&message);
        }
        self.focused = ui.memory(|m| m.has_focus(id));
        if self.focused {
            self.rung = false;
            self.attention = false;
        }
        response
    }
}

#[cfg(test)]
mod tests;
