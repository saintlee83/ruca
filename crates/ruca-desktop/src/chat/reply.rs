//! Live reply selections stay with their chat in this window. Once sent,
//! the prompt itself carries the quote, just like a saved queue entry.

use super::{
    Provider, Queued, Uuid, controls, documents::Destination, drafts::Slot, icons, queue::Action,
    theme,
};
use crate::{icons::Icon, skills::offers::Offer};
use eframe::egui::{self, Align, Layout, RichText, Ui};
use ruca_sessions::chat::{
    files,
    mentions::{Mention, notes},
    reply::Quote,
};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

mod edit;

/// Keep Orca's provider command tokens and the agent's own commands and skills at the start
/// of the prompt. A path such as /src/app.rs is still ordinary message text.
pub(super) fn command(provider: Provider, text: &str, offers: &[Offer]) -> bool {
    let Some(name) = text
        .split_whitespace()
        .next()
        .and_then(|t| t.strip_prefix('/'))
    else {
        return false;
    };
    let builtins = match provider {
        Provider::Claude => "clear compact init review context usage status config help",
        Provider::Codex => {
            "model ide permissions keymap vim experimental approve memories skills import hooks review rename new archive delete resume fork app init compact plan goal agent side copy raw diff mention status usage title statusline theme pets mcp plugins logout exit feedback ps stop clear personality subagents"
        }
        Provider::OpenCode => {
            "clear models agents sessions resume skills mcps connect status themes diff editor debug help fork rename timeline export"
        }
        Provider::Gemini => "clear help",
        Provider::Copilot => "compact",
        Provider::Unsupported => "",
    };
    let offered = |offer: &Offer| offer.is_command() && offer.name == name;
    builtins.split_whitespace().any(|cmd| cmd == name) || offers.iter().any(offered)
}

struct Target {
    token: Uuid,
    chat: Uuid,
    turn: u64,
    quote: Quote,
}

#[derive(Default)]
pub(super) struct Replies {
    // Keep up to 30 recent draft selections for this chat pane.
    targets: VecDeque<Target>,
    pub focus: bool,
    landing: Option<Landing>,
}

struct Landing {
    turn: u64,
    agent: bool,
    started: Option<Instant>,
}

impl Replies {
    fn current(&self, chat: Option<Uuid>) -> Option<&Target> {
        self.targets.iter().find(|t| Some(t.chat) == chat)
    }

    pub fn selected(&self, chat: Option<Uuid>) -> bool {
        self.current(chat).is_some()
    }

    pub fn select(&mut self, chat: Uuid, turn: u64, quote: Quote) {
        self.targets.retain(|t| t.chat != chat);
        self.targets.push_front(Target {
            token: Uuid::new_v4(),
            chat,
            turn,
            quote,
        });
        self.targets.truncate(30);
        self.focus = true;
        self.landing = None;
    }

    /// Drops a quote of a turn that went, from `turn` on.
    pub fn forget(&mut self, chat: Uuid, turn: u64) {
        self.targets.retain(|t| t.chat != chat || t.turn < turn);
    }

    pub fn leave(&mut self) {
        self.focus = false;
        self.landing = None;
    }

    pub fn cancel(&mut self, chat: Option<Uuid>) -> bool {
        let Some(token) = self.current(chat).map(|t| t.token) else {
            return false;
        };
        self.sent(Some(token));
        self.landing = None;
        self.focus = true;
        true
    }

    /// Capture one selection, so a later Reply click survives this send.
    /// `attached` says the message has pictures or files, which can be all of the reply.
    pub fn compose(
        &self,
        chat: Option<Uuid>,
        body: &str,
        attached: bool,
    ) -> (String, Option<Uuid>) {
        match self.current(chat) {
            Some(target) if attached || !body.trim().is_empty() => {
                (target.quote.wrap(body), Some(target.token))
            }
            _ => (body.to_owned(), None),
        }
    }

    pub fn sent(&mut self, token: Option<Uuid>) {
        if let Some(token) = token {
            self.targets.retain(|t| t.token != token);
        }
    }

    /// Show the live composer strip. A queued edit has its own strip below.
    pub fn composer(&mut self, ui: &mut Ui, chat: Option<Uuid>) -> Option<u64> {
        let target = self.current(chat)?;
        match strip(ui, &target.quote, true) {
            Strip::Cancel => {
                self.cancel(chat);
            }
            Strip::Jump => {
                let turn = target.turn;
                self.landing = Some(Landing {
                    turn,
                    agent: target.quote.agent().is_some(),
                    started: None,
                });
                self.focus = true;
                return Some(turn);
            }
            Strip::None => {}
        }
        None
    }

