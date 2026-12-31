//! Keeps what is in a message box and not sent yet: its text, the pictures, pasted texts and files
//! that are held only there, which files of the disk are attached, and how a new chat is set up. The
//! message that is replied to and generated prompts nobody changed stay in memory.
mod db;
pub(crate) use db::reconnect_drafts;
mod keep;
mod worker;

use super::{Provider, Uuid, egui};
use crate::settings::{group, quiet};
use crate::{Desktop, controls};
use db::Draft;
use egui::{Context, Id, RichText, Ui};
pub(super) use keep::{About, Way, still};
use regex::Regex;
use ring::digest::{self, SHA256};
use ruca_sessions::chat::shell_env;
use std::{
    path::Path,
    sync::{Arc, LazyLock},
    time::Duration,
};
use worker::{Client, Record, Worker};

const MAX_BYTES: usize = 64 * 1024;
pub(crate) const LABEL: &str = "Remember unsent chat text";
const UNAVAILABLE: &str = "Could not save drafts on this device. Previously saved text may remain.";
const ERASE_FAILED: &str =
    "Could not delete saved drafts. Check access to this profile, then retry.";
pub(crate) const CHANGED_FILES: &str = "File changes per turn";
const HINT: &str = "What you write in a message box and do not send survives quitting, a crash and an update, with the pictures and pasted texts in it. A draft is gone from the disk once it is sent or emptied, and after 30 days in which you did not open its chat. Turning this off deletes all of them and keeps open text in memory.";
const FORGET: &str = "All messages you did not send are deleted from this device, with the pictures and pasted texts in them, also those of chats that are closed. What is in an open message box stays there until Ruca ends.";
const LIMITS: &str = "Up to 128 drafts of 64 KiB, and 256 MiB of attachments. Files on the disk are kept as their path. Text with recognizable credentials is not saved. The message box says when a draft is not saved, and Ruca asks before it quits.";
const SENSITIVE: &str = "Not saved on this device: this draft may contain private data.";
const TOO_LARGE: &str = "Not saved on this device: this draft is longer than 64 KiB.";
const FULL: &str =
    "Not saved on this device: 128 drafts are saved already. Send or empty one of them.";
const LEFT_OUT: &str = "Not all attachments are saved on this device: one may contain private data, or those of all drafts exceed 256 MiB.";
const RESTORED: &str = "Restored your unsent message. Check it before sending.";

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

pub(crate) fn eligible(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_BYTES && !private(text)
}

/// Avoid saving known credential assignments, access keys, private keys,
/// credentials in URLs, and names of local authentication files.
pub(super) fn private(text: &str) -> bool {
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
    text.chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        || PRIVATE.is_match(text)
        || super::hidden::strip(text, None, None).1.is_some()
}

/// [`About::Bot`] in JSON.
const BOT: &str = r#""bot""#;

/// What is attached to an unsent message, as it is kept.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Piece {
    pub id: Uuid,
    /// What it is and how it is to be sent, in JSON.
    pub about: String,
    /// What is held nowhere else. None also while it is read from the file again.
    pub bytes: Option<Arc<[u8]>>,
}

impl Piece {
    /// Whether its bytes are text that is not saved.
    fn private(&self) -> bool {
        let text = self.bytes.as_deref().map(std::str::from_utf8);
        matches!(text, Some(Ok(text)) if private(text))
    }

    /// Whether a name, a path or a note of it is text that is not saved.
    fn tells(&self) -> bool {
        fn any(value: &serde_json::Value) -> bool {
            match value {
                serde_json::Value::String(text) => private(text),
                serde_json::Value::Array(list) => list.iter().any(any),
                serde_json::Value::Object(fields) => fields.values().any(any),
                _ => false,
            }
        }
        // As it was written: JSON puts a backslash before each quote, which hides a credential.
        match serde_json::from_str(&self.about) {
            Ok(about) => any(&about),
            Err(_) => private(&self.about),
        }
    }

    /// Whether it is how a new chat is set up, and nothing that is sent.
    pub fn sets_up(&self) -> bool {
        self.id.is_nil() || self.about == BOT
    }

