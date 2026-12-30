//! A second view of one live CLI: one that Continue in CLI started, or an agent that was
//! started by hand and says which conversation it has open. It never launches an agent,
//! replays a prompt or advances the chat queue when shown.
mod contact;
mod history;
use super::{Instant, Terminal, context, egui, io, paste, theme};
use crate::{chat::cli, controls, icons::Icon, split::Action};
use egui::{Align, Key, Layout, Modifiers, RichText, Ui};
use ruca_sessions::{
    TerminalChat, TypedLine,
    agent_report::{OPENCODE, Report, State},
    chat::{Provider, Turn},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const PAGE: u16 = 25;
/// How long after its last output an agent can still write to its history.
const JUST: std::time::Duration = std::time::Duration::from_secs(5);
const ASKS: &str = "The agent asked you something. Answer it in the terminal.";
const ELSEWHERE: &str = "The agent has another conversation open. Go back to this one with /resume in the terminal, then try again.";

pub(super) struct LinkedChat {
    /// The conversation of Ruca's that Continue in CLI opened here. An agent that was started by
    /// hand has only its own.
    source: Option<TerminalChat>,
    provider: Provider,
    thread: String,
    /// The folder of the terminal, and the same with its links resolved, as agents tell paths.
    folder: (PathBuf, PathBuf),
    visible: bool,
    turns: Arc<Vec<Turn>>,
    /// Reads the turns from the agent's own history.
    history: history::History,
    /// Local turns to restore when the owner stops following Codex hooks.
    local: Option<history::Shown>,
    /// A known mismatch must survive disabling the hook that reported it.
    needs_match: bool,
    /// The agent has said that this conversation is the one it has open, so that history is it.
    told: bool,
    /// The turns come from there, and not from what Ruca keeps of its own conversation.
    own: bool,
    /// They are not all of them.
    earlier: bool,
    works: bool,
    /// The agent asked something in the terminal.
    waits: bool,
    chat: cli::View,
    /// The last message, until it is known that an agent that was started by hand got it.
    sent: Option<String>,
    /// What to know before the next message, and whether it leads to the terminal.
    note: Option<(&'static str, bool)>,
    /// Nothing can be sent now, for that reason.
    blocked: bool,
    /// A session ID that may be one prompt behind, or a terminal whose
    /// worker owns the next input (an automation), can only be read here.
    read_only: bool,
    live: String,
    revision: Option<u64>,
    draft: String,
    /// A reviewed @ draft belongs to a specific hand-launched process and
    /// conversation. Managed conversations are already bound by `source`.
    recipient: Option<Report>,
    /// A second review binds both the new target and the exact text shown.
    reviewing: Option<(Report, String)>,
    composing: bool,
    /// The CLI owns these characters. Never clear or submit them from a
    /// different composer.
    terminal_input: bool,
    scroll: Option<f32>,
    error: Option<String>,
}

impl LinkedChat {
    pub(super) fn written(&self) -> bool {
        !self.draft.trim().is_empty()
    }

    pub(super) fn new(source: TerminalChat) -> Box<Self> {
        Self::of(Some(source), source.provider(), source.thread().to_string())
    }

    fn of(source: Option<TerminalChat>, provider: Provider, thread: String) -> Box<Self> {
        Box::new(Self {
            provider,
            thread,
            folder: Default::default(),
            visible: false,
            turns: Default::default(),
            history: Default::default(),
            local: None,
            needs_match: false,
            told: source.is_none(),
            source,
            own: false,
            earlier: false,
            works: false,
            waits: false,
            chat: Default::default(),
            sent: None,
            note: None,
            blocked: false,
            read_only: false,
            live: String::new(),
            revision: None,
            draft: String::new(),
            recipient: None,
            reviewing: None,
            composing: false,
            terminal_input: false,
            scroll: None,
            error: None,
        })
    }

    /// Preserve local input without copying any of the transcript, Find
    /// results, in-flight history reader or approval dialog to a new view.
    fn take_draft(&mut self, earlier: &mut Self) {
        self.draft = std::mem::take(&mut earlier.draft);
        self.sent = earlier.sent.take();
        self.recipient = earlier.recipient.take();
    }

    fn followed(&mut self, read: history::Shown) {
        if self.provider == Provider::Codex && self.source.is_some() && !self.own {
            // A new rollout may still contain only metadata. Once it has
            // taken over, even an empty rollback is authoritative.
            if read.turns.is_empty() && !self.turns.is_empty() {
                return;
            }
            self.local = Some(history::Shown {
                turns: std::mem::take(&mut self.turns),
                earlier: self.earlier,
            });
        }
        (self.turns, self.earlier, self.own) = (read.turns, read.earlier, true);
        self.chat.changed();
    }

    fn detached_input(&self) -> bool {
        self.source.is_none() && !self.told && (!self.draft.is_empty() || self.sent.is_some())
    }

    fn composer(&mut self, ui: &mut Ui, id: egui::Id, focus: bool, covered: bool) -> bool {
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
                && !covered
                && !self.blocked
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

    /// Why the turns are not those of the agent's own history, or may be out of date.
    fn shortfall(&self) -> Option<String> {
        if self.source.is_none() && !self.told {
            return Some("Conversation tracking is off. Copy your unsent draft here.".into());
        }
        if let Some(problem) = self.history.problem() {
            return Some(problem.to_owned());
        }
        if self.own || self.told {
            return None;
        }
        let agent = self.provider;
        let why = match agent {
            _ if self.note.is_some_and(|(note, _)| note == ELSEWHERE) => String::new(),
            // Only these two can say it of a conversation that Ruca opened.
            #[cfg(unix)]
            Provider::Claude | Provider::Copilot => format!(
                "{agent:?} has not said which conversation it has open, which takes “{}” in Settings. ",
                crate::agent_hooks::LABEL
            ),
            _ => format!("{agent:?} does not say which conversation it has open. "),
        };
        Some(format!(
            "{why}Here is what Ruca has of this one, and what the terminal shows."
        ))
    }

    /// Reports the file the user asks for.
    fn transcript(
        &mut self,
        ui: &mut Ui,
        id: egui::Id,
        place: cli::Place<'_>,
        cwd: &Path,
    ) -> Option<crate::chat::FileAction> {
        let shortfall = self.shortfall();
        let shown = cli::Shown {
            agent: self.provider,
            turns: &self.turns,
            chat: self.source.map(TerminalChat::chat),
            cwd,
            earlier: self.earlier,
            works: self.works,
            waits: self.waits,
        };
        let empty = self.turns.is_empty() && shortfall.is_none();
        let (own, waits, live) = (self.own, self.waits, &self.live);
        self.chat
            .show(ui, place, &shown, id, &mut self.scroll, |ui| {
                if empty {
                    controls::empty_state(
                        ui,
                        if own {
                            "No messages yet."
                        } else {
                            "Loading chat"
                        },
                    );
                }
                if let Some(why) = shortfall {
                    ui.weak(why);
                }
                // What only the terminal has is a click away. It is open where there is nothing
                // else to go by, or something to answer.
                let title = RichText::new("Live terminal output").small().strong();
                egui::CollapsingHeader::new(title)
                    .id_salt((id, "live", own, waits))
                    .default_open(!own || waits)
                    .show(ui, |ui| {
                        let live = egui::Label::new(RichText::new(live).monospace());
                        ui.add(live.wrap().selectable(true));
                    });
            })
    }
}

impl Terminal {
    /// Whether the message box of its chat view has something.
    pub(crate) fn unsent_message(&self) -> bool {
        self.linked_chat.as_ref().is_some_and(|view| view.written())
    }

    pub(crate) fn chat_source(&self) -> Option<TerminalChat> {
        self.linked_chat.as_ref().and_then(|view| view.source)
    }

    pub(crate) fn chat_visible(&self) -> bool {
        self.linked_chat.as_ref().is_some_and(|view| view.visible)
    }

    pub(crate) fn switch_action(&self) -> Option<(Icon, &'static str)> {
        if self.chat_visible() {
            Some((Icon::Terminal, "Continue in terminal"))
        } else if self
            .linked_chat
            .as_ref()
            .is_some_and(|view| view.detached_input())
            && self.told_chat().is_none()
        {
            Some((Icon::Chat, "Review unsent draft"))
        } else if !self.ended && (self.chat_source().is_some() || self.told_chat().is_some()) {
            Some((Icon::Chat, "Continue in chat"))
        } else {
            None
        }
    }

    pub(crate) fn verify_live_chat(&self, workspace: &Path) -> io::Result<()> {
        if self.cwd != ruca_workspace::reach::real(workspace)?
            || self.session.with(|session| session.info())?.state != ruca_sessions::State::Running
            || self.session.with(|session| session.terminal_chat())? != self.chat_source()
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
        let told = self.told_chat();
        let left = |source: TerminalChat| {
            told.is_some_and(|(_, told, _)| told.parse() != Ok(source.thread()))
        };
        if self.chat_source().is_some_and(left) {
            return Err(io::Error::other(ELSEWHERE));
        }
        Ok(())
    }

    pub(crate) fn show_chat(&mut self, workspace: &Path) -> io::Result<()> {
        if self.pasted.as_ref().is_some_and(|images| images.waiting()) {
            return Err(io::Error::other(
                "Wait for the image paste to finish before switching to chat.",
            ));
        }
        self.session.catch_up()?;
        self.poll();
        let Some(source) = self.chat_source() else {
            if self.told_chat().is_none()
                && let Some(view) = self
                    .linked_chat
                    .as_mut()
                    .filter(|view| view.detached_input())
            {
                view.visible = true;
                return Ok(());
            }
            return self.show_told_chat();
        };
        self.check_not_left()?;
        let view = self
            .linked_chat
            .as_mut()
            .ok_or_else(|| io::Error::other("No original conversation."))?;
        if self.cwd != ruca_workspace::reach::real(workspace)? || self.session.status()?.is_some() {
            return Err(io::Error::other(
                "This terminal is no longer running in this workspace.",
            ));
        }
        // One more than is shown, to know that there are more.
        let mut kept = self
            .session
            .with(|session| session.terminal_chat_history(source, None, PAGE + 1))?;
        if !view.own {
            view.earlier = kept.len() > usize::from(PAGE);
            kept.drain(..usize::from(view.earlier));
            view.turns = Arc::new(kept);
            view.chat.changed();
        }
        view.terminal_input = self
            .session
            .with(|session| session.terminal_chat_input_pending())?;
        view.revision = None;
        view.visible = true;
        self.keyboard.clear();
        self.preedit.clear();
        Ok(())
    }

    /// The same for an agent that was started by hand. The conversation stays the CLI's alone, and
    /// Ruca keeps no copy: the chat reads its history and types into its terminal.
    fn show_told_chat(&mut self) -> io::Result<()> {
        let (provider, thread, _) = self.told_chat().ok_or_else(|| {
            io::Error::other("No agent here says which conversation it has open.")
        })?;
        let view = self
            .linked_chat
            .get_or_insert_with(|| LinkedChat::of(None, provider, thread.clone()));
        if (view.provider, &view.thread) != (provider, &thread) {
            let mut next = LinkedChat::of(None, provider, thread);
            next.take_draft(view);
            *view = next;
        }
        view.error = None;
        view.read_only =
            !self.takes_messages || matches!(provider, Provider::Codex | Provider::Gemini);
        view.revision = None;
        view.visible = true;
        self.keyboard.clear();
        self.preedit.clear();
        Ok(())
    }

    /// Looks at the agent before its chat is drawn: what it does, what it keeps of the
    /// conversation, and what to know before the next message.
    fn look_at_agent(&mut self, ctx: &egui::Context) {
        let told = self.told_chat();
        let occupied = self.occupied();
        let waits = !self.ended && self.last_word() == Some(State::Waiting);
        // What it printed last can be before it writes the end of its answer to the file.
        let printed = self.session.output_at;
        let busy = !self.ended && printed.is_some_and(|at| at.elapsed() < JUST);
        let Some(view) = self.linked_chat.as_mut() else {
            return;
        };
        let here = told
            .as_ref()
            .is_some_and(|(agent, id, _)| (*agent, id) == (view.provider, &view.thread));
        let elsewhere = told.is_some() && !here;
        view.told |= here;
        view.works = here && occupied.is_some();
        view.waits = waits && !elsewhere;
        if view.told
            && let Some(read) =
                view.history
                    .follow(ctx, view.provider, &view.thread, view.works, busy)
        {
            view.followed(read);
        }
        if view.source.is_some() {
            if here {
                view.needs_match = false;
            }
            view.note = if view.needs_match {
                Some((
                    "Return to this session in the terminal and enable conversation tracking to confirm the destination before sending.",
                    true,
                ))
            } else if elsewhere {
                Some((ELSEWHERE, true))
            } else {
                // The hooks tell of no request that was turned down, unlike Codex.
                waits.then(|| (occupied.unwrap_or(ASKS), true))
            };
            // The first key or Enter of a message can allow what the agent asks for.
            view.blocked = view.waits || view.needs_match;
        }
    }

    /// The same for one that was started by hand: its report, when it can take a message, and
    /// otherwise why not.
    fn look_at_reader(&mut self) -> Option<Report> {
        let told = self.told_chat();
        let occupied = self.occupied();
        let line = self.session.with(|session| session.typed_line());
        let line = line.ok().flatten();
        let elsewhere = self.running_agent() == Some(OPENCODE);
        let view = self.linked_chat.as_mut()?;
        view.terminal_input = line == Some(TypedLine::Typed);
        if matches!(line, Some(TypedLine::Empty | TypedLine::Typed)) && view.sent.take().is_some() {
            // The agent has it. What is held back later is another window's.
            view.recipient = None;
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
        view.note = match &told {
            None if elsewhere => Some((
                "OpenCode has a menu or another page open. Go back to the terminal.",
                true,
            )),
            None => Some(("The agent has left. Go back to the terminal.", true)),
            Some((provider, thread, _)) if (*provider, thread) != (view.provider, &view.thread) => {
                Some((
                    "The agent has another conversation open. Go back to the terminal, and from there to the chat to see it.",
                    true,
                ))
            }
            Some(_) if view.read_only => Some((
                "Last reported conversation. Send messages in the terminal so the agent gets them in the right session.",
                true,
            )),
            Some(_) if line == Some(TypedLine::Sending) => Some(("Sending…", false)),
            Some(_) => occupied.map(|why| (why, view.waits)),
        };
        view.blocked = view.note.is_some();
        told.filter(|_| !view.blocked).map(|(.., report)| report)
    }

    /// Returns the terminal, and its chat view, to the newest output.
    pub(crate) fn show_latest(&mut self) {
        self.session.scroll(isize::MIN);
        if let Some(view) = self.linked_chat.as_mut() {
            view.chat.latest();
        }
    }

    pub(super) fn forget_reported_codex(&mut self) {
        let changed = self.check_not_left().is_err();
        let Some(previous) = self
            .linked_chat
            .as_mut()
            .filter(|view| view.provider == Provider::Codex && (view.told || changed))
        else {
            return;
        };
        // A managed CLI owns a durable Ruca link independent of the opt-in.
        // A hand-launched Codex loses its ID and history. In the unusual case
        // that an earlier CLI left a draft in this pane, retain only that input.
        let mut next = match previous.source {
            Some(source) => LinkedChat::new(source),
            None if !previous.draft.is_empty() || previous.sent.is_some() => {
                let mut local = LinkedChat::of(None, Provider::Codex, String::new());
                local.told = false;
                local.read_only = true;
                local
            }
            None => {
                self.linked_chat = None;
                return;
            }
        };
        if previous.source.is_some() {
            next.needs_match = changed
                || previous.needs_match
                || previous.note.is_some_and(|(why, _)| why == ELSEWHERE);
            next.blocked = next.needs_match || previous.waits;
            if let Some(local) = previous.local.take() {
                next.turns = local.turns;
                next.earlier = local.earlier;
            } else if !previous.own {
                next.turns = std::mem::take(&mut previous.turns);
                next.earlier = previous.earlier;
            }
        }
        next.visible = previous.visible;
        next.terminal_input = previous.terminal_input;
        next.composing = previous.composing;
        next.take_draft(previous);
        *previous = next;
    }

    pub(crate) fn hide_chat(&mut self) {
        if let Some(view) = self.linked_chat.as_mut() {
            view.visible = false;
            view.composing = false;
            view.reviewing = None;
        }
    }

    /// Opens Find in the pane's chat. Reports whether that is what the pane shows.
    pub(crate) fn find_in_chat(&mut self) -> bool {
        let view = self.linked_chat.as_mut().filter(|view| view.visible);
        view.map(|view| view.chat.open_find()).is_some()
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
            (Some(source), _) => session.with(|s| s.submit_terminal_chat(source, &body))?,
            (None, Some(agent)) => session.with(|s| s.submit_to_agent(&agent, &body))?,
            (None, None) => return Err(io::Error::other("The agent has left.")),
        }
        session.sent();
        Ok(())
    }

    /// Reports what was asked of the pane in it.
    pub(crate) fn draw_chat(
        &mut self,
        ui: &mut Ui,
        place: cli::Place<'_>,
    ) -> (egui::Response, Option<Action>) {
        let id = self.input_id();
        self.session.drawn(ui.ctx(), true);
        self.poll();
        if self.session.behind() {
            // As in the terminal: the rest goes on in the next frame.
            ui.ctx().request_repaint();
        }
        self.look(ui.ctx());
        let managed = self.chat_source().is_some();
        let current = self.check_not_left();
        self.look_at_agent(ui.ctx());
        let agent = if managed { None } else { self.look_at_reader() };
        let folder = self.reported_dir().unwrap_or_else(|| self.cwd.clone());
        let Some(view) = self.linked_chat.as_mut() else {
            let nothing = ui.allocate_response(ui.available_size(), egui::Sense::hover());
            return (nothing, None);
        };
        if view.folder.0 != folder {
            let real = ruca_workspace::reach::real(&folder);
            let real = real.map(|real| ruca_workspace::simplified_path(&real).to_owned());
            view.folder = (folder.clone(), real.unwrap_or(folder));
        }
        let cwd = view.folder.1.clone();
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
                    .with(|session| session.terminal_chat_input_pending())
                    .unwrap_or(true);
            }
        }
        let change = view.changed_recipient(agent.as_ref());
        // Review only retargets the draft. A separate Send is always needed.
        view.blocked |= change.is_some() || view.reviewing.is_some();
        let mut sent = String::new();
        let mut asked = None;
        let response = view
            .chat
            .frame(ui.ctx(), place)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.spacing_mut().item_spacing.y = 6.0;
                let pictures = view.source.map(TerminalChat::chat);
                let covered =
                    view.chat
                        .begin(ui, place, &view.turns, pictures, id, !self.ended);
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    if self.ended {
                        ui.label("The CLI has ended. Return to the terminal to view its exit status.");
                        if !view.draft.is_empty() {
                            ui.add(egui::Label::new(&view.draft).wrap().selectable(true));
                        }
                    } else if view.read_only {
                        if !view.draft.is_empty() {
                            ui.add(egui::Label::new(&view.draft).wrap().selectable(true));
                        }
                    } else if view.composer(ui, id, std::mem::take(&mut self.focus), covered) {
                        let sending = current.and_then(|()| {
                            Self::submit(&mut self.session, view.source, agent, &view.draft)
                        });
                        match sending {
                            Ok(()) => {
                                sent = std::mem::take(&mut view.draft);
                                view.sent = (!managed).then(|| sent.clone());
                                view.error = None;
                                view.chat.latest();
                            }
                            Err(error) => view.error = Some(error.to_string()),
                        }
                    }
                    view.review_recipient(ui, id, change);
                    if view.terminal_input && !self.ended {
                        ui.label("Finish or cancel the current terminal input before sending a chat message.");
                    }
                    if let Some((why, there)) = view.note.filter(|_| !self.ended) {
                        if there && ui.button("Continue in terminal").clicked() {
                            asked = Some(Action::SwitchChat);
                        }
                        if view.waits {
                            ui.colored_label(theme::palette(ui.ctx()).status_warning, why);
                        } else {
                            ui.label(why);
                        }
                    }
                    if let Some(error) = &view.error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    ui.separator();
                    let file = ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        view.transcript(ui, id, place, &cwd)
                    });
                    if let Some(file) = file.inner {
                        asked = Some(Action::File(file, cwd));
                    }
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
        (response, asked)
    }
}

#[cfg(test)]
mod tests;