    pub fn jumping(&self) -> bool {
        self.landing.as_ref().is_some_and(|l| l.started.is_none())
    }

    pub fn reveal(&mut self, ui: &Ui, turn: u64, agent: bool, rect: egui::Rect) {
        let Some(target) = &mut self.landing else {
            return;
        };
        if target.turn != turn || target.agent != agent {
            return;
        }
        let start = target.started.get_or_insert_with(|| {
            ui.scroll_to_rect(
                egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 20.0)),
                Some(Align::TOP),
            );
            Instant::now()
        });
        let remaining = Duration::from_millis(1500).saturating_sub(start.elapsed());
        if remaining.is_zero() {
            self.landing = None;
        } else {
            ui.painter().rect_stroke(
                rect.expand(3.0),
                6.0,
                (1.5, theme::palette(ui.ctx()).ring),
                egui::StrokeKind::Outside,
            );
            ui.ctx().request_repaint_after(remaining);
        }
    }
}

fn label(quote: &Quote, sent: bool) -> String {
    let verb = if sent { "Replied to" } else { "Replying to" };
    format!("{verb} {}", quote.agent().unwrap_or("your message"))
}

fn snippet(quote: &Quote) -> &str {
    quote
        .excerpt()
        .lines()
        .find(|s| !s.trim().is_empty())
        .unwrap_or_default()
}

/// The compact line for a sent or queued message keeps the full quote on hover.
pub(super) fn summary(ui: &mut Ui, quote: &Quote) {
    let ink = ui.visuals().weak_text_color();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.add(icons::widget(Icon::Reply, 12.0, ink));
        let line = format!("{} · {}", label(quote, true), snippet(quote));
        ui.add(egui::Label::new(RichText::new(line).size(11.5).color(ink)).truncate())
            .on_hover_text(quote.excerpt());
    });
}

enum Strip {
    None,
    Cancel,
    Jump,
}

fn strip(ui: &mut Ui, quote: &Quote, live: bool) -> Strip {
    let ink = super::appearance::palette(ui);
    let mut action = Strip::None;
    egui::Frame::new()
        .fill(ink.wash(0.06))
        .corner_radius(7)
        .show(ui, |ui| {
            controls::strip(ui, 28.0, 6.0, |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                // Reserve the actions first so Cancel stays reachable in a split pane.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let name = if live {
                        "Cancel reply"
                    } else {
                        "Cancel queued reply"
                    };
                    if controls::small_icon_button(ui, Icon::Close, name).clicked() {
                        action = Strip::Cancel;
                    }
                    if live
                        && controls::small_icon_button(
                            ui,
                            Icon::ExternalLink,
                            "Show the original message",
                        )
                        .clicked()
                    {
                        action = Strip::Jump;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(icons::widget(Icon::Reply, 14.0, ink.muted_foreground));
                        ui.add(
                            egui::Label::new(
                                RichText::new(label(quote, false)).size(12.0).strong(),
                            )
                            .truncate(),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(snippet(quote))
                                    .size(12.0)
                                    .color(ink.muted_foreground),
                            )
                            .truncate(),
                        )
                        .on_hover_text(quote.excerpt());
                    });
                });
            });
        });
    action
}

/// Keep a queued reply separate from the main composer. Never apply edits to
/// a different row if a send, removal or remote edit moves the list.
pub(super) struct Edit {
    pub id: Uuid,
    pub revision: u32,
    pub lease: Option<super::queue::Lease>,
    words: String,
    quote: Option<Quote>,
    mentions: Vec<Mention>,
    files: Vec<files::Attached>,
    images: Vec<Uuid>,
    /// The words it began with, and how many files and pictures.
    was: (String, usize, usize),
    more: edit::More,
    /// Keeps the words as a draft of their own.
    pub slot: Slot,
    pub markdown: bool,
}
impl Edit {
    pub fn new(queued: &Queued) -> Self {
        let (text, mentions) = super::split_mentions(&queued.prompt);
        let (quote, text) = Quote::split(text);
        let files = files::split(&queued.prompt).1;
        let images = queued.image_attachments.clone();
        // Nobody typed the words that stand for them, and they are there again if it is saved so.
        let alone = text == super::pictures::alone(images.len());
        let text = if alone { "" } else { text };
        Self {
            id: queued.id,
            revision: queued.revision,
            lease: None,
            words: text.to_owned(),
            quote,
            mentions,
            was: (text.to_owned(), files.len(), images.len()),
            files,
            images,
            more: Default::default(),
            slot: Default::default(),
            markdown: true,
        }
    }

