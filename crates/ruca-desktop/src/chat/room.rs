//! A bot group's room: the owner's posts, each member's answer, and one composer for them all.
//! A room keeps its own draft and requests, so a late reply can only reach the room that asked.
mod audience;
mod draft;
#[cfg(test)]
mod tests;

pub(crate) use audience::Replies;

use super::{
    FileAction, Workspace, appearance, attach, composer,
    documents::{Copies, Destination, Documents},
    ended::{self, Ended},
    files,
    find::{self, Find},
    folded, hidden,
    message::Message,
    pasted_links,
    picker::Picker,
    pictures::{self, Pictures},
    round_button, selection, transcript,
    walk::{self, Walk},
};
use crate::{controls, icons::Icon, job::Job, terminal::image_paste, toast};
use audience::Audience;
use eframe::egui::{self, Align, Frame, Layout, Margin, RichText, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats,
        bots::Bot,
        groups::{self, Group, Post, Reply},
    },
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

const PAGE: u16 = 20;
const LIVE: Duration = Duration::from_millis(700);
const IDLE: Duration = Duration::from_secs(5);
/// A thread's name until its first post gives it one.
pub(crate) const NEW_THREAD: &str = "New thread";
const UNCONFIRMED: &str = "Ruca could not confirm this message was posted. Checking…";

fn active(reply: &Reply) -> bool {
    matches!(reply.state.as_str(), "queued" | "running")
}

/// Posts in order, what went wrong in their answers by turn, and whether older ones remain.
#[derive(Default)]
struct Posts {
    list: Vec<Post>,
    errors: HashMap<u64, String>,
    more: bool,
}

/// Reads back from `before`, one page or until the post `until` is among them.
fn posts(
    chats: &Chats,
    group: Uuid,
    room: Uuid,
    before: Option<u64>,
    until: Option<u64>,
) -> io::Result<Posts> {
    let mut found = Posts::default();
    let mut cursor = before;
    loop {
        let page = chats.group_history(group, Some(room), cursor, PAGE)?;
        found.more = page.len() == usize::from(PAGE);
        cursor = page.first().map(|post| post.sequence).or(cursor);
        found.list.splice(0..0, page);
        if !found.more || until.is_none_or(|until| cursor.is_some_and(|at| at <= until)) {
            break;
        }
    }
    for reply in found.list.iter_mut().flat_map(|post| &mut post.replies) {
        // The room's history cuts a long answer and leaves out why one failed.
        if !reply.truncated && (active(reply) || reply.state == "completed") {
            continue;
        }
        let chat = reply.chat.parse().map_err(io::Error::other)?;
        let turn = chats.history(chat, Some(reply.turn + 1), 1)?.pop();
        if let Some(turn) = turn.filter(|turn| turn.number == reply.turn) {
            reply.answer = turn.answer;
            reply.truncated = false;
            if let Some(error) = turn.error {
                found.errors.insert(reply.turn, error);
            }
        }
    }
    Ok(found)
}

struct Snapshot {
    group: Group,
    title: String,
    bots: HashMap<Uuid, Bot>,
    /// The members in the group's order, by the name a mention uses.
    members: Vec<(Uuid, String)>,
}

fn snapshot(chats: &Chats, group: Uuid, room: Uuid) -> io::Result<Snapshot> {
    let bots: HashMap<_, _> = chats.bots()?.into_iter().map(|bot| (bot.id, bot)).collect();
    let id = group;
    let group = chats.group(id)?;
    let title = if room == id {
        group.name.clone()
    } else {
        chats.group_thread(id, room)?.title
    };
    let members = group
        .members
        .iter()
        .filter_map(|id| {
            let bot = bots.get(&id.parse().ok()?)?;
            Some((bot.id, bot.role.name.clone()))
        })
        .collect();
    Ok(Snapshot {
        group,
        title,
        bots,
        members,
    })
}

struct Read {
    snapshot: Snapshot,
    withdrawn: Option<(Uuid, Uuid)>,
    posts: Posts,
    /// Answers here that the owner has not seen, all of them among or before `posts`.
    unseen: Vec<u64>,
    /// The unconfirmed post that was looked up, and whether it is there.
    checked: Option<(Uuid, Option<Post>)>,
}

enum Sent {
    Posted(Box<Post>),
    Refused(String),
    Unknown,
}

/// Names and bytes.
type Attached = Vec<(String, Arc<[u8]>)>;

fn attached(files: Vec<pictures::File>) -> Attached {
    let files = files.into_iter();
    files.map(|file| (file.name, file.bytes)).collect()
}

