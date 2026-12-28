//! Bind queue controls to a single review of this chat. A second window can
//! pause, reorder or claim a message between the frame and the click.
use super::{
    Chat, Icon, Job, Pending, Queued, Quote, Store, Uuid, controls, documents::Destination, egui,
    io, reply, steers,
};
use egui::{Align, Layout, RichText};
use ruca_sessions::chat::files::split;
pub(super) use ruca_sessions::chat::queued::Steerable;
use ruca_sessions::chat::queued::{
    BatchItem, Delivery, EditAction, EditHold, QueueReview, Upcoming,
};
use std::time::{Duration, Instant};
mod order;

/// The same short-lived edit hold is honored by the paired client and
/// every local dispatch worker. A hidden tab cannot renew it indefinitely.
pub(super) struct Lease {
    store: Store,
    chat: Uuid,
    item: Uuid,
    revision: u32,
    editor: Uuid,
    refresh: Instant,
    held: bool,
}

impl Lease {
    fn acquire(store: &Store, chat: Uuid, item: &Queued) -> io::Result<Self> {
        let mut lease = Self {
            store: store.clone(),
            chat,
            item: item.id,
            revision: item.revision,
            editor: Uuid::new_v4(),
            refresh: Instant::now(),
            held: false,
        };
        lease.maintain()?;
        Ok(lease)
    }

    fn maintain(&mut self) -> io::Result<()> {
        if Instant::now() >= self.refresh {
            self.refresh = Instant::now() + Duration::from_secs(3);
            self.held = false;
            self.store.chats()?.queue_hold(
                self.chat,
                self.item,
                self.revision,
                self.editor,
                EditAction::Acquire,
            )?;
            self.held = true;
            self.refresh = Instant::now() + Duration::from_secs(20);
        }
        if !self.held {
            return Err(io::Error::other(
                "Could not renew this edit. Your text is still here.",
            ));
        }
        Ok(())
    }

    /// What a save that goes on beside the window shows to the store.
    pub fn keys(&mut self) -> io::Result<(Store, Uuid, Uuid)> {
        self.maintain()?;
        Ok((self.store.clone(), self.chat, self.editor))
    }

    /// Lets go of the message until the edit goes on.
    pub fn rest(&mut self) {
        if self.held
            && let Ok(chats) = self.store.chats()
        {
            let _ = chats.queue_hold(
                self.chat,
                self.item,
                self.revision,
                self.editor,
                EditAction::Release,
            );
        }
        (self.held, self.refresh) = (false, Instant::now());
    }

    fn save(&mut self, message: String, draft: Vec<Uuid>) -> io::Result<()> {
        self.maintain()?;
        self.store.chats()?.of_draft(draft).queue_edit_held(
            self.chat,
            self.item,
            self.revision,
            self.editor,
            Some(message),
        )?;
        self.held = false;
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.rest();
    }
}

#[derive(Default)]
pub(super) struct State {
    delivery: Option<Delivery>,
    holds: Vec<EditHold>,
    active: Option<Uuid>,
    pub upcoming: Upcoming,
    /// The running turn, if it takes messages, and those it has yet to read.
    pub steerable: Option<Steerable>,
    pub steers: Vec<Queued>,
    /// The running turn, if a message from the composer can stop it to go next.
    pub interruptible: Option<Uuid>,
}

pub(super) enum Action {
    Delete(usize),
    Edit(usize),
    Save,
    /// It is in the queue by now.
    Saved,
    Cancel,
    /// The message is not there any more as it was.
    Return,
    Clear,
    Pause(bool),
    SendNext(Uuid),
    Steer(Uuid),
    Move(order::Move),
}

impl State {
    pub fn update(&mut self, review: QueueReview, active: Option<Uuid>) -> Vec<Queued> {
        self.delivery = Some(review.delivery);
        self.holds = review.holds;
        self.active = active;
        review.queue
    }

    /// How many of the messages are being edited, in any window.
    pub fn holds(&self) -> usize {
        self.holds.len()
    }

    /// Whether the queue was read, and no message in it is being edited.
    pub fn unheld(&self) -> bool {
        self.delivery.is_some() && self.holds.is_empty()
    }

    fn held(&self, entry: &Queued) -> bool {
        self.holds
            .iter()
            .any(|h| h.id == entry.id && h.revision == entry.revision)
    }

    pub fn can_dispatch(&self, entry: &Queued) -> bool {
        self.delivery.as_ref().is_some_and(|s| !s.paused) && !self.held(entry)
    }