    pub fn show(&mut self, ui: &mut Ui, to: Option<Destination<'_>>) -> Option<Action> {
        let top = ui.cursor().min;
        if let Some(quote) = &self.quote
            && matches!(strip(ui, quote, false), Strip::Cancel)
        {
            self.quote = None;
        }
        let id = ui.id().with(("queued-draft", self.id));
        let ime = super::composer::composing(ui, id);
        let editable = !self.saving();
        let to = self.place(to);
        self.attached(ui, id, to, editable, ime);
        super::composer::show(
            ui,
            id,
            &mut self.words,
            editable,
            super::composer::Field::QueueEdit,
            ime,
            self.markdown,
        );
        self.slot.edited(ui, id, &self.words);
        self.slot.status(ui, false);
        let buttons = ui.horizontal(|ui| {
            self.buttons(ui, id, to, editable);
            let save = egui::Button::new("Save").small();
            if ui.add_enabled(self.ready(), save).clicked() {
                return self.save(ui.ctx(), to);
            }
            let cancel = egui::Button::new("Cancel").small();
            let cancel = ui.add_enabled(editable, cancel).clicked();
            cancel.then_some(Action::Cancel)
        });
        // The message box takes nothing meanwhile.
        if let Some(to) = to.filter(|_| editable) {
            let area = egui::Rect::from_min_max(top, ui.min_rect().max);
            crate::workbench::file_drop::composer(ui, area, to.workspace.cwd, id, to.id);
        }
        buttons.inner
    }

    /// Its words with the quote, and the lines on what they mention.
    fn text(&self) -> (String, String) {
        let mut mentions = self.mentions.clone();
        mentions.retain(|mention| self.words.contains(&mention.token()));
        let text = match &self.quote {
            Some(quote) => quote.wrap(&self.words),
            None => self.words.clone(),
        };
        (text, notes(&mentions))
    }

    pub fn message(&self) -> String {
        let (text, notes) = self.text();
        self.says(text) + &notes + &files::notes(&self.files)
    }
}

