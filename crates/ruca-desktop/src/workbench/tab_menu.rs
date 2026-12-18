//! Context menus belong to a tab in one workspace. Resolving the action
//! against that strip keeps a menu above a neighboring pane from targeting it.
use super::{
    Command, Desktop, Icon, Path, TAB_COLORS, Tab, Ui, controls, egui, parse_hex,
    shortcuts::{self, Chords},
    tab_closing::Scope,
    theme,
};
use crate::{controls::menu_row, tabs::Tabs};
use egui::{Id, Response, Sense, WidgetInfo, WidgetType, containers::menu::SubMenuButton, vec2};

pub(super) enum Action {
    MoveToSplit { down: bool, before: bool },
    Split(Command),
    Pin(bool),
    Duplicate,
    Close,
    CloseScope(Scope),
    Rename,
    Preview,
    Beside(bool),
    Move(usize),
    Color(Option<&'static str>),
}

/// Follow Orca's tab reference format so recipients can identify a tab
/// without relying on a display title. Never turn a line break in a filename
/// into another reference field.
fn reference(tab: &Tab, workspace: &Path) -> String {
    let escaped = |s: &str| s.replace('\r', "\\r").replace('\n', "\\n");
    let kind = match tab {
        Tab::Terminal(_) | Tab::Starting(_) => "terminal",
        Tab::Draft(_) | Tab::Chat | Tab::Conversation(..) => "chat",
        Tab::Browser | Tab::BrowserPage(_) => "browser",
        _ => "editor",
    };
    let mut text = format!("orcaTabId: {}\ntabKind: {kind}", escaped(&tab.key()));
    match tab {
        Tab::File(path) | Tab::Image(path) => {
            text.push_str("\nfilePath: ");
            text.push_str(&escaped(&workspace.join(path).display().to_string()));
        }
        Tab::BrowserPage(id) => text.push_str(&format!("\nbrowserPageId: {id}")),
        Tab::Conversation(id, _) => text.push_str(&format!("\norcaSessionId: {id}")),
        // A terminal's tab key is already its session ID. Drafts do not
        // have sessions and virtual editors have no filesystem path.
        _ => {}
    }
    text
}

/// Button::shortcut_text includes the hint in the accessible name. Expose
/// the binding separately so labels remain stable when the user remaps keys.
fn command(
    ui: &mut Ui,
    chords: &Chords,
    icon: Icon,
    label: &str,
    command: Command,
    enabled: bool,
) -> bool {
    let button = menu_row(ui, icon, label);
    let Some(keys) = shortcuts::keys(ui.ctx(), chords, command).filter(|s| !s.is_empty()) else {
        return ui.add_enabled(enabled, button).clicked();
    };
    let response = ui.add_enabled(enabled, button.shortcut_text(keys.clone()));
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_label(label);
        node.set_keyboard_shortcut(keys);
    });
    response.clicked()
}

fn submenu(ui: &mut Ui, icon: Icon, label: &str, content: impl FnOnce(&mut Ui)) {
    let button = menu_row(ui, icon, label).right_text(SubMenuButton::RIGHT_ARROW);
    let (response, _) = SubMenuButton::from_button(button).ui(ui, content);
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(label));
}

fn layout(ui: &mut Ui, tabs: &Tabs, index: usize, chords: &Chords) -> Option<Action> {
    let mut action = None;
    if tabs.list.len() > 1 {
        submenu(ui, Icon::SplitRight, "Move Tab to Split", |ui| {
            for (label, icon, down, before) in [
                ("Right", Icon::ArrowRight, false, false),
                ("Left", Icon::ArrowLeft, false, true),
                ("Down", Icon::ArrowDown, true, false),
                ("Up", Icon::ArrowUp, true, true),
            ] {
                // Ruca has two strips. Once split, only the real adjacent
                // strip can receive this tab. Never reinterpret a direction.
                let available = tabs
                    .group
                    .as_ref()
                    .is_none_or(|g| down == g.down && before == (g.before != tabs.in_group(index)));
                if ui
                    .add_enabled(available, menu_row(ui, icon, label))
                    .clicked()
                {
                    action = Some(Action::MoveToSplit { down, before });
                    ui.close();
                }
            }
        });
    }
    if matches!(&tabs.list[index], Tab::Terminal(_)) {
        submenu(ui, Icon::Terminal, "Split terminal", |ui| {
            for (label, icon, binding) in [
                (
                    "Split terminal right",
                    Icon::named("PanelRightClose"),
                    Command::SplitRight,
                ),
                (
                    "Split terminal down",
                    Icon::named("PanelBottomClose"),
                    Command::SplitDown,
                ),
            ] {
                if command(ui, chords, icon, label, binding, true) {
                    action = Some(Action::Split(binding));
                    ui.close();
                }
            }
        });
    }
    action
}

