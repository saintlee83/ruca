//! Optional Codex questions are separate from blocking asks. Opening or
//! skipping a card never writes to the composer or resumes a tool.
use super::{
    Chats, Conversation, Duration, Instant, Job, Path, PathBuf, Provider, Store, Turn, Uuid, egui,
    hidden, usage_limit,
};
use ruca_sessions::chat::async_questions::Card;
use std::io;

const SCOPE: &str = "Reply in the message box. Skipping hides this card in every view of this chat. Earlier cards stay hidden. No answer is sent.";

#[derive(Clone, PartialEq, Eq)]
struct Source {
    chat: Uuid,
    workspace: PathBuf,
    created: u64,
}

#[derive(Default)]
enum Retry {
    #[default]
    Available,
    Waiting(Instant),
    Used,
}

#[derive(Default)]
pub(super) struct Questions {
    source: Option<Source>,
    due: bool,
    reading: Option<(Instant, Job<Option<Card>>)>,
    retry: Retry,
    checked: Option<Instant>,
    shown: Option<Card>,
    page: usize,
    first_frame: Option<u64>,
    skipping: Option<Job<bool>>,
    failed: bool,
}

fn eligible(chat: &Conversation, workspace: &Path) -> bool {
    chat.provider == Provider::Codex
        && chat.cwd == workspace
        && chat.imported.is_none()
        && chat.account.as_ref().is_none_or(|account| account.active)
}

impl Source {
    fn open(&self, sessions: &Store) -> io::Result<Chats> {
        let chats = sessions.chats()?;
        let info = chats.info(self.chat)?;
        if info.created_ms != self.created || !eligible(&info, &self.workspace) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(chats)
    }
}

impl Questions {
    /// Called only when the shared chat connection reports a change or
    /// the user revisits a chat. The sessions API verifies the original
    /// asynchronous delivery and excludes bot, team and worker messages.
    pub(super) fn read(
        &mut self,
        chats: &Chats,
        conversation: Option<&Conversation>,
        owner: Option<Uuid>,
        workspace: &Path,
        turns: &[Turn],
    ) {
        // One indexed existence check on the existing connection. Folder
        // and account checks, decoding and writes belong off the UI thread.
        let source = conversation
            .filter(|chat| owner.is_none() && eligible(chat, workspace))
            .filter(|chat| chats.has_async_questions(chat.id).unwrap_or(false))
            .map(|chat| Source {
                chat: chat.id,
                workspace: workspace.to_owned(),
                created: chat.created_ms,
            });
        // A client using an earlier schema may only mark the turn itself.
        // Never repaint a cleared question while a new check is underway.
        let cleared = self.shown.as_ref().is_some_and(|card| {
            turns
                .iter()
                .any(|turn| turn.context_cleared && turn.number >= card.turn)
        });
        if self.source != source || cleared {
            *self = Self {
                source,
                ..Default::default()
            };
        }
        self.due = self.source.is_some();
        self.retry = Retry::Available;
    }

    fn update(&mut self, card: Option<Card>) {
        if self.shown != card {
            self.page = 0;
            self.first_frame = None;
            self.failed = false;
            self.shown = card;
        }
    }

    fn refresh(&mut self, ctx: &egui::Context, sessions: &Store) {
        // A directory or account can be replaced without any SQLite write.
        // Only an open, displayed card needs these periodic checks.
        const RECHECK: Duration = Duration::from_secs(3);
        const EXPIRE: Duration = Duration::from_secs(10);
        if self.skipping.is_some() {
            if self.checked.is_some_and(|at| at.elapsed() >= EXPIRE) {
                self.update(None);
            }
            return;
        }
        if let Some((started, result)) = self
            .reading
            .as_ref()
            .and_then(|(at, job)| job.poll().map(|r| (*at, r)))
        {
            self.reading = None;
            if started.elapsed() >= EXPIRE {
                // Rendering may have paused before even the first reply.
                // There is no displayed card to schedule its next check.
                self.update(None);
                self.due = self.source.is_some();
            } else if !self.due {
                // Reject an earlier read if a later store change won.
                self.checked = Some(started);
                match &result {
                    Ok(_) => self.retry = Retry::Available,
                    Err(error)
                        if matches!(self.retry, Retry::Available)
                            && !matches!(
                                error.kind(),
                                io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                            ) =>
                    {
                        self.retry = Retry::Waiting(Instant::now() + RECHECK);
                    }
                    Err(_) => (),
                }
                self.update(result.ok().flatten());
            }
        }
        if let Retry::Waiting(at) = self.retry {
            if let Some(wait) = at.checked_duration_since(Instant::now()) {
                ctx.request_repaint_after(wait);
            } else {
                self.retry = Retry::Used;
                self.due = self.source.is_some();
            }
        }
        if self.shown.is_some() && self.checked.is_none_or(|at| at.elapsed() >= RECHECK) {
            self.due |= self.reading.is_none();
            if self.checked.is_none_or(|at| at.elapsed() >= EXPIRE) {
                self.update(None);
            }
        }
        if self.due
            && self.reading.is_none()
            && let Some(source) = self.source.clone()
        {
            self.due = false;
            let sessions = sessions.clone();
            let job = Job::start(ctx, move || {
                let Some(mut card) = source.open(&sessions)?.async_questions(source.chat)? else {
                    return Ok(None);
                };
                if card.session_id != source.chat || card.questions.is_empty() {
                    return Ok(None);
                }
                // Make hidden characters visible, as in a blocking question.
                // Keep the exact item ID issued for the original text.
                for question in &mut card.questions {
                    question.title = hidden::reveal(&question.title);
                    for option in &mut question.options {
                        *option = hidden::reveal(option);
                    }
                }
                Ok(Some(card))
            });
            self.reading = Some((Instant::now(), job));
        }
    }

