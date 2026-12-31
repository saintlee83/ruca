//! One-use addresses issued only by selecting a real peer in this window.
//! A CLI request is acknowledged when it reaches review. It never receives a
//! send capability, a view of the draft, or an answer to an agent question.
use super::{Desktop, Done, Path, PathBuf, Tab, Terminal, Uuid, bring_forward, desktop, egui};
use crate::{
    chat::{Chat, hidden},
    controls, toast,
};
use ruca_sessions::{
    TerminalChat,
    agent_report::Report,
    chat::{Provider, mentions::Target},
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const TTL: Duration = Duration::from_secs(15 * 60);
const CAPACITY: usize = 128;
pub(crate) const STALE: &str = "This mention expired or its conversation changed. Choose the recipient again in the open window.";
pub(crate) const BUSY: &str = "The recipient has a draft, a pending request or no available message box. Nothing was changed.";

#[derive(Clone, PartialEq)]
pub(crate) struct ChatKey {
    pub scope: egui::Id,
    pub created: u64,
    pub provider: Provider,
    pub thread: Option<String>,
    pub account: Option<String>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct TerminalKey {
    pub created: u64,
    pub provider: Provider,
    pub thread: String,
    pub source: Option<TerminalChat>,
    pub report: Option<Report>,
}

#[derive(Clone, PartialEq)]
enum Key {
    Chat(ChatKey),
    Terminal(TerminalKey),
}

#[derive(Clone, PartialEq)]
struct Recipient {
    workspace: PathBuf,
    target: Target,
    name: String,
    key: Key,
}

impl Recipient {
    fn summary(&self) -> String {
        let (kind, id, provider, session) = match (&self.key, self.target) {
            (Key::Chat(key), Target::Chat(id)) => ("Chat", id, key.provider, key.thread.as_deref()),
            (Key::Terminal(key), Target::Terminal(id)) => (
                "Agent terminal",
                id,
                key.provider,
                Some(key.thread.as_str()),
            ),
            _ => unreachable!(),
        };
        let workspace = self
            .workspace
            .display()
            .to_string()
            .escape_debug()
            .to_string();
        let mut about = format!(
            "{} · {provider:?}\n{kind} {id}\nWorkspace {workspace}",
            self.name
        );
        if let Some(session) = session {
            about.push_str(&format!("\nSession {}", session.escape_debug()));
        }
        if let Key::Chat(key) = &self.key
            && let Some(account) = &key.account
        {
            about.push_str(&format!("\nAccount {}", account.escape_debug()));
        }
        about
    }
}

struct Address {
    id: Uuid,
    expires: Instant,
    recipient: Recipient,
}
impl Address {
    fn remaining(&self) -> Duration {
        self.expires.saturating_duration_since(Instant::now())
    }

    fn valid(&self) -> bool {
        !self.remaining().is_zero()
    }
}

#[derive(Default, Clone)]
struct Book(Arc<Mutex<VecDeque<Address>>>);

impl Book {
    fn take(&self, id: Uuid) -> Option<Address> {
        let mut entries = self.0.lock().ok()?;
        let index = entries.iter().position(|link| link.id == id)?;
        entries.remove(index).filter(Address::valid)
    }
}

/// Looking at a list of candidates does not mint any addresses.
pub(crate) struct Offer {
    book: Book,
    recipient: Recipient,
}

impl Offer {
    pub(crate) fn issue(&self) -> Uuid {
        let id = Uuid::new_v4();
        let mut entries = self.book.0.lock().unwrap_or_else(|e| e.into_inner());
        while entries.len() >= CAPACITY || entries.front().is_some_and(|entry| !entry.valid()) {
            entries.pop_front();
        }
        entries.push_back(Address {
            id,
            expires: Instant::now() + TTL,
            recipient: self.recipient.clone(),
        });
        id
    }
}

struct Review {
    link: Address,
    text: String,
    shown: bool,
}

#[derive(Default)]
pub(super) struct Inbox {
    book: Book,
    review: Option<Review>,
}

pub(super) fn incoming(ctx: &egui::Context) -> bool {
    ctx.input(|input| {
        !input.raw.dropped_files.is_empty()
            || input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Ime(_)
                        | egui::Event::Paste(_)
                        | egui::Event::Text(_)
                        | egui::Event::Cut
                )
            })
    })
}

fn name(raw: &str, provider: Provider) -> String {
    let clean = hidden::strip(raw, None, None).0;
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        format!("{provider:?}")
    } else {
        clean.chars().take(180).collect()
    }
}

impl Desktop {
    pub(crate) fn contact_pending(&self) -> bool {
        self.instance
            .as_ref()
            .is_some_and(|i| i.commands.contacts.review.is_some())
    }

