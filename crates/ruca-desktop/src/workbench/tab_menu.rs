//! Context menus belong to a tab in one workspace. Resolving the action
//! against that strip keeps a menu above a neighboring pane from targeting it.
use super::{
    Command, Desktop, Icon, Path, PathBuf, TAB_COLORS, Tab, Ui, Uuid, controls, egui, parse_hex,
    shortcuts::{self, Chords},
    tab_closing::Scope,
    theme,
};
use crate::{browser::Browser, controls::menu_row, tabs::Tabs};
use egui::{Id, Response, Sense, WidgetInfo, WidgetType, containers::menu::SubMenuButton, vec2};

pub(super) enum Action {
    MoveToSplit { down: bool, before: bool },
    Split(Command),
    SwitchChat(Uuid),
    Pin(bool),
    Duplicate,
    Mute(bool),
    OpenExternal(String),
    CopyId,
    Close,
    CloseScope(Scope),
    Rename,
    RegenerateName,
    Preview,
    Browser,
    Explorer(PathBuf),
    Beside(bool),
    Move(usize),
    Color(Option<&'static str>),
}

/// Follow Orca's tab reference format so recipients can identify a tab
/// without relying on a display title. Never turn a line break in a filename
/// into another reference field.
pub(crate) fn reference(tab: &Tab, workspace: &Path, workspace_chat: Option<Uuid>) -> String {
    let escaped = |s: &str| s.replace('\r', "\\r").replace('\n', "\\n");
    let kind = match tab {
        Tab::Terminal(_) | Tab::Starting(_) => "terminal",
        Tab::Draft(_) | Tab::Chat | Tab::Conversation(..) | Tab::Room(..) => "chat",
        Tab::Browser | Tab::BrowserPage(_) => "browser",
        _ => "editor",
    };
    let mut text = format!("orcaTabId: {}\ntabKind: {kind}", escaped(&tab.key()));
    match tab {
        Tab::File(path) | Tab::Image(path) => {
            text.push_str("\nfilePath: ");
            text.push_str(&escaped(&workspace.join(path).display().to_string()));
        }
        Tab::Diff(view) => {
            text.push_str("\nfilePath: ");
            text.push_str(&escaped(
                &workspace.join(&view.target.path).display().to_string(),
            ));
        }
        Tab::BrowserPage(id) => text.push_str(&format!("\nbrowserPageId: {id}")),
        Tab::Conversation(id, _) => text.push_str(&format!("\norcaSessionId: {id}")),
        Tab::Chat => {
            if let Some(id) = workspace_chat {
                text.push_str(&format!("\norcaSessionId: {id}"));
            }
        }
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
    if let Tab::Terminal(split) = &tabs.list[index] {
        let pane = split.focused();
        if let Some((icon, label)) = pane.switch_action()
            && controls::menu_item(ui, icon, label).clicked()
        {
            action = Some(Action::SwitchChat(pane.id()));
            ui.close();
        }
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

fn file_actions(ui: &mut Ui, workspace: &Path, path: &Path, missing: bool) -> Option<Action> {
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
    if crate::browser::html(path) && !missing {
        if controls::menu_item(ui, Icon::Globe, "Open in Ruca Browser").clicked() {
            action = Some(Action::Browser);
        }
        ui.separator();
    }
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
        crate::sidebar::reveal(ui.ctx(), &absolute);
        ui.close();
    }
    submenu(ui, Icon::FolderOpen, "Open in", |ui| {
        crate::sidebar::open_in_menu(ui, &absolute)
    });
    action
}

fn moves(
    ui: &mut Ui,
    tabs: &Tabs,
    strip: &[usize],
    index: usize,
    chords: &Chords,
) -> Option<Action> {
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
    for (icon, label, binding, right) in [
        (Icon::ArrowLeft, "Move Left", Command::MoveTabLeft, false),
        (Icon::ArrowRight, "Move Right", Command::MoveTabRight, true),
    ] {
        let to = tabs.neighbor(index, right);
        if command(ui, chords, icon, label, binding, to.is_some())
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

#[allow(clippy::too_many_arguments)]
pub(super) fn show(
    response: &Response,
    workspace: &Path,
    tabs: &Tabs,
    strip: &[usize],
    place: usize,
    editable_file: bool,
    missing: bool,
    chords: &Chords,
    links: &Browser,
) -> Option<Action> {
    let index = strip[place];
    let tab = &tabs.list[index];
    let key = tab.key();
    // An async launch, close or reorder can replace a widget in this slot
    // while the menu is open. Follow the original tab or dismiss the menu.
    let id = Id::new(("tab-context", workspace, &key));
    crate::focus::menu_key(response, id);
    let reply = egui::Popup::context_menu(response).id(id).show(|ui| {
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
                if matches!(tab, Tab::Browser | Tab::BrowserPage(_)) {
                    let page = match tab {
                        Tab::Browser => Some(links),
                        Tab::BrowserPage(id) => tabs.browser_pages.get(*id),
                        _ => None,
                    };
                    let muted = page.and_then(Browser::muted);
                    let (icon, label) = if muted == Some(true) {
                        ("Volume2", "Unmute Tab")
                    } else {
                        ("VolumeX", "Mute Tab")
                    };
                    if ui
                        .add_enabled(muted.is_some(), menu_row(ui, Icon::named(icon), label))
                        .on_disabled_hover_text(
                            "The page is not open or its browser has no mute control.",
                        )
                        .clicked()
                    {
                        action = muted.map(|was| Action::Mute(!was));
                    }
                    // The page's own address as the menu shows, never a draft or a local file.
                    let address = tabs.web_address(tab, links);
                    if ui
                        .add_enabled(
                            address.is_some(),
                            menu_row(ui, Icon::ExternalLink, "Open in browser"),
                        )
                        .clicked()
                    {
                        action = address.map(|url| Action::OpenExternal(url.to_owned()));
                    }
                }
                if controls::menu_item(ui, Icon::Copy, "Copy Tab ID").clicked() {
                    action = Some(Action::CopyId);
                }
                ui.separator();
                action = close_items(
                    ui,
                    tabs,
                    strip,
                    index,
                    chords,
                    file.is_some() || matches!(tab, Tab::Diff(_) | Tab::CommitDiff(_)),
                )
                .or(action);
                if let Tab::Diff(view) = tab {
                    ui.separator();
                    let path = &view.target.path;
                    if crate::review::file::path_menu(ui, workspace, path) {
                        action = Some(Action::Explorer(PathBuf::from(path)));
                    }
                }
                if let Some(path) = file {
                    action = file_actions(ui, workspace, path, missing).or(action);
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
                if matches!(tab, Tab::Conversation(..) | Tab::Chat)
                    && controls::menu_item(ui, Icon::Refresh, crate::chat::naming::REGENERATE)
                        .clicked()
                {
                    action = Some(Action::RegenerateName);
                }
                ui.separator();
                action = moves(ui, tabs, strip, index, chords).or(action);
                ui.separator();
                action = colors(ui, tabs.colors.get(&key).map(String::as_str)).or(action);
                if action.is_some() {
                    ui.close();
                }
                action
            })
            .inner
    })?;
    let ctx = &response.ctx;
    let passive = matches!(
        reply.inner,
        Some(
            Action::Pin(_)
                | Action::CopyId
                | Action::RegenerateName
                | Action::Color(_)
                | Action::Move(_)
        )
    ) || (reply.inner.is_none()
        && reply.response.should_close()
        && ctx.input(|i| {
            i.key_pressed(egui::Key::Escape)
                || i.pointer
                    .interact_pos()
                    .is_some_and(|pos| reply.response.rect.contains(pos))
        }));
    if passive {
        ctx.data_mut(|d| {
            if let Some(input) = d.remove_temp::<Option<Id>>(Id::new("tab-menu-input")) {
                d.insert_temp(Id::new("return-from-tab-menu"), input);
            }
        });
    }
    reply.inner
}

impl Desktop {
    /// A secondary press can surrender an editor before its context menu
    /// opens. Remember only an input that actually held the keyboard.
    pub(super) fn remember_tab_menu_focus(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.pointer.secondary_pressed()) {
            let input = self.tab_content_input().filter(|id| {
                ctx.memory(|m| {
                    m.has_focus(*id) || (m.focused().is_none() && m.had_focus_last_frame(*id))
                })
            });
            ctx.data_mut(|d| d.insert_temp(Id::new("tab-menu-input"), input));
        }
    }

    /// A non-navigating command, such as Copy Tab ID, keeps typing in the
    /// original content. A different tab, popup or focused control wins.
    pub(super) fn restore_tab_menu_focus(&self, ctx: &egui::Context) {
        if let Some(input) = ctx
            .data_mut(|d| d.remove_temp::<Option<Id>>(Id::new("return-from-tab-menu")))
            .flatten()
            && self.tab_content_input() == Some(input)
            && ctx.read_response(input).is_some()
            && !egui::Popup::is_any_open(ctx)
            && ctx.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none())
        {
            ctx.memory_mut(|m| m.request_focus(input));
        }
    }

    /// An editor rename activates the file. A terminal or chat label
    /// can change without leaving the current tab.
    pub(super) fn rename_menu_tab(&mut self, workspace: &Path, index: usize) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        match &tabs.list[index] {
            Tab::Image(path) => {
                self.prompt = Some(crate::sidebar::Prompt::Rename {
                    workspace: workspace.to_owned(),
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
                    if let Err(e) = ruca_workspace::reach::answers(workspace) {
                        self.error = Some(e.to_string());
                        return;
                    }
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
            Action::SwitchChat(pane) => self.switch_terminal_view(ctx, workspace, index, pane),
            Action::Split(binding) => {
                tabs.focus(index);
                self.run_command(ctx, binding);
            }
            Action::Pin(true) => tabs.pin(index),
            Action::Pin(false) => tabs.unpin(index),
            Action::Duplicate => tabs.duplicate_browser(&tabs.list[index].key(), &self.browser),
            Action::Mute(muted) => match tabs.list[index] {
                Tab::Browser => self.browser.mute(ctx, muted),
                Tab::BrowserPage(id) => tabs.browser_pages.open(id).mute(ctx, muted),
                _ => (),
            },
            Action::OpenExternal(url) => crate::browser::open_external(ctx, &url),
            Action::Explorer(file) => self.show_in_explorer(ctx, workspace, file),
            Action::CopyId => {
                let chat = self
                    .chat_panes
                    .get(workspace)
                    .and_then(|chat| chat.conversation());
                ctx.copy_text(reference(&tabs.list[index], workspace, chat));
                crate::toast::info(ctx, "Tab ID copied");
            }
            Action::Close => self.close_or_ask(workspace, index),
            Action::CloseScope(scope) => self.close_scope(workspace, scope, strip),
            Action::Rename => self.rename_menu_tab(workspace, index),
            Action::RegenerateName => {
                let chat = match &tabs.list[index] {
                    Tab::Conversation(id, _) => Some(*id),
                    _ => self
                        .chat_panes
                        .get(workspace)
                        .and_then(|chat| chat.conversation()),
                };
                self.regenerate_chat_name(ctx, chat);
            }
            Action::Preview => {
                if let Tab::File(path) = &tabs.list[index] {
                    self.previews.insert(path.clone());
                    tabs.focus(index);
                }
            }
            Action::Browser => {
                if let Tab::File(path) = &tabs.list[index] {
                    let file = workspace.join(path);
                    self.preview_page(ctx, workspace, &file, index, false);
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

    #[test]
    fn tab_references_use_stable_keys_and_only_applicable_details() {
        let id = Uuid::new_v4();
        let root = Path::new("project");
        let selected = Uuid::new_v4();
        assert_eq!(
            reference(&Tab::Chat, root, Some(selected)),
            format!("orcaTabId: Chat\ntabKind: chat\norcaSessionId: {selected}")
        );
        assert_eq!(
            reference(&Tab::Chat, root, None),
            "orcaTabId: Chat\ntabKind: chat"
        );
        assert_eq!(
            reference(&Tab::Draft(id), root, Some(selected)),
            format!("orcaTabId: draft:{id}\ntabKind: chat")
        );
        assert_eq!(
            reference(
                &Tab::Conversation(id, "private title".into()),
                root,
                Some(selected)
            ),
            format!("orcaTabId: chat:{id}\ntabKind: chat\norcaSessionId: {id}")
        );
        assert_eq!(
            reference(&Tab::BrowserPage(id), root, Some(selected)),
            format!("orcaTabId: browser:{id}\ntabKind: browser\nbrowserPageId: {id}")
        );
        assert_eq!(
            reference(&Tab::Graph, root, Some(selected)),
            "orcaTabId: Git Graph\ntabKind: editor"
        );
        let text = reference(&Tab::File("이름\npart".into()), root, Some(selected));
        assert_eq!(text.lines().count(), 3);
        assert!(text.starts_with("orcaTabId: file:이름\\npart\ntabKind: editor\nfilePath: "));
        assert!(text.ends_with("이름\\npart"));
    }
}
