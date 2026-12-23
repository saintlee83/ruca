//! Bot groups in the sidebar: their rooms, menus and the members dialog. Every read and change
//! runs on a worker; the rooms themselves are drawn by `chat::room`.
pub(super) mod panel;

use super::{
    Catalog, Desktop, Icon, Preferences,
    catalog::{Listed, Show},
    controls, theme,
    visit::Visit,
};
use crate::{
    Page,
    chat::room::{NEW_THREAD, Replies, Room},
    job::Job,
    tabs::Tab,
    theme::Palette,
};
use eframe::egui::{self, Color32, Rect, RichText, Ui, pos2, vec2};
use ruca_sessions::{
    Store, Uuid,
    chat::groups::{Group, Room as Listing, Unseen},
};
use std::{
    collections::{BTreeSet, HashSet},
    io,
    path::Path,
};

const PAGE: u16 = 50;
/// Threads shown under a group before Show more.
const PREVIEW: usize = 3;

pub(super) struct Row {
    id: Uuid,
    group: Group,
    threads: Vec<(Uuid, Listing)>,
    working: HashSet<Uuid>,
    /// Answers the owner has not seen, in any of its rooms.
    unseen: Vec<Unseen>,
    /// The members' chats behind its rooms, which tell its items from their others.
    chats: BTreeSet<String>,
    /// Nothing was posted yet, so that deleting the group loses nothing.
    empty: bool,
}

/// What a room's dot says, as on a bot's row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Failed,
    Working,
    Unread,
}

impl Mark {
    fn text(self) -> &'static str {
        match self {
            Self::Failed => "Needs attention",
            Self::Working => "Working",
            Self::Unread => "Unread",
        }
    }

    fn ink(self, p: &Palette) -> Color32 {
        match self {
            Self::Failed => p.destructive,
            Self::Working => p.status_warning,
            Self::Unread => p.unread,
        }
    }
}

impl Row {
    /// The mark of one room, or of them all. The room being read is about to be marked seen.
    fn mark(&self, ui: &Ui, room: Option<Uuid>, open: Option<Uuid>) -> Option<Mark> {
        let open = open.filter(|_| ui.input(|i| i.focused));
        let mut unseen = self
            .unseen
            .iter()
            .filter(|answer| room.is_none_or(|room| answer.room == room))
            .filter(|answer| Some(answer.room) != open)
            .peekable();
        let unread = unseen.peek().is_some();
        if unseen.any(|answer| answer.failed) {
            Some(Mark::Failed)
        } else if room.map_or(!self.working.is_empty(), |room| {
            self.working.contains(&room)
        }) {
            Some(Mark::Working)
        } else {
            unread.then_some(Mark::Unread)
        }
    }
}

fn id(text: &str) -> io::Result<Uuid> {
    text.parse().map_err(io::Error::other)
}

pub(super) fn read(store: &Store) -> io::Result<Vec<Row>> {
    let chats = store.chats()?;
    let mut rows: Vec<Row> = Vec::new();
    loop {
        let page = chats.groups(rows.last().map(|row| row.id), PAGE)?;
        let more = page.len() == usize::from(PAGE);
        for group in page {
            let group_id = id(&group.id)?;
            rows.push(Row {
                id: group_id,
                working: chats
                    .working_group_rooms(group_id)?
                    .iter()
                    .map(|room| id(room))
                    .collect::<io::Result<_>>()?,
                // After the look for ended work, which is what can end an answer.
                unseen: chats.unseen_group_answers(group_id)?,
                chats: chats.group_chats(group_id)?,
                empty: chats.check_empty_group(group_id, group.revision).is_ok(),
                threads: chats
                    .group_threads(group_id)?
                    .into_iter()
                    .map(|room| Ok((id(&room.id)?, room)))
                    .collect::<io::Result<_>>()?,
                group,
            });
        }
        if !more {
            return Ok(rows);
        }
    }
}

