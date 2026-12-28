//! Opt-in recovery of the composer's actual text. Selection, images,
//! documents, account configuration and generated prompts stay in memory.
mod db;
mod worker;

use super::{Uuid, egui};
use crate::settings::{group, quiet};
use crate::{Desktop, controls};
use egui::{Context, Event, Id, ImeEvent, Key as Button, RichText, Ui};
use regex::Regex;
use ring::digest::{self, SHA256};
use std::{path::Path, sync::LazyLock};
use worker::{Client, Record, Worker};

const MAX_BYTES: usize = 64 * 1024;
pub(crate) const LABEL: &str = "Remember unsent chat text";
const UNAVAILABLE: &str = "Could not save drafts on this device. Previously saved text may remain.";
const ERASE_FAILED: &str =
    "Could not delete saved drafts. Check access to this profile, then retry.";
pub(crate) const CHANGED_FILES: &str = "File changes per turn";
const ENABLE_HINT: &str = "Save text you type or paste in a private, unencrypted file on this device. Drafts expire after 30 days. Turning this off deletes saved drafts for this profile and keeps open text in memory.";
const SKIPPED: &str =
    "This draft includes existing or generated text. Clear it to start a saved draft.";
const SENSITIVE: &str = "This draft may contain private data. It won’t be saved on this device.";
const TOO_LARGE: &str = "This draft exceeded 64 KiB. Clear it to start a saved draft.";

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key([u8; 32]);

impl Key {
    fn new(workspace: &Path, chat: Option<Uuid>, tab: Option<Uuid>, account: Option<&str>) -> Self {
        let (kind, id) = match (chat, tab) {
            (Some(chat), _) => (1, chat),
            (None, Some(tab)) => (2, tab),
            (None, None) => (3, Uuid::nil()),
        };
        let mut hash = digest::Context::new(&SHA256);
        hash.update(&[kind, u8::from(account.is_some())]);
        hash.update(id.as_bytes());
        let bytes = workspace.as_os_str().as_encoded_bytes();
        hash.update(&(bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
        if let Some(name) = account {
            hash.update(name.as_bytes());
        }
        Self(
            hash.finish()
                .as_ref()
                .try_into()
                .expect("SHA-256 has 32 bytes"),
        )
    }
}

/// Avoid saving known credential assignments, access keys, private keys,
/// credentials in URLs, and names of local authentication files.
pub(crate) fn eligible(text: &str) -> bool {
    const SECRETS: &str = r#"(?ix)
            -----begin[^\r\n]*private\skey----- |
            \b(?:gh[pousr]_|github_pat_|glpat-|sk-|xox[baprs]-)[\w-]{8,} |
            \bAKIA[A-Z0-9]{16}\b |
            \bbearer\s+[^\s]{8,} |
            [a-z][a-z0-9+.-]*://[^\s/:]+:[^\s/@]+@ |
            (?:password|passwd|secret|token|api[_-]?key|account[_-]?key|access[_-]?key|private[_-]?key)["'\s]*[:=] |
            --(?:password|passwd|secret|token|api[_-]?key|access[_-]?token)\s+ |
            (?:^|[^\w.-])(?:\.ssh|\.aws|\.gnupg|\.env(?:\.[\w.-]+)?|\.netrc|\.npmrc|\.git-credentials|auth\.json|credentials\.json|id_rsa|id_ed25519)(?:$|[^\w-]) |
            [/\\]credentials(?:$|[^\w-]) |
            [^\s]+\.(?:pem|p12|pfx|key)\b
        "#;
    static PRIVATE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(SECRETS).expect("fixed private draft pattern"));
    !text.trim().is_empty()
        && text.len() <= MAX_BYTES
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        && !PRIVATE.is_match(text)
        && super::hidden::strip(text, None, None).1.is_none()
}

#[derive(Clone, Copy)]
pub(crate) struct Host<'a> {
    client: &'a Client,
    tab: Option<Uuid>,
}

impl Host<'_> {
    /// For the edit of a message in the queue of `chat`, whose message box has its own draft.
    pub fn of_edit(self, chat: Uuid) -> Self {
        Self {
            tab: Some(chat),
            ..self
        }
    }
}

#[derive(Default)]
pub(crate) struct Window {
    requested: Option<bool>,
    worker: Option<Worker>,
    failure: Option<&'static str>,
}

