//! General files have no provider upload field. A selected file is only a
//! draft chip until the user chooses an explicit workspace reference or
//! reviews and approves including its UTF-8 text in this message.

mod kept;
mod source;
use super::{Job, Store, Uuid, Workspace, controls, egui, hidden, pictures::media::text::Text};
use crate::icons::Icon;
use cap_std::fs::Dir;
use egui::{Id, RichText, Ui};
use ruca_sessions::chat::{Chats, Conversation, files, groups};
use source::{Permission, Review, Source};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_FILES: usize = files::MAX;
pub(super) const TOO_MANY: &str = "Choose at most 16 files.";
const MAX_PROMPT: usize = 128 * 1024;
/// Orca's threshold: a paste this long becomes an attachment.
const LONG_PASTE: usize = 32 * 1024;
/// The longest paste that becomes a file.
const MAX_PASTE: usize = 16 * 1024 * 1024;
const PASTE_TOO_LARGE: &str = "This text is larger than 16 MiB and was not pasted. It is still on the clipboard: save it as a file and attach that.";
const PASTE_TOO_LONG: &str = "This paste puts your message over the 128 KiB limit for one message. Shorten it before sending.";
pub(super) const EXPLANATION: &str = "Choosing Include contents sends this text with your next message and saves it in chat history. Check for sensitive information first.";
pub(super) const LIMIT_NOTICE: &str = "Only complete UTF-8 documents up to 64 KiB can be included.";
const COPIES: &str = "Attach a copy: this chat keeps a copy of the file as it is when you send, and the agent can open that copy.";
const ROOM_COPIES: &str = "Attach a copy: each bot that answers gets its own copy of the file as it is when you send, and can open that copy.";
pub(super) use source::{Copy, eligible, mention};

pub(super) fn identity(chat: &Conversation) -> Id {
    let account = chat.account.as_ref().map(|a| a.name.as_str());
    Id::new((
        chat.id,
        &chat.cwd,
        std::mem::discriminant(&chat.provider),
        account,
    ))
}

/// How a dropped file reads in plain text for an agent working in a checkout of `root`.
pub(crate) fn reference(root: &Path, path: PathBuf) -> io::Result<String> {
    Source::chosen(root, path)?.written()
}

fn header(name: &str) -> String {
    format!("\n\nAttachment: {}\n", files::name(name))
}

/// The text of a document may itself contain @references. Those were
/// not independently chosen workspace images and must not trigger reads.
pub(super) fn authored(prompt: &str) -> &str {
    prompt
        .split_once("\n\nAttachment: ")
        .map_or(prompt, |(typed, _)| typed)
}

/// Who can have a copy of a file.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Copies {
    Nobody,
    /// The one chat that gets the message. A file of its workspace goes as a reference instead.
    Chat,
    /// Each bot of a room that answers. It may work in another folder, so any file can go.
    Bots,
}