    pub(super) fn poll(&mut self) -> bool {
        let Some(result) = self.skipping.as_ref().and_then(Job::poll) else {
            return false;
        };
        self.skipping = None;
        self.failed = result.is_err();
        if !self.failed || result.is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied) {
            // Another window may already have skipped the same card.
            self.update(None);
        }
        true
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        sessions: &Store,
        current: Option<Uuid>,
        cwd: &Path,
        enabled: bool,
    ) {
        if current.is_none() {
            return;
        }
        self.refresh(ui.ctx(), sessions);
        let Some(source) = self.source.as_ref().filter(|s| Some(s.chat) == current) else {
            return;
        };
        let Some(card) = self.shown.as_ref().filter(|c| c.session_id == source.chat) else {
            return;
        };
        let count = card.questions.len();
        if count == 0 {
            return;
        }
        let frame = ui.ctx().cumulative_frame_nr();
        // A click for the previous card cannot be applied to a replacement
        // that appeared in the same place during this frame.
        let ready = *self.first_frame.get_or_insert(frame) < frame;
        if !ready {
            ui.ctx().request_repaint();
        }
        let mut skip = false;
        let page = &mut self.page;
        let busy = self.skipping.is_some();
        let key = (
            "codex-async-questions",
            card.session_id,
            card.turn,
            &card.item_id,
        );
        ui.push_id(key, |ui| {
            usage_limit::card(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.horizontal_wrapped(|ui| {
                    ui.strong(if count > 1 {
                        "Optional Codex questions"
                    } else {
                        "Optional Codex question"
                    });
                    ui.weak(format!("Turn {}", card.turn));
                });
                if count > 1 {
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(*page > 0, egui::Button::new("Previous question").small())
                            .clicked()
                        {
                            *page -= 1;
                        }
                        ui.weak(format!("{} of {count}", *page + 1));
                        if ui
                            .add_enabled(
                                *page + 1 < count,
                                egui::Button::new("Next question").small(),
                            )
                            .clicked()
                        {
                            *page += 1;
                        }
                    });
                }
                let question = &card.questions[*page];
                egui::ScrollArea::vertical()
                    .id_salt(("question", *page))
                    .max_height(156.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(&question.title).selectable(true).wrap());
                        for option in &question.options {
                            ui.add(
                                egui::Label::new(format!("• {option}"))
                                    .selectable(true)
                                    .wrap(),
                            );
                        }
                    });
                ui.separator();
                ui.add(egui::Label::new(egui::RichText::new(SCOPE).weak()).wrap());
                let label = if busy {
                    "Skipping…".to_owned()
                } else if count > 1 {
                    format!("Skip all {count} questions")
                } else {
                    "Skip this question".to_owned()
                };
                skip = ui
                    .add_enabled(ready && enabled && !busy, egui::Button::new(label).wrap())
                    .clicked();
                if self.failed {
                    ui.weak("Could not skip this card. Check the current question and try again.");
                }
            });
        });
        if skip {
            let item = card.item_id.clone();
            let source = source.clone();
            let cwd = cwd.to_owned();
            let store = sessions.clone();
            self.failed = false;
            self.reading = None;
            self.skipping = Some(Job::start(ui.ctx(), move || {
                if ruca_workspace::reach::real(&cwd)? != source.workspace {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                // The session transaction checks this exact item against
                // the newest question and context boundary under its lock.
                source
                    .open(&store)?
                    .skip_async_questions(source.chat, &item)
            }));
        }
    }
}

#[cfg(test)]
mod tests;