fn close_items(
    ui: &mut Ui,
    tabs: &Tabs,
    strip: &[usize],
    index: usize,
    chords: &Chords,
    file: bool,
) -> Option<Action> {
    let mut action = None;
    let any = |scope: Scope| strip.iter().any(|at| scope.includes(tabs, *at));
    if command(ui, chords, Icon::Close, "Close", Command::CloseTab, true) {
        action = Some(Action::Close);
    }
    for (label, icon, scope) in [
        ("Close Others", Icon::named("CopyX"), Scope::Others(index)),
        (
            "Close to the Right",
            Icon::named("PanelRightClose"),
            Scope::Right(index),
        ),
        (
            "Close to the Left",
            Icon::named("PanelLeftClose"),
            Scope::Left(index),
        ),
    ] {
        if ui
            .add_enabled(any(scope), menu_row(ui, icon, label))
            .clicked()
        {
            action = Some(Action::CloseScope(scope));
        }
    }
    if file
        && command(
            ui,
            chords,
            Icon::named("ListX"),
            "Close All Editor Tabs",
            Command::CloseAllTabs,
            any(Scope::Editors),
        )
    {
        action = Some(Action::CloseScope(Scope::Editors));
    }
    if tabs.group.is_some() {
        ui.separator();
        let label =
            egui::RichText::new("Close split pane").color(theme::palette(ui.ctx()).destructive);
        if ui
            .add(menu_row(ui, Icon::Close, label).image_tint_follows_text_color(true))
            .clicked()
        {
            action = Some(Action::CloseScope(Scope::Group));
        }
    }
    action
}

fn file_actions(ui: &mut Ui, workspace: &Path, path: &Path) -> Option<Action> {
    ui.separator();
    let mut action = None;
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"))
    {
        if controls::menu_item(ui, Icon::named("Eye"), "Open Markdown Preview").clicked() {
            action = Some(Action::Preview);
        }
        ui.separator();
    }
    let absolute = workspace.join(path);
    if controls::menu_item(ui, Icon::Copy, "Copy Path").clicked() {
        crate::toast::copy(ui.ctx(), absolute.display().to_string(), "path");
        ui.close();
    }
    if controls::menu_item(ui, Icon::Copy, "Copy Relative Path").clicked() {
        crate::toast::copy(ui.ctx(), path.display().to_string(), "relative path");
        ui.close();
    }
    ui.separator();
    if controls::menu_item(ui, Icon::ExternalLink, crate::sidebar::REVEAL).clicked() {
        crate::sidebar::reveal(&absolute);
        ui.close();
    }
    submenu(ui, Icon::FolderOpen, "Open in", |ui| {
        crate::sidebar::open_in_menu(ui, &absolute)
    });
    action
}

fn moves(ui: &mut Ui, tabs: &Tabs, strip: &[usize], place: usize) -> Option<Action> {
    let index = strip[place];
    let mut action = None;
    if tabs.group.is_none() {
        let beside = tabs.beside() == Some(index);
        let (icon, label) = if beside {
            (Icon::EyeOff, "Stop Showing Beside")
        } else {
            (Icon::SplitRight, "Show Beside")
        };
        if ui
            .add_enabled(strip.len() > 1, menu_row(ui, icon, label))
            .clicked()
        {
            action = Some(Action::Beside(!beside));
        }
    }
    for (icon, label, to) in [
        (Icon::ArrowLeft, "Move Left", place.checked_sub(1)),
        (Icon::ArrowRight, "Move Right", Some(place + 1)),
    ] {
        let to = to
            .and_then(|i| strip.get(i))
            .copied()
            .filter(|at| (*at < tabs.pinned) == (index < tabs.pinned));
        if ui
            .add_enabled(to.is_some(), menu_row(ui, icon, label))
            .clicked()
            && let Some(to) = to
        {
            action = Some(Action::Move(to));
        }
    }
    action
}

