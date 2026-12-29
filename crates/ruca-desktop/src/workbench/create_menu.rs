//! The + menu belongs to the strip that opened it. Opening or dismissing
//! the menu does not select the group. Each action carries its destination.

use super::{
    Command, Desktop, Icon, Navigation, Page, Path, PathBuf, Tab, Ui, controls, egui, icons,
    shortcuts,
};
use crate::search::{Finder, fold};
use egui::{Key, Modifiers, Popup, Response};

#[derive(Clone, PartialEq)]
enum Action {
    Item(&'static str),
    Launch(Vec<std::ffi::OsString>),
    Switch(String),
    Open(PathBuf),
    Url(String),
    Create(PathBuf),
}

#[derive(Clone, Default)]
struct Selection {
    // The omnibox is row zero; the horizontal icon row is row one.
    row: usize,
    column: usize,
    result: Option<Action>,
    customizing: bool,
    composing: bool,
}

fn popup_id(workspace: &Path, second: bool) -> egui::Id {
    egui::Id::new(("create-tab", workspace, second))
}

/// egui treats Enter on a focused button as a click but leaves the key in the frame. Takes it, and
/// tells whether it submits what is typed: not when it opened the menu, nor as long as it is held.
pub(super) fn take_enter(ui: &Ui, opening: bool) -> bool {
    ui.input_mut(|input| {
        let mut submit = false;
        input.events.retain(|event| {
            if let egui::Event::Key {
                key: Key::Enter,
                pressed: true,
                modifiers,
                repeat,
                ..
            } = event
                && modifiers.matches_logically(Modifiers::NONE)
            {
                submit |= !opening && !*repeat;
                return false;
            }
            true
        });
        submit
    })
}

impl Desktop {
    pub(super) fn check_create_menu(&mut self, ctx: &egui::Context) {
        let Some((workspace, second)) = &self.plus_target else {
            return;
        };
        let id = popup_id(workspace, *second);
        if self.page != Page::Workbench
            || self.workspace.as_ref() != Some(workspace)
            || (*second
                && self
                    .benches
                    .get(workspace)
                    .is_none_or(|t| t.group.is_none()))
            || !Popup::is_id_open(ctx, id)
            || !ctx.input(|i| i.focused)
        {
            Popup::close_id(ctx, id);
            self.plus_target = None;
            self.plus_query.clear();
        }
    }