pub(super) enum Ask {
    Create,
    Members(Uuid),
    Delete(Uuid),
    Open {
        group: Uuid,
        room: Uuid,
        title: String,
    },
    NewThread(Uuid),
    Rename(Target, String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Target {
    group: Uuid,
    /// The group itself for its name, else one of its threads.
    room: Uuid,
    revision: u64,
}

/// What a finished change leaves to do.
enum Changed {
    /// A made group or thread opens at once.
    Made {
        group: Uuid,
        room: Uuid,
        title: String,
        /// The bot a new group starts on: the one picked first.
        first: Option<Uuid>,
    },
    Saved(Uuid),
    Deleted(Uuid),
}

struct Editor {
    edit: Option<(Uuid, u64)>,
    name: String,
    members: Vec<Uuid>,
    query: String,
    error: Option<String>,
}

#[derive(Default)]
pub(super) struct Groups {
    rows: Vec<Row>,
    error: Option<String>,
    expanded: HashSet<Uuid>,
    editor: Option<Editor>,
    deleting: Option<Uuid>,
    renaming: Option<(Target, String)>,
    change: Option<Job<Changed>>,
}

impl Groups {
    pub(super) fn loaded(&mut self, rows: io::Result<Vec<Row>>) {
        match rows {
            Ok(rows) => {
                self.rows = rows;
                self.error = None;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    pub(super) fn row(&self, id: Uuid) -> Option<&Row> {
        self.rows.iter().find(|row| row.id == id)
    }
}

impl Catalog {
    /// The groups the sidebar's search and filters leave, in the store's order.
    pub(super) fn shown_groups(
        &self,
        prefs: &Preferences,
        hidden: &[String],
        workspace: Option<&Path>,
    ) -> Vec<usize> {
        let needle = self.search.as_deref().unwrap_or_default().trim();
        let needle = needle.to_lowercase();
        let here = workspace.map(ruca_workspace::simplified_path);
        let found = |text: &str| text.to_lowercase().contains(&needle);
        self.groups
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                let mut members = self
                    .rows
                    .iter()
                    .filter(|bot| row.group.members.contains(&bot.bot.id.to_string()));
                (match prefs.show {
                    Show::All => true,
                    Show::Awake => !row.working.is_empty() || !row.unseen.is_empty(),
                    Show::Working => !row.working.is_empty(),
                    Show::Unread => !row.unseen.is_empty(),
                    Show::Attention => row.unseen.iter().any(|answer| answer.failed),
                }) && (!prefs.workspace_only
                    || members
                        .clone()
                        .any(|bot| Some(ruca_workspace::simplified_path(&bot.bot.cwd)) == here))
                    && (needle.is_empty()
                        || found(&row.group.name)
                        || row.threads.iter().any(|(_, room)| found(&room.title))
                        || members.any(|bot| {
                            !hidden.contains(&bot.bot.id.to_string()) && found(&bot.bot.role.name)
                        }))
            })
            .map(|(index, _)| index)
            .collect()
    }
}

/// The name being typed for a group or thread, in its row's place.
fn rename(
    ui: &mut Ui,
    renaming: &mut Option<(Target, String)>,
    room: Uuid,
    busy: bool,
    asked: &mut Option<super::Ask>,
) -> bool {
    let Some((target, name)) = renaming.as_mut().filter(|(target, _)| target.room == room) else {
        return false;
    };
    let field = ui.add_enabled(
        !busy,
        egui::TextEdit::singleline(name)
            .char_limit(64)
            .desired_width(f32::INFINITY),
    );
    if busy {
        return true;
    }
    if ui.input(|i| i.key_pressed(egui::Key::Enter)) && !name.trim().is_empty() {
        *asked = Some(super::Ask::Group(Ask::Rename(
            *target,
            name.trim().to_owned(),
        )));
    } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) || field.lost_focus() {
        *renaming = None;
    } else {
        field.request_focus();
    }
    true
}

impl Desktop {
    fn front_room(&self) -> Option<Uuid> {
        match self.front_tab() {
            Some(Tab::Room(_, room, _)) => Some(*room),
            _ => None,
        }
    }

    pub(super) fn group_rows(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        shown: &[usize],
        asked: &mut Option<super::Ask>,
    ) {
        let open = self.front_room();
        let Catalog {
            rows: bots,
            pictures,
            groups,
            ..
        } = &mut self.bot_list;
        if let Some(error) = &groups.error {
            ui.colored_label(p.destructive, "Could not load groups")
                .on_hover_text(error);
        }
        let busy = groups.change.is_some();
        for row in shown.iter().filter_map(|index| groups.rows.get(*index)) {
            let group = &row.group;
            let members: Vec<&Listed> = group
                .members
                .iter()
                .filter_map(|id| bots.iter().find(|bot| bot.bot.id.to_string() == *id))
                .collect();
            ui.push_id(("group-row", row.id), |ui| {
                if !rename(ui, &mut groups.renaming, row.id, busy, asked) {
                    let mark = row.mark(ui, None, open);
                    let (rect, response) =
                        controls::row(ui, 28., open == Some(row.id), true, fill(p), &group.name);
                    if ui.is_rect_visible(rect) {
                        let two = members.len() > 1;
                        let size = if two { 13. } else { 18. };
                        for (at, bot) in members.iter().take(2).enumerate() {
                            let step = if two { at as f32 * 7. - 3.5 } else { 0. };
                            let face = Rect::from_center_size(
                                pos2(rect.left() + 14. + step, rect.center().y + step * 0.7),
                                vec2(size, size),
                            );
                            pictures.get_mut().paint(
                                ui,
                                &self.sessions,
                                &bot.bot,
                                face,
                                p.foreground,
                            );
                        }
                        label(ui, p, rect, 29., &group.name, mark.map(|mark| mark.ink(p)));
                    }
                    let names: Vec<_> = members
                        .iter()
                        .map(|bot| bot.bot.role.name.as_str())
                        .collect();
                    let mut tip = if names.is_empty() {
                        "No bots in this group".to_owned()
                    } else {
                        format!("Members: {}", names.join(", "))
                    };
                    if let Some(mark) = mark {
                        tip = format!("{}\n{tip}", mark.text());
                    }
                    let response = response.on_hover_text(tip);
                    let visit = || {
                        super::Ask::Group(Ask::Open {
                            group: row.id,
                            room: row.id,
                            title: group.name.clone(),
                        })
                    };
                    if response.clicked() {
                        *asked = Some(visit());
                    }
                    response.context_menu(|ui| {
                        let users = Icon::named("Users");
                        if controls::menu_item(ui, users, "Open group").clicked() {
                            *asked = Some(visit());
                            ui.close();
                        }
                        ui.add_enabled_ui(!busy, |ui| {
                            if controls::menu_item(ui, Icon::Plus, "New thread").clicked() {
                                *asked = Some(super::Ask::Group(Ask::NewThread(row.id)));
                                ui.close();
                            }
                            ui.separator();
                            if controls::menu_item(ui, Icon::Pencil, "Rename…").clicked() {
                                let target = Target {
                                    group: row.id,
                                    room: row.id,
                                    revision: group.revision,
                                };
                                groups.renaming = Some((target, group.name.clone()));
                                ui.close();
                            }
                            if controls::menu_item(ui, users, "Manage members…").clicked() {
                                *asked = Some(super::Ask::Group(Ask::Members(row.id)));
                                ui.close();
                            }
                            ui.separator();
                            if ui
                                .add_enabled(
                                    row.empty,
                                    controls::menu_row(ui, Icon::Trash2, "Delete group…"),
                                )
                                .on_disabled_hover_text(
                                    "Only a group without threads and messages can be deleted.",
                                )
                                .clicked()
                            {
                                *asked = Some(super::Ask::Group(Ask::Delete(row.id)));
                                ui.close();
                            }
                        });
                    });
                }
                let unfolded = groups.expanded.contains(&row.id);
                let take = if unfolded { row.threads.len() } else { PREVIEW };
                for (room, listing) in row.threads.iter().take(take) {
                    ui.push_id(room, |ui| {
                        if rename(ui, &mut groups.renaming, *room, busy, asked) {
                            return;
                        }
                        let mark = row.mark(ui, Some(*room), open);
                        let (rect, response) = controls::row(
                            ui,
                            23.,
                            open == Some(*room),
                            true,
                            fill(p),
                            &listing.title,
                        );
                        if ui.is_rect_visible(rect) {
                            crate::icons::paint(
                                ui.painter(),
                                Rect::from_center_size(
                                    pos2(rect.left() + 33., rect.center().y),
                                    vec2(12., 12.),
                                ),
                                Icon::Chat,
                                p.muted_foreground,
                            );
                            label(
                                ui,
                                p,
                                rect,
                                45.,
                                &listing.title,
                                mark.map(|mark| mark.ink(p)),
                            );
                        }
                        let response = match mark {
                            Some(mark) => response.on_hover_text(mark.text()),
                            None => response,
                        };
                        let visit = || {
                            super::Ask::Group(Ask::Open {
                                group: row.id,
                                room: *room,
                                title: listing.title.clone(),
                            })
                        };
                        if response.clicked() {
                            *asked = Some(visit());
                        }
                        response.context_menu(|ui| {
                            if controls::menu_item(ui, Icon::Chat, "Open thread").clicked() {
                                *asked = Some(visit());
                                ui.close();
                            }
                            if let Some(revision) = listing.revision
                                && ui
                                    .add_enabled(
                                        !busy,
                                        controls::menu_row(ui, Icon::Pencil, "Rename…"),
                                    )
                                    .clicked()
                            {
                                let target = Target {
                                    group: row.id,
                                    room: *room,
                                    revision,
                                };
                                groups.renaming = Some((target, listing.title.clone()));
                                ui.close();
                            }
                        });
                    });
                }
                if row.threads.len() > PREVIEW {
                    ui.horizontal(|ui| {
                        ui.add_space(22.);
                        let label = if unfolded { "Show less" } else { "Show more" };
                        if ui.small_button(label).clicked() && !groups.expanded.remove(&row.id) {
                            groups.expanded.insert(row.id);
                        }
                    });
                }
            });
        }
    }

    pub(super) fn group_action(&mut self, ctx: &egui::Context, ask: Ask) {
        let groups = &mut self.bot_list.groups;
        match ask {
            Ask::Create => {
                groups.editor = Some(Editor {
                    edit: None,
                    name: String::new(),
                    members: vec![],
                    query: String::new(),
                    error: None,
                })
            }
            Ask::Members(id) => {
                if let Some(row) = groups.row(id) {
                    groups.editor = Some(Editor {
                        edit: Some((id, row.group.revision)),
                        name: row.group.name.clone(),
                        members: row
                            .group
                            .members
                            .iter()
                            .filter_map(|id| id.parse().ok())
                            .collect(),
                        query: String::new(),
                        error: None,
                    });
                }
            }
            Ask::Delete(id) => groups.deleting = Some(id),
            Ask::Open { group, room, title } => self.open_room(group, room, title),
            Ask::NewThread(group) => self.change_group(ctx, move |store| {
                Ok(Changed::Made {
                    group,
                    room: store.chats()?.new_group_room(group, NEW_THREAD)?,
                    title: NEW_THREAD.to_owned(),
                    first: None,
                })
            }),
            Ask::Rename(target, name) => self.change_group(ctx, move |store| {
                let chats = store.chats()?;
                if target.room == target.group {
                    chats.update_group(target.group, target.revision, Some(&name), &[])?;
                } else {
                    chats.rename_group_thread(target.group, target.room, target.revision, &name)?;
                }
                Ok(Changed::Saved(target.group))
            }),
        }
    }

    /// One change at a time: the menus and dialogs wait for it.
    fn change_group(
        &mut self,
        ctx: &egui::Context,
        work: impl FnOnce(&Store) -> io::Result<Changed> + Send + 'static,
    ) {
        let groups = &mut self.bot_list.groups;
        if groups.change.is_none() {
            let store = self.sessions.clone();
            groups.change = Some(Job::start(ctx, move || work(&store)));
        }
    }

    fn open_room(&mut self, group: Uuid, room: Uuid, title: String) {
        let Some(tabs) = self
            .workspace
            .as_ref()
            .and_then(|workspace| self.benches.get_mut(workspace))
        else {
            self.error = Some("Open a workspace, then open this group.".to_owned());
            return;
        };
        tabs.reveal(Tab::Room(group, room, title));
        self.bot_list
            .rooms
            .entry(room)
            .or_insert_with(|| Room::new(group, room))
            .focus_composer();
        self.page = Page::Workbench;
        self.activity_view = false;
    }

    fn group_changed(&mut self, result: io::Result<Changed>) {
        let groups = &mut self.bot_list.groups;
        let changed = match result {
            Ok(changed) => changed,
            Err(error) => {
                let error = if error.to_string().contains("revision changed") {
                    "The group changed. Close this and try again.".to_owned()
                } else {
                    error.to_string()
                };
                match &mut groups.editor {
                    Some(editor) => editor.error = Some(error),
                    None => self.error = Some(error),
                }
                self.bot_list.invalidate();
                return;
            }
        };
        groups.editor = None;
        groups.renaming = None;
        match changed {
            Changed::Made {
                group,
                room,
                title,
                first,
            } => {
                if let Some(first) = first {
                    let replies = &mut self.settings.bots.group_replies;
                    replies.insert(group, Replies::Bot(first));
                    self.clear_bot_filters();
                }
                self.open_room(group, room, title);
            }
            Changed::Saved(id) => {
                for room in self.bot_list.rooms.values_mut() {
                    if room.group() == id {
                        room.invalidate();
                    }
                }
            }
            Changed::Deleted(id) => {
                for tabs in self.benches.values_mut() {
                    tabs.retain(|tab| !matches!(tab, Tab::Room(group, ..) if *group == id));
                }
                self.bot_list.rooms.retain(|_, room| room.group() != id);
                self.settings.bots.group_replies.remove(&id);
            }
        }
        self.bot_list.invalidate();
    }

    pub(super) fn group_dialogs(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.bot_list.groups.change.as_ref().and_then(Job::poll) {
            self.bot_list.groups.change = None;
            self.group_changed(result);
        }
        let Catalog { rows, groups, .. } = &mut self.bot_list;
        if let Some(id) = groups.deleting {
            let Some(row) = groups.row(id) else {
                groups.deleting = None;
                return;
            };
            let revision = row.group.revision;
            let title = format!("Delete {}?", row.group.name);
            let mut delete = false;
            let modal = egui::Modal::new(egui::Id::new("delete-bot-group"))
                .frame(controls::dialog_frame(ctx))
                .show(ctx, |ui| {
                    ui.set_width(360.);
                    ui.label(RichText::new(title).size(16.).strong());
                    ui.weak("Its bots are not deleted.");
                    ui.add_space(8.);
                    ui.horizontal(|ui| {
                        delete = controls::destructive_button(ui, true, "Delete group").clicked();
                        if controls::ghost_button(ui, true, "Cancel").clicked() {
                            ui.close();
                        }
                    });
                });
            if delete || modal.should_close() {
                groups.deleting = None;
            }
            if delete {
                self.change_group(ctx, move |store| {
                    store.chats()?.delete_empty_group(id, revision)?;
                    Ok(Changed::Deleted(id))
                });
            }
            return;
        }
        let Some(editor) = &mut groups.editor else {
            return;
        };
        let (save, close) = editor.show(ctx, rows, groups.change.is_some());
        if close {
            groups.editor = None;
        } else if save {
            editor.error = None;
            let (edit, name) = (editor.edit, editor.name.trim().to_owned());
            let members = editor.members.clone();
            self.change_group(ctx, move |store| {
                let chats = store.chats()?;
                if let Some((id, revision)) = edit {
                    chats.update_group(id, revision, Some(&name), &members)?;
                    return Ok(Changed::Saved(id));
                }
                let group = id(&chats.create_group(&name, &members)?.id)?;
                Ok(Changed::Made {
                    group,
                    room: group,
                    title: name,
                    first: members.first().copied(),
                })
            });
        }
    }
}

fn fill(p: &Palette) -> controls::RowFill {
    controls::RowFill {
        hover: p.hover(p.worktree_sidebar),
        current: p.worktree_sidebar_accent,
    }
}

/// A row's name, with Orca's status dot at its end.
fn label(ui: &Ui, p: &Palette, rect: Rect, left: f32, name: &str, dot: Option<Color32>) {
    let mut width = rect.width() - left - 8.;
    if let Some(ink) = dot {
        width -= 12.;
        ui.painter()
            .circle_filled(pos2(rect.right() - 11., rect.center().y), 3.5, ink);
    }
    controls::text(
        ui,
        pos2(rect.left() + left, rect.center().y),
        width,
        name,
        theme::sans(if left > 30. { 12. } else { 13. }),
        p.foreground,
    );
}

/// Orca's suggestion for a group nobody has named: its members.
fn suggested(names: &[&str]) -> Option<String> {
    match names {
        [] | [_] => None,
        [a, b] => Some(format!("{a} & {b}")),
        [a, b, c] => Some(format!("{a}, {b} & {c}")),
        [a, b, rest @ ..] => Some(format!("{a}, {b} & {} more", rest.len())),
    }
    .map(|name| name.chars().take(64).collect())
}

impl Editor {
    fn show(&mut self, ctx: &egui::Context, bots: &[Listed], busy: bool) -> (bool, bool) {
        let p = theme::palette(ctx);
        let mut save = false;
        let editing = self.edit.is_some();
        let modal = egui::Modal::new(egui::Id::new("bot-group"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 68.).clamp(286., 420.));
                ui.label(
                    RichText::new(if editing {
                        "Manage members"
                    } else {
                        "New group"
                    })
                    .size(16.)
                    .strong(),
                );
                if editing {
                    ui.weak("Bots in a group share one room.");
                }
                let caption = ui.label(RichText::new("Name").weak().size(12.5));
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.name)
                        .hint_text("Name your group")
                        .char_limit(64)
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(caption.id);
                let names: Vec<_> = self
                    .members
                    .iter()
                    .filter_map(|id| bots.iter().find(|bot| bot.bot.id == *id))
                    .map(|bot| bot.bot.role.name.as_str())
                    .collect();
                if self.name.is_empty()
                    && let Some(name) = suggested(&names)
                    && ui.small_button(format!("Use “{name}”")).clicked()
                {
                    self.name = name;
                }
                ui.horizontal(|ui| {
                    ui.label("Members");
                    if !self.members.is_empty() {
                        ui.weak(format!("{} picked", self.members.len()));
                    }
                });
                if bots.len() > 8 {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text("Filter bots")
                            .desired_width(f32::INFINITY),
                    );
                }
                let query = self.query.trim().to_lowercase();
                egui::ScrollArea::vertical()
                    .id_salt("bot-group-members")
                    .max_height((ctx.screen_rect().height() - 300.).clamp(90., 320.))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for bot in bots
                            .iter()
                            .map(|bot| &bot.bot)
                            .filter(|bot| bot.role.name.to_lowercase().contains(&query))
                        {
                            let mut on = self.members.contains(&bot.id);
                            let row = ui
                                .add_enabled(!busy, egui::Checkbox::new(&mut on, &bot.role.name))
                                .on_hover_text(format!(
                                    "{}\n{:?} · {}",
                                    bot.role.purpose,
                                    bot.provider,
                                    bot.cwd.display()
                                ));
                            if row.changed() {
                                self.members.retain(|id| *id != bot.id);
                                if on {
                                    self.members.push(bot.id);
                                }
                            }
                        }
                    });
                if let Some(error) = &self.error {
                    ui.colored_label(p.destructive, error);
                }
                let missing = if self.members.len() < if editing { 1 } else { 2 } {
                    Some(if editing {
                        "Pick a bot"
                    } else {
                        "Pick 2 or more bots"
                    })
                } else if self.name.trim().is_empty() {
                    Some("Name the group")
                } else {
                    None
                };
                ui.add_space(7.);
                ui.horizontal(|ui| {
                    let action = match (busy, editing) {
                        (true, _) => "Saving…",
                        (_, true) => "Save",
                        (_, false) => "Create",
                    };
                    save =
                        controls::primary_button(ui, !busy && missing.is_none(), action).clicked();
                    if controls::ghost_button(ui, !busy, "Cancel").clicked() {
                        ui.close();
                    }
                    if let Some(missing) = missing {
                        ui.weak(missing);
                    }
                });
            });
        (save, !busy && modal.should_close())
    }
}

#[cfg(test)]
mod tests;
