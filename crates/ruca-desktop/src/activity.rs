//! Orca's Activity: the agent threads of every workspace in one list, in place of the
//! projects, with what each is doing and whether it holds something unread.

mod inbox;
mod native;
mod notes;
mod unopened;
mod view;
use crate::Desktop;
use crate::controls;
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::navigation::Navigation;
use crate::tabs::Tab;
use crate::theme;
use eframe::egui::{self, RichText, Ui};
pub(crate) use inbox::Inbox;
pub(crate) use notes::Notes;
use ruca_sessions::Uuid;
use std::path::PathBuf;
pub(crate) use unopened::{Row, Unopened};

#[derive(Debug, Clone, Copy, Eq, Hash, PartialEq)]
pub(crate) enum ThreadKey {
    Terminal(Uuid),
    Chat(Uuid),
}
pub(crate) use view::View;

/// One agent's thread: where it runs, and what it is doing.
#[derive(Clone)]
pub(crate) struct Thread {
    workspace: PathBuf,
    pub(crate) tab: usize,
    pub(crate) key: ThreadKey,
    pub(crate) agent: &'static str,
    pub(crate) title: String,
    pub(crate) status: &'static str,
    pub(crate) unread: bool,
    quiet_since: Option<std::time::Instant>,
    /// When something last happened in it.
    at: Option<u64>,
}

impl Thread {
    fn open(&self) -> Ask {
        Ask::Open(self.workspace.clone(), self.key)
    }

    fn clearable(&self) -> bool {
        matches!(self.status, "Idle" | "Done")
    }
}

/// What a thread's row asked for.
enum Ask {
    Open(PathBuf, ThreadKey),
    Workspace(PathBuf),
    Read(Vec<ThreadKey>, bool),
    Clear(Vec<ThreadKey>),
    EditNotes(PathBuf),
}

fn keyboard() -> egui::Id {
    egui::Id::new("activity-has-keyboard")
}

/// Notes that the list or its search has the keyboard in this frame.
fn has_keyboard(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(keyboard(), pass));
}

/// Orca's word for what an agent's terminal is doing.
pub(crate) fn status(terminal: &crate::terminal::Terminal) -> &'static str {
    if terminal.needs_you() {
        "Needs attention"
    } else if terminal.working && !terminal.ended {
        "Working"
    } else if terminal.unseen {
        "Done"
    } else {
        "Idle"
    }
}

impl Desktop {
    fn threads(&self) -> Vec<Thread> {
        let mut found = vec![];
        for (workspace, tabs) in &self.benches {
            for (tab, entry) in tabs.list.iter().enumerate() {
                let Tab::Terminal(split) = entry else {
                    continue;
                };
                for terminal in split.leaves() {
                    let Some(agent) = terminal.running_agent() else {
                        continue;
                    };
                    found.push(Thread {
                        workspace: workspace.clone(),
                        tab,
                        key: ThreadKey::Terminal(terminal.id()),
                        agent,
                        title: terminal.label().to_owned(),
                        status: status(terminal),
                        unread: self.inbox.unread(terminal),
                        quiet_since: terminal.idle_since,
                        at: terminal.changed_ms,
                    });
                }
            }
        }
        // A newly created, turnless session belongs to its card. It does
        // not enter the Activity inbox until there is a turn to read.
        found.extend(
            self.native_threads(None)
                .filter_map(|(row, has_turn)| has_turn.then_some(row)),
        );
        found.extend(self.unopened_agents().map(|(workspace, agent, row)| {
            let (title, status, unread) = self.unopened_words(row);
            Thread {
                workspace: workspace.to_owned(),
                // After those with a tab.
                tab: usize::MAX,
                key: row.key,
                agent,
                title,
                status,
                unread,
                quiet_since: row.changed,
                at: Some(row.at),
            }
        }));
        found.sort_by(|a, b| a.workspace.cmp(&b.workspace).then(a.tab.cmp(&b.tab)));
        found
    }

