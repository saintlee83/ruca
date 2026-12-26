//! The right sidebar: a top or side activity bar and its active panel.

mod activity_bar;
pub(crate) mod file_copy;
pub(crate) mod folder;
pub(crate) mod put_back;

use crate::Desktop;
use crate::agent_list::transcripts::log::Log;
use crate::agent_list::transcripts::resume::{self, Way};
use crate::agent_list::transcripts::subagents::{self, Family};
use crate::controls::{self, RowFill};
use crate::icons::{self, Icon};
use crate::navigation::Navigation;
use crate::review::Activation;
use crate::shortcuts::{self, Command};
use crate::sidebar::Prompt;
use crate::tabs::Tab;
use crate::theme::{self, HEADER_HEIGHT};
use crate::workbench::{agent_drop::SessionTarget, file_drop};
use eframe::egui::{
    self, Align, Frame, Layout, Margin, Rect, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use put_back::{Moved, Undo};
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Activity {
    #[default]
    Explorer,
    Attached,
    SourceControl,
    /// `sidebar.checks.toggle`
    Checks,
    Ports,
    /// The workspace's past agent conversations, as Orca's AI Vault lists them.
    Agents,
    /// Orca's Home tab of a bot: its items and automations.
    BotHome,
    BotChats,
}

impl Activity {
    /// Shown only beside a bot's chat.
    pub(crate) fn of_bot(self) -> bool {
        matches!(self, Self::BotHome | Self::BotChats)
    }
}

/// The narrowest and the widest the sidebar gets.
const WIDTHS: std::ops::RangeInclusive<f32> = 220.0..=520.0;

/// Orca's keys on the sidebar's edge while it has the keyboard: Left widens it. Only then a
/// line marks the edge.
fn resize_by_key(ctx: &egui::Context, panel: egui::Id) {
    use egui::containers::panel::PanelState;
    let (Some(handle), Some(mut state)) = (
        controls::panel_handle(ctx, panel),
        PanelState::load(ctx, panel),
    ) else {
        return;
    };
    if handle.has_focus() {
        let line = (2.0, theme::palette(ctx).muted_foreground);
        ctx.layer_painter(handle.layer_id).vline(
            state.rect.left() + 1.0,
            state.rect.y_range(),
            line,
        );
    }
    let keys = [egui::Key::ArrowRight, egui::Key::ArrowLeft];
    let width = state.rect.width();
    let label = "Resize sidebar";
    if let Some(width) =
        controls::resize_key(ctx, &handle, label, keys, width, [16.0, 64.0], WIDTHS)
    {
        state.rect.min.x = state.rect.max.x - width;
        ctx.data_mut(|d| d.insert_persisted(panel, state));
        ctx.request_repaint();
    }
}

/// A tab of the activity bar: what it opens, its icon, its name, the command with its keys,
/// and the key its place and visibility are kept under.
type Item = (Activity, Icon, &'static str, Option<Command>, &'static str);

/// Orca's tabs in its order, those a folder lacks left out.
fn items(git: bool) -> Vec<Item> {
    let mut items = vec![
        (
            Activity::Explorer,
            Icon::Files,
            "Explorer",
            Some(Command::Explorer),
            "explorer",
        ),
        (Activity::Agents, Icon::History, "Agents", None, "agents"),
    ];
    if git {
        items.push((
            Activity::SourceControl,
            Icon::GitBranch,
            "Source Control",
            Some(Command::SourceControl),
            "source-control",
        ));
        items.push((
            Activity::Checks,
            Icon::ListChecks,
            "Checks",
            Some(Command::Checks),
            "checks",
        ));
    }
    items.push((
        Activity::Ports,
        Icon::Plug,
        "Ports",
        Some(Command::Ports),
        "ports",
    ));
    items
}

fn workspace_items(git: bool, folder: bool) -> Vec<Item> {
    let mut rows = items(git || folder);
    if folder {
        rows.insert(
            2,
            (
                Activity::Attached,
                Icon::FolderTree,
                "Attached worktrees",
                None,
                "attached-worktrees",
            ),
        );
    }
    rows
}

pub(crate) const BOT_ITEMS: [Item; 2] = [
    (Activity::BotHome, Icon::House, "Home", None, "bot-home"),
    (Activity::BotChats, Icon::Chats, "Chats", None, "bot-chats"),
];

/// The tabs in the order the user gave them, the rest after in Orca's. A bot's own tabs lead.
fn arranged(mut items: Vec<Item>, order: &[String]) -> Vec<Item> {
    items.sort_by_key(|item| {
        let place = order.iter().position(|k| k == item.4).unwrap_or(usize::MAX);
        (!item.0.of_bot(), place)
    });
    items
}

/// Actions shared by the tree and Explorer's file-name results.
pub(super) enum RowAsk {
    Create(PathBuf, bool),
    Copy(Vec<PathBuf>),
    CopyPaths(Vec<PathBuf>, bool),
    Paste(PathBuf),
    View(PathBuf),
    Duplicate(PathBuf),
    Move(PathBuf),
    Delete(PathBuf),
    DeleteMany(Vec<PathBuf>),
    AddProject(PathBuf),
    Terminal(PathBuf),
    Browser(PathBuf),
    Preview(PathBuf),
    Collapse(PathBuf),
    FindIn(PathBuf),
    Rename(PathBuf, String),
}

/// A folder supplies its expanded state. A file supplies None. Search results
/// pass an empty selection so their actions never include hidden tree rows.
pub(super) fn explorer_row_menu(
    ui: &mut Ui,
    workspace: &Path,
    path: &Path,
    folder: Option<bool>,
    selection: &[PathBuf],
    can_paste: bool,
) -> Option<RowAsk> {
    // Reserve enough room for the longest path shortcut before the first
    // layout. A wrapping shortcut would move later actions under the pointer.
    ui.set_width((ui.ctx().screen_rect().width() - 16.0).clamp(1., 304.));
    let mut ask = None;
    let inside = if folder.is_some() {
        path
    } else {
        path.parent().unwrap_or(Path::new(""))
    };
    for (label, directory) in [("New File", false), ("New Folder", true)] {
        if ui.button(label).clicked() {
            ask = Some(RowAsk::Create(inside.to_owned(), directory));
        }
    }
    ui.separator();
    let full = workspace.join(path);
    let single = [path.to_owned()];
    let selected = if selection.iter().any(|p| p == path) {
        selection
    } else {
        &single
    };
    if let Some(action) = file_copy::menu(ui, selected, inside, can_paste) {
        ask = Some(action);
    }
    if let Some(expanded) = folder {
        if full.join(".git").exists() && ui.button("Add as Project...").clicked() {
            ask = Some(RowAsk::AddProject(full.clone()));
        }
        if ui.button("Open in Terminal").clicked() {
            ask = Some(RowAsk::Terminal(full.clone()));
        }
        if expanded && ui.button("Collapse Folder").clicked() {
            ask = Some(RowAsk::Collapse(path.to_owned()));
        }
        if ui.button("Find in Folder").clicked() {
            ask = Some(RowAsk::FindIn(path.to_owned()));
        }
    } else {
        if ui.button("Duplicate").clicked() {
            ask = Some(RowAsk::Duplicate(path.to_owned()));
        }
        if controls::menu_item(ui, Icon::File, "View File").clicked() {
            ask = Some(RowAsk::View(path.to_owned()));
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(ext.as_str(), "html" | "htm" | "svg" | "pdf")
            && ui.button("Open in Ruca Browser").clicked()
        {
            ask = Some(RowAsk::Browser(full.clone()));
        }
        if matches!(ext.as_str(), "md" | "markdown" | "mdx")
            && ui.button("Open Markdown Preview").clicked()
        {
            ask = Some(RowAsk::Preview(path.to_owned()));
        }
    }
    ui.menu_button("Open in", |ui| crate::sidebar::open_in_menu(ui, &full));
    if ui.button(crate::sidebar::REVEAL).clicked() {
        crate::sidebar::reveal(ui.ctx(), &full);
        ui.close();
    }
    ui.separator();
    if ui
        .add(egui::Button::new("Rename").shortcut_text("↩"))
        .clicked()
    {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        ask = Some(RowAsk::Rename(path.to_owned(), name.into_owned()));
    }
    if ui.button("Move to…").clicked() {
        ask = Some(RowAsk::Move(path.to_owned()));
    }
    if ui.button("Delete").clicked() {
        ask = Some(
            if selection.len() > 1 && selection.iter().any(|picked| picked == path) {
                RowAsk::DeleteMany(selection.to_vec())
            } else {
                RowAsk::Delete(path.to_owned())
            },
        );
    }
    if ask.is_some() {
        ui.close();
    }
    ask
}

/// Why nothing is done for a dialog that asked about another workspace than the open one.
fn elsewhere(owner: &Path) -> io::Error {
    io::Error::other(format!(
        "Another workspace is open now, so nothing was changed. Open {} and try again.",
        owner.display()
    ))
}

impl Desktop {
    pub(crate) fn right_sidebar(&mut self, ctx: &egui::Context) {
        let Some(path) = self.workspace.clone() else {
            return;
        };
        let p = theme::palette(ctx);
        let git = self.is_git();
        let folder = self.has_folder_tools();
        if (!git && !folder && matches!(self.activity, Activity::SourceControl | Activity::Checks))
            || (!folder && self.activity == Activity::Attached)
        {
            self.activity = Activity::Explorer;
        }
        let checks = if folder && self.activity == Activity::Checks {
            let selected = self.folder_tools.selected(&path).cloned();
            selected.and_then(|item| self.attached_checks(ctx, &item))
        } else {
            self.checks_status(ctx)
        };
        let side = self.settings.activity_bar_side;
        // Reserve the outer column separately. The panel keeps its own
        // saved width through position changes and its left edge resizes it.
        if side {
            egui::SidePanel::right("side-activities")
                .frame(controls::surface(p.frame()))
                .resizable(false)
                .show_separator_line(false)
                .exact_width(40.0)
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.with_layout(Layout::top_down(Align::Center), |ui| {
                        self.activity_bar(ui, git, checks, true);
                    });
                });
        }
        // Orca's E′: on the shell frame, with no line at its edge or under its tabs, and none
        // under the pointer either: only the cursor says the edge resizes.
        controls::quiet_top_edge(ctx, |own| {
            egui::SidePanel::right("right-sidebar")
                .frame(controls::surface(p.frame()))
                .show_separator_line(false)
                .default_width(self.saved.right_sidebar_width.unwrap_or(300.0))
                .width_range(WIDTHS)
                .show(ctx, |ui| {
                    own(ui);
                    if self.activity == Activity::Explorer && self.explorer.is_some() {
                        self.search.register_panel(ui);
                    }
                    egui::TopBottomPanel::top("activity-bar")
                        .frame(Frame::NONE)
                        .show_separator_line(false)
                        .exact_height(HEADER_HEIGHT)
                        .show_inside(ui, |ui| {
                            controls::window_drag(ui);
                            ui.spacing_mut().item_spacing.x = 2.0;
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add_space(6.0);
                                if controls::icon_button(
                                    ui,
                                    Icon::PanelRight,
                                    "Toggle right sidebar",
                                )
                                .clicked()
                                {
                                    self.toggle_right_sidebar();
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add_space(8.0);
                                    if side {
                                        if let Some(item) = self
                                            .activity_items(git, folder)
                                            .iter()
                                            .find(|item| item.0 == self.activity)
                                        {
                                            let title = egui::RichText::new(item.2.to_uppercase())
                                                .size(11.0)
                                                .strong();
                                            ui.add(egui::Label::new(title).truncate());
                                        }
                                    } else {
                                        self.activity_bar(ui, git, checks, false);
                                    }
                                });
                            });
                        });
                    egui::CentralPanel::default()
                        .frame(Frame::NONE)
                        .show_inside(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            match self.activity {
                                Activity::Explorer => self.explorer_panel(ui),
                                Activity::Ports => self.ports_panel(ui),
                                Activity::Attached => self.folder_panel(ui, &path),
                                Activity::SourceControl | Activity::Checks if folder => {
                                    self.folder_panel(ui, &path)
                                }
                                Activity::Checks => {
                                    let action = self.checks_panel(ui);
                                    self.activate_review(ui.ctx(), &path, action);
                                }
                                Activity::Agents => self.agents_panel(ui, &path),
                                Activity::BotHome => self.bot_home(ui),
                                Activity::BotChats => self.bot_chats(ui),
                                Activity::SourceControl => {
                                    self.share_known_pulls(&path);
                                    let active_file = self.benches.get(&path).and_then(|tabs| {
                                        match tabs.front() {
                                            Some(Tab::Diff(view)) => Some(view.as_ref()),
                                            _ => None,
                                        }
                                    });
                                    let action = self.review.panel(
                                        ui,
                                        crate::review::PanelTarget::Direct(&path),
                                        &self.store,
                                        &mut self.settings.source_control_tree,
                                        active_file,
                                    );
                                    self.activate_review(ui.ctx(), &path, action);
                                }
                            }
                        });
                });
        });
        resize_by_key(ctx, egui::Id::new("right-sidebar"));
    }

    fn activity_items(&self, git: bool, folder: bool) -> Vec<Item> {
        let mut items = workspace_items(git, folder);
        if self.bot_shown() {
            items.extend(BOT_ITEMS);
        }
        items
    }

    pub(crate) fn activate_review(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        action: Option<Activation>,
    ) {
        match action {
            Some(Activation::Diff(request)) => self.open_change(ctx, path, request),
            Some(Activation::Changes) => self
                .benches
                .entry(path.to_owned())
                .or_default()
                .reveal(Tab::Changes),
            Some(Activation::File(file)) => {
                self.next = Some(Navigation::File(file));
            }
            Some(Activation::Browser(file)) => {
                self.open_page(&file, ctx);
            }
            Some(Activation::Preview(file)) => {
                self.previews.insert(file.clone());
                self.next = Some(Navigation::File(file));
            }
            Some(Activation::Conflicts) => self.open_conflicts(path),
            Some(Activation::Graph) => self
                .benches
                .entry(path.to_owned())
                .or_default()
                .reveal(Tab::Graph),
            Some(Activation::ReviewHelp(help)) => {
                if let Some(project) = self.project.clone() {
                    self.offer_review_help(ctx, project, *help);
                }
            }
            Some(Activation::Agent(action, prompt)) => {
                self.open_agent_action(path.to_owned(), action, &prompt);
            }
            Some(Activation::Branch(branch)) => {
                // The cards, the status bar and the tree follow the checkout.
                if let Some(workspace) = self.workspaces.iter_mut().find(|w| w.path == path) {
                    workspace.branch = Some(branch);
                }
                self.listings_stale = true;
                self.rows_stale |= self.rows_job.is_some();
                if let Some(explorer) = &mut self.explorer {
                    explorer.refresh_by_hand();
                }
            }
            None => {}
        }
    }

    /// Carries out a confirmed file prompt in the workspace it was made for, which must be the
    /// open one. A refused one stays open.
    pub(crate) fn change_entry(&mut self, prompt: Prompt) -> io::Result<()> {
        self.change_entry_at(prompt, None)
    }

    /// A drop uses the folder's literal name, including surrounding spaces.
    pub(crate) fn move_dragged(
        &mut self,
        workspace: PathBuf,
        path: PathBuf,
        folder: &Path,
    ) -> io::Result<()> {
        let result = self.change_entry_at(
            Prompt::Move {
                workspace,
                path,
                folder: String::new(),
            },
            Some(folder),
        );
        if result.is_err() {
            self.prompt = None;
        }
        result
    }

    fn change_entry_at(&mut self, prompt: Prompt, drop_folder: Option<&Path>) -> io::Result<()> {
        let (Some(workspace), Some(explorer)) = (&self.workspace, &mut self.explorer) else {
            return Ok(());
        };
        let mut undo = None;
        let result = match &prompt {
            // The same path can be another file there.
            Prompt::Create {
                workspace: owner, ..
            }
            | Prompt::Rename {
                workspace: owner, ..
            }
            | Prompt::Move {
                workspace: owner, ..
            } if owner != workspace => Err(elsewhere(owner)),
            Prompt::Create {
                workspace,
                second,
                directory,
                folder,
                name,
            } => explorer
                .create(directory, name.trim(), *folder)
                .map(|path| {
                    if !folder {
                        self.next = Some(match second {
                            Some(second) => Navigation::FileInGroup {
                                workspace: workspace.clone(),
                                path,
                                second: *second,
                            },
                            None => Navigation::File(path),
                        });
                    }
                }),
            Prompt::Rename { path, .. } | Prompt::Move { path, .. } => {
                // What an undo asks for is not typed, so spaces around it belong to it.
                let was = match self.tree_undo.get(workspace) {
                    Some((_, Undo::Moved(moved))) if moved.now == *path => Some(&moved.was),
                    _ => None,
                };
                let free = self.file_copy.allow_moving(workspace, path);
                let moved = free.and_then(|()| match &prompt {
                    Prompt::Move { folder, .. } => {
                        let was = was.and_then(|was| was.parent());
                        let was = was.filter(|was| was.to_string_lossy() == *folder);
                        let folder = Path::new(folder.trim().trim_matches('/'));
                        explorer.move_into(path, drop_folder.or(was).unwrap_or(folder))
                    }
                    Prompt::Rename { name, .. } => match was {
                        Some(was)
                            if was.parent() == path.parent()
                                && was.file_name().unwrap_or_default().to_string_lossy()
                                    == *name =>
                        {
                            explorer.relocate(path, was.clone())
                        }
                        _ => explorer.rename(path, name.trim()),
                    },
                    _ => unreachable!("matched above"),
                });
                moved.map(|to| {
                    undo = Some((to.clone(), path.clone()));
                    // A file's path is also its tab key. Keep the active
                    // group, pin, color and history attached to the same slot.
                    if let Some(tabs) = self.benches.get_mut(workspace) {
                        for i in 0..tabs.list.len() {
                            let tab = &tabs.list[i];
                            let (Tab::File(open) | Tab::Image(open)) = tab else {
                                continue;
                            };
                            let Some(now) = crate::explorer::moved(open, path, &to) else {
                                continue;
                            };
                            if self.previews.remove(open) {
                                self.previews.insert(now.clone());
                            }
                            if self.side_previews.remove(open) {
                                self.side_previews.insert(now.clone());
                            }
                            let moved = if matches!(tab, Tab::File(_)) {
                                Tab::File(now)
                            } else {
                                Tab::Image(now)
                            };
                            let source = tabs.editor_id(workspace, open).with("source");
                            if let Some(old) = tabs.replace_tab(i, moved)
                                && self.page == crate::Page::Settings
                                && let Tab::File(now) = &tabs.list[i]
                            {
                                self.settings_visit.remap_editor(
                                    workspace,
                                    (old.key(), source),
                                    (
                                        tabs.list[i].key(),
                                        tabs.editor_id(workspace, now).with("source"),
                                    ),
                                );
                            }
                        }
                    }
                })
            }
            _ => Ok(()),
        };
        if let Some((to, from)) = undo {
            // The selection follows what moved.
            for picked in self
                .tree_selection
                .iter_mut()
                .chain(self.tree_anchor.as_mut())
            {
                if let Some(now) = crate::explorer::moved(picked, &from, &to) {
                    *picked = now;
                }
            }
            let entry = crate::explorer::copy::entry(&explorer.root, &to).ok();
            let moved = Undo::Moved(Moved {
                now: to,
                was: from,
                entry,
            });
            self.tree_undo
                .insert(workspace.clone(), (explorer.id, moved));
        }
        if result.is_err() {
            self.prompt = Some(prompt);
        }
        self.review.invalidate();
        self.invalidate_explorer_search();
        result
    }

    /// Orca's selection by click: alone, Command adding or taking one away, Shift taking the
    /// rows from the last one picked.
    fn select_row(
        &mut self,
        order: &[(PathBuf, bool, bool)],
        path: PathBuf,
        held: egui::Modifiers,
    ) {
        self.tree_keys = true;
        let at = |p: &Path| order.iter().position(|(o, ..)| o == p);
        if held.command {
            match self.tree_selection.iter().position(|p| *p == path) {
                Some(found) => drop(self.tree_selection.remove(found)),
                None => self.tree_selection.push(path.clone()),
            }
            self.tree_anchor = Some(path);
        } else if held.shift
            && let Some(from) = self.tree_anchor.as_deref().and_then(at)
            && let Some(to) = at(&path)
        {
            let (a, b) = (from.min(to), from.max(to));
            self.tree_selection = order[a..=b].iter().map(|(p, ..)| p.clone()).collect();
        } else {
            self.tree_selection = vec![path.clone()];
            self.tree_anchor = Some(path);
        }
    }

    /// Whether the tree takes the keys: a row was clicked, and nothing else has the keyboard.
    fn tree_takes_keys(&self, ctx: &egui::Context) -> bool {
        self.tree_keys
            // The menu bar of macOS is there for a minimized window too.
            && ctx.input(|i| i.focused)
            && (ctx.memory(|m| m.focused().is_none()) || self.search.tree_focused(ctx))
            && self.renaming_entry.is_none()
            && self.prompt.is_none()
            && ctx.memory(|m| m.top_modal_layer().is_none())
            && !egui::Popup::is_any_open(ctx)
            && !self.terminal_has_keyboard()
    }

    /// The same for the application menu, which is there while the tree is not.
    pub(crate) fn tree_has_keys(&self, ctx: &egui::Context) -> bool {
        self.tree_shown() && self.tree_takes_keys(ctx)
    }

    /// Whether Command-Z has a change of this workspace's explorer to undo. One that was made in
    /// another folder at the same path is none of it.
    pub(crate) fn tree_can_undo(&self) -> bool {
        let made = (self.workspace.as_ref()).and_then(|here| self.tree_undo.get(here));
        let shown = self.explorer.as_ref().map(|tree| tree.id);
        made.is_some_and(|(folder, _)| Some(*folder) == shown)
    }

    /// Orca's keys in the tree once a row was clicked, while nothing else has the keyboard:
    /// arrows move and, with Shift, extend; Right and Left open and close a folder; Enter
    /// renames; Space opens; Delete moves the selection to the trash; Command-Z undoes the
    /// last rename, move or deletion; Escape lets go of the selection.
    fn tree_keys(&mut self, ui: &mut Ui, order: &[(PathBuf, bool, bool)]) {
        self.file_keys(ui.ctx(), order);
        if !self.tree_takes_keys(ui.ctx()) {
            return;
        }
        crate::focus::claim(ui.ctx());
        use egui::{Key, Modifiers};
        let pressed = |ui: &mut Ui, m: Modifiers, k: Key| ui.input_mut(|i| i.consume_key(m, k));
        let cursor = self.tree_anchor.clone();
        let at = cursor
            .as_deref()
            .and_then(|c| order.iter().position(|(p, ..)| p == c));
        let shift = ui.input(|i| i.modifiers.shift);
        let step = if pressed(ui, Modifiers::NONE, Key::ArrowDown)
            || pressed(ui, Modifiers::SHIFT, Key::ArrowDown)
        {
            Some(1)
        } else if pressed(ui, Modifiers::NONE, Key::ArrowUp)
            || pressed(ui, Modifiers::SHIFT, Key::ArrowUp)
        {
            Some(-1)
        } else {
            None
        };
        // A row picked before it is listed, as a pasted one is, comes with the next list.
        let coming = at.is_none()
            && cursor.is_some()
            && self.explorer.as_ref().is_some_and(|tree| !tree.settled());
        if let Some(step) = step.filter(|_| !order.is_empty() && !coming) {
            let next = at.map_or(0, |at| {
                (at as isize + step).clamp(0, order.len() as isize - 1) as usize
            });
            let path = order[next].0.clone();
            if shift {
                if !self.tree_selection.contains(&path) {
                    self.tree_selection.push(path.clone());
                }
            } else {
                self.tree_selection = vec![path.clone()];
            }
            self.tree_anchor = Some(path.clone());
            self.tree_scroll = Some(path);
            return;
        }
        // Undo and Escape need no row under the cursor. Redo's keys pass for Undo's as well,
        // and there is nothing to redo here.
        if pressed(ui, Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) {
            return;
        }
        if pressed(ui, Modifiers::COMMAND, Key::Z) {
            // Only a change made in this workspace's explorer is undone here. The others wait
            // for theirs.
            let here = self.workspace.as_ref().filter(|_| self.tree_can_undo());
            let undo = here.and_then(|here| self.tree_undo.remove_entry(here));
            if let Some((here, (root, Undo::Trashed(items)))) = undo {
                self.put_back(ui.ctx(), here, root, items);
            } else if let Some((here, (root, Undo::Moved(moved)))) = undo {
                self.move_back(here, root, moved);
            }
            return;
        }
        if pressed(ui, Modifiers::NONE, Key::Escape) {
            self.tree_selection.clear();
            self.tree_anchor = None;
            self.tree_keys = false;
            return;
        }
        // With Shift the last one is Delete workspace's.
        if (pressed(ui, Modifiers::NONE, Key::Delete)
            || !shift && pressed(ui, Modifiers::COMMAND, Key::Backspace))
            && let Some(workspace) = self.workspace.clone()
        {
            let mut paths = self.picked_rows(order);
            self.prompt = match paths.len() {
                0 => None,
                1 => Some(Prompt::Trash {
                    workspace,
                    path: paths.remove(0),
                }),
                _ => Some(Prompt::TrashMany { workspace, paths }),
            };
            return;
        }
        let Some((path, is_dir, expanded)) = at.map(|at| order[at].clone()) else {
            return;
        };
        if (pressed(ui, Modifiers::NONE, Key::ArrowRight) && !expanded
            || pressed(ui, Modifiers::NONE, Key::ArrowLeft) && expanded)
            && is_dir
        {
            if let Some(explorer) = &mut self.explorer {
                explorer.toggle(&path);
            }
        } else if pressed(ui, Modifiers::NONE, Key::Enter) {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.renaming_entry = Some((path, name));
        } else if pressed(ui, Modifiers::NONE, Key::Space) {
            self.next = Some(if is_dir {
                Navigation::Directory(path)
            } else {
                Navigation::File(path)
            });
        }
    }

    /// Orca's rows for a key: the picked ones that the tree shows, or else the one the keys are
    /// at. What is folded away with its folder is not among them.
    fn picked_rows(&self, order: &[(PathBuf, bool, bool)]) -> Vec<PathBuf> {
        let rows = order.iter().map(|(path, ..)| path);
        let selected: HashSet<&PathBuf> = self.tree_selection.iter().collect();
        let mut picked: Vec<_> = rows
            .clone()
            .filter(|path| selected.contains(path))
            .cloned()
            .collect();
        if picked.is_empty() {
            let at = rows.filter(|path| Some(*path) == self.tree_anchor.as_ref());
            picked.extend(at.cloned());
        }
        picked
    }

    /// Shows `activity`. Orca's Explorer tab goes back to the tree: its search is cleared.
    pub(crate) fn show_activity(&mut self, activity: Activity) {
        if activity == Activity::Explorer {
            self.search.dismiss();
        }
        self.activity = activity;
    }

    fn explorer_panel(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        // Where the explorer is: only a drop there is its import.
        let panel = ui.max_rect();
        let (Some(_), Some(workspace)) = (&self.explorer, self.workspace.clone()) else {
            return;
        };
        let location = self
            .workspace
            .as_ref()
            .and_then(|w| w.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".into());
        self.type_in_explorer(ui.ctx());
        let settings = &mut self.settings;
        let (refresh, collapse, toggle) = controls::bar(ui, 28.0, 12.0, p.sidebar, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Orca's toolbar: More Explorer Actions, refresh, collapse, and its search.
                let more = controls::small_icon_button(ui, Icon::Ellipsis, "More Explorer Actions");
                egui::Popup::menu(&more)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        let tip = shortcuts::tip(
                            ui.ctx(),
                            &settings.shortcuts,
                            "Files and folders whose name starts with a dot.",
                            Command::ToggleDotfiles,
                        );
                        ui.checkbox(&mut settings.show_dotfiles, "Show Dotfiles")
                            .on_hover_text(tip);
                        ui.checkbox(&mut settings.show_git_ignored, "Show Git Ignored Files");
                    });
                let refresh =
                    controls::small_icon_button(ui, Icon::Refresh, "Refresh Explorer").clicked();
                let collapse =
                    controls::small_icon_button(ui, Icon::ChevronsDownUp, "Collapse All").clicked();
                let toggle = self.search.toggle_button(ui, &settings.shortcuts);
                // Reserve the actions first, even for a long workspace name.
                let title = ui.available_rect_before_wrap();
                controls::text(
                    ui,
                    title.left_center(),
                    title.width(),
                    &location,
                    theme::sans(12.0),
                    p.muted_foreground,
                );
                ui.interact(title, ui.id().with("workspace-title"), Sense::hover())
                    .on_hover_text(&location);
                (refresh, collapse, toggle)
            })
            .inner
        });
        if refresh {
            self.invalidate_explorer_search();
            if let Some(explorer) = &mut self.explorer {
                explorer.refresh_by_hand();
            }
        }
        // No read begins in a worktree that is being deleted: Windows would keep the folder.
        if !(cfg!(windows) && self.deleting_worktree())
            && let Some(explorer) = &mut self.explorer
            && let Err(e) = explorer.poll(ui.ctx())
        {
            self.error = Some(e.to_string());
        }
        self.sparse_explorer_toolbar(ui);
        // Orca's one search field: while it holds a query, file names and text cover the tree.
        if self.explorer_search(ui, &workspace, &toggle) {
            return;
        }
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        let mut directory = None;
        let mut file = None;
        let mut request = None;
        let (mut more, mut retry) = (None::<PathBuf>, None::<PathBuf>);
        let mut row_ask = None::<RowAsk>;
        // Orca's rename in the row: what is typed, and whether Enter or a click away ended it.
        let renaming = &mut self.renaming_entry;
        let mut renamed = None::<bool>;
        if collapse {
            explorer.collapse_all();
            // The row it is in may be gone.
            *renaming = None;
        }
        let current = match self.benches.get(&workspace).and_then(|tabs| tabs.front()) {
            Some(Tab::File(path)) => Some(path.as_path()),
            _ => None,
        };
        // A file that came to the front is shown in the tree once: its folders open and its
        // row scrolls into view. Folded away after that, it stays folded.
        let arrived = current.filter(|path| self.shown_file.as_deref() != Some(*path));
        if let Some(path) = arrived {
            explorer.reveal(path);
            self.tree_scroll = Some(path.to_owned());
        }
        if self.shown_file.as_deref() != current {
            self.shown_file = current.map(Path::to_owned);
        }
        let explorer = &*explorer;
        let slow = explorer.slow(ui.ctx());
        let display_root = explorer.display_root();
        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        // Orca's selection: the rows picked, in the order the tree lists them.
        let selection = &self.tree_selection;
        let selected: HashSet<&PathBuf> = selection.iter().collect();
        let scroll_to = self.tree_scroll.take();
        let mut order: Vec<(PathBuf, bool, bool)> = vec![];
        let mut clicked = None::<(PathBuf, egui::Modifiers)>;
        let mut hovered_folder = None::<PathBuf>;
        let mut empty_clicked = false;
        let can_paste = self.file_copy.can_paste();
        egui::ScrollArea::vertical()
            .id_salt(("entries", &workspace, display_root))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        let rows = explorer.rows();
                        let failed = explorer
                            .failed
                            .iter()
                            .filter(|(path, _)| path.starts_with(display_root));
                        if rows.is_empty() && failed.clone().next().is_none() {
                            if explorer.listed() {
                                controls::empty_state(ui, "No files in this workspace");
                            } else if slow {
                                controls::empty_state(ui, "Loading…");
                            }
                        }
                        for row in &rows {
                            let entry = row.entry;
                            let name = entry.name.to_string_lossy();
                            order.push((row.path.clone(), entry.is_dir, row.expanded));
                            let picked = selected.contains(&row.path);
                            let size = vec2(ui.available_width(), 24.0);
                            let (_, rect) = ui.allocate_space(size);
                            // By its path: its menu stays open when a row comes in above.
                            let response = controls::row_at(
                                ui,
                                ui.id().with((&workspace, &row.path)),
                                rect,
                                [
                                    current == Some(row.path.as_path()) || picked,
                                    entry.can_open,
                                ],
                                fill,
                                &name,
                            );
                            let response = if entry.can_open {
                                file_drop::row(response, &workspace, &row.path, Some(selection))
                            } else {
                                response
                            };
                            if response.hovered() {
                                hovered_folder = Some(if entry.is_dir {
                                    row.path.clone()
                                } else {
                                    row.path.parent().map(Path::to_owned).unwrap_or_default()
                                });
                            }
                            if entry.is_dir && entry.can_open {
                                file_drop::folder(
                                    ui,
                                    response.interact_rect,
                                    &workspace,
                                    &row.path,
                                );
                            }
                            if scroll_to.as_deref() == Some(row.path.as_path()) {
                                response.scroll_to_me(Some(Align::Center));
                            }
                            let middle = rect.center().y;
                            // Orca's Git colours, and ignored entries dimmed.
                            let mark = explorer.mark(&row.path, entry.is_dir);
                            let ink = match mark {
                                Some('M') => p.git_modified,
                                Some('A') | Some('U') => p.git_added,
                                Some('D') | Some('C') => p.git_deleted,
                                _ => p.foreground,
                            };
                            // Entries that cannot be opened stay listed, dimmed.
                            let fade = if !entry.can_open {
                                0.45
                            } else if mark == Some('I') {
                                0.55
                            } else {
                                1.0
                            };
                            let left = rect.left() + 8.0 + row.depth as f32 * 14.0;
                            if entry.is_dir {
                                icons::paint(
                                    ui.painter(),
                                    Rect::from_center_size(
                                        pos2(left + 5.0, middle),
                                        vec2(10.0, 10.0),
                                    ),
                                    if row.expanded {
                                        Icon::ChevronDown
                                    } else {
                                        Icon::ChevronRight
                                    },
                                    p.muted_foreground,
                                );
                            }
                            let icon =
                                Rect::from_center_size(pos2(left + 21.0, middle), vec2(14.0, 14.0));
                            if row.opening && slow {
                                egui::Spinner::new().paint_at(ui, icon);
                            } else {
                                icons::paint(
                                    ui.painter(),
                                    icon,
                                    if entry.is_dir {
                                        Icon::Folder
                                    } else {
                                        crate::file_icons::for_path(&name)
                                    },
                                    p.muted_foreground.gamma_multiply(fade),
                                );
                            }
                            let editing = renaming.as_mut().filter(|(path, _)| *path == row.path);
                            if let Some((_, typed)) = editing {
                                let field_rect = Rect::from_min_max(
                                    pos2(left + 30.0, rect.top() + 2.0),
                                    pos2(rect.right() - 6.0, rect.bottom() - 2.0),
                                );
                                // Its own id: a row that comes in above must not make it another
                                // field, without what is selected in it.
                                let field =
                                    egui::TextEdit::singleline(typed).font(theme::sans(13.0));
                                let field = controls::name_edit(("rename", &row.path), field);
                                let field = ui.put(field_rect, field);
                                controls::name(&field, "File name");
                                if !field.has_focus() && !field.lost_focus() {
                                    field.request_focus();
                                }
                                if field.lost_focus() {
                                    renamed = Some(ui.input(|i| i.key_pressed(egui::Key::Enter)));
                                }
                            } else {
                                controls::text(
                                    ui,
                                    pos2(left + 34.0, middle),
                                    rect.right() - left - 56.0,
                                    &name,
                                    theme::sans(13.0),
                                    ink.gamma_multiply(fade),
                                );
                            }
                            // A file's own mark at the row's end.
                            if let Some(letter) = mark.filter(|m| *m != 'I' && !entry.is_dir) {
                                ui.painter().text(
                                    pos2(rect.right() - 10.0, middle),
                                    egui::Align2::RIGHT_CENTER,
                                    letter,
                                    theme::sans(11.0),
                                    ink,
                                );
                            }
                            if response.secondary_clicked() && !picked {
                                clicked = Some((row.path.clone(), egui::Modifiers::NONE));
                            }
                            response.context_menu(|ui| {
                                let picked: Vec<_> = rows
                                    .iter()
                                    .filter(|r| selected.contains(&r.path))
                                    .map(|r| r.path.clone())
                                    .collect();
                                row_ask = explorer_row_menu(
                                    ui,
                                    &workspace,
                                    &row.path,
                                    entry.is_dir.then_some(row.expanded),
                                    &picked,
                                    can_paste,
                                );
                            });
                            if response.clicked() {
                                let held = ui.input(|i| i.modifiers);
                                clicked = Some((row.path.clone(), held));
                                // Command and Shift only select.
                                if !(held.command || held.shift) {
                                    if entry.is_dir {
                                        directory = Some(row.path.clone());
                                    } else {
                                        file = Some(row.path.clone());
                                    }
                                }
                            }
                        }
                        // A large folder lists a page at a time.
                        for folder in explorer.truncated_folders() {
                            ui.add_space(4.0);
                            let shown = if folder.as_os_str().is_empty() {
                                "Show more".to_owned()
                            } else {
                                format!("Show more in {}", folder.display())
                            };
                            if ui.button(shown).clicked() {
                                more = Some(folder);
                            }
                        }
                        // Orca's error state for a folder that could not be read.
                        for (folder, why) in failed {
                            ui.add_space(4.0);
                            let name = if folder.as_os_str().is_empty() {
                                location.clone()
                            } else {
                                folder.display().to_string()
                            };
                            ui.colored_label(
                                p.destructive,
                                egui::RichText::new(format!(
                                    "Could not load this folder: {name}: {why}"
                                ))
                                .size(12.0),
                            );
                            if ui.button("Retry").clicked() {
                                retry = Some(folder.clone());
                            }
                        }
                        // Orca's background menu, on the empty area below the rows.
                        let height = ui.available_height().max(48.0);
                        let (_, area) = ui.allocate_space(vec2(ui.available_width(), height));
                        // Its menu stays open when the rows change.
                        let empty = ui.interact(area, ui.id().with("background"), Sense::click());
                        empty.widget_info(|| {
                            WidgetInfo::labeled(WidgetType::Other, true, "Explorer background")
                        });
                        // Background actions follow the selected Explorer root.
                        file_drop::folder(ui, empty.interact_rect, &workspace, display_root);
                        empty_clicked = empty.clicked() || empty.secondary_clicked();
                        empty.context_menu(|ui| {
                            for (label, folder) in [("New File", false), ("New Folder", true)] {
                                if ui.button(label).clicked() {
                                    request = Some(Prompt::Create {
                                        workspace: workspace.clone(),
                                        second: None,
                                        directory: display_root.to_owned(),
                                        folder,
                                        name: String::new(),
                                    });
                                    ui.close();
                                }
                            }
                            ui.separator();
                            if file_copy::paste_button(ui, can_paste) {
                                row_ask = Some(RowAsk::Paste(display_root.to_owned()));
                                ui.close();
                            }
                        });
                    });
            });
        // A row to scroll to or to rename in can still come with the next list.
        let listed = |path: &Path| order.iter().any(|(row, ..)| row == path);
        if !explorer.settled() {
            self.tree_scroll = scroll_to.filter(|path| !listed(path));
        } else if let Some((path, name)) = renaming.take_if(|(path, _)| !listed(path))
            && explorer.root.symlink_metadata(&path).is_ok()
        {
            // A hidden file or one past the tree's page cannot be edited inline.
            self.prompt = Some(Prompt::Rename {
                workspace: workspace.clone(),
                path,
                name,
            });
        }
        if empty_clicked {
            self.tree_selection.clear();
            self.tree_anchor = None;
            self.tree_keys = true;
        }
        if let Some((path, held)) = clicked {
            self.select_row(&order, path, held);
        }
        // Orca's import: files dropped from the system are copied in, into the folder of
        // the row under the pointer, or the displayed folder.
        let landed: Vec<PathBuf> = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        let over = ui
            .ctx()
            .pointer_latest_pos()
            .is_some_and(|pos| panel.contains(pos));
        if !landed.is_empty()
            && over
            && let Some(explorer) = &self.explorer
        {
            let folder = hovered_folder.unwrap_or_else(|| explorer.display_root().to_owned());
            if let Err(e) = self.import_entries(ui.ctx(), &workspace, landed, folder) {
                self.error = Some(e.to_string());
            }
        }
        self.tree_keys(ui, &order);
        if let Some(done) = renamed
            && let Some((path, name)) = self.renaming_entry.take()
            && done
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy() != name.trim())
        {
            let name = name.trim().to_owned();
            if let Err(e) = self.change_entry(Prompt::Rename {
                workspace: workspace.clone(),
                path,
                name,
            }) {
                self.error = Some(e.to_string());
            }
        }
        if let Some(ask) = row_ask {
            if matches!(
                ask,
                RowAsk::Copy(..) | RowAsk::CopyPaths(..) | RowAsk::Paste(..)
            ) {
                self.tree_keys = true;
                ui.memory_mut(|m| m.request_focus(self.search.tree_id()));
            }
            self.explorer_action(ui.ctx(), &workspace, ask);
        }
        if let Some(explorer) = &mut self.explorer {
            if let Some(folder) = more {
                explorer.show_more(&folder);
            }
            if let Some(folder) = retry {
                explorer.retry(&folder);
            }
        }
        if let Some(path) = directory {
            self.next = Some(Navigation::Directory(path));
        }
        if let Some(path) = file {
            self.next = Some(Navigation::File(path));
        }
        if request.is_some() {
            self.prompt = request;
        }
    }

    pub(super) fn invalidate_explorer_search(&mut self) {
        self.plus_files = None;
        self.search.invalidate();
        self.note_index.changed();
    }

    pub(super) fn explorer_action(&mut self, ctx: &egui::Context, workspace: &Path, ask: RowAsk) {
        match ask {
            RowAsk::Create(directory, folder) => {
                self.prompt = Some(Prompt::Create {
                    workspace: workspace.to_owned(),
                    second: None,
                    directory,
                    folder,
                    name: String::new(),
                });
            }
            RowAsk::Copy(paths) => {
                self.error = self.copy_entries(ctx, &paths).err().map(|e| e.to_string());
            }
            RowAsk::Paste(folder) => {
                self.error = self
                    .paste_entries(ctx, &folder)
                    .err()
                    .map(|e| e.to_string());
            }
            RowAsk::CopyPaths(paths, relative) => {
                self.file_copy.clear();
                let text = paths
                    .iter()
                    .map(|path| {
                        if relative {
                            path.display().to_string()
                        } else {
                            workspace.join(path).display().to_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                crate::toast::copy(
                    ctx,
                    text,
                    if paths.len() > 1 {
                        "paths"
                    } else if relative {
                        "relative path"
                    } else {
                        "path"
                    },
                );
            }
            RowAsk::View(path) => {
                let second = self.active_group(workspace);
                let preview =
                    self.search.draft.query.trim().is_empty() && self.settings.preview_tabs;
                self.open_document_in_group(path, second, preview, false);
            }
            RowAsk::Duplicate(path) => {
                if let Some(explorer) = &mut self.explorer {
                    self.error = explorer.duplicate(&path).err().map(|e| e.to_string());
                    self.review.invalidate();
                    self.invalidate_explorer_search();
                }
            }
            RowAsk::Move(path) => {
                let folder = path.parent().unwrap_or(Path::new("")).display().to_string();
                self.prompt = Some(Prompt::Move {
                    workspace: workspace.to_owned(),
                    path,
                    folder,
                });
            }
            RowAsk::Delete(path) => {
                self.prompt = Some(Prompt::Trash {
                    workspace: workspace.to_owned(),
                    path,
                });
            }
            RowAsk::DeleteMany(paths) => {
                self.prompt = Some(Prompt::TrashMany {
                    workspace: workspace.to_owned(),
                    paths,
                });
            }
            RowAsk::AddProject(path) => self.next = Some(Navigation::AddProject(path)),
            RowAsk::Terminal(folder) => {
                self.new_terminal_at(
                    ctx,
                    workspace.to_owned(),
                    folder,
                    self.active_group(workspace),
                );
            }
            RowAsk::Browser(file) => self.open_page(&file, ctx),
            RowAsk::Preview(file) => {
                self.previews.insert(file.clone());
                self.next = Some(Navigation::File(file));
            }
            RowAsk::Collapse(folder) => {
                if let Some(explorer) = &mut self.explorer {
                    explorer.toggle(&folder);
                }
            }
            RowAsk::FindIn(folder) => self.search.find_in(&folder),
            RowAsk::Rename(path, name) => self.renaming_entry = Some((path, name)),
        }
    }
}

impl Desktop {
    /// The workspace's conversations, latest first; one opens in the chat tab.
    fn agents_panel(&mut self, ui: &mut Ui, workspace: &Path) {
        let p = theme::palette(ui.ctx());
        let mut now = false;
        let mut enable_search = false;
        controls::strip(ui, 32.0, 12.0, |ui| {
            ui.label(
                egui::RichText::new("Agents")
                    .size(12.0)
                    .color(p.muted_foreground),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let options = controls::small_icon_button(ui, Icon::Sliders, "View options");
                let adjustments = self.settings.agent_history.adjustments();
                if adjustments > 0 {
                    let at = options.rect.right_top() + vec2(-2., 2.);
                    ui.painter().circle_filled(at, 6., p.primary);
                    ui.painter().text(
                        at,
                        egui::Align2::CENTER_CENTER,
                        adjustments,
                        theme::sans(9.),
                        p.primary_foreground,
                    );
                }
                egui::Popup::menu(&options)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        let indexed = self.agent_list.search.is_some_and(|s| s.0)
                            && self.agent_search.chars().any(char::is_alphanumeric);
                        let view = &mut self.settings.agent_history;
                        let previous = view.clone();
                        view.menu(ui, &mut self.agent_list.everywhere, indexed);
                        if previous != *view {
                            self.agent_list.shown = crate::agent_list::PAGE;
                        }
                    });
                now = controls::small_icon_button(ui, Icon::Refresh, "Refresh").clicked();
                if self.agent_list.loading() {
                    ui.spinner();
                }
            });
        });
        // Taken in before the field: the index status above the rows comes with them.
        if let Some(e) = self
            .agent_list
            .refresh(ui.ctx(), &self.sessions, workspace, now)
        {
            self.error = Some(e.to_string());
        }
        let marks = self.open_marks(ui.ctx(), now);
        Frame::new()
            .inner_margin(Margin::symmetric(8, 4))
            .show(ui, |ui| {
                let field = self.agent_list.keys.field(ui, &mut self.agent_search);
                if field.changed() {
                    self.agent_list.shown = crate::agent_list::PAGE;
                }
                // Orca's index status, and Enable while search is off.
                match self.agent_list.search {
                    Some((true, messages)) => {
                        ui.label(
                            egui::RichText::new(format!("Indexed history · {messages} msgs"))
                                .size(11.5)
                                .color(p.muted_foreground),
                        );
                    }
                    Some((false, _)) => {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("Titles only · search off")
                                    .size(11.5)
                                    .color(p.muted_foreground),
                            );
                            if ui.small_button("Enable").clicked() {
                                enable_search = true;
                            }
                        });
                    }
                    None => {}
                }
            });
        if enable_search {
            match self
                .sessions
                .chats()
                .and_then(|c| c.configure_vault_search(true))
            {
                Ok(_) => self.agent_list.again(),
                Err(_) => self.error = Some("Could not enable search. Try again.".to_owned()),
            }
        }
        let scroll = self.agent_list.keys.take_scroll();
        let query = self.agent_search.trim();
        let view = &self.settings.agent_history;
        let indexed =
            self.agent_list.search.is_some_and(|s| s.0) && query.chars().any(char::is_alphanumeric);
        let results = &mut self.agent_list.results;
        results.update(
            ui.ctx(),
            &self.sessions,
            if indexed { query } else { "" },
            workspace,
            self.agent_list.everywhere,
            view,
        );
        if let Some(message) = &results.error {
            ui.colored_label(ui.visuals().error_fg_color, message);
            if ui.small_button("Retry search").clicked() {
                results.load(ui.ctx(), &self.sessions);
            }
        }
        if view.empty() {
            self.agent_list.keys.finish(ui.ctx(), vec![]);
            controls::empty_state(ui, "Select an agent in View options.");
            return;
        }
        // Keep matching titles visible during the indexed lookup and
        // after an empty reply. A hit replaces its title-only fallback.
        let indexed = indexed && !self.agent_list.results.rows.is_empty();
        // The index holds only the store's sessions. The others follow by their titles.
        let mut logs = 0;
        let rows = if indexed {
            let mut rows = self.agent_list.results.rows.iter().collect::<Vec<_>>();
            let mut titled = self.agent_list.sorted(view, query);
            titled.retain(|row| row.log.is_some());
            logs = titled.len();
            rows.extend(titled.into_iter().take(self.agent_list.shown));
            rows
        } else {
            self.agent_list.sorted(view, query)
        };
        if rows.is_empty() {
            if !self.agent_list.loading() && self.agent_list.results.error.is_none() {
                let message = if query.is_empty() && self.agent_list.rows.is_empty() {
                    "No agent sessions in this workspace yet."
                } else {
                    "No matching sessions to show."
                };
                controls::empty_state(ui, message);
            }
            self.agent_list.keys.finish(ui.ctx(), vec![]);
            return;
        }
        // As the arrows of the search field go through them: only what is not folded away.
        let mut drawn = vec![];
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        let by_created = view.by_created && !indexed;
        let total = rows.len();
        let shown = if indexed {
            total
        } else {
            self.agent_list.shown.min(total)
        };
        let sections = if indexed || !query.is_empty() {
            Vec::new()
        } else {
            view.groups(self, &rows[..shown])
        };
        let mut asked = None;
        let mut more = false;
        egui::ScrollArea::vertical()
            .id_salt((
                "agent-sessions",
                workspace,
                self.agent_list.everywhere,
                view,
                query,
            ))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        let mut render = |ui: &mut Ui, row: &crate::agent_list::Row| {
                            let title = row.title.split_whitespace().collect::<Vec<_>>().join(" ");
                            let snippet = (indexed && row.log.is_none())
                                .then(|| row.preview.first())
                                .flatten();
                            let height = if snippet.is_some() { 46. } else { 28. };
                            drawn.push(row.chat);
                            let current = self.agent_list.keys.marks(row.chat);
                            let (rect, response) =
                                controls::row(ui, height, current, true, fill, &title);
                            let response = response.interact(Sense::click_and_drag());
                            if current && scroll {
                                response.scroll_to_me(None);
                            }
                            if row.log.is_none()
                                && response.drag_started_by(egui::PointerButton::Primary)
                            {
                                crate::workbench::agent_drop::begin(&response, workspace, row.chat);
                            }
                            let middle = rect.top() + 14.;
                            if let Some((_, line)) = snippet {
                                controls::text(
                                    ui,
                                    pos2(rect.left() + 28., rect.top() + 32.),
                                    (rect.width() - 36.).max(1.),
                                    line,
                                    theme::sans(11.5),
                                    p.muted_foreground,
                                );
                            }
                            icons::paint_agent(
                                ui.painter(),
                                Rect::from_center_size(
                                    pos2(rect.left() + 14.0, middle),
                                    vec2(14.0, 14.0),
                                ),
                                &row.agent,
                                p.foreground,
                            );
                            let when = if by_created {
                                row.created_ms
                            } else {
                                row.updated_ms
                            };
                            let age = crate::chat::ago(when, now_ms);
                            let mark = marks.of(row);
                            let mut age_width = 32.0;
                            if let Some(mark) = mark {
                                age_width += 12.0;
                                let dot = pos2(rect.right() - age_width, middle);
                                mark.show(ui, dot, &response);
                            }
                            let keys = &self.agent_list.keys;
                            keys.tell(ui, row.chat, rect, || match mark {
                                Some(mark) => format!("{title}. {}", mark.says()),
                                None => title.clone(),
                            });
                            controls::text(
                                ui,
                                pos2(rect.left() + 28.0, middle),
                                rect.width() - 36.0 - age_width,
                                &title,
                                theme::sans(13.0),
                                p.foreground,
                            );
                            ui.painter().text(
                                pos2(rect.right() - 8.0, middle),
                                egui::Align2::RIGHT_CENTER,
                                age,
                                theme::mono(11.0),
                                p.muted_foreground,
                            );
                            // Orca's details on hover.
                            let response = response.on_hover_ui(|ui| {
                                ui.set_max_width(320.0);
                                ui.label(egui::RichText::new(&title).strong());
                                if let Some(mark) = mark {
                                    ui.label(egui::RichText::new(mark.says()).size(12.0));
                                }
                                let model = row
                                    .model
                                    .as_deref()
                                    .map(|m| format!(" · {m}"))
                                    .unwrap_or_default();
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{}{model} · {}{} msgs",
                                        row.agent,
                                        row.messages,
                                        if row.partial { "+" } else { "" }
                                    ))
                                    .size(12.0)
                                    .weak(),
                                );
                                if !row.cwd.as_os_str().is_empty() {
                                    ui.label(
                                        egui::RichText::new(row.cwd.display().to_string())
                                            .size(12.0)
                                            .weak(),
                                    );
                                }
                                let known = |text: &String| {
                                    *text == row.title
                                        || row.preview.first().is_some_and(|(_, said)| said == text)
                                };
                                if let Some(text) = row.first_prompt.as_ref().filter(|t| !known(t))
                                {
                                    ui.label(
                                        egui::RichText::new(format!("First prompt: {text}"))
                                            .size(12.0),
                                    );
                                }
                                for (role, text) in &row.preview {
                                    let who = if role == "user" { "You" } else { "Agent" };
                                    ui.label(
                                        egui::RichText::new(format!("{who}: {text}")).size(12.0),
                                    );
                                }
                            });
                            let held = mark.is_some_and(|mark| mark.terminal);
                            if row.log.is_some() {
                                let mut resume = response.clicked().then_some(Way::Terminal);
                                response.context_menu(|ui| {
                                    resume = resume::menu(ui, row, held).or(resume);
                                });
                                if let Some(way) = resume {
                                    asked =
                                        Some(SessionAsk::Transcript(Box::new(row.clone()), way));
                                }
                                let family = self.agent_list.families.get(&row.chat);
                                // Under the title of its session.
                                let inside = Frame::new().inner_margin(Margin {
                                    left: 20,
                                    ..Default::default()
                                });
                                let ask = inside.show(ui, |ui| subagents::section(ui, row, family));
                                // A read can wait for the next frame, a click cannot.
                                if let Some(ask) = ask.inner
                                    && (asked.is_none() || !matches!(ask, subagents::Ask::Read))
                                {
                                    asked = Some(SessionAsk::Subagent(Box::new(row.clone()), ask));
                                }
                                return;
                            }
                            if response.clicked() {
                                asked = Some(SessionAsk::Open(Box::new(row.clone()), held));
                            }
                            // Orca's session row menu.
                            response.context_menu(|ui| {
                                if held && ui.button(resume::JUMP).clicked() {
                                    asked = Some(SessionAsk::Open(Box::new(row.clone()), true));
                                    ui.close();
                                }
                                if ui.button("Open").clicked() {
                                    asked = Some(SessionAsk::Resume(row.chat, SessionTarget::Open));
                                    ui.close();
                                }
                                if ui.button("Resume in New Tab").clicked() {
                                    asked = Some(SessionAsk::Resume(
                                        row.chat,
                                        SessionTarget::NewTab(title.clone()),
                                    ));
                                    ui.close();
                                }
                                if ui.button("Hand off to agent").clicked() {
                                    asked = Some(SessionAsk::Handoff(
                                        row.chat,
                                        row.agent.clone(),
                                        title.clone(),
                                    ));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Copy Session ID").clicked() {
                                    crate::toast::copy(ui.ctx(), row.session.clone(), "session ID");
                                    ui.close();
                                }
                                if let Some(prompt) = &row.last_prompt
                                    && ui.button("Copy prompt").clicked()
                                {
                                    crate::toast::copy(ui.ctx(), prompt.clone(), "prompt");
                                    ui.close();
                                }
                            });
                        };
                        if indexed {
                            let sort = if view.newest {
                                "Newest"
                            } else {
                                "Most relevant"
                            };
                            ui.label(
                                egui::RichText::new(format!("{total} results · {sort}"))
                                    .weak()
                                    .size(11.5),
                            );
                            if self.agent_list.results.restarted {
                                ui.weak("History changed. Results refreshed.");
                            }
                            if self.agent_list.results.truncated {
                                ui.weak("Results limited. Narrow the search.");
                            }
                        }
                        if !query.is_empty()
                            && !indexed
                            && self.agent_list.search.is_some_and(|s| s.0)
                        {
                            ui.weak("Title matches");
                        }
                        if sections.is_empty() {
                            for row in rows.iter().take(shown) {
                                ui.push_id(row.chat, |ui| render(ui, row));
                            }
                        } else {
                            for group in sections {
                                egui::CollapsingHeader::new(format!(
                                    "{} · {}",
                                    group.label,
                                    group.rows.len()
                                ))
                                .id_salt(group.key)
                                .default_open(true)
                                .show(ui, |ui| {
                                    for row in group.rows {
                                        ui.push_id(row.chat, |ui| render(ui, row));
                                    }
                                });
                            }
                        }
                        ui.add_space(4.0);
                        if indexed {
                            if (self.agent_list.results.has_more() || logs > self.agent_list.shown)
                                && !self.agent_list.results.loading()
                                && ui.small_button("Load more matches").clicked()
                            {
                                more = true;
                            }
                        } else {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("{shown} of {total} sessions"))
                                        .size(11.5)
                                        .color(p.muted_foreground),
                                );
                                if shown < total && ui.small_button("Show more sessions").clicked()
                                {
                                    more = true;
                                }
                            });
                        }
                    });
            });
        if more {
            if indexed && self.agent_list.results.has_more() {
                self.agent_list.results.load(ui.ctx(), &self.sessions);
            }
            self.agent_list.shown += crate::agent_list::PAGE;
        }
        if let Some(id) = self.agent_list.keys.finish(ui.ctx(), drawn) {
            let mut rows = (self.agent_list.rows.iter()).chain(&self.agent_list.results.rows);
            if let Some(row) = rows.find(|row| row.chat == id) {
                let held = marks.of(row).is_some_and(|mark| mark.terminal);
                asked = Some(SessionAsk::Open(Box::new(row.clone()), held));
            }
        }
        match asked {
            Some(SessionAsk::Resume(id, target)) => {
                self.request_session(workspace, id, target);
            }
            // A chat that no terminal goes on with opens at once: it starts no agent.
            Some(SessionAsk::Open(row, false)) if row.log.is_none() => {
                self.request_session(workspace, row.chat, SessionTarget::Open);
            }
            Some(SessionAsk::Open(row, _) | SessionAsk::Transcript(row, Way::Terminal)) => {
                self.request_open(ui.ctx(), workspace, &row);
            }
            Some(SessionAsk::Transcript(row, Way::Chat)) => {
                self.request_transcript_chat(ui.ctx(), workspace, &row);
            }
            Some(SessionAsk::Transcript(row, Way::Log)) => {
                let title = row.title.clone();
                self.agent_list.log = row.log.map(|log| Log::open(ui.ctx(), title, log));
            }
            Some(SessionAsk::Subagent(_, subagents::Ask::Log(title, log))) => {
                self.agent_list.log = Some(Log::open(ui.ctx(), title, log));
            }
            Some(SessionAsk::Subagent(row, subagents::Ask::Read)) => {
                let families = &mut self.agent_list.families;
                let old = families.remove(&row.chat);
                families.extend(Family::load(ui.ctx(), &row, old).map(|family| (row.chat, family)));
            }
            Some(SessionAsk::Handoff(id, agent, title)) => {
                self.open_handoff(workspace.to_owned(), id, agent, title);
            }
            None => {}
        }
    }
}