    /// The message that goes next by itself.
    pub fn next(&self, rows: &[Queued]) -> Option<BatchItem> {
        let next = self.upcoming.next.clone()?;
        rows.iter()
            .any(|row| (row.id, row.revision) == (next.id, next.revision) && self.can_dispatch(row))
            .then_some(next)
    }

    pub fn show(
        &self,
        ui: &mut egui::Ui,
        rows: &[Queued],
        editing: &mut Option<reply::Edit>,
        enabled: bool,
        to: Option<Destination<'_>>,
        mut images: impl FnMut(&mut egui::Ui, &Queued),
    ) -> Option<Action> {
        if editing.as_mut().is_some_and(reply::Edit::saved) {
            return Some(Action::Saved);
        }
        let edit = editing.as_mut().filter(|edit| !edit.saving());
        if let Some(edit) = &edit
            && !rows
                .iter()
                .any(|row| row.id == edit.id && row.revision == edit.revision)
        {
            // Not before the queue of this chat was read.
            return self.delivery.is_some().then_some(Action::Return);
        }
        if let Some(edit) = edit
            && (edit.lease.as_mut()).is_some_and(|lease| lease.maintain().is_err())
        {
            ui.weak("This edit can't be saved now: another window may be editing the message. Ruca keeps trying.");
            return ui
                .horizontal_wrapped(|ui| {
                    if ui.small_button("Copy edit").clicked() {
                        let edited = edit.message();
                        crate::toast::copy(ui.ctx(), super::as_shown(&edited), "edit");
                    }
                    ui.small_button("Discard edit")
                        .clicked()
                        .then_some(Action::Cancel)
                })
                .inner;
        }
        let paused = self.delivery.as_ref().is_some_and(|state| state.paused);
        if rows.is_empty() && !paused {
            return None;
        }
        let held = self.upcoming.held;
        let waits = paused || held.is_some();
        let mut action = None;
        let controls_enabled = enabled && self.delivery.is_some() && editing.is_none();
        ui.horizontal_wrapped(|ui| {
            ui.weak(format!("Queued ({})", rows.len()));
            ui.add_enabled_ui(controls_enabled, |ui| {
                let label = if waits { "Resume queue" } else { "Pause queue" };
                if ui
                    .small_button(label)
                    .on_hover_text(if waits {
                        "Resume automatic delivery in all windows."
                    } else {
                        "Pause automatic delivery in all windows. The current turn continues."
                    })
                    .clicked()
                {
                    action = Some(Action::Pause(!waits));
                }
                if !rows.is_empty()
                    && ui
                        .add_enabled(
                            self.holds.is_empty(),
                            egui::Button::new("Clear all").small(),
                        )
                        .clicked()
                {
                    action = Some(Action::Clear);
                }
            });
        });
        if paused {
            ui.weak("Delivery paused. Messages stay in this queue until you resume.");
        } else if let Some(why) = held {
            ui.weak(format!("Paused because {why}."));
        }
        if self
            .holds
            .iter()
            .any(|hold| editing.as_ref().is_none_or(|edit| edit.id != hold.id))
        {
            ui.weak("A queued message is being edited in another window.");
        }
        // A long queue must leave the composer and transcript accessible.
        let room = ui.ctx().screen_rect().height();
        let room = match editing {
            None => (room * 0.22).clamp(92., 212.),
            // The words, what is attached and the buttons below them.
            Some(_) => (room * 0.35).clamp(92., 340.),
        };
        egui::ScrollArea::vertical()
            .id_salt("saved-chat-queue")
            .max_height(room)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                // A row that is being edited keeps its place, and so do those around it.
                let movable = controls_enabled && self.holds.is_empty();
                let mut order = order::Order::new(rows, movable);
                for (index, queued) in rows.iter().enumerate() {
                    let row = ui.push_id(queued.id, |ui| {
                        if let Some(editor) =
                            editing.as_mut().filter(|editor| editor.id == queued.id)
                        {
                            images(ui, &editor.shown());
                            action = editor.show(ui, to).or(action.take());
                            return;
                        }
                        images(ui, queued);
                        let (quote, body) = Quote::split(super::split_mentions(&queued.prompt).0);
                        if let Some(quote) = quote {
                            reply::summary(ui, &quote);
                        }
                        ui.horizontal(|ui| {
                            order.grip(ui, index);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add_enabled_ui(controls_enabled && !self.held(queued), |ui| {
                                    if controls::small_icon_button(ui, Icon::Trash2, "Delete")
                                        .clicked()
                                    {
                                        action = Some(Action::Delete(index));
                                    }
                                    if controls::small_icon_button(ui, Icon::Pencil, "Edit message")
                                        .clicked()
                                    {
                                        action = Some(Action::Edit(index));
                                    }
                                    if (self.active.is_some() || held.is_some())
                                        && !paused
                                        && self.holds.is_empty()
                                        && controls::small_icon_button_tip(
                                            ui,
                                            Icon::ArrowUp,
                                            "Send now",
                                            if self.active.is_some() {
                                                "Stop the current turn and send this message next"
                                            } else {
                                                "Send this message now"
                                            },
                                        )
                                        .clicked()
                                    {
                                        action = Some(Action::SendNext(queued.id));
                                    }
                                    if let Some(turn) = self.steerable.filter(|_| !paused)
                                        && steers::button(
                                            ui,
                                            turn.waits(&queued.prompt, queued.plan),
                                        )
                                    {
                                        action = Some(Action::Steer(queued.id));
                                    }
                                });
                                let line = body.split_whitespace().collect::<Vec<_>>().join(" ");
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    if queued.plan {
                                        ui.label(RichText::new("Plan").size(12.).strong())
                                            .on_hover_text("Sent in Plan mode");
                                    }
                                    ui.add(
                                        egui::Label::new(RichText::new(line).size(13.).weak())
                                            .truncate(),
                                    )
                                    .on_hover_text(body);
                                });
                            });
                        });
                    });
                    order.row(row.response.rect);
                }
                if let Some(to) = order.moved(ui) {
                    action = Some(Action::Move(to));
                }
            });
        action
    }
}