fn colors(ui: &mut Ui, current: Option<&str>) -> Option<Action> {
    let mut action = None;
    ui.label(egui::RichText::new("Tab Color").size(11.0).weak());
    ui.horizontal(|ui| {
        for (name, hex) in TAB_COLORS {
            let (dot, hit) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
            let hit = hit.on_hover_text(name);
            hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
            let chosen = current == hex;
            match hex.and_then(parse_hex) {
                Some(color) => {
                    ui.painter().circle_filled(dot.center(), 7.0, color);
                }
                None => {
                    let ink = ui.visuals().weak_text_color();
                    ui.painter().circle_stroke(dot.center(), 6.5, (1.0, ink));
                    ui.painter().line_segment(
                        [
                            dot.left_bottom() + vec2(4.0, -4.0),
                            dot.right_top() + vec2(-4.0, 4.0),
                        ],
                        (1.0, ink),
                    );
                }
            }
            if chosen {
                let ring = ui.visuals().strong_text_color();
                ui.painter().circle_stroke(dot.center(), 8.5, (1.0, ring));
            }
            if hit.clicked() {
                action = Some(Action::Color(hex));
                ui.close();
            }
        }
    });

    action
}

pub(super) fn show(
    response: &Response,
    workspace: &Path,
    tabs: &Tabs,
    strip: &[usize],
    place: usize,
    editable_file: bool,
    chords: &Chords,
) -> Option<Action> {
    let index = strip[place];
    let tab = &tabs.list[index];
    let key = tab.key();
    // An async launch, close or reorder can replace a widget in this slot
    // while the menu is open. Follow the original tab or dismiss the menu.
    let id = Id::new(("tab-context", workspace, &key));
    egui::Popup::context_menu(response)
        .id(id)
        .show(|ui| {
            // The Markdown file menu is taller than the minimum window.
            // Limit the scroll region to the display, preserving the menu's
            // natural size when all actions fit.
            let limit = (ui.ctx().screen_rect().height() - 24.0).max(1.0);
            let mut entries = egui::ScrollArea::vertical()
                .id_salt("tab-menu-actions")
                .max_height(limit);
            if response.secondary_clicked() {
                entries = entries.vertical_scroll_offset(0.0);
            }
            entries
                .show(ui, |ui| {
                    ui.set_min_width(214.0);
                    ui.spacing_mut().item_spacing = vec2(6.0, 2.0);
                    let file = match tab {
                        Tab::File(path) | Tab::Image(path) => Some(path),
                        _ => None,
                    };
                    let mut action = layout(ui, tabs, index, chords);
                    if tabs.list.len() > 1 || matches!(tab, Tab::Terminal(_)) {
                        ui.separator();
                    }
                    if file.is_some() {
                        if command(
                            ui,
                            chords,
                            Icon::Pencil,
                            "Rename",
                            Command::RenameTab,
                            editable_file || matches!(tab, Tab::Image(_)),
                        ) {
                            action = Some(Action::Rename);
                        }
                        ui.separator();
                    }
                    let pinned = index < tabs.pinned;
                    let (icon, label) = if pinned {
                        (Icon::named("PinOff"), "Unpin Tab")
                    } else {
                        (Icon::Pin, "Pin Tab")
                    };
                    if controls::menu_item(ui, icon, label).clicked() {
                        action = Some(Action::Pin(!pinned));
                    }
                    if matches!(tab, Tab::Browser | Tab::BrowserPage(_))
                        && controls::menu_item(ui, Icon::Files, "Duplicate").clicked()
                    {
                        action = Some(Action::Duplicate);
                    }
                    if controls::menu_item(ui, Icon::Copy, "Copy Tab ID").clicked() {
                        ui.ctx().copy_text(reference(tab, workspace));
                        crate::toast::info(ui.ctx(), "Tab ID copied");
                        ui.close();
                    }
                    ui.separator();
                    action = close_items(ui, tabs, strip, index, chords, file.is_some()).or(action);
                    if let Some(path) = file {
                        action = file_actions(ui, workspace, path).or(action);
                    }
                    if tab.accepts_title() {
                        ui.separator();
                        if command(
                            ui,
                            chords,
                            Icon::Pencil,
                            "Change Title",
                            Command::RenameTab,
                            true,
                        ) {
                            action = Some(Action::Rename);
                        }
                    }
                    ui.separator();
                    action = moves(ui, tabs, strip, place).or(action);
                    ui.separator();
                    action = colors(ui, tabs.colors.get(&key).map(String::as_str)).or(action);
                    if action.is_some() {
                        ui.close();
                    }
                    action
                })
                .inner
        })
        .and_then(|reply| reply.inner)
}

