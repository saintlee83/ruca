//! A second view of one live CLI: one that Continue in CLI started, or an agent that was
//! started by hand and says which conversation it has open. It never launches an agent,
//! replays a prompt or advances the chat queue when shown.
mod history;
use super::{Instant, Terminal, context, egui, io, paste, request_terminal_repaint, theme};
use crate::{controls, icons::Icon};
use egui::{Align, Key, Layout, Modifiers, RichText, Ui};
use ruca_sessions::{
    TerminalChat, TypedLine,
    agent_report::{OPENCODE, Report},
    chat::Provider,
};
use std::path::Path;

const PAGE: u16 = 25;

struct Turn {
    prompt: String,
    answer: String,
    error: Option<String>,
}

pub(super) struct LinkedChat {
    /// The conversation of Ruca's that Continue in CLI opened here. An agent that was started by
    /// hand has only its own.
    source: Option<TerminalChat>,
    provider: Provider,
    thread: String,
    visible: bool,
    turns: Vec<Turn>,
    /// Reads the turns of an agent that was started by hand from its own history.
    history: history::History,
    /// The last message, until it is known that such an agent got it.
    sent: Option<String>,
    /// Why nothing can be sent now.
    busy: Option<&'static str>,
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
        Self::of(Some(source), source.provider(), source.thread().to_string())
    }

    fn of(source: Option<TerminalChat>, provider: Provider, thread: String) -> Box<Self> {
        Box::new(Self {
            source,
            provider,
            thread,
            visible: false,
            turns: vec![],
            history: Default::default(),
            sent: None,
            busy: None,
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
            let enabled = !ime
                && !stripped
                && !self.terminal_input
                && self.busy.is_none()
                && !self.draft.trim().is_empty();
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
            let provider = format!("{:?}", self.provider);
            if let Some(problem) = self.history.problem() {
                ui.label(problem);
            }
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
        self.linked_chat.as_ref().and_then(|view| view.source)
    }

    pub(crate) fn chat_visible(&self) -> bool {
        self.linked_chat.as_ref().is_some_and(|view| view.visible)
    }

    pub(crate) fn switch_action(&self) -> Option<(Icon, &'static str)> {
        if self.chat_visible() {
            Some((Icon::Terminal, "Continue in terminal"))
        } else if !self.ended
            && (self.chat_source().is_some() || self.takes_messages && self.told_chat().is_some())
        {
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
        let Some(source) = self.chat_source() else {
            return self.show_told_chat();
        };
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
            .terminal_chat_history(source, None, PAGE)?
            .into_iter()
            .map(|turn| Turn {
                prompt: turn.prompt,
                answer: turn.answer,
                error: turn.error,
            })
            .collect();
        view.terminal_input = self.session.session.terminal_chat_input_pending()?;
        view.revision = None;
        view.visible = true;
        self.keyboard.clear();
        self.preedit.clear();
        Ok(())
    }

    /// The same for an agent that was started by hand. The conversation stays the CLI's alone, and
    /// Ruca keeps no copy: the chat reads its history and types into its terminal.
    fn show_told_chat(&mut self) -> io::Result<()> {
        let (provider, thread, _) = self
            .told_chat()
            .filter(|_| self.takes_messages)
            .ok_or_else(|| {
                io::Error::other("No agent here says which conversation it has open.")
            })?;
        if let Some(why) = self.occupied() {
            return Err(io::Error::other(why));
        }
        let view = self
            .linked_chat
            .get_or_insert_with(|| LinkedChat::of(None, provider, thread.clone()));
        if (view.provider, &view.thread) != (provider, &thread) {
            let (draft, sent) = (std::mem::take(&mut view.draft), view.sent.take());
            *view = LinkedChat::of(None, provider, thread);
            (view.draft, view.sent) = (draft, sent);
        }
        view.error = None;
        view.revision = None;
        view.visible = true;
        self.keyboard.clear();
        self.preedit.clear();
        Ok(())
    }

    /// Looks at an agent that was started by hand before its chat is drawn: its report, when it
    /// can take a message, and otherwise why not.
    fn look_at_agent(&mut self, ctx: &egui::Context) -> Option<Report> {
        let told = self.told_chat();
        let occupied = self.occupied();
        let line = self.session.session.typed_line().ok().flatten();
        let elsewhere = self.running_agent() == Some(OPENCODE);
        let view = self.linked_chat.as_mut()?;
        view.history
            .follow(ctx, view.provider, &view.thread, &mut view.turns);
        view.terminal_input = line == Some(TypedLine::Typed);
        if matches!(line, Some(TypedLine::Empty | TypedLine::Typed)) {
            // The agent has it. What is held back later is another window's.
            view.sent = None;
        }
        if line == Some(TypedLine::Refused)
            && let Some(sent) = view.sent.take()
        {
            // Not lost, and before what was written since.
            let since = std::mem::replace(&mut view.draft, sent);
            if !since.is_empty() {
                view.draft.push('\n');
                view.draft.push_str(&since);
            }
            view.error = Some("Your message was not sent: the agent had just stopped reading this terminal or asked something. Look at the terminal, then send it again.".into());
        }
        view.busy = match &told {
            None if elsewhere => {
                Some("OpenCode has a menu or another page open. Go back to the terminal.")
            }
            None => Some("The agent has left. Go back to the terminal."),
            Some((provider, thread, _)) if (*provider, thread) != (view.provider, &view.thread) => {
                Some(
                    "The agent has another conversation open. Go back to the terminal, and from there to the chat to see it.",
                )
            }
            Some(_) if line == Some(TypedLine::Sending) => Some("Sending…"),
            Some(_) => occupied,
        };
        told.filter(|_| view.busy.is_none())
            .map(|(.., report)| report)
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
        source: Option<TerminalChat>,
        agent: Option<Report>,
        message: &str,
    ) -> io::Result<()> {
        // As in Orca, preserve ordinary short text. Long input can be
        // split across PTY reads and line breaks require paste framing.
        let framed = message.len() > 512
            || message.contains(['\r', '\n', '\t'])
            // Typed, a "!" at the start would make it a command for OpenCode's shell.
            || agent.as_ref().is_some_and(|agent| agent.agent == OPENCODE);
        if framed && !session.with_screen(|s| s.bracketed_paste()) {
            return Err(io::Error::other(
                "Switch to the terminal to enter long or multiline input without bracketed paste.",
            ));
        }
        let body = paste(message, framed);
        match (source, agent) {
            (Some(source), _) => session.session.submit_terminal_chat(source, &body)?,
            (None, Some(agent)) => session.session.submit_to_agent(&agent, &body)?,
            (None, None) => return Err(io::Error::other("The agent has left.")),
        }
        session.active_at = Instant::now();
        Ok(())
    }

    pub(crate) fn draw_chat(&mut self, ui: &mut Ui) -> egui::Response {
        let id = self.input_id();
        self.poll();
        self.look(ui.ctx());
        let managed = self.chat_source().is_some();
        let current = self.check_not_left();
        let agent = if managed {
            None
        } else {
            self.look_at_agent(ui.ctx())
        };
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
            if managed {
                view.terminal_input = self
                    .session
                    .session
                    .terminal_chat_input_pending()
                    .unwrap_or(true);
            }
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
                            Self::submit(&mut self.session, view.source, agent, &view.draft)
                        });
                        match sending {
                            Ok(()) => {
                                sent = std::mem::take(&mut view.draft);
                                view.sent = (!managed).then(|| sent.clone());
                                view.error = None;
                                view.scroll = None;
                            }
                            Err(error) => view.error = Some(error.to_string()),
                        }
                    }
                    if view.terminal_input && !self.ended {
                        ui.label("Finish or cancel the current terminal input before sending a chat message.");
                    }
                    if let Some(why) = view.busy.filter(|_| !self.ended) {
                        ui.label(why);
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
            self.feel.sent = true;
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