    fn contact_chat(&self, workspace: &Path, id: Uuid) -> Option<(&Chat, String)> {
        let at = self.chat_index(workspace, id)?;
        self.contact_chat_at(workspace, id, at)
    }

    fn contact_chat_at(&self, workspace: &Path, id: Uuid, at: usize) -> Option<(&Chat, String)> {
        let tabs = self.benches.get(workspace)?;
        match tabs.list.get(at)? {
            Tab::Chat => {
                let chat = self.chat_panes.get(workspace)?;
                Some((chat, chat.title().unwrap_or_else(|| tabs.title(at))))
            }
            Tab::Conversation(active, _) if *active == id => {
                Some((self.conversations.get(&id)?, tabs.title(at)))
            }
            _ => None,
        }
    }

    fn contact_terminal(&self, workspace: &Path, id: Uuid) -> Option<&Terminal> {
        self.benches
            .get(workspace)?
            .terminals()
            .flat_map(|split| split.leaves())
            .find(|pane| pane.id() == id)
    }

    fn contact_recipient(&self, workspace: &Path, target: Target) -> Option<Recipient> {
        let (name, key) = match target {
            Target::Chat(id) => {
                let (chat, title) = self.contact_chat(workspace, id)?;
                let key = chat.contact_key(id, workspace)?;
                (name(&title, key.provider), Key::Chat(key))
            }
            Target::Terminal(id) => {
                let pane = self.contact_terminal(workspace, id)?;
                let key = pane.contact_key()?;
                (
                    name(crate::terminal::strip_spinner(pane.label()), key.provider),
                    Key::Terminal(key),
                )
            }
        };
        Some(Recipient {
            workspace: workspace.to_owned(),
            target,
            name,
            key,
        })
    }

    /// Use the exact row the picker is already visiting. Scanning again
    /// for each row would turn drawing the list into a quadratic operation.
    pub(crate) fn offer_chat_draft(&self, workspace: &Path, id: Uuid, at: usize) -> Option<Offer> {
        let book = self.instance.as_ref()?.commands.contacts.book.clone();
        let (chat, title) = self.contact_chat_at(workspace, id, at)?;
        let key = chat.contact_key(id, workspace)?;
        Some(Offer {
            book,
            recipient: Recipient {
                workspace: workspace.to_owned(),
                target: Target::Chat(id),
                name: name(&title, key.provider),
                key: Key::Chat(key),
            },
        })
    }

    pub(crate) fn offer_terminal_draft(
        &self,
        workspace: &Path,
        pane: &Terminal,
        title: &str,
    ) -> Option<Offer> {
        let book = self.instance.as_ref()?.commands.contacts.book.clone();
        let key = pane.contact_key()?;
        Some(Offer {
            book,
            recipient: Recipient {
                workspace: workspace.to_owned(),
                target: Target::Terminal(pane.id()),
                name: name(title, key.provider),
                key: Key::Terminal(key),
            },
        })
    }

    /// Validate both on arrival and after the user decides. No inactive tab
    /// is rehydrated, no program is launched, and no account is selected.
    fn check_contact(&mut self, link: &Address, text: Option<String>) -> Result<(), String> {
        let recipient = &link.recipient;
        let workspace = &recipient.workspace;
        if !link.valid()
            || self.contact_recipient(workspace, recipient.target).as_ref() != Some(recipient)
        {
            return Err(STALE.to_owned());
        }
        match (&recipient.key, recipient.target) {
            (Key::Chat(key), Target::Chat(id)) => {
                let at = self.chat_index(workspace, id).ok_or(STALE)?;
                let pane = match self.benches.get(workspace).and_then(|t| t.list.get(at)) {
                    Some(Tab::Chat) => self.chat_panes.get_mut(workspace),
                    Some(Tab::Conversation(..)) => self.conversations.get_mut(&id),
                    _ => None,
                }
                .ok_or(STALE)?;
                pane.check_contact(&self.sessions, id, workspace, key, text)?;
            }
            (Key::Terminal(key), Target::Terminal(id)) => {
                let pane = self.terminal_from_cli(workspace, id).ok_or(STALE)?;
                pane.check_contact(workspace, key)?;
                if let Some(text) = text {
                    pane.insert_contact(text)?;
                }
            }
            _ => return Err(STALE.to_owned()),
        }
        Ok(())
    }