impl Window {
    pub fn host(&self, tab: Option<Uuid>) -> Option<Host<'_>> {
        self.worker.as_ref().map(|worker| Host {
            client: &worker.client,
            tab,
        })
    }

    fn stop(&mut self, erase: bool) -> bool {
        self.worker.take().is_none_or(|w| w.finish(erase))
    }

    pub fn finish(&mut self) {
        self.stop(false);
    }

    fn sync(&mut self, ctx: &Context, profile: &Path, enabled: &mut bool) {
        if self.worker.as_ref().is_some_and(|w| w.client.revoked()) {
            self.stop(false);
            self.requested = Some(false);
            *enabled = false;
            self.failure = Some("Saved drafts were turned off in another window.");
        }
        if self.failure.is_none() && self.worker.as_ref().is_some_and(|w| w.client.failed()) {
            self.failure = Some(UNAVAILABLE);
            crate::toast::info(ctx, UNAVAILABLE);
        }
        let before = self.requested.replace(*enabled);
        if before == Some(*enabled) {
            return;
        }
        self.failure = None;
        if *enabled {
            match Worker::start(ctx, profile, before == Some(false)) {
                Ok(worker) => self.worker = Some(worker),
                Err(_) => self.failure = Some(UNAVAILABLE),
            }
        } else if before == Some(true) {
            let cleared = if self.worker.is_some() {
                self.stop(true)
            } else {
                db::Database::erase(profile).is_ok()
            };
            if !cleared {
                self.failure = Some(ERASE_FAILED);
                crate::toast::info(ctx, ERASE_FAILED);
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.finish();
    }
}

impl Desktop {
    pub(crate) fn sync_chat_drafts(&mut self, ctx: &Context) {
        self.chat_text.sync(
            ctx,
            self.store.profile_dir(),
            &mut self.settings.remember_chat_text,
        );
    }

    pub(crate) fn chat_settings(&mut self, ui: &mut Ui) {
        group(ui, "Turn activity", |ui| {
            controls::switch_row(ui, &mut self.settings.chat_changed_files, CHANGED_FILES);
            quiet(ui, "List changed files and line counts below each reply.");
            let opened = &mut self.settings.chat_behavior.opened_pulls;
            controls::switch_row(ui, opened, super::behavior::OPENED_PULLS);
            quiet(
                ui,
                "List pull requests opened each turn with titles and check results.",
            );
        });
        group(ui, "Drafts", |ui| {
            let now = controls::switch_row(ui, &mut self.settings.remember_chat_text, LABEL);
            if now.changed() {
                self.sync_chat_drafts(ui.ctx());
            }
            quiet(ui, ENABLE_HINT);
            quiet(
                ui,
                "Up to 128 drafts of 64 KiB each. Attachments, replies, generated prompts and recognizable credentials are excluded. Avoid entering secrets.",
            );
            if let Some(error) = self.chat_text.failure {
                ui.colored_label(ui.visuals().error_fg_color, error);
                if error == ERASE_FAILED && ui.button("Retry deletion").clicked() {
                    self.chat_text.requested = Some(true);
                    self.sync_chat_drafts(ui.ctx());
                }
            }
        });
        group(ui, "Chat names", |ui| {
            super::naming::setting(ui, &mut self.settings.chat_auto_name);
        });
    }
}

#[derive(Default)]
pub(super) struct Slot {
    record: Option<Record>,
    known: Option<Id>,
    preedit: Option<Id>,
    local_change: bool,
    excluded: Option<&'static str>,
    prior_external: bool,
    restored: bool,
}

impl Slot {
    /// True when the composer's text goes to another draft from now on.
    pub fn attach(
        &mut self,
        host: Option<Host<'_>>,
        cwd: &Path,
        current: Option<Uuid>,
        account: Option<&str>,
        prompt: &str,
    ) -> bool {
        let Some(host) = host else {
            if self.record.is_some() {
                *self = Self::default();
            }
            return false;
        };
        let key = Key::new(cwd, current, host.tab, account);
        if self
            .record
            .as_ref()
            .is_some_and(|r| r.matches(host.client, key))
        {
            return false;
        }
        *self = Self {
            record: Some(host.client.open(key)),
            known: Some(Id::new(prompt)),
            excluded: (!prompt.is_empty()).then_some(SKIPPED),
            prior_external: !prompt.is_empty(),
            ..Default::default()
        };
        true
    }

    /// The editor opens with `text`, which is saved only once the user changes it.
    pub fn starts(&mut self, text: &str) {
        self.known = Some(Id::new(text));
    }

    /// What was saved for an editor that is gone, once the message box has its own text.
    pub fn left_over(&self, composer: &Self) -> Option<String> {
        if composer.record.as_ref().is_none_or(Record::unread) {
            return None;
        }
        self.record.as_ref()?.take_once()
    }

    /// Whether all in the message box is the user's own.
    pub fn is_own(&self) -> bool {
        self.excluded.is_none()
    }

    /// The user wrote what the message box has now, though elsewhere.
    pub fn wrote(&mut self, text: &str) {
        self.known = Some(Id::new(text));
        (self.excluded, self.prior_external) = (None, false);
        self.save(text, false);
    }

    /// No partial restore of a launch seed, handoff, quoted selection
    /// added by the app, or a path inserted by the picker.
    pub fn injected(&mut self) {
        if self.excluded.is_none()
            && let Some(record) = &self.record
        {
            record.write(None);
        }
        self.excluded = Some(SKIPPED);
        self.local_change = true;
        self.prior_external = true;
        self.restored = false;
    }

    pub fn restore(&mut self, ui: &Ui, field: Id, prompt: &mut String, editable: bool) -> bool {
        let Some(record) = &self.record else {
            return false;
        };
        if !editable
            || self.preedit.is_some()
            || ui.input(|i| {
                i.key_down(Button::Enter)
                    || i.events.iter().any(|e| {
                        matches!(
                            e,
                            Event::Text(_)
                                | Event::Paste(_)
                                | Event::Ime(_)
                                | Event::Cut
                                | Event::Key {
                                    pressed: true,
                                    key: Button::Enter | Button::Backspace | Button::Delete,
                                    ..
                                }
                        )
                    })
            })
        {
            return false;
        }
        let untouched = prompt.is_empty() && !self.local_change && self.excluded.is_none();
        let Some(saved) = record.take(untouched) else {
            return false;
        };
        *prompt = saved;
        let mut state = egui::TextEdit::load_state(ui.ctx(), field).unwrap_or_default();
        let end = egui::text::CCursor::new(prompt.chars().count());
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(end)));
        state.store(ui.ctx(), field);
        self.known = Some(Id::new(prompt.as_str()));
        self.restored = true;
        true
    }

    pub fn before(&mut self, prompt: &str) {
        if self.record.is_none() {
            return;
        }
        let current = Id::new(prompt);
        if self.known.is_some_and(|old| old != current) {
            self.injected();
        }
        self.known = Some(current);
    }

    pub fn edited(&mut self, ui: &Ui, field: Id, text: &str) {
        let Some(record) = &self.record else {
            return;
        };
        let now = Id::new(text);
        let before = self.known.replace(now).unwrap_or(now);
        if super::composer::has_preedit(ui, field) {
            self.preedit.get_or_insert(before);
            return;
        }
        let active = self.preedit.take();
        if active.unwrap_or(before) == now {
            return;
        }
        if active.is_some()
            // On macOS egui-winit has the text stay, whatever ends the composition.
            && ui.ctx().os() != egui::os::OperatingSystem::Mac
            && !ui.input(|i| {
                i.events
                    .iter()
                    .any(|e| matches!(e,Event::Ime(ImeEvent::Commit(s)) if !s.is_empty()))
            })
        {
            // A blur can leave a provisional string in egui's buffer.
            self.excluded = Some(SKIPPED);
            self.prior_external = true;
            return;
        }
        self.local_change = true;
        self.restored = false;
        if text.is_empty() {
            self.excluded = None;
            record.write(None);
            return;
        }
        if self.excluded.is_some() {
            return;
        }
        let undo_external = self.prior_external
            && ui.input(|i| {
                i.modifiers.command && (i.key_pressed(Button::Z) || i.key_pressed(Button::Y))
            });
        self.save(text, undo_external);
    }

    fn save(&mut self, text: &str, undo_external: bool) {
        let Some(record) = &self.record else {
            return;
        };
        self.excluded = if undo_external {
            Some(SKIPPED)
        } else if text.len() > MAX_BYTES {
            Some(TOO_LARGE)
        } else if !text.trim().is_empty() && !eligible(text) {
            Some(SENSITIVE)
        } else {
            None
        };
        self.prior_external |= self.excluded.is_some();
        let save = self.excluded.is_none() && !text.trim().is_empty();
        record.write(save.then_some(text));
    }

    /// Whether `added` would still be saved as part of the draft.
    pub fn saves(&self, prompt: &str, added: &str) -> bool {
        self.record.is_some()
            && self.excluded.is_none()
            && prompt.len() + added.len() <= MAX_BYTES
            && eligible(added)
    }

    /// The name this composer's draft has in the profile, while drafts are kept.
    pub fn scope(&self) -> Option<String> {
        self.record.as_ref().map(Record::scope)
    }

    pub fn ticket(&self) -> Option<worker::Ticket> {
        self.record.as_ref().map(Record::ticket)
    }

    pub fn clear(&mut self) {
        if let Some(record) = &self.record {
            record.write(None);
        }
        *self = Self::default();
    }

    pub fn status(&self, ui: &mut Ui, has_extras: bool) {
        let Some(record) = &self.record else {
            return;
        };
        let warning = match record.error() {
            Some(db::Error::Changed) => {
                Some("A newer draft is saved. Edits in this window won’t replace it.")
            }
            Some(db::Error::Unavailable) => Some(UNAVAILABLE),
            Some(db::Error::Disabled) => Some("Saving drafts is turned off."),
            None => self.excluded,
        };
        if let Some(warning) = warning {
            ui.colored_label(ui.visuals().warn_fg_color, warning);
        } else if self.restored {
            ui.label(
                RichText::new(
                    "Restored unsent text. Check any attachments and replies before sending.",
                )
                .small()
                .weak(),
            );
        } else if has_extras {
            ui.label(
                RichText::new(
                    "Only message text will be restored. Files and replies stay in this window.",
                )
                .small()
                .weak(),
            );
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
