//! The workbench column: the tab strip and the pane of the tab in front.

use crate::controls;
use crate::icons::{self, Icon};
use crate::navigation::Navigation;
use crate::split::{Action, Split};
use crate::terminal::Terminal;
use crate::theme::{self, HEADER_HEIGHT};
use crate::{Desktop, Launch, Pane};
use eframe::egui::{
    self, Align, Color32, Frame, Label, Layout, Margin, Rect, RichText, Sense, Ui, WidgetInfo,
    WidgetType, pos2, vec2,
};
use ruca_sessions::Uuid;
use ruca_terminal::agents::installed;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

struct Tab<'a> {
    icon: Icon,
    title: &'a str,
    tooltip: Option<String>,
    active: bool,
    /// What the close button does, for its tooltip. The tools of a workspace have none and stay.
    close: Option<&'a str>,
    dirty: bool,
    /// Scroll the strip to this tab: it just came to the front.
    reveal: bool,
}

#[derive(PartialEq)]
enum TabEvent {
    None,
    Select,
    Close,
}

fn tab(ui: &mut Ui, tab: &Tab) -> TabEvent {
    let p = theme::palette(ui.ctx());
    // Placeholder ink: the state color is chosen after the hit test.
    let title = controls::truncated(
        ui,
        tab.title,
        theme::sans(13.0),
        Color32::PLACEHOLDER,
        200.0,
    );
    let width = 12.0 + 14.0 + 7.0 + title.size().x + if tab.close.is_some() { 28.0 } else { 14.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(width, HEADER_HEIGHT), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, true, tab.active, tab.title)
    });
    let close_rect =
        Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(18.0, 18.0));
    // Added after the tab so it sits on top and takes its own clicks.
    let close = tab.close.map(|hint| {
        ui.interact(close_rect, response.id.with("close"), Sense::click())
            .on_hover_text(hint)
    });
    let over_tab = response.contains_pointer() || close.as_ref().is_some_and(|c| c.hovered());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let fill = if tab.active {
            p.tab_active
        } else if over_tab {
            p.hover(p.tab_inactive)
        } else {
            p.tab_inactive
        };
        painter.rect_filled(rect, 0, fill);
        painter.vline(rect.right() - 0.5, rect.y_range(), p.hairline());
        let ink = if tab.active || over_tab {
            p.foreground
        } else {
            p.muted_foreground
        };
        icons::paint(
            painter,
            Rect::from_center_size(pos2(rect.left() + 19.0, rect.center().y), vec2(14.0, 14.0)),
            tab.icon,
            if tab.active {
                p.foreground
            } else {
                p.muted_foreground
            },
        );
        let size = title.size();
        painter.galley(
            pos2(rect.left() + 33.0, rect.center().y - size.y / 2.0),
            title,
            ink,
        );
        if let Some(close) = &close {
            if close.hovered() {
                painter.rect_filled(close_rect, 4, p.wash(0.12));
            }
            // An unsaved tab shows its dot until the pointer reaches for the close button.
            if tab.dirty && !close.hovered() {
                painter.circle_filled(close_rect.center(), 3.5, p.foreground);
            } else if tab.active || over_tab {
                icons::paint(
                    painter,
                    Rect::from_center_size(close_rect.center(), vec2(12.0, 12.0)),
                    Icon::Close,
                    if close.hovered() {
                        p.foreground
                    } else {
                        p.muted_foreground
                    },
                );
            }
        }
    }
    let closed = close.is_some_and(|c| {
        c.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Close tab"));
        c.clicked()
    }) || (tab.close.is_some() && response.middle_clicked());
    let selected = response.clicked();
    if tab.reveal {
        response.scroll_to_me(None);
    }
    if let Some(tooltip) = &tab.tooltip {
        response.on_hover_text(tooltip);
    }
    if closed {
        TabEvent::Close
    } else if selected {
        TabEvent::Select
    } else {
        TabEvent::None
    }
}