impl Copies {
    /// The most text one message takes there.
    fn limit(self) -> usize {
        match self {
            Self::Bots => groups::TEXT_LIMIT,
            Self::Chat | Self::Nobody => MAX_PROMPT,
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Bots => ROOM_COPIES,
            Self::Chat | Self::Nobody => COPIES,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Destination<'a> {
    pub id: Id,
    pub workspace: Workspace<'a>,
    pub chat: Option<Uuid>,
    pub identity: Option<Id>,
    pub copies: Copies,
    pub sessions: &'a Store,
}

impl Destination<'_> {
    fn root(self) -> io::Result<Dir> {
        let files = self
            .workspace
            .files
            .filter(|files| files.path == self.workspace.cwd)
            .ok_or_else(|| io::Error::other("Reopen this file's workspace."))?;
        files.root.try_clone()
    }
}

/// The file that was checked, what is sent of it, and the hidden characters that went.
type Checked = (Source, Permission, Option<hidden::Removal>);

struct Pick {
    id: Uuid,
    source: Source,
    approved: Option<Permission>,
    checking: Option<Job<Checked>>,
    /// How it was to be sent before it came back, until that is chosen again.
    again: Option<kept::Chosen>,
}

#[derive(Default)]
struct Bucket {
    owner: Option<Id>,
    /// The folder of the files that are named without one.
    folder: PathBuf,
    items: Vec<Pick>,
}

enum Action {
    None,
    Remove,
    Reference,
    Copy,
    Review,
    Preview,
    /// Pasted text in the message, or as a file with it.
    Paste(Permission),
}

impl From<Copy> for Pick {
    fn from(copy: Copy) -> Self {
        let (source, permission) = copy.agreed();
        Self {
            id: Uuid::new_v4(),
            source,
            approved: Some(permission),
            checking: None,
            again: None,
        }
    }
}

impl Pick {
    /// Whether it is pasted text that is part of the message.
    fn is_text(&self) -> bool {
        matches!(self.source, Source::Pasted { .. })
            && matches!(self.approved, Some(Permission::Contents { .. }))
    }

    fn name(&self) -> &str {
        match self.source {
            Source::Pasted { .. } if !self.is_text() => source::PASTED_FILE,
            _ => self.source.name(),
        }
    }

    /// The other way to send pasted text, if it can go that way.
    fn other_way(&self, to: Copies) -> Option<(&'static str, Permission)> {
        let Source::Pasted { text, .. } = &self.source else {
            return None;
        };
        let size = text.len();
        match &self.approved {
            Some(Permission::Copy { .. }) => {
                let fits = header(self.source.name()).len() + size <= to.limit();
                let text = text.clone();
                let contents = Permission::Contents { text, stamp: None };
                fits.then_some(("Include as text", contents))
            }
            Some(Permission::Contents { .. }) if to != Copies::Nobody => {
                let size = size as u64;
                Some(("Send as a file", Permission::Copy { size, stamp: None }))
            }
            _ => None,
        }
    }

    fn copyable(&self, to: Destination<'_>) -> bool {
        match self.source {
            Source::External(..) => to.copies != Copies::Nobody,
            Source::Workspace(..) => to.copies == Copies::Bots,
            _ => false,
        }
    }

