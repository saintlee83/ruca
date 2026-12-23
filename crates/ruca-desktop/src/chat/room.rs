//! A bot group's room: the owner's posts, each member's answer, and one composer for them all.
//! A room keeps its own draft and requests, so a late reply can only reach the room that asked.
mod audience;
#[cfg(test)]
mod tests;

pub(crate) use audience::Replies;

use super::{
    FileAction, Workspace, appearance, composer, mention_query, message::Message, round_button,
    take_mention, transcript,
};
use crate::{controls, icons::Icon, job::Job, toast};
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
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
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
        if active(reply) || (reply.state == "completed" && !reply.truncated) {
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
    posts: Posts,
    /// The unconfirmed post that was looked up, and whether it is there.
    checked: Option<(Uuid, Option<Post>)>,
}

enum Sent {
    Posted(Post),
    Refused(String),
    Unknown,
}

/// Posts once. After an error only the request ID is looked up: the bots may already run.
fn deliver(store: &Store, message: groups::Message, worker: &Path) -> Sent {
    let chats = match store.chats() {
        Ok(chats) => chats,
        Err(error) => return Sent::Refused(error.to_string()),
    };
    let (group, room, request) = (
        message.group,
        message.room.unwrap_or(message.group),
        message.request,
    );
    let text = message.text.clone();
    let post = match chats.post_group(message, worker) {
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
        let _ = chats.rename_group_thread(group, room, 1, &text);
    }
    Sent::Posted(post)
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
    reply_to: Option<u64>,
    sending: Option<(Uuid, Job<Sent>)>,
    unconfirmed: Option<Uuid>,
    stopping: Option<Job<()>>,
    notice: Option<String>,
    focus: bool,
    /// Content height before older posts were put above it, to keep the reading place.
    height: f32,
    grown: bool,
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
            reply_to: None,
            sending: None,
            unconfirmed: None,
            stopping: None,
            notice: None,
            focus: false,
            height: 0.,
            grown: false,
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
        std::env::current_exe()
    }

    fn working(&self) -> impl Iterator<Item = &Post> {
        self.posts
            .values()
            .filter(|post| post.replies.iter().any(active))
    }

    fn keep(&mut self, posts: Posts) {
        self.errors.extend(posts.errors);
        self.posts
            .extend(posts.list.into_iter().map(|post| (post.sequence, post)));
    }

    fn sent(&mut self, post: Post) {
        self.posts.insert(post.sequence, post);
        self.draft.clear();
        self.reply_to = None;
        self.notice = None;
        self.unconfirmed = None;
        self.observed = None;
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
                    self.keep(read.posts);
                    self.current = Some(read.snapshot);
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
                Ok(Sent::Posted(post)) => self.sent(post),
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
            Ok(Read {
                checked: check
                    .map(|id| io::Result::Ok((id, chats.group_post_of(group, room, id)?)))
                    .transpose()?,
                posts: posts(&chats, group, room, None, until)?,
                snapshot: snapshot(&chats, group, room)?,
            })
        }));
    }

    fn load_earlier(&mut self, ctx: &egui::Context, sessions: &Store) {
        let Some(before) = self.posts.keys().next().copied() else {
            return;
        };
        let (store, group, room) = (sessions.clone(), self.group, self.room);
        self.earlier = Some(Job::start(ctx, move || {
            posts(&store.chats()?, group, room, Some(before), None)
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

    fn send(&mut self, ctx: &egui::Context, sessions: &Store, replies: Replies) {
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
        let worker = match self.worker() {
            Ok(worker) => worker,
            Err(error) => {
                self.notice = Some(explain(&error.to_string()));
                return;
            }
        };
        let request = Uuid::new_v4();
        let message = groups::Message {
            group: self.group,
            room: Some(self.room),
            // The members the owner saw: the store refuses the post if they changed since.
            revision: current.group.revision,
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
        let store = sessions.clone();
        self.sending = Some((
            request,
            Job::start(ctx, move || Ok(deliver(&store, message, &worker))),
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
        self.poll(ui.ctx(), sessions);
        let style = preferences.resolve(ui.ctx(), width);
        style.apply(ui);
        let pane = ui.available_height();
        let dock = egui::TopBottomPanel::bottom(ui.id().with(("room-dock", self.room)))
            .frame(Frame::new().inner_margin(Margin::symmetric(16, 10)))
            .show_separator_line(false);
        if self.current.is_some() {
            dock.show_inside(ui, |ui| {
                controls::column(ui, style.width, |ui| {
                    let markdown = workspace.behavior.markdown;
                    self.composer(ui, sessions, pane, workspace.active, replies, markdown)
                })
            });
        }
        let output = egui::ScrollArea::vertical()
            .id_salt(("room", self.room))
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        controls::column(ui, style.width, |ui| {
                            self.transcript(ui, sessions, workspace.cwd, &style)
                        })
                    });
            });
        let height = output.content_size.y;
        if std::mem::take(&mut self.grown) {
            let mut state = output.state;
            state.offset.y += height - self.height;
            state.store(ui.ctx(), output.id);
            ui.ctx().request_repaint();
        }
        self.height = height;
    }

    fn transcript(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        cwd: &Path,
        style: &appearance::Resolved,
    ) {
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
                    ui.spinner();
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
                                ui.label(
                                    RichText::new(&post.text)
                                        .color(style.prompt_ink)
                                        .line_height(Some(style.leading)),
                                );
                                transcript::timestamp(ui, post.at_ms, &now);
                            });
                        });
                });
                for reply in &post.replies {
                    let bot = reply.bot.parse().ok().and_then(|id| current.bots.get(&id));
                    let member =
                        bot.filter(|bot| current.members.iter().any(|(id, _)| *id == bot.id));
                    let name = bot.map_or("Unavailable bot", |bot| bot.role.name.as_str());
                    ui.add_space(6.);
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
                        let message = Message::new(("room", reply.turn), style.leading, p, folder);
                        message.show(ui, &mut self.markdown, &reply.answer);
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
            self.load_earlier(ui.ctx(), sessions);
        }
        if let Some(target) = stop {
            self.stop(ui.ctx(), sessions, vec![target]);
        }
        if let Some((post, name)) = reply_to {
            self.reply_to = Some(post);
            let mention = format!("@{name} ");
            if !self.draft.starts_with(&mention) {
                self.draft.insert_str(0, &mention);
            }
            self.focus = true;
        }
    }

    fn composer(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        pane: f32,
        owns_keyboard: bool,
        choices: &mut BTreeMap<Uuid, Replies>,
        markdown: bool,
    ) {
        let Some(current) = &self.current else {
            return;
        };
        let p = appearance::palette(ui);
        let field = egui::Id::new(("room-composer", self.room));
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
        if let Some(post) = self.reply_to {
            ui.horizontal(|ui| {
                if controls::small_icon_button(ui, Icon::Close, "Cancel reply").clicked() {
                    self.reply_to = None;
                }
                ui.weak(quote(self.posts.get(&post)));
            });
        }
        let editable = self.sending.is_none() && self.unconfirmed.is_none();
        if let Some(query) = mention_query(&self.draft).filter(|_| editable) {
            let query = query.to_lowercase();
            let names: Vec<_> = current
                .members
                .iter()
                .map(|(_, name)| name.as_str())
                .chain(["everyone"])
                .filter(|name| name.to_lowercase().starts_with(&query))
                .map(str::to_owned)
                .collect();
            let mut picked = None;
            ui.horizontal_wrapped(|ui| {
                for name in names {
                    if ui.small_button(format!("@{name}")).clicked() {
                        picked = Some(name);
                    }
                }
            });
            if let Some(name) = picked {
                take_mention(&mut self.draft, &name);
                let mut state = egui::TextEdit::load_state(ui.ctx(), field).unwrap_or_default();
                let end = egui::text::CCursor::new(self.draft.chars().count());
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(end)));
                state.store(ui.ctx(), field);
                self.focus = true;
            }
        }
        if editable && owns_keyboard && std::mem::take(&mut self.focus) {
            ui.memory_mut(|m| m.request_focus(field));
        }
        let working = self.working().next().is_some();
        let mut send = false;
        let mut stop_all = false;
        Frame::new()
            .fill(p.card)
            .stroke((1., p.border))
            .corner_radius(12)
            .inner_margin(8)
            .show(ui, |ui| {
                let ime = composer::composing(ui, field);
                send = composer::show(
                    ui,
                    field,
                    &mut self.draft,
                    editable,
                    composer::Field::Room { pane },
                    ime,
                    markdown,
                );
                let audience = audience::of(&self.draft, &current.members, replies, true);
                ui.horizontal(|ui| {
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
                        let ready = editable && !self.draft.trim().is_empty();
                        send |= round_button(ui, Icon::ArrowUp, "Send", ready)
                            .on_hover_text(composer::hint(ui.ctx(), false))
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
        if send {
            self.send(ui.ctx(), sessions, replies);
        }
        if stop_all {
            let posts = self.working().map(|post| (post.sequence, None)).collect();
            self.stop(ui.ctx(), sessions, posts);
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