/// Posts once. After an error only the request ID is looked up: the bots may already run.
fn deliver(
    store: &Store,
    message: groups::Message,
    (images, copies): (&Attached, &Attached),
    worker: &Path,
) -> Sent {
    let chats = match store.chats() {
        Ok(chats) => chats,
        Err(error) => return Sent::Refused(error.to_string()),
    };
    let (group, room, request) = (
        message.group,
        message.room.unwrap_or(message.group),
        message.request,
    );
    let post = match chats.post_group_with_files(message, images, copies, worker) {
        Ok(post) => post,
        Err(error) => match chats.group_post_of(group, room, request) {
            Ok(Some(post)) => post,
            Ok(None) => return Sent::Refused(explain(&error.to_string())),
            Err(_) => return Sent::Unknown,
        },
    };
    if room != group
        && chats
            .group_thread(group, room)
            .is_ok_and(|thread| thread.title == NEW_THREAD && thread.revision == Some(1))
    {
        // Only a name: the post stands whether or not it takes.
        let _ = chats.rename_group_thread(group, room, 1, &post.text);
    }
    Sent::Posted(Box::new(post))
}

/// A reference is only a path, so every bot that gets one must work in the same folder.
fn reachable(token: &str, cwd: &Path, readers: &[(String, PathBuf)]) -> io::Result<()> {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let here = real(cwd);
    match readers.iter().find(|(_, folder)| real(folder) != here) {
        Some((name, _)) => Err(io::Error::other(format!(
            "{name} works in another folder and cannot open {token}. Attach a copy, use Review contents to include the file’s text, or remove the file."
        ))),
        None => Ok(()),
    }
}

fn explain(error: &str) -> String {
    if error.contains("revision changed") {
        "The group changed. Review the current members, then send again.".to_owned()
    } else if error.contains("already has a running turn") {
        "A selected bot is still working in this room. Wait for its answer or stop it, then send again."
            .to_owned()
    } else {
        format!("The message was not posted: {error}")
    }
}

pub(crate) struct Room {
    group: Uuid,
    room: Uuid,
    current: Option<Snapshot>,
    posts: BTreeMap<u64, Post>,
    errors: HashMap<u64, String>,
    more: bool,
    reading: Option<Job<Read>>,
    observed: Option<Instant>,
    read_error: Option<String>,
    earlier: Option<Job<Posts>>,
    draft: String,
    slot: super::drafts::Slot,
    reply_to: Option<u64>,
    sending: Option<(Uuid, Job<Sent>)>,
    unconfirmed: Option<Uuid>,
    stopping: Option<Job<()>>,
    notice: Option<String>,
    focus: bool,
    /// Content height before older posts were put above it, to keep the reading place.
    height: f32,
    grown: bool,
    pictures: Pictures,
    documents: Documents,
    find: Find,
    walk: Walk,
    ended: Ended,
    picker: Picker,
    /// Whether the end of the room was in view.
    at_end: bool,
    /// Long posts shown whole.
    unfolded: HashSet<u64>,
    style: Option<appearance::Resolved>,
    unseen: Vec<u64>,
    marking: Option<Job<()>>,
    /// Answers were marked seen, which the sidebar shows too.
    pub seen: bool,
    markdown: egui_commonmark::CommonMarkCache,
    pub input: Option<egui::Id>,
    pub file_action: Option<FileAction>,
    #[cfg(test)]
    worker: Option<PathBuf>,
}

impl Room {
    pub(crate) fn new(group: Uuid, room: Uuid) -> Self {
        Self {
            group,
            room,
            current: None,
            posts: BTreeMap::new(),
            errors: HashMap::new(),
            more: false,
            reading: None,
            observed: None,
            read_error: None,
            earlier: None,
            draft: String::new(),
            slot: Default::default(),
            reply_to: None,
            sending: None,
            unconfirmed: None,
            stopping: None,
            notice: None,
            focus: false,
            height: 0.,
            grown: false,
            pictures: Default::default(),
            documents: Default::default(),
            find: Default::default(),
            walk: Default::default(),
            ended: Default::default(),
            picker: Default::default(),
            at_end: true,
            unfolded: HashSet::new(),
            style: None,
            unseen: Vec::new(),
            marking: None,
            seen: false,
            markdown: Default::default(),
            input: None,
            file_action: None,
            #[cfg(test)]
            worker: None,
        }
    }

    pub(crate) fn group(&self) -> Uuid {
        self.group
    }

    pub(crate) fn title(&self) -> Option<&str> {
        self.current.as_ref().map(|now| now.title.as_str())
    }

    #[cfg(test)]
    pub(crate) fn draft(&self) -> &str {
        &self.draft
    }

    pub(crate) fn focus_composer(&mut self) {
        self.focus = true;
    }

    pub(crate) fn open_find(&mut self) {
        self.find.open();
    }

    pub(crate) fn release_hidden(&mut self, frame: u64) {
        self.pictures.release_hidden(frame);
        self.documents.release_hidden(frame);
    }

    /// Files dragged from this window's own lists onto the composer.
    pub(crate) fn accept_file_drop(
        &mut self,
        workspace: &Path,
        input: egui::Id,
        owner: egui::Id,
        paths: &[PathBuf],
    ) -> bool {
        let taken = self.input == Some(input)
            && self.editable()
            && self.documents.accept_drop(workspace, owner, paths);
        self.focus |= taken;
        taken
    }

    fn editable(&self) -> bool {
        self.sending.is_none() && self.unconfirmed.is_none()
    }

    /// The group was changed elsewhere in this window.
    pub(crate) fn invalidate(&mut self) {
        self.observed = None;
        self.reading = None;
    }