    pub(super) fn request_contact(
        &mut self,
        ctx: &egui::Context,
        to: Uuid,
        message: String,
    ) -> desktop::Reply {
        desktop::check_draft(&message).map_err(|e| e.to_string())?;
        let (visible, removed) = hidden::strip(&message, None, None);
        if removed.is_some() || visible != message {
            return Err(
                "A review cannot contain invisible or directional control characters.".into(),
            );
        }
        if incoming(ctx) {
            return Err(BUSY.into());
        }
        if self.asking() || ctx.memory(|m| m.top_modal_layer().is_some()) {
            return Err("A review or dialog is open. Try again when it closes.".into());
        }
        let link = self
            .instance
            .as_ref()
            .and_then(|i| i.commands.contacts.book.take(to))
            .ok_or(STALE)?;
        self.check_contact(&link, None)?;
        let inbox = &mut self.instance.as_mut().ok_or(STALE)?.commands.contacts;
        inbox.review = Some(Review {
            link,
            text: message,
            shown: false,
        });
        bring_forward(ctx);
        Ok(Done {
            message: "Submitted for review in the open window. Nothing has been sent.".into(),
            ..Done::default()
        })
    }

    fn insert_contact(&mut self, review: Review) -> Result<(), String> {
        self.check_contact(&review.link, Some(review.text))
    }

    pub(crate) fn review_contact(&mut self, ctx: &egui::Context) {
        let Some(mut review) = self
            .instance
            .as_mut()
            .and_then(|i| i.commands.contacts.review.take())
        else {
            return;
        };
        if !review.link.valid() || self.asking() || ctx.input(|i| i.viewport().close_requested()) {
            toast::info(ctx, "Draft review closed. Nothing was changed.");
            return;
        }
        let mut insert = false;
        let mut cancel = false;
        let modal=egui::Modal::new(egui::Id::new(("review-contact",review.link.id)))
            .frame(controls::dialog_frame(ctx))
            .show(ctx,|ui| {
                controls::dialog_width(ui,490.);
                ui.heading("Review a proposed message");
                ui.weak("A local CLI request. Check the recipient and the entire message before adding it to their draft. Nothing is sent automatically.");
                controls::dialog_body(ui,178.,|ui| {
                    ui.label(egui::RichText::new("Recipient").strong());
                    ui.add(egui::Label::new(review.link.recipient.summary()).wrap());
                    ui.separator();
                    ui.label(egui::RichText::new("Message").strong());
                    ui.add(egui::Label::new(egui::RichText::new(&review.text).monospace()).wrap());
                });
                ui.horizontal(|ui| {
                    let no = controls::ghost_button(ui,true,"Decline");
                    if !review.shown { no.request_focus(); }
                    cancel = no.clicked();
                    insert = controls::primary_button(ui,review.shown,"Insert into draft").clicked();
                });
            });
        if cancel || modal.should_close() {
            return;
        }
        if insert {
            if incoming(ctx) {
                toast::warning(ctx, BUSY);
                return;
            }
            // The key that confirmed the review must never submit a draft or
            // answer an agent in the panel painted later in this same frame.
            ctx.input_mut(|i| {
                i.events.retain(|e| {
                    !matches!(
                        e,
                        egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Paste(_)
                    )
                })
            });
            let recipient = review.link.recipient.name.clone();
            match self.insert_contact(review) {
                Ok(()) => toast::info(
                    ctx,
                    format!("Draft ready in {recipient}. Review it there before sending."),
                ),
                Err(why) => toast::warning(ctx, why),
            }
        } else if let Some(instance) = self.instance.as_mut() {
            ctx.request_repaint_after(review.link.remaining());
            if !review.shown {
                ctx.request_repaint();
            }
            review.shown = true;
            instance.commands.contacts.review = Some(review);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli_requests::tests::{Harness, owned, request};
    use egui_kittest::kittest::Queryable;
    use std::io;

    fn ready(h: &mut Harness) {
        crate::job::calm::settle(h);
        // The draft reader has its own worker. An incoming CLI request
        // cannot draw the frame that applies the recovered text.
        crate::chat::drafts::tests::known(h);
    }

    fn target(h: &mut Harness, path: &Path) -> io::Result<Uuid> {
        let chat = h.state().sessions.chats()?.create(path, Provider::Codex)?;
        let mut panel = Chat::of(chat);
        panel.providers = Some(vec![Provider::Codex]);
        let app = h.state_mut();
        app.conversations.insert(chat, panel);
        app.benches
            .entry(path.to_owned())
            .or_default()
            .reveal(Tab::Conversation(chat, "Recipient".into()));
        ready(h);
        Ok(chat)
    }

    fn proposal(h: &Harness, path: &Path, id: Uuid) -> desktop::Command {
        let app = h.state();
        let at = app.chat_index(path, id).unwrap();
        let offer = app
            .offer_chat_draft(path, id, at)
            .expect("an open recipient");
        desktop::Command::ProposeDraft {
            to: offer.issue(),
            message: "Review these changes\nKeep the wording".into(),
        }
    }

    #[test]
    fn a_contact_is_reviewed_once_in_the_window_that_issued_it() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, path) = owned(root.path())?;
        let id = target(&mut h, &path)?;
        let first = proposal(&h, &path, id);
        let answer = request(&mut h, first.clone()).unwrap();
        assert!(answer.message.contains("review"));
        assert!(h.state().conversations[&id].composer().is_empty());
        h.run_steps(4);
        h.get_by_label("Review a proposed message");
        h.get_by_label_contains(&id.to_string());
        h.get_by_label("Review these changes\nKeep the wording");
        h.get_by_label("Decline").click_accesskit();
        h.run_steps(4);
        assert!(!h.state().contact_pending());
        assert!(h.state().conversations[&id].composer().is_empty());
        assert!(request(&mut h, first).is_err());
        let next = proposal(&h, &path, id);
        request(&mut h, next).unwrap();
        h.run_steps(4);
        h.get_by_label("Insert into draft").click_accesskit();
        h.run_steps(5);
        assert_eq!(
            h.state().conversations[&id].composer(),
            "Review these changes\nKeep the wording"
        );
        assert!(h.state().sessions.chats()?.history(id, None, 1)?.is_empty());
        let last = proposal(&h, &path, id);
        assert!(request(&mut h, last).is_err());
        assert_eq!(
            h.state().conversations[&id].composer(),
            "Review these changes\nKeep the wording"
        );
        Ok(())
    }