impl Desktop {
    /// An editor rename activates the file. A terminal or chat label
    /// can change without leaving the current tab.
    pub(super) fn rename_menu_tab(&mut self, workspace: &Path, index: usize) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        match &tabs.list[index] {
            Tab::Image(path) => {
                self.prompt = Some(crate::sidebar::Prompt::Rename {
                    path: path.clone(),
                    name: path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                });
            }
            tab => {
                if let Tab::File(file) = tab {
                    if !workspace.join(file).is_file() {
                        return;
                    }
                    tabs.focus(index);
                }
                tabs.edit_tab_title(index, self.explorer.as_ref());
            }
        }
    }

    pub(super) fn apply_tab_menu(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        strip: Vec<usize>,
        index: usize,
        action: Action,
    ) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        match action {
            Action::MoveToSplit { down, before } => {
                tabs.move_to_group(index, !tabs.in_group(index), down, before);
            }
            Action::Split(binding) => {
                tabs.focus(index);
                self.run_command(ctx, binding);
            }
            Action::Pin(true) => tabs.pin(index),
            Action::Pin(false) => tabs.unpin(index),
            Action::Duplicate => tabs.duplicate_browser(&tabs.list[index].key(), &self.browser),
            Action::Close => self.close_or_ask(workspace, index),
            Action::CloseScope(scope) => self.close_scope(workspace, scope, strip),
            Action::Rename => self.rename_menu_tab(workspace, index),
            Action::Preview => {
                if let Tab::File(path) = &tabs.list[index] {
                    self.previews.insert(path.clone());
                    tabs.focus(index);
                }
            }
            Action::Beside(true) => tabs.show_beside(index),
            Action::Beside(false) => tabs.side = None,
            Action::Move(to) => tabs.move_tab(index, to),
            Action::Color(Some(hex)) => {
                tabs.colors.insert(tabs.list[index].key(), hex.to_owned());
            }
            Action::Color(None) => {
                tabs.colors.remove(&tabs.list[index].key());
            }
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::Uuid;

    #[test]
    fn tab_references_use_stable_keys_and_only_applicable_details() {
        let id = Uuid::new_v4();
        let root = Path::new("project");
        assert_eq!(
            reference(&Tab::Draft(id), root),
            format!("orcaTabId: draft:{id}\ntabKind: chat")
        );
        assert_eq!(
            reference(&Tab::Conversation(id, "private title".into()), root),
            format!("orcaTabId: chat:{id}\ntabKind: chat\norcaSessionId: {id}")
        );
        assert_eq!(
            reference(&Tab::BrowserPage(id), root),
            format!("orcaTabId: browser:{id}\ntabKind: browser\nbrowserPageId: {id}")
        );
        assert_eq!(
            reference(&Tab::Graph, root),
            "orcaTabId: Git Graph\ntabKind: editor"
        );
        let text = reference(&Tab::File("이름\npart".into()), root);
        assert_eq!(text.lines().count(), 3);
        assert!(text.starts_with("orcaTabId: file:이름\\npart\ntabKind: editor\nfilePath: "));
        assert!(text.ends_with("이름\\npart"));
    }
}