    fn worker(&self) -> io::Result<PathBuf> {
        #[cfg(test)]
        return self
            .worker
            .clone()
            .ok_or_else(|| io::Error::other("a test names its own worker"));
        #[cfg(not(test))]
        ruca_workspace::program::path()
    }

    fn working(&self) -> impl Iterator<Item = &Post> {
        self.posts
            .values()
            .filter(|post| post.replies.iter().any(active))
    }

    fn keep(&mut self, posts: Posts) {
        if posts.list.iter().any(|post| {
            self.posts.get(&post.sequence).is_none_or(|shown| {
                let (shown, now) = (shown.replies.iter(), post.replies.iter());
                !shown.map(|r| &r.answer).eq(now.map(|r| &r.answer))
            })
        }) {
            self.find.stale();
        }
        self.errors.extend(posts.errors);
        self.posts
            .extend(posts.list.into_iter().map(|post| (post.sequence, post)));
    }

    fn sent(&mut self, post: Post) {
        self.posts.insert(post.sequence, post);
        self.draft.clear();
        self.slot.clear();
        self.pictures.sent(None, true);
        self.documents.sent(None, true);
        self.find.stale();
        self.reply_to = None;
        self.notice = None;
        self.unconfirmed = None;
        self.observed = None;
    }

    /// The members' answers, for which of them has ended one.
    fn answers(&self) -> Vec<ended::Seen> {
        let bots = self.current.as_ref().map(|current| &current.bots);
        let replies = |post: &Post| {
            let seen = post.replies.iter().map(|reply| {
                let bot = reply.bot.parse().ok();
                let bot = bot.and_then(|id: Uuid| bots?.get(&id));
                let name = bot.map_or("A bot", |bot| bot.role.name.as_str());
                let error = self.errors.get(&reply.turn);
                ended::Seen {
                    place: post.sequence,
                    id: egui::Id::new((&reply.chat, reply.turn)),
                    end: ended::end(name, &reply.state, error.map(String::as_str)),
                }
            });
            seen.collect::<Vec<_>>()
        };
        self.posts.values().flat_map(replies).collect()
    }