    /// The same as `other` but for its bytes, which never change.
    pub fn is(&self, other: &Self) -> bool {
        self.id == other.id && self.about == other.about
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Host<'a> {
    client: &'a Client,
    tab: Option<Uuid>,
    /// The agents a new chat can be held with.
    pub offered: &'a [Provider],
    /// More of them may be found, as the login shell has not said yet where they are.
    pub searching: bool,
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
    settled: bool,
    /// The user switches it off, and is asked about the drafts.
    forgets: bool,
    /// The installed agents that are not switched off in Settings.
    offered: Vec<Provider>,
    searching: bool,
    /// The login shell was still read at the last look.
    reading: bool,
}

/// Whether saving drafts was switched off before, by this Ruca or an earlier one, which wrote the
/// same setting where nobody had touched it: only switching it off has left the file there.
fn declined(profile: &Path) -> bool {
    let file = profile.join(db::DIRECTORY).join(db::FILE);
    file.symlink_metadata().is_ok()
}

impl Window {
    pub fn host(&self, tab: Option<Uuid>) -> Option<Host<'_>> {
        self.worker.as_ref().map(|worker| Host {
            client: &worker.client,
            tab,
            offered: &self.offered,
            searching: self.searching,
        })
    }

    fn stop(&mut self, erase: bool) -> bool {
        self.worker.take().is_none_or(|w| w.finish(erase))
    }

    pub fn finish(&mut self) {
        self.stop(false);
    }

    /// Deletes the draft of a chat that was deleted, also if it was not opened in this window.
    pub fn forget(&self, workspace: &Path, chat: Option<Uuid>, tab: Option<Uuid>) {
        if let Some(worker) = &self.worker {
            worker.client.forget(Key::new(workspace, chat, tab, None));
        }
    }

    /// The same for a chat of a bot or a group, which can have a provider account, and for the
    /// edits of its queued messages.
    pub fn forget_chat(&self, cwd: &Path, chat: Uuid, account: Option<&str>) {
        let Some(worker) = &self.worker else { return };
        // A window names its folder without the prefix that Windows gives the one in the store.
        for cwd in [cwd, ruca_workspace::simplified_path(cwd)] {
            for account in [None, account] {
                for (chat, tab) in [(Some(chat), None), (None, Some(chat))] {
                    worker.client.forget(Key::new(cwd, chat, tab, account));
                }
            }
        }
    }

    /// Writes what is still waiting. Only once until Ruca goes on, as the window waits for it.
    pub fn settle(&mut self) {
        if !std::mem::replace(&mut self.settled, true)
            && let Some(worker) = &self.worker
        {
            worker.client.flush(Duration::from_secs(2));
        }
    }

    pub fn goes_on(&mut self) {
        self.settled = false;
    }