/// The same Reply entry on prompts and agent responses. Open the popup
/// manually so text selection and ordinary link clicks still reach the body.
pub(super) fn menu(
    ui: &mut Ui,
    response: &egui::Response,
    text: &str,
    enabled: bool,
    message: Option<&super::message::Message>,
    files: Option<crate::terminal::LinkWorkspace<'_>>,
    rewind: Option<(bool, &mut bool)>,
) -> (bool, bool) {
    let mut reply = false;
    let mut find = false;
    let asked =
        ui.input(|i| i.pointer.secondary_clicked()) && ui.rect_contains_pointer(response.rect);
    // The same turn can be visible in both the workspace chat and a
    // dedicated conversation. Keep popup state with the invoking widget.
    let target_id = response.id.with("reply-target");
    if asked && let Some(message) = message {
        message.set_menu(ui, target_id);
    }
    let popup = egui::Popup::menu(response)
        .open_memory(asked.then_some(egui::SetOpenCommand::Bool(true)))
        .at_pointer_fixed()
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            super::selection::rows(ui);
            if let Some(message) = message {
                message.menu(ui, target_id, files);
            }
            if enabled && controls::menu_item(ui, Icon::Reply, "Reply").clicked() {
                reply = true;
                ui.close();
            }
            if ui.button("Copy message").clicked() {
                crate::toast::copy(ui.ctx(), text.to_owned(), "message");
                ui.close();
            }
            if ui.button("Find in chat").clicked() {
                find = true;
                ui.close();
            }
            if let Some((idle, asked)) = rewind {
                let button = ui
                    .add_enabled(idle, egui::Button::new("Rewind to here"))
                    .on_disabled_hover_text("Available when chat is idle");
                if button.clicked() {
                    *asked = true;
                    ui.close();
                }
            }
        });
    if popup.as_ref().is_none_or(|p| p.response.should_close())
        && let Some(message) = message
    {
        message.clear_menu(ui, target_id);
    }
    (reply, find)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{Chat, Provider, Store, Turn};
    use egui_kittest::{Harness, kittest::Queryable};
    use std::io;

    fn turn() -> Turn {
        Turn {
            number: 42,
            session: Uuid::new_v4(),
            state: "completed".into(),
            prompt: "Original prompt".into(),
            image_attachments: vec![],
            answer: "## Agent reply\n\n- Second line".into(),
            error: None,
            created_ms: 0,
            steps: vec![],
            finished_ms: None,
            context_cleared: false,
        }
    }

    fn setup(root: &std::path::Path) -> io::Result<(Store, Harness<'static, Chat>)> {
        let sessions = Store::at(root)?;
        let id = sessions.chats()?.create(root, Provider::Codex)?;
        let mut chat = Chat::of(id);
        chat.load(&sessions, root)?;
        chat.turns.push(turn());
        let cwd = root.to_owned();
        let store = sessions.clone();
        let mut width = "comfortable".to_owned();
        let mut h = Harness::builder()
            .with_size(egui::vec2(850.0, 680.0))
            .build_ui_state(
                move |ui, chat: &mut Chat| {
                    // This fixture represents a delivered transcript without
                    // starting a provider. Queue reads/writes use the real store.
                    chat.updated = Some(Instant::now());
                    chat.show(ui, &store, &cwd, &mut width, None);
                },
                chat,
            );
        h.run_steps(3);
        Ok((sessions, h))
    }

    #[test]
    fn reply_actions_focus_the_draft_and_escape_or_cancel_leave_the_words() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (_, mut h) = setup(root.path())?;
        h.get_by_label("Reply to Codex").click();
        h.run_steps(3);
        h.get_by_label("Replying to Codex");
        h.get_by_label("Show the original message").click();
        h.run_steps(3);
        assert!(
            h.state()
                .replies
                .landing
                .as_ref()
                .is_some_and(|l| l.agent && l.started.is_some())
        );
        h.input_mut().events.push(egui::Event::Text("Why?".into()));
        h.run_steps(2);
        assert_eq!(h.state().composer(), "Why?");
        let prompt = h
            .state()
            .replies
            .compose(h.state().current, h.state().composer(), false)
            .0;
        assert_eq!(
            prompt,
            "> Replying to the earlier message from Codex:\n> Agent reply\n>\n> Second line\n\nWhy?"
        );
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.query_by_label("Cancel reply").is_none());
        h.get_by_label("Original prompt").click_secondary();
        h.run_steps(3);
        h.get_by_label("Reply").click();
        h.run_steps(4);
        h.get_by_label("Replying to your message");
        h.get_by_label("Cancel reply").click();
        h.run_steps(3);
        assert_eq!(h.state().composer(), "Why?");
        assert!(!h.state().replies.selected(h.state().current));
        Ok(())
    }

    #[test]
    fn queued_reply_is_saved_once_and_edited_separately_from_the_main_reply() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (store, mut h) = setup(root.path())?;
        let id = h.state().current.unwrap();
        h.state_mut().turns[0].state = "running".into();
        h.run_steps(2);
        assert!(h.query_by_label("Reply to Codex").is_none());
        h.get_by_label("Reply to your message").click();
        h.run_steps(4);
        h.input_mut()
            .events
            .push(egui::Event::Text("Update".into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
        let saved = store.chats()?.queue_list(id)?;
        assert_eq!(
            saved[0].prompt,
            "> Replying to my earlier message:\n> Original prompt\n\nUpdate"
        );
        assert!(h.state().composer().is_empty());
        h.get_by_label("Replied to your message · Original prompt");
        assert!(h.query_by_label("Cancel reply").is_none());
        h.get_by_label("Reply to your message").click();
        h.run_steps(3);
        h.get_by_label("Edit message").click();
        h.run_steps(3);
        assert_eq!(h.state().editing.as_ref().unwrap().words, "Update");
        // Typing beside it goes into no other message.
        h.ctx.memory_mut(|m| {
            if let Some(focused) = m.focused() {
                m.surrender_focus(focused);
            }
        });
        h.run_steps(2);
        let typed = h.state().composer().to_owned();
        h.input_mut().events.push(egui::Event::Text("x".into()));
        h.run_steps(3);
        assert_eq!(h.state().composer(), typed);
        h.get_by_label("Cancel queued reply").click();
        h.run_steps(4);
        assert!(h.state().editing.as_ref().unwrap().quote.is_none());
        h.get_by_label("Save").click();
        h.run_steps(4);
        assert!(h.state().editing.is_none());
        assert_eq!(h.state().error, None);
        assert_eq!(store.chats()?.queue_list(id)?[0].prompt, "Update");
        assert!(h.state().replies.selected(Some(id)));
        h.get_by_label("Cancel reply");
        Ok(())
    }

    #[test]
    fn a_late_send_cannot_consume_a_newer_reply_or_another_conversation() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::at(root.path())?;
        let chats = store.chats()?;
        let a = chats.create(root.path(), Provider::Codex)?;
        let b = chats.create(root.path(), Provider::Claude)?;
        let mut chat = Chat::default();
        chat.open(a);
        chat.turns.push(turn());
        chat.pick_reply(42, Some(Provider::Codex));
        chat.prompt = "first".into();
        let (text, original) = chat.replies.compose(Some(a), &chat.prompt, false);
        assert!(text.contains("from Codex:"));
        chat.pick_reply(42, None);
        chat.open(b);
        assert!(chat.prompt.is_empty());
        assert_eq!(
            chat.replies.compose(Some(b), "second", false),
            ("second".into(), None)
        );
        chat.turns.push(turn());
        chat.pick_reply(42, Some(Provider::Claude));
        chat.replies.sent(original);
        chat.open(a);
        assert_eq!(chat.prompt, "first");
        assert!(
            chat.replies
                .current(Some(a))
                .unwrap()
                .quote
                .agent()
                .is_none()
        );
        assert_eq!(
            chat.replies.current(Some(b)).unwrap().quote.agent(),
            Some("Claude")
        );
        chat.prompt = "x".repeat(128 * 1024);
        assert!(chat.enqueue(&store, None).is_err());
        assert_eq!(chat.prompt.len(), 128 * 1024);
        assert!(chat.replies.selected(Some(a)));
        assert!(chats.queue_list(a)?.is_empty());
        chat.replies.cancel(Some(a));
        assert!(chat.replies.selected(Some(b)));
        Ok(())
    }

    #[test]
    fn text_added_while_a_message_is_sent_stays_in_the_draft() -> io::Result<()> {
        use crate::chat::{Job, Pending};
        let root = tempfile::tempdir()?;
        let (_, mut h) = setup(root.path())?;
        let chat = h.state().current.unwrap();
        // The other time the pane shows another chat by the end.
        for away in [false, true] {
            h.state_mut().prompt = "sent".into();
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            h.state_mut().pending = Some(Pending {
                conversation: Some(chat),
                typed: Some("sent".into()),
                reply: None,
                request: Job::start(&h.ctx, move || {
                    rx.recv().map_err(io::Error::other)?;
                    Ok(chat)
                }),
            });
            h.run_steps(1);
            h.state_mut().add_to_composer("    from a terminal\n");
            if away {
                h.state_mut().open(Uuid::new_v4());
            }
            tx.send(()).unwrap();
            let until = std::time::Instant::now() + Duration::from_secs(10);
            while h.state().pending.is_some() {
                assert!(std::time::Instant::now() < until);
                std::thread::sleep(Duration::from_millis(10));
                h.run_steps(1);
            }
            if away {
                h.state_mut().open(chat);
            }
            assert_eq!(h.state().composer(), "    from a terminal\n", "{away}");
        }
        Ok(())
    }

    #[test]
    fn no_file_is_put_into_a_message_that_is_being_sent() -> io::Result<()> {
        use crate::chat::{Job, Pending};
        let root = tempfile::tempdir()?;
        let (_, mut h) = setup(root.path())?;
        let chat = h.state().current.unwrap();
        std::fs::create_dir(root.path().join("src"))?;
        std::fs::write(root.path().join("src/main.rs"), "")?;
        let mut git = std::process::Command::new("git");
        git.arg("-C").arg(root.path()).args(["init", "-q"]);
        assert!(git.status()?.success());
        crate::chat::picker::tests::write(&mut h, "look @src");
        let until = std::time::Instant::now() + Duration::from_secs(90);
        while h.query_by_label("src/main.rs").is_none() {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
            h.run_steps(1);
        }
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        h.state_mut().pending = Some(Pending {
            conversation: Some(chat),
            typed: Some("look @src".into()),
            reply: None,
            request: Job::start(&h.ctx, move || {
                rx.recv().map_err(io::Error::other)?;
                Ok(chat)
            }),
        });
        h.run_steps(2);
        assert!(h.query_by_label("src/main.rs").is_none());
        drop(tx);
        Ok(())
    }

    #[test]
    fn pending_failure_keeps_the_reply_and_success_only_clears_the_captured_selection()
    -> io::Result<()> {
        use crate::chat::{Job, Pending};
        let root = tempfile::tempdir()?;
        let (_, mut h) = setup(root.path())?;
        let chat = h.state().current.unwrap();
        h.state_mut().pick_reply(42, None);
        h.state_mut().prompt = "reply text".into();
        let token = h.state().outgoing().1;
        let poll = |h: &mut Harness<'_, Chat>| {
            for _ in 0..100 {
                h.run_steps(1);
                if h.state().pending.is_none() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("send did not finish")
        };
        h.state_mut().pending = Some(Pending {
            conversation: Some(chat),
            typed: Some("reply text".into()),
            reply: token,
            request: Job::start(&h.ctx, || Err(io::Error::other("rejected"))),
        });
        poll(&mut h);
        assert_eq!(h.state().composer(), "reply text");
        assert_eq!(h.state().outgoing().1, token);
        h.state_mut().pending = Some(Pending {
            conversation: Some(chat),
            typed: Some("reply text".into()),
            reply: token,
            request: Job::start(&h.ctx, move || Ok(chat)),
        });
        let replacement = Quote::from_message("newer", Some(Provider::Codex)).unwrap();
        h.state_mut().replies.select(chat, 43, replacement.clone());
        poll(&mut h);
        assert_eq!(h.state().composer(), "");
        assert_eq!(
            h.state().replies.current(Some(chat)).unwrap().quote,
            replacement
        );
        Ok(())
    }

    #[test]
    fn a_saved_reply_is_compact_and_only_its_own_text_is_quoted_again() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (_, mut h) = setup(root.path())?;
        h.state_mut().turns[0].prompt =
            Quote::from_message("Previous idea", Some(Provider::Claude))
                .unwrap()
                .wrap("My followup");
        h.run_steps(4);
        h.get_by_label("Replied to Claude · Previous idea");
        h.get_by_label("My followup");
        h.get_by_label("Reply to your message").click();
        h.run_steps(3);
        assert_eq!(
            h.state()
                .replies
                .current(h.state().current)
                .unwrap()
                .quote
                .excerpt(),
            "My followup"
        );
        Ok(())
    }

    #[test]
    fn commands_and_goals_leave_the_reply_for_the_next_message() {
        let mut chat = Chat::of(Uuid::new_v4());
        chat.turns.push(turn());
        chat.pick_reply(42, Some(Provider::Codex));
        chat.offered = crate::chat::picker::Offered::commands(chat.provider, &["ship"]);
        for command in ["/review", "/compact context", "/ship now"] {
            chat.prompt = command.to_owned();
            assert_eq!(chat.outgoing(), (command.to_owned(), None));
        }
        chat.prompt = "/src/app.rs has a bug".into();
        assert!(
            chat.outgoing()
                .0
                .starts_with("> Replying to the earlier message from Codex:")
        );
        chat.goal_mode = true;
        assert_eq!(chat.outgoing(), (chat.prompt.clone(), None));
        assert!(chat.replies.selected(chat.current));
    }

    #[test]
    fn editing_a_saved_reply_keeps_the_original_author_and_the_users_spacing() {
        let mut edit = Edit::new(&Queued {
            id: Uuid::new_v4(),
            image_attachments: vec![],
            plan: false,
            revision: 3,
            prompt: "> Replying to the earlier message from Claude:\n> previous\n\n  body\r\n"
                .into(),
        });
        edit.words.push_str("another line");
        assert_eq!(
            edit.message(),
            "> Replying to the earlier message from Claude:\n> previous\n\n  body\r\nanother line"
        );
    }

    #[test]
    fn an_edited_message_keeps_what_its_words_still_mention() {
        let target = ruca_sessions::chat::mentions::Target::Chat(Uuid::new_v4());
        let mention = Mention::new("Parser", target, "ruca-session").unwrap();
        let prompt = format!("Ask @\"Parser\"{}", notes(&[mention]));
        let mut edit = Edit::new(&Queued {
            id: Uuid::new_v4(),
            image_attachments: vec![],
            plan: false,
            revision: 1,
            prompt: prompt.clone(),
        });
        assert_eq!(edit.words, "Ask @\"Parser\"");
        assert_eq!(edit.message(), prompt);
        edit.words = "Ask nobody".into();
        assert_eq!(edit.message(), "Ask nobody");
    }
}