impl Desktop {
    /// Falls back to the terminal when the pane in front has nothing left to show.
    fn settle_pane(&mut self) {
        let no_documents = self
            .explorer
            .as_ref()
            .is_none_or(|e| e.documents.is_empty());
        if (self.pane == Pane::File && no_documents)
            || (self.pane == Pane::Changes && !self.is_git())
        {
            self.pane = Pane::Terminal;
        }
    }

    pub(crate) fn workbench(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        self.finish_session_start();
        self.shortcuts(ctx);
        self.settle_pane();
        egui::TopBottomPanel::top("tab-strip")
            .frame(controls::surface(p.card))
            .exact_height(HEADER_HEIGHT)
            .show(ctx, |ui| self.tab_strip(ui));
        if self.form.is_none()
            && let Some(error) = self.error.clone()
        {
            egui::TopBottomPanel::bottom("error")
                .frame(
                    Frame::new()
                        .fill(theme::mix(p.destructive, 0.1, p.card))
                        .inner_margin(Margin::symmetric(12, 6)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if controls::small_icon_button(ui, Icon::Close, "Dismiss").clicked() {
                            self.error = None;
                        }
                        ui.add(
                            Label::new(RichText::new(error).size(13.0).color(p.destructive)).wrap(),
                        );
                    });
                });
        }
        let fill = match self.pane {
            Pane::File | Pane::Changes if self.workspace.is_some() => p.editor_surface,
            _ => p.background,
        };
        egui::CentralPanel::default()
            .frame(controls::surface(fill))
            .show(ctx, |ui| self.contents(ui));
    }

    fn tab_strip(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !self.right_sidebar_open && self.workspace.is_some() {
                ui.add_space(6.0);
                if controls::icon_button(ui, Icon::PanelRight, "Show files and changes").clicked() {
                    self.right_sidebar_open = true;
                }
                ui.add_space(6.0);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                if !self.sidebar_open {
                    ui.add_space(8.0);
                    if controls::icon_button(ui, Icon::PanelLeft, "Show projects").clicked() {
                        self.sidebar_open = true;
                    }
                    ui.add_space(8.0);
                    let p = theme::palette(ui.ctx());
                    let edge = ui.cursor().min.x - 0.5;
                    ui.painter()
                        .vline(edge, ui.max_rect().y_range(), p.hairline());
                }
                if self.workspace.is_none() {
                    return;
                }
                egui::ScrollArea::horizontal()
                    .id_salt("tabs")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        // A fixed-height row: `horizontal` would center tabs on a shorter one.
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), HEADER_HEIGHT),
                            Layout::left_to_right(Align::Min),
                            |ui| self.tabs(ui),
                        );
                    });
            });
        });
    }

    fn tabs(&mut self, ui: &mut Ui) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let terminals = self.terminals.entry(workspace).or_default();
        let front = (
            self.pane,
            match self.pane {
                Pane::Terminal => terminals.front,
                _ => self.explorer.as_ref().map_or(0, |e| e.active),
            },
        );
        // A file opened from a sidebar may land on a tab scrolled out of the strip.
        let reveal = self.front_tab != Some(front);
        self.front_tab = Some(front);

        let in_front = |index: usize| self.pane == Pane::Terminal && terminals.front == index;
        let mut select = None;
        let mut close = None;
        for (i, split) in terminals.tabs.iter().enumerate() {
            let event = tab(
                ui,
                &Tab {
                    icon: Icon::Terminal,
                    title: &split.title(),
                    tooltip: None,
                    active: in_front(i),
                    close: Some("Close tab and stop its sessions"),
                    dirty: false,
                    reveal: reveal && in_front(i),
                },
            );
            match event {
                TabEvent::Select => select = Some(i),
                TabEvent::Close => close = Some(i),
                TabEvent::None => {}
            }
        }
        // The page that starts a session is a tab while it is in front, and a button otherwise.
        let page = terminals.tabs.len();
        if terminals.tabs.is_empty() || in_front(page) {
            let event = tab(
                ui,
                &Tab {
                    icon: Icon::Plus,
                    title: "New session",
                    tooltip: None,
                    active: in_front(page),
                    close: None,
                    dirty: false,
                    reveal: reveal && in_front(page),
                },
            );
            if event == TabEvent::Select {
                select = Some(page);
            }
        } else {
            let (rect, _) = ui.allocate_exact_size(vec2(36.0, HEADER_HEIGHT), Sense::hover());
            let mut button = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            if controls::icon_button(&mut button, Icon::Plus, "New session").clicked() {
                select = Some(page);
            }
            let p = theme::palette(ui.ctx());
            ui.painter()
                .vline(rect.right() - 0.5, rect.y_range(), p.hairline());
        }
        if let Some(i) = close {
            for terminal in terminals.tabs.remove(i).leaves() {
                if !terminal.ended
                    && let Err(e) = terminal.stop()
                {
                    self.error = Some(e.to_string());
                }
            }
            if terminals.front > i || terminals.front == terminals.tabs.len() {
                terminals.front = terminals.front.saturating_sub(1);
            }
            self.history.refresh();
        }
        if let Some(i) = select {
            terminals.front = i;
            self.pane = Pane::Terminal;
        }

        let mut tools = vec![
            (Pane::Chat, Icon::Chat, "Chat"),
            (Pane::Browser, Icon::Globe, "Browser"),
        ];
        if self.is_git() {
            tools.push((Pane::Changes, Icon::Diff, "Changes"));
        }
        for (pane, icon, title) in tools {
            let event = tab(
                ui,
                &Tab {
                    icon,
                    title,
                    tooltip: None,
                    active: self.pane == pane,
                    close: None,
                    dirty: false,
                    reveal: reveal && self.pane == pane,
                },
            );
            if event == TabEvent::Select {
                self.pane = pane;
            }
        }
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        let mut close = None;
        for (i, document) in explorer.documents.iter().enumerate() {
            let name = document
                .path
                .file_name()
                .unwrap_or(document.path.as_os_str())
                .to_string_lossy();
            let active = self.pane == Pane::File && explorer.active == i;
            let event = tab(
                ui,
                &Tab {
                    icon: Icon::File,
                    title: &name,
                    tooltip: Some(document.path.display().to_string()),
                    active,
                    close: Some("Close tab"),
                    dirty: document.dirty(),
                    reveal: reveal && active,
                },
            );
            match event {
                TabEvent::Select => {
                    explorer.active = i;
                    self.pane = Pane::File;
                }
                TabEvent::Close => close = Some(i),
                TabEvent::None => {}
            }
        }
        if let Some(i) = close {
            // Closing goes through navigation so unsaved edits are offered first.
            explorer.active = i;
            self.pane = Pane::File;
            self.next = Some(Navigation::CloseTab);
        }
    }

    fn contents(&mut self, ui: &mut Ui) {
        let Some(path) = self.workspace.clone() else {
            ui.add_space((ui.available_height() * 0.3).max(24.0));
            ui.vertical_centered(|ui| {
                if self.project.is_none() {
                    ui.label(RichText::new("Add a project to open a workspace.").weak());
                    ui.add_space(8.0);
                    if controls::primary_button(ui, true, "Add project").clicked() {
                        self.open_project_form();
                    }
                } else {
                    ui.label(RichText::new("No workspace is open in this project.").weak());
                }
            });
            return;
        };
        match self.pane {
            Pane::Chat => {
                self.chat_panes
                    .entry(path.clone())
                    .or_default()
                    .show(ui, &self.sessions, &path)
            }
            Pane::File => self.editor(ui),
            Pane::Browser => self.browser.show(ui),
            Pane::Changes => self.review.show(ui, &path),
            Pane::Terminal => self.terminal_pane(ui, path),
        }
    }

    fn editor(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        let Some(doc) = explorer.documents.get_mut(explorer.active) else {
            return;
        };
        let mut save = false;
        let title = controls::toolbar(ui, p.card, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                save = controls::primary_button(ui, doc.dirty(), "Save").clicked();
                if controls::ghost_button(ui, true, "Reload").clicked() {
                    self.next = Some(Navigation::Reload);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let path = ui.add(
                        Label::new(
                            RichText::new(doc.path.display().to_string())
                                .font(theme::mono(12.0))
                                .color(p.muted_foreground),
                        )
                        .truncate(),
                    );
                    if doc.dirty() {
                        ui.add(
                            Label::new(RichText::new("Unsaved").size(12.0).color(p.foreground))
                                .selectable(false),
                        );
                    }
                    path.id
                })
                .inner
            })
            .inner
        });
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
        let rows = ((ui.available_height() - 20.0) / row_height).max(16.0) as usize;
        egui::ScrollArea::both()
            .id_salt((&self.workspace, &doc.path))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut doc.text)
                        .id_salt((&self.workspace, &doc.path))
                        .code_editor()
                        .frame(false)
                        .margin(Margin::symmetric(12, 8))
                        .desired_width(f32::INFINITY)
                        .desired_rows(rows),
                )
                .labelled_by(title);
            });
        save |= ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
        if save {
            self.save_file();
        }
    }

    /// Starts a session on a worker thread; one start runs at a time.
    pub(crate) fn start_session(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        argv: Vec<OsString>,
        beside: Option<(Uuid, bool)>,
    ) {
        if self.session_start.is_some() {
            return;
        }
        let (tx, result) = mpsc::channel();
        self.session_start = Some(Launch {
            workspace: workspace.clone(),
            beside,
            result,
        });
        let ctx = ctx.clone();
        let sessions = self.sessions.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Terminal::open(&sessions, &workspace, &argv));
            ctx.request_repaint();
        });
    }

    /// Places a started session beside the pane it was split from, or in a new tab.
    fn finish_session_start(&mut self) {
        let Some(launch) = &self.session_start else {
            return;
        };
        let result = match launch.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(io::Error::other("Session launcher ended unexpectedly"))
            }
            Err(mpsc::TryRecvError::Empty) => return,
        };
        let launch = self.session_start.take().unwrap();
        let mut terminal = match result {
            Ok(terminal) => Some(terminal),
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        };
        let terminals = self.terminals.entry(launch.workspace).or_default();
        if let Some((pane, down)) = launch.beside
            && let Some(i) = terminals
                .tabs
                .iter()
                .position(|tab| tab.leaves().iter().any(|t| t.id() == pane))
        {
            let (tab, rest) = terminals.tabs.remove(i).insert(
                &|t: &Terminal| t.id() == pane,
                down,
                terminal.take().unwrap(),
            );
            terminals.tabs.insert(i, tab);
            terminal = rest;
        }
        // No pane to split, or it closed while the session started: the session gets a tab.
        if let Some(terminal) = terminal {
            terminals.tabs.push(Split::Leaf(terminal));
            terminals.front = terminals.tabs.len() - 1;
        }
        self.error = None;
        self.history.refresh();
    }

    /// Stops one pane of the terminal tab in front; the tab goes with its last pane.
    fn close_pane(&mut self, workspace: &Path, pane: Uuid) {
        let Some(terminals) = self.terminals.get_mut(workspace) else {
            return;
        };
        if terminals.front >= terminals.tabs.len() {
            return;
        }
        let (rest, removed) = terminals
            .tabs
            .remove(terminals.front)
            .remove(&|t: &Terminal| t.id() == pane);
        match rest {
            Some(rest) => terminals.tabs.insert(terminals.front, rest),
            None => terminals.front = terminals.front.min(terminals.tabs.len().saturating_sub(1)),
        }
        if let Some(terminal) = removed
            && !terminal.ended
            && let Err(e) = terminal.stop()
        {
            self.error = Some(e.to_string());
        }
        self.history.refresh();
    }

    /// Tab and pane shortcuts, with the bindings Orca ships.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        if self.form.is_some() {
            return;
        }
        let (right, down) = if cfg!(target_os = "macos") {
            (Modifiers::COMMAND, Modifiers::COMMAND | Modifiers::SHIFT)
        } else {
            // Ctrl+D is end-of-input in a shell.
            (
                Modifiers::COMMAND | Modifiers::SHIFT,
                Modifiers::ALT | Modifiers::SHIFT,
            )
        };
        // Shift is ignored by a pattern without it, so the narrower binding is read first.
        let (down, right, new, close) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&KeyboardShortcut::new(down, Key::D)),
                i.consume_shortcut(&KeyboardShortcut::new(right, Key::D)),
                i.consume_key(Modifiers::COMMAND, Key::T),
                i.consume_key(Modifiers::COMMAND, Key::W),
            )
        });
        let terminals = self.terminals.entry(workspace.clone()).or_default();
        let pane = (self.pane == Pane::Terminal)
            .then(|| terminals.tabs.get(terminals.front))
            .flatten()
            .map(Split::focused);
        if new {
            terminals.front = terminals.tabs.len();
            self.pane = Pane::Terminal;
        }
        if close {
            match pane {
                Some(pane) => self.close_pane(&workspace, pane),
                None if self.pane == Pane::File => self.next = Some(Navigation::CloseTab),
                None => {}
            }
        } else if let Some(pane) = pane
            && (down || right)
        {
            self.start_session(ctx, workspace, vec![], Some((pane, down)));
        }
    }

    fn terminal_pane(&mut self, ui: &mut Ui, path: PathBuf) {
        let terminals = self.terminals.entry(path.clone()).or_default();
        if let Some(split) = terminals.tabs.get_mut(terminals.front) {
            match split.show(ui) {
                Some((pane, Action::Split { down })) => {
                    self.start_session(ui.ctx(), path, vec![], Some((pane, down)));
                }
                Some((pane, Action::Stop)) => self.close_pane(&path, pane),
                None => {}
            }
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("sessions")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new().inner_margin(24).show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(720.0));
                    ui.heading("Start a session");
                    ui.label(
                        RichText::new("Run a shell or an installed agent in this workspace.")
                            .size(13.0)
                            .weak(),
                    );
                    ui.add_space(8.0);
                    if self.session_start.is_some() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Starting session…");
                        });
                    } else {
                        self.terminal_launcher(ui, path.clone());
                    }
                    match self.history.show(ui, &self.sessions, &path) {
                        Ok(Some(id)) => self.attach_session(path, id),
                        Ok(None) => {}
                        Err(e) => self.error = Some(e.to_string()),
                    }
                });
            });
    }

    /// Brings the tab that shows the session to the front, or attaches it in a new tab.
    fn attach_session(&mut self, workspace: PathBuf, id: Uuid) {
        let terminals = self.terminals.entry(workspace).or_default();
        let open = terminals
            .tabs
            .iter()
            .position(|tab| tab.leaves().iter().any(|t| t.id() == id));
        if let Some(i) = open {
            terminals.front = i;
            return;
        }
        let attached = self.sessions.open(id).and_then(Terminal::attach);
        match attached {
            Ok(terminal) => {
                terminals.tabs.push(Split::Leaf(terminal));
                terminals.front = terminals.tabs.len() - 1;
                self.error = None;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn terminal_launcher(&mut self, ui: &mut Ui, path: PathBuf) {
        let mut launch = None;
        ui.horizontal_wrapped(|ui| {
            if controls::primary_button(ui, true, "Shell").clicked() {
                launch = Some(vec![]);
            }
            for agent in &self.agents {
                if ui
                    .button(agent.id)
                    .on_hover_text(agent.executable.display().to_string())
                    .clicked()
                {
                    launch = Some(agent.command());
                }
            }
            if controls::ghost_button(ui, true, "Refresh programs").clicked() {
                self.agents = installed();
            }
        });
        if let Some(argv) = launch {
            self.start_session(ui.ctx(), path, argv, None);
        }
    }
}
