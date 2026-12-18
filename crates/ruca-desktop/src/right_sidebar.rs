//! The right sidebar: an activity bar over the explorer or the source control panel.

use crate::Desktop;
use crate::controls::{self, RowFill};
use crate::icons::{self, Icon};
use crate::navigation::Navigation;
use crate::review::Activation;
use crate::shortcuts::{self, Command};
use crate::sidebar::Prompt;
use crate::tabs::Tab;
use crate::theme::{self, HEADER_HEIGHT};
use eframe::egui::{
    self, Align, Frame, Layout, Margin, Rect, Response, Sense, Ui, WidgetInfo, WidgetType, pos2,
    vec2,
};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Activity {
    #[default]
    Explorer,
    SourceControl,
    /// `sidebar.checks.toggle`
    Checks,
    Ports,
    /// The workspace's past agent conversations, as Orca's AI Vault lists them.
    Agents,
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
        items.push((Activity::Checks, Icon::ListChecks, "Checks", None, "checks"));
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

/// The tabs in the order the user gave them, the rest after in Orca's.
fn arranged(mut items: Vec<Item>, order: &[String]) -> Vec<Item> {
    items.sort_by_key(|item| order.iter().position(|k| k == item.4).unwrap_or(usize::MAX));
    items
}

/// What the activity bar's menu or a drag asked of the tab order.
enum Arrange {
    Move(&'static str, isize),
    Drop(&'static str, usize),
    Hide(&'static str),
    Show(&'static str),
    Reset,
}

/// The payload of a tree row being dragged: its path in the workspace.
#[derive(Clone)]
struct TreeDrag(PathBuf);

/// Actions shared by the tree and Explorer's file-name results.
pub(super) enum RowAsk {
    Create(PathBuf, bool),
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
) -> Option<RowAsk> {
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
    if ui.button("Copy Path").clicked() {
        crate::toast::copy(ui.ctx(), full.display().to_string(), "path");
        ui.close();
    }
    if ui.button("Copy Relative Path").clicked() {
        crate::toast::copy(ui.ctx(), path.display().to_string(), "relative path");
        ui.close();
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
        crate::sidebar::reveal(&full);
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

/// The payload of a tab being dragged along the activity bar.
#[derive(Clone, Copy)]
struct ActivityDrag(&'static str);

fn activity_button(ui: &mut Ui, icon: Icon, label: &str, active: bool) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(36.0, HEADER_HEIGHT), Sense::click_and_drag());
    response.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, active, label));
    if ui.is_rect_visible(rect) {
        let p = theme::palette(ui.ctx());
        let hot = response.hovered() || response.has_focus();
        // Orca's E′: the selected tab as a 28-point pill, like the strip's.
        let pill = Rect::from_center_size(rect.center(), vec2(28.0, 28.0));
        if active {
            ui.painter()
                .rect_filled(pill, theme::CARD_RADIUS, p.tab_active);
        } else if hot {
            ui.painter()
                .rect_filled(pill, theme::CARD_RADIUS, p.pill_hover());
        }
        icons::paint(
            ui.painter(),
            Rect::from_center_size(rect.center(), vec2(16.0, 16.0)),
            icon,
            if active || hot {
                p.foreground
            } else {
                p.muted_foreground
            },
        );
    }
    response.on_hover_text(label)
}

impl Desktop {
    pub(crate) fn right_sidebar(&mut self, ctx: &egui::Context) {
        let Some(path) = self.workspace.clone() else {
            return;
        };
        let p = theme::palette(ctx);
        let git = self.is_git();
        if !git && matches!(self.activity, Activity::SourceControl | Activity::Checks) {
            self.activity = Activity::Explorer;
        }
        let checks = self.checks_status(ctx);
        // Orca's E′: on the shell frame, with no line at its edge or under its tabs, and none
        // under the pointer either: only the cursor says the edge resizes.
        controls::quiet_top_edge(ctx, |own| {
            egui::SidePanel::right("right-sidebar")
                .frame(controls::surface(p.frame()))
                .show_separator_line(false)
                .default_width(self.saved.right_sidebar_width.unwrap_or(300.0))
                .width_range(220.0..=520.0)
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
                                    self.right_sidebar_open = false;
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add_space(8.0);
                                    // Orca's order, or the user's; its search lives in the Explorer.
                                    let all = arranged(items(git), &self.settings.activity_order);
                                    let hidden = &self.settings.activity_hidden;
                                    let shown_items: Vec<Item> = all
                                        .iter()
                                        .copied()
                                        .filter(|item| !hidden.iter().any(|h| h == item.4))
                                        .collect();
                                    // What does not fit goes in Orca's More sidebar tabs.
                                    let room =
                                        ((ui.available_width() - 40.0) / 36.0).floor().max(1.0)
                                            as usize;
                                    let (fits, over) = if shown_items.len() > room {
                                        shown_items.split_at(room.saturating_sub(1))
                                    } else {
                                        (&shown_items[..], &[][..])
                                    };
                                    let ctx = ui.ctx().clone();
                                    let (mut arrange, mut picked) = (None, None);
                                    let mut rects = vec![];
                                    for (at, (activity, icon, label, command, key)) in
                                        fits.iter().copied().enumerate()
                                    {
                                        let shown = self.activity == activity;
                                        let indicator =
                                            checks.filter(|_| activity == Activity::Checks);
                                        let label = indicator.map_or(label, |dot| dot.label());
                                        let tip = match command {
                                            Some(command) => shortcuts::tip(
                                                &ctx,
                                                &self.settings.shortcuts,
                                                label,
                                                command,
                                            ),
                                            None => label.to_owned(),
                                        };
                                        let response = activity_button(ui, icon, label, shown);
                                        if let Some(dot) = indicator {
                                            dot.paint(ui, response.rect, shown);
                                        }
                                        rects.push(response.rect);
                                        // Dragged onto another place among the tabs.
                                        if response.drag_started() {
                                            response.dnd_set_drag_payload(ActivityDrag(key));
                                        }
                                        // Orca's tab menu.
                                        response.context_menu(|ui| {
                                            if at > 0 && ui.button("Move left").clicked() {
                                                arrange = Some(Arrange::Move(key, -1));
                                                ui.close();
                                            }
                                            if at + 1 < fits.len()
                                                && ui.button("Move right").clicked()
                                            {
                                                arrange = Some(Arrange::Move(key, 1));
                                                ui.close();
                                            }
                                            if shown_items.len() > 1 && ui.button("Hide").clicked()
                                            {
                                                arrange = Some(Arrange::Hide(key));
                                                ui.close();
                                            }
                                            let missing: Vec<_> = all
                                                .iter()
                                                .filter(|i| hidden.iter().any(|h| h == i.4))
                                                .collect();
                                            if !missing.is_empty() {
                                                ui.separator();
                                            }
                                            for item in missing {
                                                if ui.button(format!("Show {}", item.2)).clicked() {
                                                    arrange = Some(Arrange::Show(item.4));
                                                    ui.close();
                                                }
                                            }
                                            ui.separator();
                                            if ui.button("Reset tab order").clicked() {
                                                arrange = Some(Arrange::Reset);
                                                ui.close();
                                            }
                                        });
                                        if response.on_hover_text(tip).clicked() {
                                            picked = Some(activity);
                                        }
                                    }
                                    if !over.is_empty() {
                                        let more = controls::small_icon_button(
                                            ui,
                                            Icon::Ellipsis,
                                            "More sidebar tabs",
                                        );
                                        let overflow = checks.filter(|_| {
                                            over.iter().any(|item| item.0 == Activity::Checks)
                                        });
                                        if let Some(dot) = overflow
                                            && dot != crate::checks_panel::Status::Passing
                                        {
                                            dot.paint(ui, more.rect, false);
                                        }
                                        egui::Popup::menu(&more).show(|ui| {
                                            for (activity, _, label, ..) in over.iter().copied() {
                                                let indicator = overflow
                                                    .filter(|_| activity == Activity::Checks);
                                                if ui
                                                    .button(
                                                        indicator.map_or(label, |dot| dot.label()),
                                                    )
                                                    .clicked()
                                                {
                                                    picked = Some(activity);
                                                    ui.close();
                                                }
                                            }
                                        });
                                    }
                                    // A dragged tab lands where the pointer is.
                                    if let Some(pointer) = ui.ctx().pointer_interact_pos()
                                        && let Some(dragged) =
                                            egui::DragAndDrop::payload::<ActivityDrag>(ui.ctx())
                                        && ui.input(|i| i.pointer.any_released())
                                    {
                                        let place = rects
                                            .iter()
                                            .filter(|r| r.center().x < pointer.x)
                                            .count();
                                        if rects
                                            .iter()
                                            .any(|r| r.expand2(vec2(0.0, 4.0)).contains(pointer))
                                        {
                                            arrange = Some(Arrange::Drop(dragged.0, place));
                                        }
                                    }
                                    if let Some(activity) = picked {
                                        self.show_activity(activity);
                                    }
                                    if let Some(arrange) = arrange {
                                        self.arrange_activities(&all, arrange);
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
                                Activity::Checks => self.checks_panel(ui),
                                Activity::Agents => self.agents_panel(ui, &path),
                                Activity::SourceControl => {
                                    match self.review.panel(
                                        ui,
                                        &path,
                                        &self.store,
                                        &mut self.settings.source_control_tree,
                                    ) {
                                        Some(Activation::Changes) => self
                                            .benches
                                            .entry(path.clone())
                                            .or_default()
                                            .reveal(Tab::Changes),
                                        Some(Activation::File(file)) => {
                                            self.next = Some(Navigation::File(file));
                                        }
                                        Some(Activation::Browser(file)) => {
                                            self.open_page(&file, ui.ctx());
                                        }
                                        Some(Activation::Preview(file)) => {
                                            self.previews.insert(file.clone());
                                            self.next = Some(Navigation::File(file));
                                        }
                                        Some(Activation::Conflicts) => {
                                            // Read afresh each time it is asked for.
                                            self.conflict_reviews.remove(&path);
                                            self.benches
                                                .entry(path.clone())
                                                .or_default()
                                                .reveal(Tab::Conflicts);
                                        }
                                        Some(Activation::Graph) => self
                                            .benches
                                            .entry(path.clone())
                                            .or_default()
                                            .reveal(Tab::Graph),
                                        Some(Activation::Agent(action, prompt)) => {
                                            self.open_agent_action(path.clone(), action, &prompt);
                                        }
                                        Some(Activation::Branch(branch)) => {
                                            // The cards, the status bar and the tree follow the checkout.
                                            if let Some(workspace) =
                                                self.workspaces.iter_mut().find(|w| w.path == path)
                                            {
                                                workspace.branch = Some(branch);
                                            }
                                            self.listings_stale = true;
                                            if let Some(explorer) = &mut self.explorer
                                                && let Err(e) = explorer.refresh()
                                            {
                                                self.error = Some(e.to_string());
                                            }
                                        }
                                        None => {}
                                    }
                                }
                            }
                        });
                });
        });
    }

    /// Carries out a confirmed file prompt in the open workspace. A refused one stays open.
    pub(crate) fn change_entry(&mut self, prompt: Prompt) -> io::Result<()> {
        let (Some(workspace), Some(explorer)) = (&self.workspace, &mut self.explorer) else {
            return Ok(());
        };
        let mut undo = None;
        let result = match &prompt {
            Prompt::Create {
                target: Some((owner, _)),
                ..
            } if owner != workspace => Err(io::Error::other(
                "The workspace changed before the file was created.",
            )),
            Prompt::Create {
                directory,
                folder,
                name,
                target,
            } => explorer
                .create(directory, name.trim(), *folder)
                .map(|path| {
                    if !folder {
                        self.next = Some(match target {
                            Some((workspace, second)) => Navigation::FileInGroup {
                                workspace: workspace.clone(),
                                path,
                                second: *second,
                            },
                            None => Navigation::File(path),
                        });
                    }
                }),
            Prompt::Rename { path, .. } | Prompt::Move { path, .. } => {
                let moved = match &prompt {
                    Prompt::Move { folder, .. } => {
                        let folder = folder.trim().trim_matches('/');
                        explorer.move_into(path, Path::new(folder))
                    }
                    Prompt::Rename { name, .. } => explorer.rename(path, name.trim()),
                    _ => unreachable!("matched above"),
                };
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
            Prompt::Trash(path) => explorer
                .removable(path)
                .and_then(|()| trash::delete(workspace.join(path)).map_err(io::Error::other))
                .and_then(|()| explorer.removed(path)),
            // Each in turn; the first that cannot go stops the rest.
            Prompt::TrashMany(paths) => paths.iter().try_for_each(|path| {
                explorer
                    .removable(path)
                    .and_then(|()| trash::delete(workspace.join(path)).map_err(io::Error::other))
                    .and_then(|()| explorer.removed(path))
            }),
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
            self.tree_undo = self.workspace.clone().map(|here| (here, to, from));
        }
        if matches!(prompt, Prompt::TrashMany(_)) && result.is_ok() {
            self.tree_selection.clear();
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

    /// Orca's keys in the tree once a row was clicked, while nothing else has the keyboard:
    /// arrows move and, with Shift, extend; Right and Left open and close a folder; Enter
    /// renames; Space opens; Delete moves the selection to the trash; Command-Z undoes the
    /// last rename or move; Escape lets go of the selection.
    fn tree_keys(&mut self, ui: &mut Ui, order: &[(PathBuf, bool, bool)]) {
        let busy = (ui.memory(|m| m.focused().is_some()) && !self.search.tree_focused(ui.ctx()))
            || self.renaming_entry.is_some()
            || self.prompt.is_some()
            || self.terminal_has_keyboard();
        if !self.tree_keys || busy || order.is_empty() {
            return;
        }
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
        if let Some(step) = step {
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
        // Undo and Escape need no row under the cursor.
        if pressed(ui, Modifiers::COMMAND, Key::Z) {
            // Only a change made in this workspace's explorer is undone here.
            let here = self.workspace.clone();
            if let Some((_, now, was)) = self
                .tree_undo
                .take()
                .filter(|(made, ..)| Some(made) == here.as_ref())
            {
                let undone = if now.parent() == was.parent() {
                    let name = was
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.change_entry(Prompt::Rename { path: now, name })
                } else {
                    let folder = was.parent().unwrap_or(Path::new("")).display().to_string();
                    self.change_entry(Prompt::Move { path: now, folder })
                };
                // The undo is not itself undone by the next Command-Z.
                self.tree_undo = None;
                if let Err(e) = undone {
                    self.error = Some(e.to_string());
                }
            }
            return;
        }
        if pressed(ui, Modifiers::NONE, Key::Escape) {
            self.tree_selection.clear();
            self.tree_keys = false;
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
                let _ = explorer.toggle(path);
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
        } else if pressed(ui, Modifiers::NONE, Key::Delete)
            || pressed(ui, Modifiers::COMMAND, Key::Backspace)
        {
            let picked = self.tree_selection.clone();
            self.prompt = Some(if picked.len() > 1 {
                Prompt::TrashMany(picked)
            } else {
                Prompt::Trash(path)
            });
        }
    }

    /// Keeps the tab order or the hidden tabs as the menu or a drag asked.
    fn arrange_activities(&mut self, all: &[Item], arrange: Arrange) {
        let mut order: Vec<String> = all.iter().map(|item| item.4.to_owned()).collect();
        let hidden = &mut self.settings.activity_hidden;
        match arrange {
            Arrange::Move(key, by) => {
                if let Some(at) = order.iter().position(|k| k == key) {
                    let to = (at as isize + by).clamp(0, order.len() as isize - 1) as usize;
                    let moved = order.remove(at);
                    order.insert(to, moved);
                }
            }
            Arrange::Drop(key, place) => {
                if let Some(at) = order.iter().position(|k| k == key) {
                    let moved = order.remove(at);
                    order.insert(place.min(order.len()), moved);
                }
            }
            Arrange::Hide(key) => hidden.push(key.to_owned()),
            Arrange::Show(key) => hidden.retain(|h| h != key),
            Arrange::Reset => {
                order.clear();
                hidden.clear();
            }
        }
        self.settings.activity_order = order;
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
                        ui.checkbox(&mut settings.show_dotfiles, "Show Dotfiles");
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
            if let Some(explorer) = &mut self.explorer
                && let Err(e) = explorer.refresh()
            {
                self.error = Some(e.to_string());
            }
        }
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
        }
        if self.shown_file.as_deref() != current {
            self.shown_file = current.map(Path::to_owned);
        }
        let explorer = &*explorer;
        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        // Orca's selection: the rows picked, in the order the tree lists them.
        let selection = &self.tree_selection;
        let scroll_to = self.tree_scroll.take();
        let mut order: Vec<(PathBuf, bool, bool)> = vec![];
        let mut clicked = None::<(PathBuf, egui::Modifiers)>;
        let mut dropped = None::<(PathBuf, PathBuf)>;
        let mut hovered_folder = None::<PathBuf>;
        egui::ScrollArea::vertical()
            .id_salt("entries")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        let rows = explorer.rows();
                        if rows.is_empty() && explorer.failed.is_empty() {
                            controls::empty_state(ui, "No files in this workspace");
                        }
                        for row in &rows {
                            let entry = row.entry;
                            let name = entry.name.to_string_lossy();
                            order.push((row.path.clone(), entry.is_dir, row.expanded));
                            let picked = selection.contains(&row.path);
                            let (rect, response) = controls::row(
                                ui,
                                24.0,
                                current == Some(row.path.as_path()) || picked,
                                entry.can_open,
                                fill,
                                &name,
                            );
                            // Orca's drag: a row onto a folder moves it there.
                            let response = response.interact(Sense::click_and_drag());
                            if response.drag_started() {
                                response.dnd_set_drag_payload(TreeDrag(row.path.clone()));
                            }
                            if response.hovered() {
                                hovered_folder = Some(if entry.is_dir {
                                    row.path.clone()
                                } else {
                                    row.path.parent().map(Path::to_owned).unwrap_or_default()
                                });
                            }
                            if entry.is_dir {
                                if response
                                    .dnd_hover_payload::<TreeDrag>()
                                    .is_some_and(|d| d.0 != row.path)
                                {
                                    ui.painter().rect_stroke(
                                        rect,
                                        4.0,
                                        (1.0, p.ring),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                                if let Some(dragged) = response.dnd_release_payload::<TreeDrag>() {
                                    dropped = Some((dragged.0.clone(), row.path.clone()));
                                }
                            }
                            if arrived == Some(row.path.as_path())
                                || scroll_to.as_deref() == Some(row.path.as_path())
                            {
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
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(pos2(left + 21.0, middle), vec2(14.0, 14.0)),
                                if entry.is_dir {
                                    Icon::Folder
                                } else {
                                    crate::file_icons::for_path(&name)
                                },
                                p.muted_foreground.gamma_multiply(fade),
                            );
                            let editing = renaming.as_mut().filter(|(path, _)| *path == row.path);
                            if let Some((_, typed)) = editing {
                                let field_rect = Rect::from_min_max(
                                    pos2(left + 30.0, rect.top() + 2.0),
                                    pos2(rect.right() - 6.0, rect.bottom() - 2.0),
                                );
                                let field = ui.put(
                                    field_rect,
                                    egui::TextEdit::singleline(typed).font(theme::sans(13.0)),
                                );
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
                            response.context_menu(|ui| {
                                row_ask = explorer_row_menu(
                                    ui,
                                    &workspace,
                                    &row.path,
                                    entry.is_dir.then_some(row.expanded),
                                    selection,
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
                        for (folder, why) in &explorer.failed {
                            ui.add_space(4.0);
                            ui.colored_label(
                                p.destructive,
                                egui::RichText::new(format!(
                                    "Could not load this folder: {}: {why}",
                                    folder.display()
                                ))
                                .size(12.0),
                            );
                            if ui.button("Retry").clicked() {
                                retry = Some(folder.clone());
                            }
                        }
                        // Orca's background menu, on the empty area below the rows.
                        let height = ui.available_height().max(48.0);
                        let (_, empty) = ui.allocate_exact_size(
                            vec2(ui.available_width(), height),
                            Sense::click(),
                        );
                        empty.widget_info(|| {
                            WidgetInfo::labeled(WidgetType::Other, true, "Explorer background")
                        });
                        // A row dropped under the tree goes to the workspace's top.
                        if let Some(dragged) = empty.dnd_release_payload::<TreeDrag>() {
                            dropped = Some((dragged.0.clone(), PathBuf::new()));
                        }
                        empty.context_menu(|ui| {
                            for (label, folder) in [("New File", false), ("New Folder", true)] {
                                if ui.button(label).clicked() {
                                    request = Some(Prompt::Create {
                                        target: None,
                                        directory: PathBuf::new(),
                                        folder,
                                        name: String::new(),
                                    });
                                    ui.close();
                                }
                            }
                        });
                    });
            });
        if let Some((path, held)) = clicked {
            self.select_row(&order, path, held);
        }
        if let Some((from, folder)) = dropped {
            // The whole pick moves when the row dragged is in it.
            let moving = if self.tree_selection.contains(&from) {
                self.tree_selection.clone()
            } else {
                vec![from]
            };
            for path in moving
                .into_iter()
                .filter(|p| p.parent() != Some(folder.as_path()))
            {
                let to = folder.display().to_string();
                if let Err(e) = self.change_entry(Prompt::Move { path, folder: to }) {
                    self.error = Some(e.to_string());
                    self.prompt = None;
                    break;
                }
            }
        }
        // Orca's import: files dropped from the system are copied in, into the folder of
        // the row under the pointer, or the workspace's top.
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
            && let Some(explorer) = &mut self.explorer
        {
            let folder = hovered_folder.unwrap_or_default();
            for source in landed {
                if let Err(e) = explorer.import(&source, &folder) {
                    self.error = Some(e.to_string());
                }
            }
            self.review.invalidate();
            self.invalidate_explorer_search();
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
            if let Err(e) = self.change_entry(Prompt::Rename { path, name }) {
                self.error = Some(e.to_string());
            }
        }
        if let Some(ask) = row_ask {
            self.explorer_action(ui.ctx(), &workspace, ask);
        }
        if let Some(explorer) = &mut self.explorer {
            if let Some(folder) = more
                && let Err(e) = explorer.show_more(&folder)
            {
                self.error = Some(e.to_string());
            }
            if let Some(folder) = retry {
                explorer.failed.remove(&folder);
                if let Err(e) = explorer.toggle(folder) {
                    self.error = Some(e.to_string());
                }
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

    fn invalidate_explorer_search(&mut self) {
        self.plus_files = None;
        self.search.invalidate();
    }

    pub(super) fn explorer_action(&mut self, ctx: &egui::Context, workspace: &Path, ask: RowAsk) {
        match ask {
            RowAsk::Create(directory, folder) => {
                self.prompt = Some(Prompt::Create {
                    target: None,
                    directory,
                    folder,
                    name: String::new(),
                });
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
                self.prompt = Some(Prompt::Move { path, folder });
            }
            RowAsk::Delete(path) => self.prompt = Some(Prompt::Trash(path)),
            RowAsk::DeleteMany(paths) => self.prompt = Some(Prompt::TrashMany(paths)),
            RowAsk::AddProject(path) => self.next = Some(Navigation::AddProject(path)),
            RowAsk::Terminal(folder) => {
                #[cfg(target_os = "macos")]
                if self.open_external_terminal(ctx, &folder) {
                    return;
                }
                // A shell that starts in the folder: a session starts in its workspace.
                let argv = [
                    "/bin/sh",
                    "-c",
                    "cd \"$1\" && exec \"${SHELL:-/bin/sh}\"",
                    "sh",
                ]
                .into_iter()
                .map(std::ffi::OsString::from)
                .chain([folder.into_os_string()])
                .collect();
                self.start_terminal(ctx, workspace.to_owned(), argv, None);
            }
            RowAsk::Browser(file) => self.open_page(&file, ctx),
            RowAsk::Preview(file) => {
                self.previews.insert(file.clone());
                self.next = Some(Navigation::File(file));
            }
            RowAsk::Collapse(folder) => {
                if let Some(explorer) = &mut self.explorer {
                    let _ = explorer.toggle(folder);
                }
            }
            RowAsk::FindIn(folder) => self.search.find_in(&folder),
            RowAsk::Rename(path, name) => {
                // A hidden file or one past the tree's page cannot be edited inline.
                if self
                    .explorer
                    .as_ref()
                    .is_some_and(|tree| tree.rows().iter().any(|r| r.path == path))
                {
                    self.renaming_entry = Some((path, name));
                } else {
                    self.prompt = Some(Prompt::Rename { path, name });
                }
            }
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
        Frame::new()
            .inner_margin(Margin::symmetric(8, 4))
            .show(ui, |ui| {
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.agent_search)
                            .hint_text("Search inside sessions")
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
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
            controls::empty_state(ui, "Select an agent in View options.");
            return;
        }
        // Keep matching titles visible during the indexed lookup and
        // after an empty reply. A hit replaces its title-only fallback.
        let indexed = indexed && !self.agent_list.results.rows.is_empty();
        let rows = if indexed {
            self.agent_list.results.rows.iter().collect::<Vec<_>>()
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
            return;
        }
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
                            let snippet = if indexed { row.preview.first() } else { None };
                            let height = if snippet.is_some() { 46. } else { 28. };
                            let (rect, response) =
                                controls::row(ui, height, false, true, fill, &title);
                            let response = response.interact(Sense::click_and_drag());
                            if response.drag_started_by(egui::PointerButton::Primary) {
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
                            let age_width = 32.0;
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
                                let model = row
                                    .model
                                    .as_deref()
                                    .map(|m| format!(" · {m}"))
                                    .unwrap_or_default();
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{}{model} · {} msgs",
                                        row.agent, row.messages
                                    ))
                                    .size(12.0)
                                    .weak(),
                                );
                                for (role, text) in &row.preview {
                                    let who = if role == "user" { "You" } else { "Agent" };
                                    ui.label(
                                        egui::RichText::new(format!("{who}: {text}")).size(12.0),
                                    );
                                }
                            });
                            if response.clicked() {
                                asked = Some(SessionAsk::Open(row.chat, row.cwd.clone()));
                            }
                            // Orca's session row menu.
                            response.context_menu(|ui| {
                                if ui.button("Open").clicked() {
                                    asked = Some(SessionAsk::Open(row.chat, row.cwd.clone()));
                                    ui.close();
                                }
                                if ui.button("Resume in New Tab").clicked() {
                                    asked = Some(SessionAsk::Tab(
                                        row.chat,
                                        title.clone(),
                                        row.cwd.clone(),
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
                            if self.agent_list.results.has_more()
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
            if indexed {
                self.agent_list.results.load(ui.ctx(), &self.sessions);
            } else {
                self.agent_list.shown += crate::agent_list::PAGE;
            }
        }
        match asked {
            // A session opens in its own workspace, which may not be the one open.
            Some(SessionAsk::Open(id, folder)) => {
                let owner = self.workspace_of(&folder, workspace);
                self.chat_panes.entry(owner.clone()).or_default().open(id);
                self.benches
                    .entry(owner.clone())
                    .or_default()
                    .reveal(Tab::Chat);
                if owner != workspace {
                    self.next = Some(Navigation::Workspace(owner));
                }
            }
            Some(SessionAsk::Tab(id, title, folder)) => {
                let owner = self.workspace_of(&folder, workspace);
                self.benches
                    .entry(owner.clone())
                    .or_default()
                    .reveal(Tab::Conversation(id, title));
                if owner != workspace {
                    self.next = Some(Navigation::Workspace(owner));
                }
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
    Open(ruca_sessions::Uuid, PathBuf),
    Tab(ruca_sessions::Uuid, String, PathBuf),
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