    pub(super) fn sync(&mut self, ctx: &Context, profile: &Path, enabled: &mut bool) {
        if self.worker.as_ref().is_some_and(|w| w.client.revoked()) {
            self.stop(false);
            self.requested = Some(false);
            *enabled = false;
            self.failure = Some("Saving drafts is off for this profile.");
        }
        if let Some(worker) = &self.worker {
            match (worker.client.failed(), self.failure) {
                (true, None) => {
                    self.failure = Some(UNAVAILABLE);
                    crate::toast::info(ctx, UNAVAILABLE);
                }
                (false, Some(UNAVAILABLE)) => self.failure = None,
                _ => {}
            }
        }
        if self.requested.is_none() && !*enabled {
            *enabled = !declined(profile);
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

    pub(crate) fn offer_chat_agents(&mut self, ctx: &Context) {
        let offered: Vec<_> = self.agents.iter().map(|agent| agent.id).collect();
        let reading = shell_env::status() == shell_env::Status::Reading;
        let text = &mut self.chat_text;
        text.offered = super::available(&offered);
        // The agents are looked for later in the frame that first sees the end.
        text.searching = std::mem::replace(&mut text.reading, reading) || reading;
        if text.searching && !reading {
            ctx.request_repaint();
        }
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
            let mut on = self.settings.remember_chat_text;
            if controls::switch_row(ui, &mut on, LABEL).changed() {
                self.chat_text.forgets = !on;
                self.settings.remember_chat_text |= on;
                self.sync_chat_drafts(ui.ctx());
            }
            if self.chat_text.forgets
                && let Some(answer) = controls::confirm_always(
                    ui.ctx(),
                    "forget-drafts",
                    "Delete unsent messages?",
                    FORGET,
                    "Turn Off and Delete",
                )
            {
                self.chat_text.forgets = false;
                if matches!(answer, controls::Answer::Confirm { .. }) {
                    self.settings.remember_chat_text = false;
                    self.sync_chat_drafts(ui.ctx());
                }
            }
            quiet(ui, HINT);
            let place = self.store.profile_dir().join(db::DIRECTORY);
            quiet(
                ui,
                &format!(
                    "They are in {}. Only you can read that folder, but it is not encrypted.",
                    place.display()
                ),
            );
            quiet(ui, LIMITS);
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

/// What the store had for a message box, and whether it goes above what is in there now.
pub(super) struct Back {
    pub text: String,
    pub pieces: Vec<Piece>,
    pub above: bool,
    /// Not what another tab wrote since.
    pub first: bool,
}

/// What a message box holds, compared as a whole.
fn stands(text: &str, pieces: &[Piece]) -> Id {
    let pieces: Vec<_> = pieces.iter().map(|p| (p.id, &p.about)).collect();
    Id::new((text, pieces))
}

fn blank(text: &str, pieces: &[Piece]) -> bool {
    text.trim().is_empty() && pieces.is_empty()
}

/// Whether nothing is written or attached. How the chat is set up can still be there.
fn wordless(text: &str, pieces: &[Piece]) -> bool {
    text.trim().is_empty() && pieces.iter().all(Piece::sets_up)
}

/// Keeps one message box. Each frame it is told what the box holds, however that came there.
#[derive(Default)]
pub(super) struct Slot {
    record: Option<Record>,
    /// The places these words were kept in before, until they are kept in the new one.
    moved: Vec<Record>,
    /// What was handed over, or was read, last.
    known: Option<Id>,
    /// Words that nobody wrote here, which are not kept until they are changed.
    seed: Option<Id>,
    /// What the draft is sent by. One that was read has it only until it is changed, as another
    /// window can still show it.
    id: Option<Uuid>,
    before: Option<Uuid>,
    read: bool,
    refused: Option<&'static str>,
    restored: bool,
}

impl Slot {
    /// A review can only fill an empty box after its kept draft has arrived.
    pub(super) fn settled(&self) -> bool {
        self.record
            .as_ref()
            .is_none_or(|record| record.loaded() && !record.news())
    }

    /// True when the composer's text goes to another draft from now on.
    pub fn attach(
        &mut self,
        host: Option<Host<'_>>,
        cwd: &Path,
        current: Option<Uuid>,
        account: Option<&str>,
    ) -> bool {
        let Some(host) = host else {
            if self.record.is_some() {
                *self = Self {
                    seed: self.seed,
                    ..Self::default()
                };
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
        let mut moved = std::mem::take(&mut self.moved);
        moved.extend(self.record.take().filter(|_| self.id.is_some()));
        *self = Self {
            record: Some(host.client.open(key)),
            moved,
            seed: self.seed,
            before: self.id,
            ..Default::default()
        };
        true
    }

    /// The editor opens with `text`, which is kept only once the user changes it.
    pub fn starts(&mut self, text: &str) {
        self.seed = Some(stands(text, &[]));
    }

    /// What was saved for an editor that is gone, once the message box has its own text.
    pub fn left_over(&mut self, composer: &Self) -> Option<Back> {
        let loaded = composer.record.as_ref().is_some_and(Record::loaded);
        if !loaded || composer.known.is_none() || self.known.is_some() {
            return None;
        }
        let record = self.record.as_ref().filter(|record| record.news())?;
        self.known = Some(stands("", &[]));
        let Draft { id, text, pieces } = record.take_once()?;
        self.id = Some(id);
        Some(Back {
            text,
            pieces,
            above: true,
            first: true,
        })
    }

    /// These words come from `other`, which keeps them until they are kept here.
    pub fn takes_over(&mut self, other: &mut Self) {
        self.moved.extend(other.record.take());
    }

    /// The box is one of several with a draft of their own in the same place, and takes over none
    /// of them.
    pub fn alone(&self) {
        if let Some(record) = &self.record {
            record.pass();
        }
    }

    /// What was kept and is not in the message box yet. Call [`Slot::holds`] with what is there
    /// then.
    pub fn take(&mut self, text: &str, pieces: &[Piece]) -> Option<Back> {
        let record = self.record.as_ref().filter(|record| record.news())?;
        let now = stands(text, pieces);
        let first = self.known.is_none();
        // What was written here since is not replaced. It is not kept either, and says so.
        if !first && self.known != Some(now) {
            return None;
        }
        let kept = record.take()?;
        if wordless(text, pieces) {
            // It was emptied before it was known what is kept here.
            self.leave_places();
        }
        let Some(Draft {
            id,
            text: words,
            pieces: kept,
        }) = kept
        else {
            if first || blank(text, pieces) {
                // What is in there already is new to the store.
                self.known = blank(text, pieces).then_some(now);
                return None;
            }
            // Another tab sent or emptied it.
            *self = Self {
                record: self.record.take(),
                ..Self::default()
            };
            return Some(Back {
                text: String::new(),
                pieces: vec![],
                above: false,
                first,
            });
        };
        (self.id, self.before, self.read) = (Some(id), None, true);
        (self.refused, self.restored) = (None, first && !wordless(&words, &kept));
        let above = first && !blank(text, pieces) && stands(&words, &kept) != now;
        Some(Back {
            text: words,
            pieces: kept,
            above,
            first,
        })
    }

    /// The box now has what [`Slot::take`] gave. If that went above other words, all of it is
    /// kept as a new draft.
    pub fn holds(&mut self, text: &str, pieces: &[Piece], above: bool) {
        self.known = (!above).then(|| stands(text, pieces));
    }

    /// Hands over what the box holds, if that changed. `notes` say what the text mentions.
    pub fn keep(&mut self, text: &str, pieces: &[Piece], notes: impl FnOnce() -> String) {
        let Some(record) = self.record.as_ref().filter(|record| record.loaded()) else {
            return;
        };
        let now = stands(text, pieces);
        // What was kept comes first.
        if self.known == Some(now) || self.known.is_none() && record.news() {
            return;
        }
        self.known = Some(now);
        self.restored = false;
        self.refused = None;
        if blank(text, pieces) || self.unwritten(text, pieces) {
            if self.id.take().is_some() {
                record.write(None);
            }
            (self.before, self.read) = (None, false);
        } else {
            if self.read || self.id.is_none() {
                self.before = self.id.or(self.before);
                self.id = Some(Uuid::new_v4());
                self.read = false;
            }
            let body = text.to_owned() + &notes();
            if private(text) {
                self.refused = Some(SENSITIVE);
                record.write(None);
                return;
            }
            if body.len() > MAX_BYTES {
                // What was kept until now stays: a part of it is better than nothing.
                self.refused = Some(TOO_LARGE);
                return;
            }
            let draft = self.id.map(|id| Draft {
                id,
                text: body,
                pieces: pieces.to_vec(),
            });
            record.write_from(draft, std::mem::take(&mut self.moved));
        }
        self.leave_places();
    }

    /// Whether the box still has the words that nobody wrote here, however the chat is set up.
    fn unwritten(&self, text: &str, pieces: &[Piece]) -> bool {
        self.seed.is_some_and(|seed| {
            let sent = pieces.iter().filter(|piece| !piece.sets_up()).cloned();
            seed == stands(text, &sent.collect::<Vec<_>>())
        })
    }

    /// The box that had `before` shows `now` instead, which nobody chose: what is kept stays until
    /// the box is changed.
    pub fn shows(&mut self, text: &str, before: &[Piece], now: &[Piece]) {
        if self.known == Some(stands(text, before)) {
            self.known = Some(stands(text, now));
        }
    }

    fn leave_places(&mut self) {
        for moved in self.moved.drain(..) {
            moved.write(None);
        }
    }

    /// Whether nothing is lost when Ruca ends now. Blanks and words nobody wrote do not count.
    pub fn kept(&self, text: &str, pieces: &[Piece]) -> bool {
        let now = stands(text, pieces);
        wordless(text, pieces)
            || self.unwritten(text, pieces)
            || self.known == Some(now)
                && self.refused.is_none()
                && self.record.as_ref().is_some_and(Record::saved)
    }

    /// The name this composer's draft has in the profile, while drafts are kept.
    pub fn scope(&self) -> Option<String> {
        self.record.as_ref().map(Record::scope)
    }

    pub fn ticket(&self) -> Option<worker::Ticket> {
        self.record.as_ref().map(Record::ticket)
    }

    /// What the draft was kept by, for the store of the chats to remember that it was sent.
    /// What is written from now on is another message.
    pub fn sends(&mut self) -> Vec<Uuid> {
        self.read = true;
        self.id.into_iter().chain(self.before).collect()
    }

    /// It was not sent, or was sent already: another try is another message.
    pub fn renew(&mut self) {
        self.read = true;
        self.known = self.known.filter(|_| self.id.is_none());
    }

    pub fn clear(&mut self) {
        for record in self.record.iter().chain(&self.moved) {
            record.write(None);
        }
        *self = Self::default();
    }

    pub fn status(&self, ui: &mut Ui) {
        let Some(record) = &self.record else {
            return;
        };
        let warning = match record.error() {
            Some(db::Error::Changed) => {
                Some("A newer draft is saved. Edits in this window won’t replace it.")
            }
            Some(db::Error::Unavailable) => Some(UNAVAILABLE),
            Some(db::Error::Disabled) => Some("Saving drafts is turned off."),
            Some(db::Error::Full) => Some(FULL),
            None if record.left_out() => Some(LEFT_OUT),
            None => self.refused,
        };
        if let Some(warning) = warning {
            ui.colored_label(ui.visuals().warn_fg_color, warning);
        } else if self.restored {
            ui.label(RichText::new(RESTORED).small().weak());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