    /// `copy`: whether one can be attached.
    fn row(&self, ui: &mut Ui, to: Copies, copy: bool, editable: bool, restore: bool) -> Action {
        let mut action = Action::None;
        ui.horizontal_wrapped(|ui| {
            let name = self.name();
            let label = match &self.approved {
                Some(Permission::Reference { token, .. }) => format!("Reference · {token}"),
                Some(Permission::Contents { text, .. })
                    if matches!(self.source, Source::Pasted { .. }) =>
                {
                    format!("{name} · {} bytes", text.len())
                }
                Some(Permission::Contents { text, .. }) => {
                    format!("Contents · {name} · {} bytes", text.len())
                }
                Some(Permission::Copy { size, .. }) => {
                    format!("Copy · {name} · {}", files::size(*size))
                }
                None if matches!(self.source, Source::External(..)) => {
                    format!("External file · {name}")
                }
                None => name.into(),
            };
            let clear = ui.add_enabled_ui(editable, |ui| {
                controls::small_icon_button(ui, Icon::Close, &format!("Remove file {name}"))
            });
            if clear.inner.clicked() {
                action = Action::Remove;
            }
            let checking = self.checking.is_some();
            let title = ui.add(
                egui::Label::new(RichText::new(&label).small())
                    .truncate()
                    .sense(egui::Sense::click()),
            );
            let title = title.on_hover_text(format!("{label}\nOpen preview"));
            if title.clicked() && editable && !checking {
                action = Action::Preview;
            }
            if checking {
                crate::motion::spinner(ui);
            }
            if let Some(token) = self.source.token() {
                let label = if matches!(self.approved, Some(Permission::Reference { .. })) {
                    "Refresh @reference"
                } else {
                    "Use @reference"
                };
                let button = egui::Button::new(label).small();
                let hint = format!("Send {token}. The agent can read the file when it runs.");
                if ui
                    .add_enabled(editable && !checking, button)
                    .on_hover_text(hint)
                    .clicked()
                {
                    action = Action::Reference;
                }
            }
            if copy {
                let button = egui::Button::new("Attach a copy").small();
                let button = ui.add_enabled(editable && !checking, button);
                if button.on_hover_text(to.hint()).clicked() {
                    action = Action::Copy;
                }
            }
            if let Some((label, permission)) = self.other_way(to) {
                let button = egui::Button::new(label).small();
                if ui.add_enabled(editable, button).clicked() {
                    action = Action::Paste(permission);
                }
            }
            if matches!(self.source, Source::Kept { .. }) {
                return;
            }
            let button = egui::Button::new("Review contents").small();
            let inspect = ui.add_enabled(editable && !checking, button);
            // The confirmation changes these rows. Return to the live button
            // for this pick rather than reusing a pre-dialog widget id.
            if restore {
                inspect.request_focus();
            }
            if inspect.clicked() {
                action = Action::Review;
            }
        });
        action
    }
}

struct Dialog {
    target: Uuid,
    read: Job<Review>,
    loaded: Option<io::Result<Review>>,
}

#[derive(Default)]
pub(super) struct Documents {
    active: Bucket,
    parked: HashMap<Option<Uuid>, Bucket>,
    review: Option<Dialog>,
    preview: Option<(Uuid, Box<super::pictures::media::text::Preview>)>,
    notice: Option<String>,
    last_frame: Option<u64>,
    restore: Option<Uuid>,
    /// Hidden characters taken out of included text, for the composer's warning.
    pub removed: Option<hidden::Removal>,
}

impl super::Chat {
    /// Recheck this frame's destination and add only unapproved workspace
    /// chips, including for images. No upload or send action is involved.
    pub(crate) fn accept_file_drop(
        &mut self,
        workspace: &Path,
        input: Id,
        owner: Id,
        paths: &[PathBuf],
    ) -> bool {
        let here = self.loaded_workspace.as_deref() == Some(workspace);
        if let Some(edit) = &mut self.editing {
            return here && edit.accept_drop(workspace, owner, paths);
        }
        if self.composer_input != Some(input)
            || !here
            || self.pending.is_some()
            || !self.documents.accept_drop(workspace, owner, paths)
        {
            return false;
        }
        self.focus_after_resume();
        true
    }
}

impl Documents {
    pub fn switch(&mut self, old: Option<Uuid>, new: Option<Uuid>) {
        self.review = None;
        self.preview = None;
        self.restore = None;
        self.notice = None;
        let outgoing = std::mem::take(&mut self.active);
        if !outgoing.items.is_empty() {
            self.parked.insert(old, outgoing);
        }
        self.active = self.parked.remove(&new).unwrap_or_default();
    }