    /// How many threads hold something unread, for the bell's badge.
    pub(crate) fn unread_threads(&self) -> usize {
        let terminals = self
            .benches
            .values()
            .flat_map(|tabs| &tabs.list)
            .filter_map(|tab| match tab {
                Tab::Terminal(split) => Some(split.leaves()),
                _ => None,
            })
            .flatten()
            .filter(|t| t.running_agent().is_some() && self.inbox.unread(t));
        let unopened = self.unopened_agents();
        let unopened = unopened.filter(|(.., row)| self.unopened_words(row).2);
        terminals.count() + self.unread_chats() + unopened.count()
    }

    /// Whether the keys of Find are for the search of the list, which can be hidden.
    pub(crate) fn finds_activity(&self, ctx: &egui::Context) -> bool {
        let seen = ctx.data(|d| d.get_temp::<u64>(keyboard()));
        self.settings.activity_threads.searches()
            && seen.is_some_and(|pass| pass + 1 >= ctx.cumulative_pass_nr())
    }

    /// The Activity list, in the sidebar's place for the projects.
    pub(crate) fn activity_list(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let mut asked = None;
        let mut threads = self.threads();
        let any = !threads.is_empty();
        let mut read_all = false;
        let mut clear_done = false;
        let mut search_focus = false;
        let view = &mut self.settings.activity_threads;
        // Orca's Thread list options.
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(
                RichText::new("Activity")
                    .size(12.0)
                    .color(p.muted_foreground),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .selectable_label(self.inbox.unread_only, "Unreads")
                    .on_hover_text("Show unread only")
                    .clicked()
                {
                    self.inbox.unread_only = !self.inbox.unread_only;
                    self.inbox.filter();
                }
                let options = controls::small_icon_button(ui, Icon::Sliders, "Thread list options");
                egui::Popup::menu(&options)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        search_focus = view.options(ui, &mut self.inbox);
                        if ui.button("Mark all read").clicked() {
                            read_all = true;
                            ui.close();
                        }
                        if ui.button("Clear completed").clicked() {
                            clear_done = true;
                            ui.close();
                        }
                    });
            });
        });
        let view = *view;
        view.search_field(ui, &mut self.inbox, search_focus);
        let needs_you = self.inbox.query.trim().is_empty() && self.bot_needs_activity(ui);
        let places = view::Places::new(self);
        let filtered = view.prepare(&mut self.inbox, &mut threads, &places);
        if read_all {
            asked = Some(Ask::Read(threads.iter().map(|t| t.key).collect(), true));
        } else if clear_done {
            asked = Some(Ask::Clear(
                threads
                    .iter()
                    .filter(|t| t.clearable())
                    .map(|t| t.key)
                    .collect(),
            ));
        }
        if threads.is_empty() && !needs_you {
            let said = if filtered {
                "No matching activity."
            } else if any {
                "You’re all caught up"
            } else {
                "No activity yet."
            };
            controls::empty_state(ui, said);
        }
        let (focused, key_action) = self.inbox.keys(ui, &threads);
        asked = asked.or(key_action);
        if !threads.is_empty() {
            ui.horizontal_wrapped(|ui| {
                let count = self.inbox.selected.len();
                let label = if count > 0 {
                    format!("{count} selected")
                } else {
                    "Select".to_owned()
                };
                ui.menu_button(label, |ui| {
                    for (name, filter) in [
                        ("Select all", None),
                        ("Select read", Some(false)),
                        ("Select unread", Some(true)),
                    ] {
                        if ui.button(name).clicked() {
                            self.inbox.select(&threads, filter);
                            self.inbox.focus = true;
                            ui.close();
                        }
                    }
                    if ui.button("Select none").clicked() {
                        self.inbox.selected.clear();
                        self.inbox.focus = true;
                        ui.close();
                    }
                })
                .response
                .on_hover_text(
                    "J/K to move · Enter to open · X to select · U to toggle read · E to clear",
                );
                if count > 0 {
                    for (name, read) in [("Read", true), ("Unread", false)] {
                        if controls::ghost_button(ui, true, name).clicked() {
                            asked = Some(Ask::Read(
                                self.inbox.selected.iter().copied().collect(),
                                read,
                            ));
                        }
                    }
                    let clearable = threads
                        .iter()
                        .any(|t| self.inbox.selected.contains(&t.key) && t.clearable());
                    if controls::ghost_button(ui, clearable, "Clear")
                        .on_hover_text("Clear selected finished activity without closing terminals")
                        .clicked()
                    {
                        asked = Some(Ask::Clear(self.inbox.selected.iter().copied().collect()));
                    }
                }
            });
        }
        let fill = controls::RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        egui::ScrollArea::vertical()
            .id_salt("activity-threads")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut heading = None;
                let now = crate::sidebar::now_ms();
                for thread in &threads {
                    let group = view.heading(thread, &places);
                    if let Some((key, label)) = group
                        && heading.as_ref() != Some(&key)
                    {
                        ui.add_space(4.0);
                        ui.label(RichText::new(label).size(11.0).color(p.muted_foreground))
                            .on_hover_text(key.to_string_lossy());
                        heading = Some(key);
                    }
                    let place = thread
                        .workspace
                        .file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                    let current = focused && self.inbox.cursor == Some(thread.key);
                    let mut checked = self.inbox.selected.contains(&thread.key);
                    let (rect, response) = ui
                        .push_id(thread.key, |ui| {
                            ui.horizontal(|ui| {
                                let checkbox = ui
                                    .add(egui::Checkbox::without_text(&mut checked))
                                    .on_hover_text("Select · Shift-click for a range");
                                checkbox.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::Checkbox,
                                        true,
                                        checked,
                                        format!("Select {}", thread.title),
                                    )
                                });
                                if checkbox.changed() {
                                    self.inbox.pick(
                                        &threads,
                                        thread.key,
                                        ui.input(|i| i.modifiers.shift),
                                    );
                                    self.inbox.focus = true;
                                }
                                controls::row(
                                    ui,
                                    if view.compact { 26.0 } else { 40.0 },
                                    current || checked,
                                    true,
                                    fill,
                                    &thread.title,
                                )
                            })
                            .inner
                        })
                        .inner;
                    if current && std::mem::take(&mut self.inbox.scroll) {
                        response.scroll_to_me(None);
                    }
                    // The keyboard and a screen reader also reach a row that is out of sight.
                    let reached = response.has_focus()
                        || response.clicked()
                        || response.context_menu_opened();
                    if !reached && !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let glyph = egui::Rect::from_center_size(
                        egui::pos2(rect.left() + 14.0, rect.top() + 13.0),
                        egui::vec2(14.0, 14.0),
                    );
                    icons::paint_agent(ui.painter(), glyph, thread.agent, p.foreground);
                    if thread.unread {
                        ui.painter().circle_filled(
                            egui::pos2(rect.left() + 22.0, rect.top() + 7.0),
                            3.0,
                            p.unread,
                        );
                    }
                    let ago = thread
                        .at
                        .map_or_else(String::new, |at| crate::chat::ago(at, now));
                    let ago = ui.painter().text(
                        egui::pos2(rect.right() - 8.0, rect.top() + 13.0),
                        egui::Align2::RIGHT_CENTER,
                        ago,
                        theme::sans(11.0),
                        p.muted_foreground,
                    );
                    controls::text(
                        ui,
                        egui::pos2(rect.left() + 28.0, rect.top() + 13.0),
                        rect.width() - 42.0 - ago.width(),
                        &thread.title,
                        theme::sans(13.0),
                        p.foreground,
                    );
                    let ink = match thread.status {
                        "Needs attention" => p.status_warning,
                        "Working" => p.link,
                        _ => p.muted_foreground,
                    };
                    if !view.compact {
                        controls::text(
                            ui,
                            egui::pos2(rect.left() + 28.0, rect.top() + 29.0),
                            rect.width() - 36.0,
                            &format!("{} · {place}", thread.status),
                            theme::sans(11.5),
                            ink,
                        );
                    }
                    // Orca's hover card.
                    let workspace_notes = self.notes_for(&thread.workspace);
                    let response = response.on_hover_ui(|ui| {
                        ui.label(RichText::new(&thread.title).strong());
                        ui.label(
                            RichText::new(format!("{} · {}", thread.agent, thread.status))
                                .size(12.0),
                        );
                        if let Some((_, full)) = thread.at.and_then(crate::chat::moment) {
                            ui.label(RichText::new(full).size(11.5).weak());
                        }
                        ui.label(
                            RichText::new(thread.workspace.display().to_string())
                                .size(11.5)
                                .weak(),
                        );
                        if let Some(notes) = workspace_notes {
                            ui.separator();
                            if !notes.trim().is_empty() {
                                let mut excerpt = notes.chars().take(512).collect::<String>();
                                if excerpt.len() < notes.len() {
                                    excerpt.push('…');
                                }
                                ui.add(egui::Label::new(excerpt).wrap());
                            }
                            if ui.small_button("Edit notes").clicked() {
                                asked = Some(Ask::EditNotes(thread.workspace.clone()));
                            }
                        }
                    });
                    if response.clicked() {
                        asked = Some(thread.open());
                    }
                    // Orca's thread menu.
                    response.context_menu(|ui| {
                        if ui.button("Open").clicked() {
                            asked = Some(thread.open());
                            ui.close();
                        }
                        if let ThreadKey::Terminal(id) = thread.key
                            && self.shows_terminal(&thread.workspace, id)
                            && ui.button("Preview terminal").clicked()
                        {
                            crate::terminal::preview::open(ui.ctx(), &thread.workspace, id);
                            ui.close();
                        }
                        if thread.clearable() && ui.button("Clear from List").clicked() {
                            asked = Some(Ask::Clear(vec![thread.key]));
                            ui.close();
                        }
                        let (label, read) = if thread.unread {
                            ("Mark Read", true)
                        } else {
                            ("Mark Unread", false)
                        };
                        if ui.button(label).clicked() {
                            asked = Some(Ask::Read(vec![thread.key], read));
                            ui.close();
                        }
                        if ui.button("Go to Workspace").clicked() {
                            asked = Some(Ask::Workspace(thread.workspace.clone()));
                            ui.close();
                        }
                        if workspace_notes.is_some() && ui.button("Edit notes").clicked() {
                            asked = Some(Ask::EditNotes(thread.workspace.clone()));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Copy Title").clicked() {
                            crate::toast::copy(ui.ctx(), thread.title.clone(), "title");
                            ui.close();
                        }
                        if ui.button("Copy Path").clicked() {
                            crate::toast::copy(
                                ui.ctx(),
                                thread.workspace.display().to_string(),
                                "path",
                            );
                            ui.close();
                        }
                    });
                }
            });
        match asked {
            Some(Ask::EditNotes(path)) => self.edit_activity_notes(&path),
            Some(Ask::Open(workspace, key)) => {
                self.inbox.cursor = Some(key);
                self.open_thread(workspace, key);
            }
            Some(Ask::Workspace(workspace)) => {
                self.next = Some(Navigation::Activity(workspace, None))
            }
            Some(Ask::Read(ids, read)) => {
                self.mark_shown(ui.ctx(), &ids, read);
                self.inbox.selected.clear();
                self.inbox.focus = true;
            }
            Some(Ask::Clear(ids)) => {
                let mut cleared = Vec::new();
                for row in threads
                    .iter()
                    .filter(|t| ids.contains(&t.key) && t.clearable())
                {
                    self.inbox.clear(row);
                    cleared.push(row.key);
                }
                self.mark_shown(ui.ctx(), &cleared, true);
                self.inbox.focus = true;
            }
            None => {}
        }
    }

    /// Called only after the unsaved-changes prompt accepts the navigation.
    pub(crate) fn visit_activity(&mut self, workspace: PathBuf, thread: Option<ThreadKey>) {
        self.page = crate::Page::Workbench;
        let owner = self
            .projects
            .iter()
            .find(|p| {
                p.path == workspace
                    || self.listings.get(&p.path).is_some_and(|listing| {
                        listing.workspaces.iter().any(|w| w.path == workspace)
                    })
            })
            .cloned();
        if let Some(project) = owner
            && self.project.as_ref() != Some(&project)
        {
            self.select_project(Some(project), Some(workspace.clone()));
        } else {
            self.select_workspace(workspace.clone());
        }
        if self.workspace.as_ref() != Some(&workspace) || self.explorer.is_none() {
            return;
        }
        if let Some(key) = thread {
            self.open_thread(workspace, key);
        }
    }

    /// Follows a click on a notification: to its thread, else its workspace. False when that is
    /// gone too.
    pub(crate) fn open_notified(&mut self, (workspace, key): crate::notify::Target) -> bool {
        // An open prompt keeps its own request.
        if self.next.is_some() {
            return true;
        }
        if let ThreadKey::Chat(id) = key
            && self.told_of_automation(id)
        {
            self.open_automation(id);
            return true;
        }
        // One whose disk does not answer is not gone, and is waited for once it opens.
        let place = workspace.clone();
        let gone = Job::start(&egui::Context::default(), move || {
            ruca_workspace::reach::answers(&place)?;
            Ok(!place.is_dir())
        });
        if matches!(gone.settle(crate::reach::glance()), Some(Ok(true))) {
            return false;
        }
        if self.workspace.as_ref() == Some(&workspace) {
            self.page = crate::Page::Workbench;
            self.show_latest(&workspace, key);
            self.open_thread(workspace, key);
        } else if self.listed_owner(&workspace).is_some() {
            self.show_latest(&workspace, key);
            self.next = Some(Navigation::Activity(workspace, Some(key)));
        } else {
            return false;
        }
        true
    }

    /// Orca's scroll to the new output: a pane the user scrolled back returns to its end. One
    /// that is not open yet starts there.
    fn show_latest(&mut self, workspace: &std::path::Path, key: ThreadKey) {
        match key {
            ThreadKey::Terminal(pane) => {
                let tabs = self.benches.get_mut(workspace);
                tabs.into_iter()
                    .flat_map(|tabs| tabs.terminals_mut())
                    .flat_map(|split| split.leaves_mut())
                    .filter(|leaf| leaf.id() == pane)
                    .for_each(|leaf| leaf.show_latest());
            }
            ThreadKey::Chat(chat) => {
                let history = self.chat_panes.get_mut(workspace);
                history
                    .filter(|pane| pane.conversation() == Some(chat))
                    .into_iter()
                    .chain(self.conversations.get_mut(&chat))
                    .for_each(|pane| pane.go_latest());
            }
        }
    }

    /// Only the successful visit changes read state or composer focus. A
    /// cross-workspace request still passes through Save / Discard / Cancel.
    pub(crate) fn open_thread(&mut self, workspace: PathBuf, key: ThreadKey) {
        match key {
            ThreadKey::Terminal(pane) if self.workspace.as_ref() == Some(&workspace) => {
                self.page = crate::Page::Workbench;
                if !self.shows_terminal(&workspace, pane) {
                    self.fill_all_now();
                }
                // The terminal of an automation's run opens without a tab of this window.
                let run = !self.shows_terminal(&workspace, pane)
                    && (self.sessions.chats())
                        .is_ok_and(|c| c.is_run_terminal(pane).is_ok_and(|r| r));
                if run {
                    self.attach_session(workspace.clone(), pane, false);
                }
                self.focus_agent_pane(&workspace, pane);
            }
            ThreadKey::Chat(chat) if self.workspace.as_ref() == Some(&workspace) => {
                self.visit_chat_thread(workspace, chat)
            }
            ThreadKey::Terminal(_) => self.next = Some(Navigation::Activity(workspace, Some(key))),
            ThreadKey::Chat(chat) => {
                self.next = Some(Navigation::ChatActivity(
                    workspace,
                    crate::navigation::ChatTarget::Conversation(chat),
                ))
            }
        }
    }

    pub(crate) fn shows_terminal(&self, workspace: &std::path::Path, session: Uuid) -> bool {
        (self.benches.get(workspace))
            .is_some_and(|tabs| tabs.list.iter().any(|tab| tab.has_session(session)))
    }

    pub(crate) fn focus_agent_pane(&mut self, workspace: &std::path::Path, pane: Uuid) {
        if self.workspace.as_deref() != Some(workspace) {
            return;
        }
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        // A tab can move while the modal is open. Locate it by the stable pane ID.
        let Some(at)=tabs.list.iter().position(|tab| matches!(tab,Tab::Terminal(split) if split.leaves().iter().any(|leaf|leaf.id()==pane))) else {return;};
        tabs.focus(at);
        if let Some(Tab::Terminal(split)) = tabs.list.get_mut(at) {
            for leaf in split.leaves_mut() {
                leaf.last_active = leaf.id() == pane;
                if leaf.id() == pane {
                    leaf.unseen = false;
                    leaf.rung = false;
                    leaf.attention = false;
                    leaf.grab_focus();
                    leaf.flash = true;
                    self.inbox.keep_opened(ThreadKey::Terminal(pane));
                } else {
                    leaf.expanded = false;
                    // Focusing the tab can have queued focus for a sibling.
                    leaf.focused = false;
                    leaf.defer_focus();
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn mark_threads(&mut self, panes: &[Uuid], read: bool) {
        self.mark_items(
            &panes
                .iter()
                .copied()
                .map(ThreadKey::Terminal)
                .collect::<Vec<_>>(),
            read,
        );
    }

    /// Marks rows as the user asked to. A bot's chat has one mark in Orca, so what its row shows
    /// is read or unread in the list of bots as well.
    pub(crate) fn mark_shown(&mut self, ctx: &egui::Context, rows: &[ThreadKey], read: bool) {
        let result = |row: &ThreadKey| match row {
            ThreadKey::Chat(chat) => Some((*chat, self.inbox.native.result(*chat)?)),
            ThreadKey::Terminal(_) => None,
        };
        let results = rows.iter().filter_map(result).collect();
        self.mark_results(ctx, results, read);
        self.mark(rows, read, native::Feed::read_shown);
    }

    pub(crate) fn mark_items(&mut self, panes: &[ThreadKey], read: bool) {
        self.mark(panes, read, native::Feed::read);
    }

    fn mark(&mut self, panes: &[ThreadKey], read: bool, seen: fn(&mut native::Feed, Uuid)) {
        // A visible terminal drops its automatic unread flag on every paint.
        // An explicit Activity mark lasts until the user reads or opens that row.
        let panes: std::collections::HashSet<_> = panes.iter().copied().collect();
        if read {
            for key in &panes {
                if let ThreadKey::Chat(chat) = key {
                    seen(&mut self.inbox.native, *chat);
                }
            }
            self.unopened.read(&panes);
            self.inbox
                .marked_unread
                .retain(|pane| !panes.contains(pane));
            let before = &mut self.inbox.native.before;
            before.retain(|id, _| !panes.contains(&ThreadKey::Chat(*id)));
        } else {
            self.inbox.marked_unread.extend(&panes);
        }
        for terminal in self
            .benches
            .values_mut()
            .flat_map(|tabs| tabs.terminals_mut())
            .flat_map(|split| split.leaves_mut())
        {
            if panes.contains(&ThreadKey::Terminal(terminal.id())) {
                terminal.unseen = !read;
                if read {
                    terminal.rung = false;
                    terminal.attention = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn canceled_activity_navigation_preserves_edits_and_explicit_unread_marks()
    -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = ruca_workspace::Store::new(root.path().join("state"));
        for name in ["alpha", "beta"] {
            let folder = root.path().join(name);
            std::fs::create_dir(&folder)?;
            std::fs::write(folder.join("notes"), "unchanged")?;
            store.add(&folder)?;
        }
        let app = Desktop::new(store)?;
        let current = app.workspace.clone().unwrap();
        let target = app
            .projects
            .iter()
            .find(|p| p.path != current)
            .unwrap()
            .path
            .clone();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280., 800.))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&h.ctx);
        h.run_steps(2);
        let pane = Uuid::new_v4();
        let app = h.state_mut();
        let explorer = app.explorer.as_mut().unwrap();
        explorer.preview("notes".into())?;
        explorer.documents[0].text.push('!');
        app.inbox.marked_unread.insert(ThreadKey::Terminal(pane));
        app.next = Some(Navigation::Activity(
            target.clone(),
            Some(ThreadKey::Terminal(pane)),
        ));
        h.run_steps(3);
        h.get_by_label("Unsaved Changes");
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert!(h.state().next.is_none() && h.state().has_edits());
        assert_eq!(h.state().workspace.as_ref(), Some(&current));
        assert!(
            h.state()
                .inbox
                .marked_unread
                .contains(&ThreadKey::Terminal(pane))
        );
        h.state_mut().next = Some(Navigation::Activity(target.clone(), None));
        h.run_steps(3);
        h.get_by_label("Don't Save").click();
        h.run_steps(4);
        assert_eq!(h.state().workspace.as_ref(), Some(&target));
        assert_eq!(h.state().project.as_ref().unwrap().path, target);
        Ok(())
    }
}