impl Desktop {
    /// The workspace a session's folder is, by the path the app knows it under; the folder
    /// itself when it is none of them. The open one is `open`.
    pub(crate) fn workspace_of(&self, folder: &Path, open: &Path) -> PathBuf {
        let known = std::iter::once(open.to_owned()).chain(
            self.listings
                .values()
                .flat_map(|l| l.workspaces.iter().map(|w| w.path.clone())),
        );
        known
            .into_iter()
            .find(|w| w.canonicalize().is_ok_and(|w| w == folder))
            .unwrap_or_else(|| folder.to_owned())
    }
}

/// What a row of the Agents list asked for.
enum SessionAsk {
    Resume(ruca_sessions::Uuid, SessionTarget),
    /// To where it is open, or else open it. The flag says whether a terminal has it, as the
    /// list knows it.
    Open(Box<crate::agent_list::Row>, bool),
    /// One from an agent's own file.
    Transcript(Box<crate::agent_list::Row>, Way),
    Subagent(Box<crate::agent_list::Row>, subagents::Ask),
    Handoff(ruca_sessions::Uuid, String, String),
}

#[cfg(test)]
mod arrangement_tests {
    use super::{arranged, items};

    #[test]
    fn the_tabs_keep_the_user_s_order_and_orca_s_for_the_rest() {
        let keys = |order: &[&str]| -> Vec<&str> {
            let order: Vec<String> = order.iter().map(|k| (*k).to_owned()).collect();
            arranged(items(true), &order).iter().map(|i| i.4).collect()
        };
        assert_eq!(
            keys(&[]),
            ["explorer", "agents", "source-control", "checks", "ports"]
        );
        assert_eq!(
            keys(&["ports", "explorer"]),
            ["ports", "explorer", "agents", "source-control", "checks"]
        );
        // A folder has no source control or checks.
        assert_eq!(items(false).len(), 3);
    }
}