    pub fn sent(&mut self, owner: Option<Uuid>, here: bool) {
        if here {
            self.active.items.clear();
            self.notice = None;
            self.review = None;
            self.preview = None;
        } else {
            self.parked.remove(&owner);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.active.items.is_empty()
    }

    pub fn ready(&self) -> bool {
        self.review.is_none()
            && self.preview.is_none()
            && self
                .active
                .items
                .iter()
                .all(|item| item.approved.is_some() && item.checking.is_none())
    }

    fn insert(&mut self, source: Source, approved: Option<Permission>) -> io::Result<()> {
        if let Some(old) = self.active.items.iter_mut().find(|p| p.source == source) {
            if approved.is_some() {
                old.approved = approved;
                old.checking = None;
            }
            return Ok(());
        }
        if self.active.items.len() >= MAX_FILES {
            return Err(io::Error::other(TOO_MANY));
        }
        self.active.items.push(Pick {
            id: Uuid::new_v4(),
            source,
            approved,
            checking: None,
            again: None,
        });
        Ok(())
    }

    /// Takes what was dropped for `owner`, unless the files now belong elsewhere or are reviewed.
    pub fn accept_drop(&mut self, workspace: &Path, owner: Id, paths: &[PathBuf]) -> bool {
        let here =
            self.active.owner == Some(owner) && self.review.is_none() && self.preview.is_none();
        if here {
            self.pick_paths(workspace, paths.iter().cloned());
        }
        here
    }

    pub fn pick(&mut self, where_to: Destination<'_>, paths: Vec<PathBuf>) {
        if paths.is_empty() || self.active.owner != Some(where_to.id) {
            return;
        }
        self.pick_paths(where_to.workspace.cwd, paths);
    }

    fn pick_paths(&mut self, workspace: &Path, paths: impl IntoIterator<Item = PathBuf>) {
        self.notice = None;
        for path in paths {
            let add = Source::chosen(workspace, path).and_then(|source| self.insert(source, None));
            if let Err(err) = add {
                self.notice = Some(err.to_string());
            }
        }
    }

    /// Orca's long paste: kept beside the draft and sent whole with the message. False
    /// leaves the text to the draft, so a paste that cannot be attached is never lost.
    pub fn paste(&mut self, text: &str, prompt: &str) -> bool {
        if text.len() < LONG_PASTE {
            return false;
        }
        let source = Source::Pasted {
            id: Uuid::new_v4(),
            text: text.into(),
        };
        if self.with_text(prompt.len(), text) > MAX_PROMPT {
            self.notice = Some(PASTE_TOO_LONG.into());
            return false;
        }
        let contents = Permission::Contents {
            text: text.into(),
            stamp: None,
        };
        let added = self.insert(source, Some(contents));
        self.notice = added.as_ref().err().map(|e| e.to_string());
        added.is_ok()
    }

    /// The size of a message with `typed` bytes, the text that goes with it and `pasted`.
    fn with_text(&self, typed: usize, pasted: &str) -> usize {
        let included = self.active.items.iter().filter_map(|item| {
            let Some(Permission::Contents { text, .. }) = &item.approved else {
                return None;
            };
            Some(header(item.source.name()).len() + text.len())
        });
        typed + included.sum::<usize>() + header(source::PASTED).len() + pasted.len()
    }

    /// Takes a paste that would make the message too long out of this frame, before the field
    /// lays it out, and keeps it as a file. Gives what it replaces of `typed`.
    pub fn paste_large(
        &mut self,
        ui: &Ui,
        field: Id,
        typed: &str,
        to: Option<Destination<'_>>,
    ) -> Option<egui::text::CCursorRange> {
        let to = to.filter(|to| to.copies != Copies::Nobody)?;
        let long = |event: &egui::Event| matches!(event, egui::Event::Paste(text) if text.len() >= LONG_PASTE);
        if !ui.memory(|m| m.has_focus(field)) || !ui.input(|i| i.events.iter().any(long)) {
            return None;
        }
        let selection = egui::TextEdit::load_state(ui.ctx(), field)
            .and_then(|state| state.cursor.char_range())
            .filter(|range| !range.is_empty());
        let mut rest = typed.to_owned();
        if let Some(range) = selection {
            super::composer::cut(&mut rest, range.as_sorted_char_range());
        }
        let mut large = vec![];
        ui.input_mut(|i| {
            i.events.retain_mut(|event| match event {
                egui::Event::Paste(text)
                    if text.len() >= LONG_PASTE
                        && self.with_text(rest.len(), text) > to.copies.limit() =>
                {
                    large.push(std::mem::take(text));
                    false
                }
                _ => true,
            });
        });
        let mut replaces = None;
        for text in large {
            self.notice = None;
            if text.len() > MAX_PASTE {
                self.notice = Some(PASTE_TOO_LARGE.into());
            } else if self.room() == 0 {
                self.notice = Some(format!("{TOO_MANY} The text is still on the clipboard."));
            } else {
                replaces = selection;
                let id = Uuid::new_v4();
                let read = Job::start(ui.ctx(), move || {
                    let (text, removed) = source::cleaned(&text);
                    let (size, text) = (text.len() as u64, Arc::from(text));
                    let file = Permission::Copy { size, stamp: None };
                    Ok((Source::Pasted { id, text }, file, removed))
                });
                let text = Arc::default();
                self.active.items.push(Pick {
                    id,
                    source: Source::Pasted { id, text },
                    approved: None,
                    checking: Some(read),
                    again: None,
                });
            }
        }
        replaces
    }

    pub fn has_pasted(&self) -> bool {
        self.pastes().next().is_some()
    }

    /// Whether anything but pasted text is attached.
    pub fn has_files(&self) -> bool {
        self.pastes().count() < self.active.items.len()
    }

    /// Whether pasted text is held where nothing can be attached or shown.
    pub fn homeless(&self) -> bool {
        self.active.owner.is_none() && self.has_pasted()
    }

    fn pastes(&self) -> impl Iterator<Item = &Pick> {
        self.active.items.iter().filter(|item| item.is_text())
    }

    /// The pasted texts, for a draft that takes no attachments.
    pub fn take_pasted(&mut self) -> Vec<Arc<str>> {
        let mut texts = vec![];
        self.active.items.retain(|item| match &item.source {
            Source::Pasted { text, .. } if item.is_text() => {
                texts.push(text.clone());
                false
            }
            _ => true,
        });
        texts
    }

    /// Files of a message that comes back from `chat`, open here or not. Gives the IDs they have
    /// in the draft.
    pub fn give_back(
        &mut self,
        chat: Option<Uuid>,
        here: bool,
        files: Vec<super::pictures::File>,
    ) -> Vec<Uuid> {
        let mut given = vec![];
        let to = if here {
            &mut self.active
        } else if files.is_empty() {
            return given;
        } else {
            self.parked.entry(chat).or_default()
        };
        to.items.extend(files.into_iter().map(|file| {
            let pick = Pick::from(Copy::held(file));
            given.push(pick.id);
            pick
        }));
        given
    }

    /// How many more files the message takes.
    pub fn room(&self) -> usize {
        MAX_FILES.saturating_sub(self.active.items.len())
    }

    /// Those of an answer that the user wants in the message after all, as far as there was room.
    pub fn add(&mut self, copies: Vec<Copy>, all: bool) {
        self.active.items.extend(copies.into_iter().map(Pick::from));
        self.notice = (!all).then(|| TOO_MANY.into());
    }

    /// Those chosen for another message come along, however many.
    pub fn append(&mut self, mut other: Self) {
        self.active.items.append(&mut other.active.items);
    }

    /// Takes out those that `give_back` put in.
    pub fn take_back(&mut self, chat: Option<Uuid>, here: bool, given: &[Uuid]) {
        let from = if here {
            Some(&mut self.active)
        } else {
            self.parked.get_mut(&chat)
        };
        if let Some(from) = from {
            from.items.retain(|item| !given.contains(&item.id));
        }
    }

    pub fn include_saved(&mut self, chat: Uuid, id: Uuid, name: String, text: &str) {
        let source = Source::Stored { chat, id, name };
        let result = source
            .approve(text, None)
            .and_then(|approved| self.insert(source, Some(approved)));
        if result.is_ok() {
            self.removed = source::cleaned(text).1;
        }
        self.notice = result.err().map(|e| e.to_string());
    }

    pub fn release_hidden(&mut self, frame: u64) {
        if self.last_frame.is_some_and(|last| last < frame) {
            self.review = None;
            self.preview = None;
            self.restore = None;
        }
    }

    pub fn begin(&mut self, host: &Ui, to: Option<Destination<'_>>) -> bool {
        let ctx = host.ctx();
        self.last_frame = Some(ctx.cumulative_frame_nr());
        let owner = to.map(|destination| destination.id);
        if self.active.owner != owner {
            // What is held is part of the draft, which stays; a file was chosen for one place.
            let (held, files): (Vec<_>, Vec<_>) = std::mem::take(&mut self.active.items)
                .into_iter()
                .partition(|item| item.source.is_held());
            if !files.is_empty() {
                self.notice = Some("The destination changed. Choose your files again.".into());
            }
            let folder = to.map(|to| to.workspace.cwd.to_owned());
            self.active = Bucket {
                owner,
                folder: folder.unwrap_or_default(),
                items: held,
            };
            self.review = None;
            self.preview = None;
            self.restore = None;
        }
        self.choose_again(ctx, to);
        for item in &mut self.active.items {
            if let Some(result) = item.checking.as_ref().and_then(Job::poll) {
                (item.checking, item.again) = (None, None);
                match result {
                    Ok((source, approval, removed)) => {
                        (item.source, item.approved) = (source, Some(approval));
                        self.removed = removed.or(self.removed.take());
                    }
                    Err(e) => self.notice = Some(e.to_string()),
                }
            }
        }
        if let Some((id, mut preview)) = self.preview.take()
            && self.active.items.iter().any(|item| item.id == id)
        {
            if !preview.show(host, None, None) {
                self.preview = Some((id, preview));
            }
            return true;
        }
        let Some(mut dialog) = self.review.take() else {
            return false;
        };
        let Some(item) = self.active.items.iter_mut().find(|p| p.id == dialog.target) else {
            return false;
        };
        if dialog.loaded.is_none() {
            dialog.loaded = dialog.read.poll();
        }
        let size = ctx.screen_rect().size();
        let mut close = false;
        let response = egui::Modal::new(host.id().with(("review-document", item.id)))
            .frame(controls::dialog_frame(ctx).inner_margin(14))
            .show(ctx, |ui| {
                ui.set_width((size.x - 60.).clamp(240., 940.));
                ui.set_height((size.y - 96.).clamp(180., 660.));
                ui.horizontal(|ui| {
                    close = controls::ghost_button(ui, true, "Cancel").clicked();
                    let title = RichText::new(item.name()).strong();
                    ui.add(egui::Label::new(title).truncate());
                });
                match &dialog.loaded {
                    None => {
                        crate::motion::spinner(ui);
                    }
                    Some(Err(e)) => {
                        ui.colored_label(ui.visuals().error_fg_color, e.to_string());
                    }
                    Some(Ok(review)) if matches!(item.source, Source::Pasted { .. }) => {
                        review.text.show(ui);
                    }
                    Some(Ok(review)) => {
                        let allowed = review.text.includable;
                        ui.label(if allowed { EXPLANATION } else { LIMIT_NOTICE });
                        if controls::ghost_button(ui, allowed, "Include contents").clicked() {
                            let permission =
                                item.source.approve(&review.text.body, review.stamp.clone());
                            match permission {
                                Ok(approved) => {
                                    item.approved = Some(approved);
                                    self.removed = source::cleaned(&review.text.body).1;
                                    self.notice = None;
                                }
                                Err(e) => self.notice = Some(e.to_string()),
                            }
                            close = true;
                        }
                        ui.separator();
                        review.text.show(ui);
                    }
                }
            });
        if close || response.should_close() {
            self.restore = Some(dialog.target);
            ctx.request_repaint();
        } else {
            self.review = Some(dialog);
        }
        true
    }

    /// Why a file could not be attached, until dismissed or files are picked again.
    pub fn notice(&mut self, ui: &mut Ui) {
        let icon = Icon::named("Paperclip");
        let shown = self.notice.as_ref();
        if shown.is_some_and(|text| super::notices::show(ui, icon, false, text, |_| {})) {
            self.notice = None;
        }
    }

    pub fn rows(&mut self, ui: &mut Ui, to: Option<Destination<'_>>, editable: bool) {
        let Some(to) = to.filter(|_| !self.is_empty()) else {
            return;
        };
        let undecided = |item: &Pick| item.approved.is_none() && item.checking.is_none();
        if self.active.items.iter().any(undecided) {
            ui.label(
                RichText::new(
                    "Choose how to send each file. A reference sends only the relative @path.",
                )
                .small()
                .weak(),
            );
        }
        let copies = |item: &Pick| {
            item.copyable(to) || matches!(item.approved, Some(Permission::Copy { .. }))
        };
        if self.active.items.iter().any(copies) {
            ui.label(RichText::new(to.copies.hint()).small().weak());
        }
        let mut remove = None;
        egui::ScrollArea::vertical()
            .id_salt("document-picks")
            .max_height(148.)
            .show(ui, |ui| {
                for item in &mut self.active.items {
                    let restore = self.restore == Some(item.id)
                        && editable
                        && ui.memory(|m| m.top_modal_layer().is_none());
                    if restore {
                        self.restore = None;
                    }
                    let action = ui
                        .push_id(item.id, |ui| {
                            let copy = item.copyable(to);
                            item.row(ui, to.copies, copy, editable, restore)
                        })
                        .inner;
                    match action {
                        Action::None => (),
                        Action::Remove => remove = Some(item.id),
                        Action::Paste(permission) => item.approved = Some(permission),
                        Action::Reference => {
                            self.notice = None;
                            (item.approved, item.again) = (None, None);
                            let source = item.source.clone();
                            let root = to.root();
                            item.checking = Some(Job::start(ui.ctx(), move || {
                                let agreed = source.reference(&root?)?;
                                Ok((source, agreed, None))
                            }));
                        }
                        Action::Copy => {
                            self.notice = None;
                            (item.approved, item.again) = (None, None);
                            let (source, sessions) = (item.source.clone(), to.sessions.clone());
                            let root = source.root(to);
                            item.checking = Some(Job::start(ui.ctx(), move || {
                                let room = sessions.chats()?.attachment_room()?;
                                let agreed = source.copy(root?.as_ref(), room)?;
                                Ok((source, agreed, None))
                            }));
                        }
                        Action::Preview => {
                            let source = item.source.clone();
                            let root = source.root(to);
                            let (sessions, chat) = (to.sessions.clone(), to.chat);
                            let preview = super::pictures::media::text::Preview::draft(
                                ui.ctx(),
                                item.name().to_owned(),
                                move || source.preview(&sessions, chat, root?.as_ref()),
                            );
                            self.preview = Some((item.id, Box::new(preview)));
                            ui.ctx().request_repaint();
                        }
                        Action::Review => {
                            let source = item.source.clone();
                            let root = source.root(to);
                            let (sessions, chat) = (to.sessions.clone(), to.chat);
                            let read = Job::start(ui.ctx(), move || {
                                source.review(&sessions.chats()?, chat, root?.as_ref())
                            });
                            self.review = Some(Dialog {
                                target: item.id,
                                read,
                                loaded: None,
                            });
                            ui.ctx().request_repaint();
                        }
                    }
                }
            });
        if let Some(id) = remove {
            self.active.items.retain(|p| p.id != id);
            self.notice = None;
        }
    }

    pub fn snapshot(&self, to: Option<Destination<'_>>) -> io::Result<Delivery> {
        if self.is_empty() {
            return Ok(Delivery::default());
        }
        let to = to
            .filter(|to| Some(to.id) == self.active.owner && self.ready())
            .ok_or_else(|| io::Error::other("Review each file before sending."))?;
        let mut selected = Vec::new();
        let mut root = None;
        for pick in &self.active.items {
            if matches!(pick.source, Source::Workspace(..)) && root.is_none() {
                root = Some(to.root()?);
            }
            let permission = pick
                .approved
                .clone()
                .ok_or_else(|| io::Error::other("Choose how to send each file."))?;
            selected.push((pick.source.clone(), permission));
        }
        Ok(Delivery {
            root,
            selected,
            target: to.chat.zip(to.identity),
        })
    }
}

#[derive(Default)]
pub(super) struct Delivery {
    target: Option<(Uuid, Id)>,
    root: Option<Dir>,
    selected: Vec<(Source, Permission)>,
}

impl Delivery {
    /// The first file sent as a reference only, which the agent must be able to open itself.
    pub fn reference(&self) -> Option<&str> {
        self.selected
            .iter()
            .find_map(|(_, approval)| match approval {
                Permission::Reference { token, .. } => Some(token.as_str()),
                Permission::Contents { .. } | Permission::Copy { .. } => None,
            })
    }