/// Lets go of what these deleted messages had with them.
pub(super) fn discard(ctx: &egui::Context, sessions: &Store, chat: Uuid, rows: &[Queued]) {
    let files = rows.iter().flat_map(|row| split(&row.prompt).1);
    let mut ids: Vec<_> = files.map(|file| file.id).collect();
    ids.extend(rows.iter().flat_map(|row| &row.image_attachments));
    if ids.is_empty() {
        return;
    }
    let sessions = sessions.clone();
    // Nobody waits for it. A file that a quit leaves behind goes a day later.
    drop(Job::start(ctx, move || {
        sessions.chats()?.discard_unused_attachments(chat, ids);
        Ok(())
    }));
}

impl Chat {
    pub(super) fn queue_action(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        action: Action,
    ) -> io::Result<()> {
        let chat = self
            .current
            .ok_or_else(|| io::Error::other("No conversation is open."))?;
        let changed = || io::Error::other("The queue changed. Review it again.");
        self.updated = None;
        ctx.request_repaint();
        let delivery = self.queue_state.delivery.as_ref();
        match action {
            Action::Edit(index) => {
                let row = self.queued.get(index).ok_or_else(changed)?;
                let mut edit = reply::Edit::new(row);
                edit.lease = Some(Lease::acquire(sessions, chat, row)?);
                self.editing = Some(edit);
            }
            Action::Cancel | Action::Saved => {
                if let Some(mut edit) = self.editing.take() {
                    edit.slot.clear();
                }
            }
            Action::Return => {
                if let Some(edit) = self.editing.take() {
                    self.edit_returns(ctx, edit);
                }
            }
            Action::Delete(index) => return self.unqueue(ctx, sessions, index),
            Action::Save => {
                let edit = self.editing.as_mut().ok_or_else(changed)?;
                let (message, draft) = (edit.message(), edit.slot.sends());
                edit.lease
                    .as_mut()
                    .filter(|lease| lease.chat == chat)
                    .ok_or_else(changed)?
                    .save(message, draft)?;
                edit.slot.clear();
                self.editing = None;
            }
            Action::Clear => {
                sessions
                    .chats()?
                    .clear_reviewed_queue(chat, &delivery.ok_or_else(changed)?.version)?;
                discard(ctx, sessions, chat, &std::mem::take(&mut self.queued));
                self.stalled = false;
            }
            Action::Pause(paused) => {
                let delivery = delivery.ok_or_else(changed)?;
                if paused != delivery.paused {
                    sessions
                        .chats()?
                        .set_queue_paused(chat, paused, &delivery.version)?;
                }
                if !paused {
                    self.stalled = false;
                    self.go_latest();
                    self.resume_queue(ctx, sessions);
                }
            }
            Action::Steer(id) => {
                let row = self.queued.iter().find(|row| row.id == id);
                let row = row.ok_or_else(changed)?;
                // Of two clicks one does it. If the turn has ended, the message waits its turn.
                if let Some(turn) = self.steerable() {
                    sessions
                        .chats()?
                        .steer(chat, id, row.revision, turn.session)?;
                }
            }
            Action::Move(row) => {
                let moved = sessions
                    .chats()?
                    .queue_move(chat, row.id, row.revision, row.before);
                moved.map_err(|e| match e.kind() {
                    io::ErrorKind::InvalidInput => changed(),
                    _ => e,
                })?;
            }
            Action::SendNext(id) => {
                // A queue that a link left to the user has their word now.
                self.held = false;
                let Some(active) = self.queue_state.active else {
                    let row = self.queued.iter().find(|row| row.id == id);
                    let revision = row.ok_or_else(changed)?.revision;
                    self.go_latest();
                    self.stalled = false;
                    self.send_queued(ctx, sessions, BatchItem { id, revision }, true);
                    return Ok(());
                };
                let expected = delivery.ok_or_else(changed)?.version.clone();
                let store = sessions.clone();
                self.go_latest();
                self.stalled = false;
                self.pending = Some(Pending {
                    conversation: Some(chat),
                    typed: None,
                    reply: None,
                    request: Job::start(ctx, move || {
                        store
                            .chats()?
                            .queue_send_next(chat, &expected, id, active)?;
                        Ok(chat)
                    }),
                });
            }
        }
        Ok(())
    }