    fn poll(&mut self, ctx: &egui::Context, sessions: &Store) {
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.observed = Some(Instant::now());
            match result {
                Ok(read) => {
                    if self.posts.is_empty() {
                        self.more = read.posts.more;
                    }
                    if let Some(copy) = read.withdrawn {
                        self.pictures.withdraw_copy(copy);
                    }
                    self.keep(read.posts);
                    self.unseen = read.unseen;
                    self.current = Some(read.snapshot);
                    let answers = self.answers();
                    self.ended.read(self.room, answers);
                    self.read_error = None;
                    if let Some((request, post)) = read.checked
                        && self.unconfirmed == Some(request)
                    {
                        match post {
                            Some(post) => self.sent(post),
                            None => {
                                self.unconfirmed = None;
                                self.notice = Some(
                                    "The message was not posted. You can send it again.".to_owned(),
                                );
                            }
                        }
                    }
                }
                Err(error) => self.read_error = Some(error.to_string()),
            }
        }
        if let Some(result) = self.earlier.as_ref().and_then(Job::poll) {
            self.earlier = None;
            match result {
                Ok(posts) => {
                    self.more = posts.more;
                    self.keep(posts);
                    self.grown = true;
                }
                Err(error) => {
                    // A match on an older page would ask for it again at once.
                    self.find.close();
                    self.notice = Some(format!("Could not load earlier messages: {error}"))
                }
            }
        }
        if let Some((request, result)) = self
            .sending
            .as_ref()
            .and_then(|(request, job)| Some((*request, job.poll()?)))
        {
            self.sending = None;
            // A read that began before the post must not be taken for one after it.
            self.invalidate();
            match result {
                Ok(Sent::Posted(post)) => self.sent(*post),
                Ok(Sent::Refused(error)) => self.notice = Some(error),
                Ok(Sent::Unknown) | Err(_) => self.unconfirmed = Some(request),
            }
            self.focus = true;
        }
        if let Some(result) = self.stopping.as_ref().and_then(Job::poll) {
            self.stopping = None;
            self.invalidate();
            if let Err(error) = result {
                self.notice = Some(format!("Stop could not be confirmed: {error}"));
            }
        }
        if let Some(result) = self.marking.as_ref().and_then(Job::poll) {
            self.marking = None;
            // What could not be marked is read as unseen again.
            self.seen = result.is_ok();
        }
        if self.reading.is_some() {
            return;
        }
        let live = self.working().next().is_some() || self.unconfirmed.is_some();
        let every = if live { LIVE } else { IDLE };
        let wait = self
            .observed
            .map_or(Duration::ZERO, |at| every.saturating_sub(at.elapsed()));
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        let open_copy = self.pictures.open_copy();
        let (store, group, room, check) =
            (sessions.clone(), self.group, self.room, self.unconfirmed);
        // Far enough back to join what is shown and to settle every answer still awaited.
        let until = self
            .working()
            .next()
            .map(|post| post.sequence)
            .or_else(|| self.posts.keys().next_back().copied());
        self.reading = Some(Job::start(ctx, move || {
            let chats = store.chats()?;
            // Read before the posts, so that nothing counts as seen that they leave out.
            let unseen = chats
                .unseen_group_answers(group)?
                .into_iter()
                .filter(|answer| answer.room == room)
                .map(|answer| answer.turn)
                .collect();
            Ok(Read {
                withdrawn: open_copy
                    .filter(|&(owner, id)| chats.read_attachment(owner, id, 0, 1).is_err()),
                unseen,
                checked: check
                    .map(|id| io::Result::Ok((id, chats.group_post_of(group, room, id)?)))
                    .transpose()?,
                posts: posts(&chats, group, room, None, until)?,
                snapshot: snapshot(&chats, group, room)?,
            })
        }));
    }

    /// Being on show in the window in use is what makes an answer seen.
    fn mark_seen(&mut self, ctx: &egui::Context, sessions: &Store) {
        if self.unseen.is_empty() || self.marking.is_some() || !ctx.input(|i| i.focused) {
            return;
        }
        let turns = std::mem::take(&mut self.unseen);
        let (store, room) = (sessions.clone(), self.room);
        self.marking = Some(Job::start(ctx, move || {
            store.chats()?.mark_group_answers_seen(room, &turns)
        }));
    }

    /// One older page, or as many as reach the post `until`.
    fn load_earlier(&mut self, ctx: &egui::Context, sessions: &Store, until: Option<u64>) {
        let Some(before) = self.posts.keys().next().copied() else {
            return;
        };
        let (store, group, room) = (sessions.clone(), self.group, self.room);
        self.earlier = Some(Job::start(ctx, move || {
            posts(&store.chats()?, group, room, Some(before), until)
        }));
    }

    fn stop(&mut self, ctx: &egui::Context, sessions: &Store, targets: Vec<(u64, Option<Uuid>)>) {
        let (store, group, room) = (sessions.clone(), self.group, self.room);
        self.stopping = Some(Job::start(ctx, move || {
            let chats = store.chats()?;
            for (post, bot) in targets {
                chats.stop_group_post(group, Some(room), post, bot)?;
            }
            Ok(())
        }));
    }

    fn send(&mut self, ctx: &egui::Context, to: Destination<'_>, replies: Replies) {
        let Some(current) = &self.current else {
            return;
        };
        if self.draft.trim_start().starts_with('/') {
            self.notice = Some("Use each bot’s own chat for commands.".to_owned());
            return;
        }
        let ids = match audience::of(&self.draft, &current.members, replies, false) {
            Ok(audience) => audience.ids,
            Err(error) => {
                self.notice = Some(error.to_owned());
                return;
            }
        };
        if ids.is_empty() && !self.pictures.is_empty() {
            self.notice = Some(
                "Pictures go only to the bots that answer. Choose who replies, or remove the pictures."
                    .to_owned(),
            );
            return;
        }
        let picked = self.documents.snapshot(Some(to));
        let (files, pictures) =
            match picked.and_then(|files| Ok((files, self.pictures.snapshot()?))) {
                Ok(picked) => picked,
                Err(error) => {
                    self.notice = Some(error.to_string());
                    return;
                }
            };
        if ids.is_empty() && files.has_copies() {
            self.notice = Some(
                "Copies of files go only to the bots that answer. Choose who replies, or remove the files."
                    .to_owned(),
            );
            return;
        }
        let readers: Vec<_> = ids
            .iter()
            .filter_map(|id| current.bots.get(id))
            .map(|bot| (bot.role.name.clone(), bot.cwd.clone()))
            .collect();
        let worker = match self.worker() {
            Ok(worker) => worker,
            Err(error) => {
                self.notice = Some(explain(&error.to_string()));
                return;
            }
        };
        // The members the owner saw: the store refuses the post if they changed since.
        let revision = current.group.revision;
        self.keep_draft();
        let (request, receipt) = (self.request(), self.slot.ticket());
        let mut message = groups::Message {
            group: self.group,
            room: Some(self.room),
            revision,
            request,
            text: self.draft.clone(),
            audience: if ids.is_empty() {
                groups::Audience::OwnerNote
            } else {
                groups::Audience::Bots(ids)
            },
            reply_to: self.reply_to,
        };
        self.notice = None;
        let (store, cwd) = (to.sessions.clone(), to.workspace.cwd.to_owned());
        self.sending = Some((
            request,
            Job::start(ctx, move || {
                // Everything attached is put into the message before anything is stored.
                let composed = || -> io::Result<_> {
                    if let Some(token) = files.reference() {
                        reachable(token, &cwd, &readers)?;
                    }
                    let chats = store.chats()?;
                    let copies = files.copies(&chats)?;
                    let text = files.prepare(&chats, None, message.text.clone())?;
                    let (text, pictures) = pictures::prepare(text, pictures)?;
                    if text.len() > groups::TEXT_LIMIT {
                        return Err(io::Error::other(
                            "The message and the text of its files exceed 64 KiB. Shorten the message or remove a file.",
                        ));
                    }
                    Ok((text, attached(pictures), attached(copies)))
                };
                Ok(match composed() {
                    Ok((text, pictures, copies)) => {
                        message.text = text;
                        if let Some(receipt) = &receipt {
                            receipt.settle();
                        }
                        let sent = deliver(&store, message, (&pictures, &copies), &worker);
                        if let (Some(receipt), Sent::Posted(_)) = (&receipt, &sent) {
                            receipt.accepted();
                        }
                        sent
                    }
                    Err(error) => Sent::Refused(error.to_string()),
                })
            }),
        ));
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        workspace: Workspace<'_>,
        width: &str,
        preferences: &appearance::Preferences,
        replies: &mut BTreeMap<Uuid, Replies>,
    ) {
        self.ended.begin(ui.ctx(), Some(self.room));
        self.poll(ui.ctx(), sessions);
        self.ended.tell(ui);
        self.mark_seen(ui.ctx(), sessions);
        let style = preferences.resolve(ui.ctx(), width);
        style.apply(ui);
        if self.style.as_ref() != Some(&style) {
            self.find.restyle();
            self.style = Some(style.clone());
        }
        let pane = ui.available_height();
        let to = Destination {
            // Files are chosen for the workspace the room is shown in.
            id: egui::Id::new(("room-files", self.room, workspace.cwd)),
            workspace,
            chat: None,
            identity: None,
            copies: Copies::Bots,
            sessions,
        };
        self.pictures.keep_pastes(Some(to.id));
        let scope = pictures::Scope {
            owner: self.room,
            sessions,
            files: None,
        };
        let viewing = self.documents.begin(ui, Some(to))
            || self.pictures.begin(ui, Some(scope), &[], false, None);
        if let Some(removed) = self.documents.removed.take() {
            toast::info(ui.ctx(), removed.notice());
        }
        if self.editable() && !viewing && self.current.is_some() {
            let paths = attach::dropped(ui, ui.max_rect());
            if !paths.is_empty() {
                let (pictures, documents) = (&mut self.pictures, &mut self.documents);
                let taken = attach::paths(ui.ctx(), Some(to), paths, pictures, documents);
                self.notice = taken.err().map(|error| error.to_string());
            }
        }
        controls::toolbar(ui, style.palette.card, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if controls::small_icon_button(ui, Icon::Search, "Find in chat").clicked() {
                    if self.find.open {
                        self.find.close();
                    } else {
                        self.find.open();
                    }
                }
            });
        });
        let writable = self.editable() && !viewing && self.current.is_some();
        self.walk
            .begin(ui, self.field(), writable, workspace.active, false);
        let region = selection::begin(ui, self.field(), writable, workspace.active);
        let dock = egui::TopBottomPanel::bottom(ui.id().with(("room-dock", self.room)))
            .frame(Frame::new().inner_margin(Margin::symmetric(16, 10)))
            .show_separator_line(false);
        if self.current.is_some() {
            self.restore_draft(ui, workspace.drafts, to);
            dock.show_inside(ui, |ui| {
                controls::column(ui, style.width, |ui| {
                    self.composer(ui, to, pane, viewing, replies)
                })
            });
            self.keep_draft();
        }
        if self.find.open {
            let source = find::Source::Room(self.group, self.room);
            let first = self.posts.keys().next().copied();
            let anchor = find::part(first.unwrap_or_default(), 0);
            let field = self.field();
            ui.add_space(-ui.spacing().item_spacing.y);
            self.find.bar(ui, sessions, Some(source), anchor, field);
            if let Some((message, _)) = self.find.destination()
                && first.is_some_and(|first| find::post(message) < first)
                && self.earlier.is_none()
            {
                self.load_earlier(ui.ctx(), sessions, Some(find::post(message)));
            }
        }
        // A jump to a match must win over following new answers.
        let finding = self.find.destination().is_some();
        let selected = selection::live(ui.ctx(), self.field());
        let follows = self.walk.follows(ui.ctx(), self.at_end, selected);
        let output = egui::ScrollArea::vertical()
            .id_salt(("room", self.room))
            .auto_shrink(false)
            .animated(!finding && !self.walk.scrolls())
            .stick_to_bottom(!self.find.open && follows)
            .show(ui, |ui| {
                self.walk.scroll(ui);
                Frame::new()
                    .inner_margin(Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        controls::column(ui, style.width, |ui| {
                            self.transcript(ui, sessions, workspace, &style)
                        })
                    });
                self.walk.end(ui);
            });
        let height = output.content_size.y;
        self.at_end = output.state.offset.y + output.inner_rect.height() > height - 4.;
        if std::mem::take(&mut self.grown) && !finding {
            let mut state = output.state;
            state.offset.y += height - self.height;
            state.store(ui.ctx(), output.id);
            ui.ctx().request_repaint();
        }
        self.height = height;
        self.pictures.finish(ui);
        if let Some(quote) = selection::end(ui, region) {
            let (mut quote, removed) = hidden::strip(&quote, None, None);
            if let Some(removed) = removed {
                toast::info(ui.ctx(), removed.notice());
            }
            if !self.draft.trim().is_empty() && !self.draft.ends_with("\n\n") {
                quote.insert_str(0, "\n\n");
            }
            let end = self.draft.len();
            composer::replace(ui, self.field(), &mut self.draft, end..end, &quote);
            self.focus = true;
        }
    }

    fn field(&self) -> egui::Id {
        egui::Id::new(("room-composer", self.room))
    }

    fn transcript(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        workspace: Workspace<'_>,
        style: &appearance::Resolved,
    ) {
        let cwd = workspace.cwd;
        let p = style.palette;
        if let Some(error) = &self.read_error {
            ui.colored_label(p.destructive, format!("Could not load this room: {error}"));
            if ui.button("Retry").clicked() {
                self.observed = None;
            }
        }
        let Some(current) = &self.current else {
            if self.read_error.is_none() {
                ui.weak("Loading group…");
            }
            return;
        };
        if self.posts.is_empty() {
            ui.add_space(32.);
            ui.vertical_centered(|ui| {
                ui.strong(&current.title);
                ui.weak(
                    "Start a conversation with this group. Mention bots with @Name or @everyone.",
                );
                ui.add_space(8.);
                for (id, _) in &current.members {
                    ui.weak(place(&current.bots[id]))
                        .on_hover_text(current.bots[id].cwd.display().to_string());
                }
            });
            return;
        }
        let mut earlier = false;
        if self.more {
            ui.vertical_centered(|ui| {
                if self.earlier.is_some() {
                    crate::motion::spinner(ui);
                } else {
                    earlier = controls::ghost_button(ui, true, "Load earlier messages").clicked();
                }
            });
        }
        let now = jiff::Zoned::now();
        let mut stop = None;
        let mut reply_to = None;
        // shortcut: every loaded post is laid out each frame; draw only those in view once rooms hold hundreds.
        for post in self.posts.values() {
            ui.push_id(post.sequence, |ui| {
                self.walk.start(ui);
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    Frame::new()
                        .fill(p.wash(if p.dark { 0.07 } else { 0.04 }))
                        .corner_radius(12)
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_max_width(style.width.min(ui.available_width()) * 0.8);
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                if let Some(quoted) = post.reply_to {
                                    ui.weak(quote(self.posts.get(&quoted)));
                                }
                                if let Some((chat, ids)) = &post.images {
                                    let chat = Some(*chat);
                                    self.pictures
                                        .saved_row(ui, sessions, chat, ids, &post.text, None);
                                }
                                files::rows(
                                    ui,
                                    &post.files,
                                    sessions,
                                    post.file_owner,
                                    &mut self.pictures,
                                );
                                let key = find::part(post.sequence, 0);
                                let searching = self.find.expand(key, 0);
                                // Find marks what it counts, in a file's name too.
                                let shown = match searching {
                                    true => &post.text,
                                    false => post.words(),
                                };
                                let fold = folded(shown).filter(|_| !searching);
                                let whole = self.unfolded.contains(&post.sequence);
                                let text = match &fold {
                                    Some(start) if !whole => start,
                                    _ => shown,
                                };
                                let said =
                                    self.find
                                        .message(ui, key, 0, find::Body::Prompt(text), |ui| {
                                            ui.label(
                                                RichText::new(text)
                                                    .color(style.prompt_ink)
                                                    .line_height(Some(style.leading)),
                                            )
                                        });
                                self.walk.message(
                                    ui,
                                    walk::name(key, 0),
                                    "You",
                                    Some(post.at_ms),
                                    find::Body::Prompt(&post.text),
                                    &said,
                                );
                                if fold.is_some() {
                                    let label = if whole { "Show less" } else { "Show more" };
                                    if ui.link(label).clicked()
                                        && !self.unfolded.remove(&post.sequence)
                                    {
                                        self.unfolded.insert(post.sequence);
                                    }
                                }
                                transcript::timestamp(ui, post.at_ms, &now);
                            });
                        });
                });
                for (index, reply) in post.replies.iter().enumerate() {
                    let bot = reply.bot.parse().ok().and_then(|id| current.bots.get(&id));
                    let member =
                        bot.filter(|bot| current.members.iter().any(|(id, _)| *id == bot.id));
                    let name = bot.map_or("Unavailable bot", |bot| bot.role.name.as_str());
                    ui.add_space(6.);
                    self.walk.start(ui);
                    ui.horizontal(|ui| {
                        let who = ui.strong(name);
                        if let Some(bot) = bot {
                            who.on_hover_text(place(bot));
                        }
                        let (state, ink) = match reply.state.as_str() {
                            "queued" => ("Starting…", p.status_warning),
                            "running" => ("Working", p.status_warning),
                            "completed" => ("Done", p.muted_foreground),
                            "failed" => ("Failed", p.destructive),
                            "interrupted" => ("Interrupted", p.destructive),
                            "canceled" | "cancelled" => ("Stopped", p.muted_foreground),
                            other => (other, p.muted_foreground),
                        };
                        ui.label(RichText::new(state).size(12.).color(ink));
                        if active(reply) {
                            if self.stopping.is_none()
                                && let Some(bot) = bot
                                && controls::small_icon_button(
                                    ui,
                                    Icon::Square,
                                    &format!("Stop {name}"),
                                )
                                .clicked()
                            {
                                stop = Some((post.sequence, Some(bot.id)));
                            }
                            return;
                        }
                        if member.is_some()
                            && self.sending.is_none()
                            && self.unconfirmed.is_none()
                            && controls::small_icon_button(
                                ui,
                                Icon::Reply,
                                &format!("Reply to {name}"),
                            )
                            .clicked()
                        {
                            reply_to = Some((post.sequence, name.to_owned()));
                        }
                        if !reply.answer.is_empty()
                            && controls::small_icon_button(
                                ui,
                                Icon::Copy,
                                &format!("Copy {name}’s answer"),
                            )
                            .clicked()
                        {
                            toast::copy(ui.ctx(), reply.answer.clone(), "message");
                        }
                    });
                    if !reply.answer.is_empty() {
                        let folder = bot.map_or(cwd, |bot| bot.cwd.as_path());
                        let message = Message::new(
                            ("room", reply.turn),
                            style.leading,
                            p,
                            folder,
                            workspace.behavior.link_previews,
                        );
                        let key = find::part(post.sequence, index + 1);
                        let body = find::Body::Reply(&reply.answer, &message);
                        let said = self.find.message(ui, key, 1, body, |ui| {
                            message.show(ui, &mut self.markdown, &reply.answer)
                        });
                        self.walk
                            .message(ui, walk::name(key, 1), name, None, body, &said);
                        if let Some(action) = message.file() {
                            // A member's paths are its own folder's, not this workspace's.
                            let here = bot.is_some_and(|bot| {
                                ruca_workspace::simplified_path(&bot.cwd)
                                    == ruca_workspace::simplified_path(cwd)
                            });
                            if here {
                                self.file_action = Some(action);
                            } else {
                                toast::info(
                                    ui.ctx(),
                                    format!("Open {name}’s workspace to open this file."),
                                );
                            }
                        }
                    }
                    if let Some(error) = self.errors.get(&reply.turn) {
                        let ink = if reply.state.starts_with("cancel") {
                            p.muted_foreground
                        } else {
                            p.destructive
                        };
                        ui.colored_label(ink, error);
                    } else if reply.answer.is_empty() && !active(reply) {
                        ui.weak("Ended without a reply");
                    }
                }
                ui.add_space(16.);
            });
        }
        if earlier {
            self.load_earlier(ui.ctx(), sessions, None);
        }
        if let Some(target) = stop {
            self.stop(ui.ctx(), sessions, vec![target]);
        }
        if let Some((post, name)) = reply_to {
            self.reply_to = Some(post);
            let mention = format!("@{name} ");
            if !self.draft.starts_with(&mention) {
                // A quote stays one, and the names in it ask nobody.
                let line = if self.draft.starts_with('>') {
                    "\n"
                } else {
                    ""
                };
                // With the cursor behind all of it, where the words go on.
                let draft = format!("{mention}{line}{}", self.draft);
                let all = 0..self.draft.len();
                composer::replace(ui, self.field(), &mut self.draft, all, &draft);
            }
            self.focus = true;
        }
    }

    fn composer(
        &mut self,
        ui: &mut Ui,
        to: Destination<'_>,
        pane: f32,
        viewing: bool,
        choices: &mut BTreeMap<Uuid, Replies>,
    ) {
        let workspace = to.workspace;
        let field = self.field();
        let Some(current) = &self.current else {
            return;
        };
        let p = appearance::palette(ui);
        self.input = Some(field);
        // Orca starts a group on its first bot, and a bot that left is never replaced.
        let replies = match choices.get(&self.group) {
            Some(Replies::Bot(id)) if !current.members.iter().any(|(m, _)| m == id) => {
                Replies::Mentions
            }
            Some(choice) => *choice,
            None => current
                .members
                .first()
                .map_or(Replies::Mentions, |(id, _)| Replies::Bot(*id)),
        };
        if self.unconfirmed.is_some() {
            ui.colored_label(p.status_warning, UNCONFIRMED);
        }
        if let Some(notice) = &self.notice {
            ui.colored_label(p.destructive, notice);
        }
        self.slot.status(ui);
        self.documents.notice(ui);
        if let Some(post) = self.reply_to {
            ui.horizontal(|ui| {
                if controls::small_icon_button(ui, Icon::Close, "Cancel reply").clicked() {
                    self.reply_to = None;
                }
                ui.weak(quote(self.posts.get(&post)));
            });
        }
        let editable = self.editable() && !viewing;
        if editable && workspace.active && std::mem::take(&mut self.focus) {
            ui.memory_mut(|m| m.request_focus(field));
        }
        let ime = composer::composing(ui, field);
        let list = if editable {
            let names = current.members.iter().map(|(_, name)| name.as_str());
            let names: Vec<_> = names.chain(["everyone"]).collect();
            let finding = self.find.open;
            self.picker
                .members(ui, field, &mut self.draft, &names, ime, finding)
        } else {
            composer::List::Closed
        };
        let working = self.working().next().is_some();
        let mut send = false;
        let mut stop_all = false;
        let card = Frame::new()
            .fill(p.card)
            .stroke((1., p.border))
            .corner_radius(12)
            .inner_margin(8)
            .show(ui, |ui| {
                let files = image_paste::pasted_files(ui.ctx(), field, Some(to.id));
                let files = files.filter(|_| editable);
                let pasted =
                    files.is_some() || editable && !ime && self.pictures.paste(ui, field, to.id);
                if let Some(files) = files {
                    let (pictures, documents) = (&mut self.pictures, &mut self.documents);
                    let taken = attach::paths(ui.ctx(), Some(to), files, pictures, documents);
                    self.notice = taken.err().map(|error| error.to_string());
                }
                if editable && !ime {
                    pasted_links::keep(ui, field, &self.draft);
                }
                self.documents.rows(ui, Some(to), editable);
                if !self.pictures.is_empty() {
                    self.pictures.draft_row(ui, editable);
                }
                if editable
                    && !ime
                    && let Some(replaced) =
                        (self.documents).paste_large(ui, field, &self.draft, Some(to))
                {
                    composer::remove(ui, field, &mut self.draft, replaced);
                }
                send = composer::show(
                    ui,
                    field,
                    &mut self.draft,
                    editable,
                    composer::Field::Room { pane, picker: list },
                    ime,
                    workspace.behavior.markdown,
                )
                .is_some();
                if editable && self.walk.types(ui.ctx()) {
                    image_paste::arm_chat(ui.ctx(), field, to.id, |_| true);
                }
                let audience = audience::of(&self.draft, &current.members, replies, true);
                ui.horizontal(|ui| {
                    let (pictures, documents) = (&mut self.pictures, &mut self.documents);
                    let chosen =
                        attach::buttons(ui, field, Some(to), editable, true, pictures, documents);
                    if let Some(chosen) = chosen {
                        self.notice = chosen.err().map(|error| error.to_string());
                    }
                    let label = audience::label(&audience, &current.members, replies);
                    let picker = ui
                        .button(format!("Replies: {label}"))
                        .on_hover_text(runs(&audience, current));
                    egui::Popup::menu(&picker).show(|ui| {
                        ui.set_min_width(200.);
                        ui.weak("Who answers your messages");
                        let mut choice = replies;
                        for (id, name) in &current.members {
                            ui.selectable_value(&mut choice, Replies::Bot(*id), name)
                                .on_hover_text(place(&current.bots[id]));
                        }
                        ui.separator();
                        ui.selectable_value(&mut choice, Replies::All, "All bots");
                        ui.selectable_value(&mut choice, Replies::Mentions, "Only when mentioned");
                        if choice != replies {
                            choices.insert(self.group, choice);
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let words = !self.draft.trim().is_empty()
                            || !self.pictures.is_empty()
                            || !self.documents.is_empty();
                        let ready = editable
                            && !pasted
                            && words
                            && self.pictures.ready()
                            && self.documents.ready();
                        send |= round_button(ui, Icon::ArrowUp, "Send", ready)
                            .on_hover_text(composer::hint(ui.ctx(), "send", "send"))
                            .clicked()
                            && ready;
                        send &= ready;
                        if working {
                            stop_all = round_button(
                                ui,
                                Icon::Square,
                                "Stop all bots",
                                self.stopping.is_none(),
                            )
                            .clicked();
                        }
                        if self.sending.is_some() {
                            ui.weak("Sending…");
                        }
                    });
                });
            });
        if editable {
            let (area, cwd) = (card.response.rect, workspace.cwd);
            crate::workbench::file_drop::composer(ui, area, cwd, field, to.id);
        }
        if send {
            selection::clear(ui.ctx(), field);
            self.send(ui.ctx(), to, replies);
        }
        if stop_all {
            let posts = self.working().map(|post| (post.sequence, None)).collect();
            self.stop(ui.ctx(), to.sessions, posts);
        }
    }
}

/// Which agent a bot runs, and where.
fn place(bot: &Bot) -> String {
    let folder = bot.cwd.file_name().unwrap_or(bot.cwd.as_os_str());
    format!(
        "{} · {:?} in {}",
        bot.role.name,
        bot.provider,
        folder.to_string_lossy()
    )
}

fn runs(audience: &Result<Audience, &'static str>, current: &Snapshot) -> String {
    match audience {
        Err(error) => (*error).to_owned(),
        Ok(audience) if audience.ids.is_empty() => {
            "No bot runs. The message is kept in the room.".to_owned()
        }
        Ok(audience) => audience
            .ids
            .iter()
            .filter_map(|id| current.bots.get(id))
            .fold("Sending runs:".to_owned(), |text, bot| {
                format!("{text}\n{}", place(bot))
            }),
    }
}

fn quote(post: Option<&Post>) -> String {
    let Some(post) = post else {
        return "Replying to an earlier message".to_owned();
    };
    let line = post.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut short: String = line.chars().take(60).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    format!("Replying to “{short}”")
}