    pub fn has_copies(&self) -> bool {
        let mut agreed = self.selected.iter().map(|(_, agreed)| agreed);
        agreed.any(|agreed| matches!(agreed, Permission::Copy { .. }))
    }

    /// The files the chat is to keep a copy of, all read before anything is stored.
    pub fn copies(&self, chats: &Chats) -> io::Result<Vec<super::pictures::File>> {
        let copies = self.selected.iter().filter_map(|(source, agreed)| {
            let Permission::Copy { size, stamp } = agreed else {
                return None;
            };
            Some((source, *size, stamp.as_deref()))
        });
        let copies: Vec<_> = copies.collect();
        if !copies.is_empty() {
            let size = copies.iter().map(|(_, size, _)| size).sum();
            source::fits(size, chats.attachment_room()?)?;
        }
        let read = copies.into_iter();
        read.map(|(source, size, stamp)| source.copied(self.root.as_ref(), size, stamp))
            .collect()
    }

    /// Only an explicit Send/Queue reaches this step. Validate every choice
    /// before the first upload, conversation creation or goal update.
    pub fn prepare(
        self,
        chats: &Chats,
        chat: Option<Uuid>,
        mut prompt: String,
    ) -> io::Result<String> {
        if self.selected.is_empty() {
            return Ok(prompt);
        }
        if self.target.map(|(owner, _)| owner) != chat {
            return Err(io::Error::other("The attachment destination changed."));
        }
        if let Some((owner, expected)) = self.target {
            let current = chats.info(owner)?;
            if current.imported.is_some()
                || current.account.as_ref().is_some_and(|a| !a.active)
                || identity(&current) != expected
            {
                return Err(io::Error::other("The attachment destination changed."));
            }
        }
        for (source, approval) in &self.selected {
            source.verify(approval, chats, chat, self.root.as_ref())?;
        }
        for (_, approval) in &self.selected {
            if let Permission::Reference { token, .. } = approval {
                if !prompt.is_empty() {
                    prompt.push('\n');
                }
                prompt.push_str(token);
            }
        }
        // Same wire text as ruca-session chat send --attach-text; a chosen document's own
        // limit was checked when it was approved. No binary uploads or external paths.
        for (source, approval) in self.selected {
            if let Permission::Contents { text, .. } = approval {
                let header = header(source.name());
                if prompt.len() + header.len() + text.len() > MAX_PROMPT {
                    return Err(io::Error::other("Prompt with attachments exceeds 128 KiB."));
                }
                prompt.push_str(&header);
                prompt.push_str(&text);
            }
        }
        if prompt.len() > MAX_PROMPT {
            return Err(io::Error::other("Prompt with attachments exceeds 128 KiB."));
        }
        Ok(prompt)
    }
}

#[cfg(test)]
mod copy_tests;
#[cfg(test)]
pub(super) mod tests;
