//! Bind queue controls to a single review of this chat. A second window can
//! pause, reorder or claim a message between the frame and the click.
use super::{
    Chat, Icon, Job, Pending, Queued, Quote, Store, Uuid, controls, egui, io, reply, steers,
};
use egui::{Align, Layout, RichText};
pub(super) use ruca_sessions::chat::queued::Steerable;
use ruca_sessions::chat::queued::{Delivery, EditAction, EditHold, QueueReview, waits};
use std::time::{Duration, Instant};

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

    fn save(&mut self, message: String) -> io::Result<()> {
        self.maintain()?;
        self.store.chats()?.queue_edit_held(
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
    }
}

#[derive(Default)]
pub(super) struct State {
    delivery: Option<Delivery>,
    holds: Vec<EditHold>,
    active: Option<Uuid>,
    /// The running turn, if it takes messages, and those it has yet to read.
    pub steerable: Option<Steerable>,
    pub steers: Vec<Queued>,
}

pub(super) enum Action {
    Delete(usize),
    Edit(usize),
    Save,
    Cancel,
    Clear,
    Pause(bool),
    SendNext(Uuid),
    Steer(Uuid),
}

impl State {
    pub fn update(&mut self, review: QueueReview, active: Option<Uuid>) -> Vec<Queued> {
        self.delivery = Some(review.delivery);
        self.holds = review.holds;
        self.active = active;
        review.queue
    }

    fn held(&self, entry: &Queued) -> bool {
        self.holds
            .iter()
            .any(|h| h.id == entry.id && h.revision == entry.revision)
    }

    pub fn can_dispatch(&self, entry: &Queued) -> bool {
        self.delivery.as_ref().is_some_and(|s| !s.paused) && !self.held(entry)
    }

    pub fn show(
        &self,
        ui: &mut egui::Ui,
        rows: &[Queued],
        editing: &mut Option<reply::Edit>,
        enabled: bool,
        mut images: impl FnMut(&mut egui::Ui, &Queued),
    ) -> Option<Action> {
        if let Some(edit) = editing
            && (!rows
                .iter()
                .any(|row| row.id == edit.id && row.revision == edit.revision)
                || edit
                    .lease
                    .as_mut()
                    .is_some_and(|lease| lease.maintain().is_err()))
        {
            ui.weak("This queued message changed or the edit expired. Your edit was not sent.");
            return ui
                .horizontal_wrapped(|ui| {
                    if ui.small_button("Copy edit").clicked() {
                        crate::toast::copy(ui.ctx(), edit.message(), "edit");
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
        let mut action = None;
        let controls_enabled = enabled && self.delivery.is_some() && editing.is_none();
        ui.horizontal_wrapped(|ui| {
            ui.weak(format!("Queued ({})", rows.len()));
            ui.add_enabled_ui(controls_enabled, |ui| {
                let label = if paused {
                    "Resume queue"
                } else {
                    "Pause queue"
                };
                if ui
                    .small_button(label)
                    .on_hover_text(if paused {
                        "Resume automatic delivery in all windows."
                    } else {
                        "Pause automatic delivery in all windows. The current turn continues."
                    })
                    .clicked()
                {
                    action = Some(Action::Pause(!paused));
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
        }
        if self
            .holds
            .iter()
            .any(|hold| editing.as_ref().is_none_or(|edit| edit.id != hold.id))
        {
            ui.weak("A queued message is being edited in another window.");
        }
        // A long queue must leave the composer and transcript accessible.
        egui::ScrollArea::vertical()
            .id_salt("saved-chat-queue")
            .max_height((ui.ctx().screen_rect().height() * 0.22).clamp(92., 212.))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (index, queued) in rows.iter().enumerate() {
                    ui.push_id(queued.id, |ui| {
                        images(ui, queued);
                        if let Some(editor) =
                            editing.as_mut().filter(|editor| editor.id == queued.id)
                        {
                            let (save, cancel) = editor.show(ui);
                            if save {
                                action = Some(Action::Save);
                            }
                            if cancel {
                                action = Some(Action::Cancel);
                            }
                            return;
                        }
                        let (quote, body) = Quote::split(&queued.prompt);
                        if let Some(quote) = quote {
                            reply::summary(ui, &quote);
                        }
                        ui.horizontal(|ui| {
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
                                    if self.active.is_some()
                                        && !paused
                                        && self.holds.is_empty()
                                        && controls::small_icon_button_tip(
                                            ui,
                                            Icon::ArrowUp,
                                            "Send now",
                                            "Stop the current turn and send this message next",
                                        )
                                        .clicked()
                                    {
                                        action = Some(Action::SendNext(queued.id));
                                    }
                                    if let Some(turn) = self.steerable.filter(|_| !paused)
                                        && steers::button(
                                            ui,
                                            waits(&queued.prompt, queued.plan, turn.plan),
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
                }
            });
        action
    }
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
            Action::Cancel => self.editing = None,
            Action::Delete(index) => return self.unqueue(sessions, index),
            Action::Save => {
                let edit = self.editing.as_mut().ok_or_else(changed)?;
                let message = edit.message();
                edit.lease
                    .as_mut()
                    .filter(|lease| lease.chat == chat)
                    .ok_or_else(changed)?
                    .save(message)?;
                self.editing = None;
            }
            Action::Clear => {
                sessions
                    .chats()?
                    .clear_reviewed_queue(chat, &delivery.ok_or_else(changed)?.version)?;
                self.queued.clear();
                self.stalled = false;
            }
            Action::Pause(paused) => {
                sessions.chats()?.set_queue_paused(
                    chat,
                    paused,
                    &delivery.ok_or_else(changed)?.version,
                )?;
                if !paused {
                    self.stalled = false;
                    self.held = false;
                    self.go_latest();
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
            Action::SendNext(id) => {
                let active = self.queue_state.active.ok_or_else(changed)?;
                let expected = delivery.ok_or_else(changed)?.version.clone();
                let store = sessions.clone();
                self.go_latest();
                self.stalled = false;
                self.pending = Some(Pending {
                    conversation: Some(chat),
                    typed: false,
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
                    if let Some(action) =
                        chat.queue_state
                            .show(ui, &chat.queued, &mut chat.editing, true, |_, _| {})
                    {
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
}