    #[test]
    fn a_changed_workspace_blocks_insertion_before_the_tab_refreshes() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, path) = owned(root.path())?;
        let id = target(&mut h, &path)?;
        let command = proposal(&h, &path, id);
        request(&mut h, command).unwrap();
        let app = h.state_mut();
        let review = app
            .instance
            .as_mut()
            .unwrap()
            .commands
            .contacts
            .review
            .take()
            .unwrap();
        let other = root.path().join("other");
        std::fs::create_dir(&other)?;
        let db = rusqlite::Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3"))
            .map_err(io::Error::other)?;
        let stored = serde_json::to_vec(other.canonicalize()?.as_os_str())?;
        assert_eq!(
            db.execute(
                "UPDATE chats SET cwd=? WHERE id=?",
                rusqlite::params![stored, id.to_string()]
            )
            .map_err(io::Error::other)?,
            1
        );
        assert_eq!(app.insert_contact(review).unwrap_err(), STALE);
        assert!(app.conversations[&id].composer().is_empty());
        Ok(())
    }

    #[test]
    fn a_queue_added_elsewhere_blocks_both_arrival_and_final_insertion() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, path) = owned(root.path())?;
        let id = target(&mut h, &path)?;
        let first = proposal(&h, &path, id);
        request(&mut h, first).unwrap();
        // No frame has refreshed the receiving Chat since this other connection wrote.
        let chats = h.state().sessions.chats()?;
        chats.queue_add(id, "Earlier prompt".into())?;
        let app = h.state_mut();
        let review = app
            .instance
            .as_mut()
            .unwrap()
            .commands
            .contacts
            .review
            .take()
            .unwrap();
        assert_eq!(app.insert_contact(review).unwrap_err(), BUSY);
        let second = proposal(&h, &path, id);
        assert_eq!(request(&mut h, second).unwrap_err(), BUSY);
        assert!(h.state().conversations[&id].composer().is_empty());
        assert_eq!(chats.queue_list(id)?.len(), 1);
        Ok(())
    }

    #[test]
    fn an_expired_or_replaced_chat_and_a_draft_written_during_review_are_protected()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, path) = owned(root.path())?;
        let id = target(&mut h, &path)?;
        let expired = proposal(&h, &path, id);
        let book = h
            .state()
            .instance
            .as_ref()
            .unwrap()
            .commands
            .contacts
            .book
            .clone();
        // A freshly booted Windows runner can have less than a TTL of uptime.
        book.0.lock().unwrap().back_mut().unwrap().expires = Instant::now();
        assert_eq!(request(&mut h, expired).unwrap_err(), STALE);
        let replaced = proposal(&h, &path, id);
        h.state_mut().conversations.insert(id, Chat::of(id));
        ready(&mut h);
        assert_eq!(request(&mut h, replaced).unwrap_err(), STALE);
        let pending = proposal(&h, &path, id);
        request(&mut h, pending).unwrap();
        let app = h.state_mut();
        let review = app
            .instance
            .as_mut()
            .unwrap()
            .commands
            .contacts
            .review
            .take()
            .unwrap();
        app.conversations
            .get_mut(&id)
            .unwrap()
            .add_to_composer("My own words");
        assert_eq!(app.insert_contact(review).unwrap_err(), BUSY);
        assert_eq!(app.conversations[&id].composer(), "My own words");
        Ok(())
    }
}