    /// Sends the first message of a queue that waits for the user. The others follow it.
    pub(super) fn resume_queue(&mut self, ctx: &egui::Context, sessions: &Store) -> bool {
        self.held = false;
        let first = self.queued.first();
        let Some(row) = first.filter(|_| self.queue_state.upcoming.held.is_some()) else {
            return false;
        };
        let (id, revision) = (row.id, row.revision);
        self.send_queued(ctx, sessions, BatchItem { id, revision }, true);
        true
    }

    /// Sends a queued message once, because the user `asked` or because it is next.
    pub(super) fn send_queued(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        item: BatchItem,
        asked: bool,
    ) {
        let Some(chat) = self.current else { return };
        let since = (!asked).then_some(self.behavior.since);
        if let Some(request) = send(ctx, sessions, chat, item, since) {
            self.sends(chat, request);
        }
    }

    /// A message of the open chat's queue is on its way.
    pub(super) fn sends(&mut self, chat: Uuid, request: Job<Uuid>) {
        self.pending = Some(Pending {
            conversation: Some(chat),
            typed: None,
            reply: None,
            request,
        });
    }
}

/// Sends a message of a chat's queue. With `since`, when this Ruca started, only if the message is
/// to go by itself. A test's worker would be the test binary, so a test only sees what would go.
pub(super) fn send(
    ctx: &egui::Context,
    sessions: &Store,
    chat: Uuid,
    item: BatchItem,
    since: Option<u64>,
) -> Option<Job<Uuid>> {
    let refused = || super::sending::not_in_cli(&sessions.chats()?, chat);
    if cfg!(test) && refused().is_ok() {
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Vec<(Uuid, bool)>>("sent-queued".into())
                .push((item.id, since.is_none()))
        });
        return None;
    }
    let sessions = sessions.clone();
    Some(Job::start(ctx, move || {
        let worker = ruca_workspace::program::path()?;
        let chats = sessions.chats()?.attended();
        super::sending::not_in_cli(&chats, chat)?;
        let sent = match since {
            None => chats
                .queue_send(chat, item.id, item.revision, &worker)
                .map(Some),
            Some(since) => chats.queue_send_upcoming(chat, &item, since, &worker),
        };
        match sent {
            // Another sender was first, or somebody pauses or edits it: look again.
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            sent => _ = sent?,
        }
        Ok(chat)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use ruca_sessions::chat::{Provider, queued::is_edit_held};

    #[test]
    fn the_panel_prioritizes_the_clicked_row_and_exposes_only_valid_delivery_actions()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let sessions = Store::at(tmp.path())?;
        let chats = sessions.chats()?;
        let id = chats.create_queued_workspace(
            tmp.path(),
            Provider::Codex,
            "ask",
            vec!["one".into(), "second".into(), "third".into()],
        )?;
        let mut chat = Chat::of(id);
        chat.load(&sessions, tmp.path())?;
        chat.queue_state.active = Some(Uuid::new_v4());
        let last = chat.queued[2].id;
        let store = sessions.clone();
        let mut h = Harness::builder()
            .with_size(egui::vec2(420., 550.))
            .build_ui_state(
                move |ui, state: &mut (Chat, Option<Uuid>)| {
                    let chat = &mut state.0;
                    if let Some(action) = chat.queue_state.show(
                        ui,
                        &chat.queued,
                        &mut chat.editing,
                        true,
                        None,
                        |_, _| {},
                    ) {
                        // No provider is running. Capture the action for the
                        // selected row, exercise the remaining real store calls.
                        if let Action::SendNext(selected) = action {
                            state.1 = Some(selected);
                        } else {
                            chat.queue_action(ui.ctx(), &store, action).unwrap();
                            chat.queued = chat.queue_state.update(
                                store.chats().unwrap().queue_review(id).unwrap(),
                                Some(Uuid::new_v4()),
                            );
                        }
                    }
                },
                (chat, None),
            );
        h.run_steps(4);
        assert_eq!(h.get_all_by_label("Send now").count(), 3);
        h.get_all_by_label("Send now").last().unwrap().click();
        h.run_steps(3);
        assert_eq!(h.state().1, Some(last));
        h.get_by_label("Pause queue").click();
        h.run_steps(3);
        assert!(chats.queue_delivery_paused(id)?);
        assert!(h.query_by_label("Send now").is_none());
        h.get_by_label("Resume queue").click();
        h.run_steps(3);
        assert!(!chats.queue_delivery_paused(id)?);
        h.get_by_label("Clear all").click();
        h.run_steps(3);
        assert!(chats.queue_list(id)?.is_empty());
        assert!(h.query_by_label("Clear all").is_none());
        assert!(sessions.list()?.is_empty());
        Ok(())
    }

    #[test]
    fn a_queue_that_waits_says_why_and_goes_on_only_when_asked() -> io::Result<()> {
        use crate::chat::{Workspace, behavior::Behavior};
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("profile");
        let sessions = Store::at(&path)?;
        let chats = sessions.chats()?;
        let id = chats.create(tmp.path(), Provider::Codex)?;
        let db = rusqlite::Connection::open(path.join("sessions/chats.sqlite3")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        let set = |sql: &str| db.execute_batch(sql).unwrap();
        set(&format!(
            "INSERT INTO turns(chat,session,state,prompt,created,finished)
             VALUES('{id}','{}','failed','go',1500,2000)",
            Uuid::new_v4()
        ));
        let first = chats.queue_add(id, "first".into())?.id;
        let second = chats.queue_add(id, "second".into())?.id;
        let mut chat = Chat::of(id);
        chat.providers = Some(vec![Provider::Codex]);
        let (store, cwd) = (sessions.clone(), tmp.path().to_owned());
        let mut h = Harness::builder()
            .with_size(egui::vec2(900., 860.))
            .build_ui_state(
                move |ui, chat: &mut Chat| {
                    let workspace = Workspace {
                        active: true,
                        cwd: &cwd,
                        files: None,
                        pictures: None,
                        peers: &[],
                        drafts: None,
                        changed_files: true,
                        behavior: Behavior {
                            since: 1000,
                            ..Default::default()
                        },
                    };
                    let (mut width, mut look) = ("comfortable".to_owned(), Default::default());
                    chat.show_styled(ui, &store, workspace, &mut width, &mut look, None);
                },
                chat,
            );
        // What was sent since the last look, and whether the user asked for it.
        let look = |h: &mut Harness<'_, Chat>, click: Option<(&str, usize)>| {
            h.state_mut().updated = None;
            h.run_steps(4);
            if let Some((label, at)) = click {
                h.get_all_by_label(label).nth(at).unwrap().click();
                h.run_steps(3);
            }
            let sent = h
                .ctx
                .data_mut(|d| d.remove_temp::<Vec<(Uuid, bool)>>("sent-queued".into()));
            let mut sent = sent.unwrap_or_default();
            sent.dedup();
            sent
        };
        let says = |h: &Harness<'_, Chat>, text: &str| {
            assert!(h.query_all_by_value(text).next().is_some(), "{text}");
        };

        assert!(look(&mut h, None).is_empty());
        says(&h, "Paused because the last turn failed.");
        assert!(h.query_by_label("Pause queue").is_none());
        assert!(h.query_by_label("Send queued messages").is_none());
        assert_eq!(look(&mut h, Some(("Resume queue", 0))), [(first, true)]);
        assert_eq!(look(&mut h, Some(("Send now", 1))), [(second, true)]);
        // Retry after a message could not be sent is a word to go on as well.
        h.state_mut().stalled = true;
        h.state_mut().error = Some("offline".into());
        assert_eq!(look(&mut h, Some(("Retry", 0))), [(first, true)]);

        // One Resume ends the user's own pause and this one.
        let version = chats.queue_review(id)?.delivery.version;
        chats.set_queue_paused(id, true, &version)?;
        assert_eq!(look(&mut h, Some(("Resume queue", 0))), [(first, true)]);
        assert!(!chats.queue_delivery_paused(id)?);

        set("UPDATE turns SET state='interrupted'");
        assert!(look(&mut h, None).is_empty());
        says(&h, "Paused because the last turn was stopped.");
        set(
            "UPDATE turns SET state='completed',created=500,finished=600;
             UPDATE chat_prompts SET created=550",
        );
        assert!(look(&mut h, None).is_empty());
        says(
            &h,
            "Paused because Ruca was closed before these messages were sent.",
        );

        set("UPDATE turns SET created=1500,finished=2000");
        let sent = look(&mut h, None);
        assert!(!sent.is_empty() && sent.iter().all(|sent| !sent.1));
        h.get_by_label("Pause queue");
        assert!(h.query_by_label("Send now").is_none());
        assert_eq!(chats.queue_list(id)?.len(), 2);
        Ok(())
    }

    #[test]
    fn editing_holds_the_selected_prompt_across_windows_and_releases_on_cancel_or_switch()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let sessions = Store::at(tmp.path())?;
        let chats = sessions.chats()?;
        let ctx = egui::Context::default();
        let id = chats.create_queued_workspace(
            tmp.path(),
            Provider::Codex,
            "ask",
            vec!["one".into()],
        )?;
        let mut chat = Chat::of(id);
        chat.load(&sessions, tmp.path())?;
        let mut other = Chat::of(id);
        other.load(&sessions, tmp.path())?;
        chat.queue_action(&ctx, &sessions, Action::Edit(0))?;
        assert!(is_edit_held(
            &other
                .queue_action(&ctx, &sessions, Action::Edit(0))
                .unwrap_err()
        ));
        other.load(&sessions, tmp.path())?;
        assert!(!other.queue_state.can_dispatch(&other.queued[0]));
        assert!(other.queue_action(&ctx, &sessions, Action::Clear).is_err());
        assert_eq!(chats.queue_list(id)?.len(), 1);
        chat.queue_action(&ctx, &sessions, Action::Cancel)?;
        assert!(chats.queue_holds(id)?.is_empty());
        chat.queue_action(&ctx, &sessions, Action::Edit(0))?;
        chat.open(chats.create(tmp.path(), Provider::Codex)?);
        assert!(chats.queue_holds(id)?.is_empty());
        assert!(chat.queued.is_empty() && chat.editing.is_none());
        other.load(&sessions, tmp.path())?;
        other.queue_action(&ctx, &sessions, Action::Edit(0))?;
        other.queue_action(&ctx, &sessions, Action::Save)?;
        assert_eq!(chats.queue_list(id)?[0].revision, 2);
        assert!(chats.queue_holds(id)?.is_empty());
        assert!(sessions.list()?.is_empty());
        Ok(())
    }

    #[test]
    fn what_the_owner_rewords_for_their_bot_is_still_theirs() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let sessions = Store::at(tmp.path())?;
        let chats = sessions.chats()?.attended();
        let role = ruca_sessions::chat::bots::Role {
            name: "Planner".into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let bot = chats.register_bot(tmp.path(), Provider::Claude, role)?;
        let home = chats.open_bot_thread(bot, "home")?;
        chats.queue_add(home, "one".into())?;
        let mut chat = Chat::of(home);
        chat.load(&sessions, tmp.path())?;
        let ctx = egui::Context::default();
        chat.queue_action(&ctx, &sessions, Action::Edit(0))?;
        chat.queue_action(&ctx, &sessions, Action::Save)?;
        assert_eq!(chats.queue_list(home)?[0].revision, 2);
        let db = rusqlite::Connection::open(tmp.path().join("sessions/chats.sqlite3")).unwrap();
        let marked = "SELECT count(*) FROM chat_by_hand m JOIN chat_prompts p ON p.id=m.id";
        assert_eq!(db.query_row(marked, [], |r| r.get(0)), Ok(1));
        Ok(())
    }
}