    pub(super) fn create_menu(&mut self, trigger: &Response, workspace: &Path, second: bool) {
        let id = popup_id(workspace, second);
        let ctx = &trigger.ctx;
        let open = Popup::is_id_open(ctx, id);
        let mut selection: Selection = if open {
            ctx.data(|d| d.get_temp(id)).unwrap_or_default()
        } else {
            Selection::default()
        };
        let result = Popup::menu(trigger)
            .id(id)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                if !open {
                    self.plus_target = Some((workspace.to_owned(), second));
                    self.plus_query.clear();
                    // Each visit searches the current contents of this workspace.
                    self.plus_files =
                        Some(crate::search::FileList::start(ctx, workspace.to_owned()));
                }
                let picked = controls::menu_entries(ui, 24.0, |ui| {
                    self.menu_content(ui, workspace, &mut selection, !open, id.with("query"))
                });
                if picked.is_some() {
                    ui.close();
                }
                picked
            });
        if Popup::is_id_open(ctx, id) {
            ctx.data_mut(|d| d.insert_temp(id, selection));
        } else if open || result.is_some() {
            ctx.data_mut(|d| d.remove::<Selection>(id));
            if self
                .plus_target
                .as_ref()
                .is_some_and(|(path, side)| path == workspace && *side == second)
            {
                self.plus_query.clear();
                self.plus_target = None;
            }
            if let Some(action) = result.and_then(|r| r.inner) {
                self.run_create_action(ctx, workspace, second, action);
            } else if ctx.input(|i| i.key_pressed(Key::Escape)) {
                // Only cancellation returns focus to +. Successful actions own focus.
                trigger.request_focus();
            }
        }
    }

    fn menu_content(
        &mut self,
        ui: &mut Ui,
        workspace: &Path,
        state: &mut Selection,
        opening: bool,
        input: egui::Id,
    ) -> Option<Action> {
        ui.set_width(304.0);
        let composing = controls::ime_navigation(ui, &mut state.composing, true);
        let take = |key| !composing && ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let enter = !composing && take_enter(ui, opening);
        let up = take(Key::ArrowUp);
        let down = take(Key::ArrowDown);
        let on_icons = state.row == 1 && self.plus_query.is_empty();
        let left = on_icons && take(Key::ArrowLeft);
        let right = on_icons && take(Key::ArrowRight);
        let space = on_icons && take(Key::Space);
        if space {
            ui.input_mut(|i| {
                i.events
                    .retain(|e| !matches!(e,egui::Event::Text(t) if t==" "))
            });
        }
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.plus_query)
                .id(input)
                .hint_text("Search open tabs, history, files, URLs, agents…")
                .desired_width(f32::INFINITY),
        );
        controls::keep_ime_focus(&field, state.composing);
        if opening || ui.memory(|m| m.focused().is_none()) {
            field.request_focus();
        }
        if field.changed() || field.clicked() {
            state.result = None;
            state.row = 0;
            state.column = 0;
        }
        let query = self.plus_query.trim().to_owned();
        let mut picked = None;
        // The marked row, its place, and among how many.
        let mut said: Option<(String, usize, usize)> = None;
        let items = self.plus_items(false);
        if query.is_empty() {
            // Input, create row, installed agents, picker, settings, history.
            let count = self.agents.len() + 5;
            if up {
                state.row = (state.row + count - 1) % count;
            }
            if down {
                state.row = (state.row + 1) % count;
            }
            if left {
                state.column = state.column.saturating_sub(1);
            }
            if right {
                state.column = state.column.saturating_add(1);
            }
            state.column = state.column.min(items.len());
            if (up || down) && state.row < 2 {
                field.scroll_to_me(None);
            }
            if enter && state.row == 0 {
                picked = Some(Action::Item("terminal"));
            }
        } else {
            let rows = self.search_entries(ui, workspace, &query, enter || up || down);
            let count = rows.len();
            let pinned = state
                .result
                .as_ref()
                .and_then(|a| rows.iter().position(|(_, _, r)| r == a));
            // A missing selection cannot silently become a different file, agent or URL.
            let mut index = pinned.or_else(|| (state.result.is_none() && count > 0).then_some(0));
            if count > 0 && (up || down) {
                let next = match index {
                    None if up => count - 1,
                    None => 0,
                    Some(i) if up => (i + count - 1) % count,
                    Some(i) => (i + 1) % count,
                };
                state.result = Some(rows[next].2.clone());
                index = Some(next);
                if next == 0 {
                    field.scroll_to_me(None);
                }
            }
            for (i, (title, detail, action)) in rows.into_iter().enumerate() {
                let selected = index == Some(i);
                if selected {
                    said = Some((format!("{title}, {detail}"), i, count));
                }
                // Files that arrive during a click must not take it, and tabs can share a title.
                let id = match &action {
                    Action::Switch(key) => (detail, key.clone()),
                    _ => (detail, title.clone()),
                };
                let button = egui::Button::new(title).shortcut_text(detail);
                let row = ui.push_id(id, |ui| ui.add(button.selected(selected))).inner;
                // The first one is right below the field, which comes back into view.
                if selected && (up || down) && i > 0 {
                    row.scroll_to_me(None);
                }
                if row.clicked() || (enter && selected) {
                    picked = Some(action);
                }
            }
            if let Some(note) = self.plus_files.as_ref().and_then(|files| files.note()) {
                controls::say_label(&ui.weak(note), ui, note);
            }
            ui.separator();
        }

        ui.horizontal(|ui| {
            for (column, item) in items.iter().enumerate() {
                let keys = item.command.and_then(|command| {
                    shortcuts::keys(ui.ctx(), &self.settings.shortcuts, command)
                });
                let tip = match keys {
                    Some(keys) => format!("{}  {keys}", item.label),
                    None => item.label.to_owned(),
                };
                #[cfg(target_os = "macos")]
                let tip = if item.id == "terminal"
                    && let Some(app) =
                        super::terminal_app::name(&self.settings.terminal_application)
                {
                    format!("{tip} · {app}")
                } else {
                    tip
                };
                let button = controls::icon_button_tip(ui, item.icon, item.label, &tip);
                let active = state.row == 1 && state.column == column;
                if button.clicked() || (active && (enter || space)) {
                    picked = Some(Action::Item(item.id));
                }
                if active {
                    said = Some((item.label.to_owned(), column, items.len() + 1));
                    button.highlight();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let customize = controls::small_icon_button(ui, Icon::Ellipsis, "Customize");
                let active = state.row == 1 && state.column == items.len();
                if customize.clicked() || (active && (enter || space)) {
                    state.customizing = !state.customizing;
                }
                if active {
                    said = Some(("Customize".to_owned(), items.len(), items.len() + 1));
                    customize.highlight();
                }
            });
        });
        if state.customizing {
            self.plus_customize(ui);
        }
        ui.separator();
        let ink = ui.visuals().widgets.inactive.fg_stroke.color;
        let below = self.agents.len() + 3;
        for (at, agent) in self.agents.iter().enumerate() {
            let mark = icons::agent_widget(agent.id, 14., ink)
                .unwrap_or_else(|| icons::widget(Icon::Terminal, 14., ink));
            let active = state.row == at + 2;
            if active {
                said = Some((agent.id.to_owned(), at, below));
            }
            let row = egui::Button::image_and_text(mark, agent.id).selected(active);
            let command = Command::NewAgentTab(agent.id);
            let button = shortcuts::menu_row(ui, row, agent.id, command, true);
            if active && (up || down) {
                button.scroll_to_me(None);
            }
            if button.clicked() || (active && enter) {
                match crate::agent_argv(agent, &self.settings, None) {
                    Ok(argv) => picked = Some(Action::Launch(argv)),
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
        }
        for (offset, (icon, label, id)) in [
            (Icon::Search, "Select agent…", "picker"),
            (Icon::Settings, "Agent settings", "settings"),
            (Icon::History, "Session history…", "history"),
        ]
        .into_iter()
        .enumerate()
        {
            if offset == 2 {
                ui.separator();
            }
            let button = controls::menu_item(ui, icon, label);
            let active = state.row == self.agents.len() + 2 + offset;
            if button.clicked() || (active && enter) {
                picked = Some(Action::Item(id));
            }
            if active {
                if up || down {
                    button.scroll_to_me(None);
                }
                said = Some((label.to_owned(), self.agents.len() + offset, below));
                button.highlight();
            }
        }
        if let Some((row, at, count)) = said {
            controls::say_row(ui, input, &row, at, count);
        }
        picked
    }

    fn search_entries(
        &mut self,
        ui: &Ui,
        workspace: &Path,
        query: &str,
        key: bool,
    ) -> Vec<(String, &'static str, Action)> {
        let items = self.plus_items(false);
        if self.plus_files.as_ref().map(|f| f.root.as_path()) != Some(workspace) {
            self.plus_files = Some(crate::search::FileList::start(
                ui.ctx(),
                workspace.to_owned(),
            ));
        }
        let files = self.plus_files.as_mut().unwrap();
        files.poll();
        let wanted = fold(query);
        let mut rows: Vec<(String, &str, Action)> = vec![];
        for agent in &self.agents {
            if agent.id.contains(&wanted)
                && let Ok(argv) = crate::agent_argv(agent, &self.settings, None)
            {
                rows.push((agent.id.to_owned(), "Launch agent", Action::Launch(argv)));
            }
        }
        if let Some(tabs) = self.benches.get(workspace) {
            let titles: Vec<_> = (0..tabs.list.len()).map(|at| tabs.title(at)).collect();
            let open = titles.iter().enumerate();
            let matching = open.filter(|(_, title)| fold(title).contains(&wanted));
            let mut shown: Vec<&String> = vec![];
            for (index, title) in matching {
                let file = matches!(tabs.list[index], Tab::File(_) | Tab::Image(_));
                // Three of five files of one name would pass for all of them.
                if shown.len() >= 3 && !(file && shown.contains(&title)) {
                    continue;
                }
                let alike = titles.iter().filter(|other| *other == title).count() > 1;
                shown.push(title);
                let row = match &tabs.list[index] {
                    // Files of one name are told apart by their folders.
                    Tab::File(path) | Tab::Image(path) if alike => path.display().to_string(),
                    _ => title.clone(),
                };
                rows.push((row, "Switch to tab", Action::Switch(tabs.list[index].key())));
            }
        }
        for item in items {
            if item.label.to_lowercase().contains(&wanted) {
                rows.push((item.label.to_owned(), "New tab", Action::Item(item.id)));
            }
        }
        // Do not let Enter initiate a web search while a local file can
        // still outrank that search. Existing and explicitly selected tabs win.
        let (found, _) = files.find(ui.ctx(), Finder::CreateMenu, query, 5, key);
        if found.is_none() && !(query.starts_with("https://") || query.starts_with("http://")) {
            return rows;
        }
        for path in found.iter().flat_map(|found| &found.paths) {
            let name = path.display().to_string();
            rows.push((name, "Open file", Action::Open(path.clone())));
        }
        // A URL or a search from the + menu opens a new browser page.
        let spaced = query.contains(char::is_whitespace);
        let address = query.contains("://")
            || query.starts_with("www.")
            || query.starts_with("localhost")
            || (!spaced && query.contains('.') && !found.is_some_and(|found| found.extension));
        if address {
            rows.push((query.to_owned(), "Open URL", Action::Url(query.to_owned())));
        } else {
            let engine = &self.settings.search_engine;
            let name = crate::browser::ENGINES
                .iter()
                .find(|(key, _)| key == engine)
                .map_or("Google", |(_, name)| *name);
            let url = crate::browser::search_address(query, engine);
            rows.push((
                format!("Search {name} for “{query}”"),
                "Open page",
                Action::Url(url.into()),
            ));
        }
        // A file name that is not there yet can be made.
        let named = Path::new(query);
        if !spaced
            && !query.contains("://")
            && named.extension().is_some()
            && named
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            && !crate::watch::known(
                ui.ctx(),
                workspace,
                "path",
                workspace.join(named),
                Path::exists,
            )
        {
            let label = format!("Create file {query}");
            rows.push((label, "Create file", Action::Create(named.to_owned())));
        }
        rows
    }

    fn run_create_action(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        second: bool,
        action: Action,
    ) {
        let reveal = match action {
            Action::Item("terminal") => {
                self.new_terminal_in_group(ctx, workspace.to_owned(), second);
                return;
            }
            Action::Item("browser") => {
                let tabs = self.benches.entry(workspace.to_owned()).or_default();
                tabs.new_browser(&self.settings.browser_home_page)
            }
            Action::Item("chat") => Tab::new_chat(),
            Action::Item("changes") => Tab::Changes,
            Action::Item("markdown-new") => {
                self.new_markdown_in_group(workspace, second);
                return;
            }
            Action::Item("markdown-open") => {
                crate::picker::markdown(ctx, workspace, second);
                return;
            }
            Action::Item("settings") => {
                self.open_settings(ctx, Some(crate::settings::Pane::Agents));
                return;
            }
            Action::Item("picker") => {
                self.open_agent_launch_in_group(workspace.to_owned(), second);
                return;
            }
            Action::Item("history") => {
                self.history_open = Some((workspace.to_owned(), second));
                return;
            }
            Action::Item(_) => return,
            Action::Launch(argv) => {
                self.start_session_in_group(ctx, workspace.to_owned(), argv, second);
                return;
            }
            Action::Switch(key) => {
                if let Some(tabs) = self.benches.get_mut(workspace)
                    && let Some(index) = tabs.index_of(&key)
                {
                    tabs.focus(index);
                    if let Some(Tab::File(path)) = self.front_tab() {
                        self.focus_opened_file(ctx, workspace, path);
                    } else {
                        self.selected_chat_input(
                            ctx,
                            Some(popup_id(workspace, second).with("query")),
                        );
                    }
                }
                return;
            }
            Action::Open(path) => {
                self.next = Some(Navigation::FileInGroup {
                    workspace: workspace.to_owned(),
                    path,
                    second,
                });
                return;
            }
            Action::Url(url) => {
                let tabs = self.benches.entry(workspace.to_owned()).or_default();
                match tabs
                    .browser_pages
                    .create(&url, &self.settings.search_engine, ctx)
                {
                    Ok(id) => Tab::BrowserPage(id),
                    Err(e) => {
                        self.error = Some(e.to_string());
                        return;
                    }
                }
            }
            Action::Create(path) => {
                self.prompt = Some(crate::sidebar::Prompt::Create {
                    workspace: workspace.to_owned(),
                    second: Some(second),
                    directory: path.parent().map(Path::to_owned).unwrap_or_default(),
                    folder: false,
                    name: path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                });
                return;
            }
        };
        self.benches
            .entry(workspace.to_owned())
            .or_default()
            .reveal_in_group(reveal, second);
        ctx.request_repaint();
    }
}
