//! The workbench column: the tab strip and the pane of the tab in front.

use crate::Page;
use crate::controls;
use crate::find::{self, Step};
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::navigation::Navigation;
use crate::right_sidebar::Activity;
use crate::shortcuts::{self, Command};
use crate::split::Action;
use crate::tabs::Tab;
use crate::terminal::{Link, Terminal};
use crate::theme::{self, HEADER_HEIGHT};
use crate::{Desktop, Form, Launch};
use eframe::egui::{
    self, Align, Color32, Frame, Label, Layout, Margin, Rect, RichText, Sense, Stroke, Ui,
    WidgetInfo, WidgetType, emath::easing, pos2, vec2,
};
use ruca_sessions::Uuid;
use ruca_terminal::agents::installed;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The largest file the editor colors.
const HIGHLIGHT_LIMIT: usize = 256 * 1024;

/// Whether the path names a picture the window can show instead of opening it as text.
pub(crate) fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        ["png", "jpg", "jpeg", "bmp", "ico", "tif", "tiff", "svg"]
            .iter()
            .any(|known| e.eq_ignore_ascii_case(known))
    })
}

/// What a row of the empty workbench's landing starts.
enum Landing {
    /// The agent at this place among those offered.
    Agent(usize),
    Chat,
    Terminal,
    Browser,
    Markdown,
    File(PathBuf),
}

/// What a row of the + menu's search does.
enum PlusAction {
    Launch(Vec<std::ffi::OsString>),
    /// The open tab at this place.
    Switch(usize),
    Open(PathBuf),
    Url(String),
    /// A file of the workspace to make, by its path in it.
    Create(PathBuf),
}

/// An item of the + menu's row: its id in the settings, name, icon and command.
#[derive(Clone, Copy)]
struct PlusItem {
    id: &'static str,
    label: &'static str,
    icon: Icon,
    command: Option<Command>,
}

/// The + menu's row in Orca's order.
const PLUS_ITEMS: [PlusItem; 6] = [
    PlusItem {
        id: "terminal",
        label: "New Terminal",
        icon: Icon::Terminal,
        command: Some(Command::NewTerminal),
    },
    PlusItem {
        id: "browser",
        label: "New Browser Tab",
        icon: Icon::Globe,
        command: Some(Command::NewBrowser),
    },
    PlusItem {
        id: "markdown-new",
        label: "New Markdown",
        icon: Icon::FilePlus,
        command: None,
    },
    PlusItem {
        id: "markdown-open",
        label: "Open Markdown...",
        icon: Icon::FileText,
        command: None,
    },
    PlusItem {
        id: "chat",
        label: "Chat",
        icon: Icon::Chat,
        command: None,
    },
    PlusItem {
        id: "changes",
        label: "Changes",
        icon: Icon::Diff,
        command: None,
    },
];

/// The confirmation Orca asks before a pinned tab closes, by the key Don't ask again keeps.
pub(crate) const CLOSE_PINNED_KEY: &str = "close-pinned-tab";
/// Orca's Stop the running command?, by the key its Don't ask again is kept under.
const CLOSE_BUSY_KEY: &str = "close-busy-terminal";

/// Orca's Tab Color swatches by name, none first.
const TAB_COLORS: [(&str, Option<&str>); 10] = [
    ("None", None),
    ("Blue", Some("#3b82f6")),
    ("Purple", Some("#a855f7")),
    ("Pink", Some("#ec4899")),
    ("Red", Some("#ef4444")),
    ("Orange", Some("#f97316")),
    ("Yellow", Some("#eab308")),
    ("Green", Some("#22c55e")),
    ("Teal", Some("#14b8a6")),
    ("Gray", Some("#9ca3af")),
];

/// Orca's overflowing strip: chevrons at the ends with more tabs past them, a thumb along
/// the bottom for the part in view, and a scroll toward an end a dragged tab nears.
fn strip_overflow(ui: &mut Ui, strip: egui::scroll_area::ScrollAreaOutput<()>) {
    let view = strip.inner_rect;
    let width = strip.content_size.x;
    let room = width - view.width();
    if room <= 1.0 {
        return;
    }
    let mut state = strip.state;
    let offset = state.offset.x;
    let mut wanted = offset;
    let p = theme::palette(ui.ctx());
    let step = view.width() * 0.6;
    let ends = [
        (
            offset > 0.5,
            view.left() + 12.0,
            Icon::ChevronLeft,
            "Scroll tabs left",
            -step,
        ),
        (
            offset < room - 0.5,
            view.right() - 12.0,
            Icon::ChevronRight,
            "Scroll tabs right",
            step,
        ),
    ];
    // Orca hides the chevrons on a strip narrower than 260.
    for (shown, x, icon, label, by) in ends {
        if !shown || view.width() < 260.0 {
            continue;
        }
        let at = Rect::from_center_size(pos2(x, view.center().y), vec2(22.0, 22.0));
        ui.painter().rect_filled(at, 4, p.frame());
        let button = ui.put(at, |ui: &mut Ui| {
            controls::small_icon_button(ui, icon, label)
        });
        if button.clicked() {
            wanted += by;
        }
    }
    // A tab dragged near an end keeps the strip moving that way.
    if ui.ctx().dragged_id().is_some()
        && let Some(pointer) = ui.ctx().pointer_latest_pos()
        && view.y_range().contains(pointer.y)
    {
        if pointer.x < view.left() + 32.0 {
            wanted -= 8.0;
        } else if pointer.x > view.right() - 32.0 {
            wanted += 8.0;
        }
        ui.ctx().request_repaint();
    }
    let thumb_width = view.width() * view.width() / width;
    let left = view.left() + (view.width() - thumb_width) * (offset / room);
    let thumb = Rect::from_min_size(pos2(left, view.bottom() - 2.0), vec2(thumb_width, 2.0));
    ui.painter().rect_filled(thumb, 1, p.wash(0.25));
    let wanted = wanted.clamp(0.0, room);
    if wanted != offset {
        state.offset.x = wanted;
        state.store(ui.ctx(), strip.id);
    }
}

/// The command a custom shell starts with: the program, found as a path or on the PATH,
/// then its arguments split at spaces; or Orca's Shell not found.
fn shell_argv(shell: &str, arguments: &str) -> Result<Vec<OsString>, String> {
    let path = Path::new(shell);
    let found = if path.is_absolute() {
        path.is_file().then(|| path.to_owned())
    } else {
        let search = ruca_workspace::diagnostics::search_path().unwrap_or_default();
        ruca_workspace::diagnostics::locate(shell, &search)
    };
    let Some(program) = found else {
        return Err(format!("Shell not found: {shell}"));
    };
    let mut argv = vec![program.into_os_string()];
    argv.extend(arguments.split_whitespace().map(OsString::from));
    Ok(argv)
}

/// Orca's warning on the empty main area that a tool it needs is missing; says whether it
/// was dismissed.
fn missing_tool(ui: &mut Ui, title: &str, body: &str, install: &str, url: &str) -> bool {
    let p = theme::palette(ui.ctx());
    let mut dismissed = false;
    ui.add_space(20.0);
    egui::Frame::new()
        .stroke((1.0, theme::mix(p.status_warning, 0.5, p.background)))
        .corner_radius(8)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_max_width(420.0);
            ui.label(RichText::new(title).strong());
            ui.label(RichText::new(body).size(12.5).weak());
            ui.horizontal(|ui| {
                if ui.button(install).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
                dismissed = ui.button("Dismiss").clicked();
            });
        });
    dismissed
}

/// A terminal tab with one pane, whose pane closing closes the tab.
fn single(tab: Option<&Tab>) -> bool {
    matches!(tab, Some(Tab::Terminal(split)) if split.leaves().len() == 1)
}

/// A `#rrggbb` color.
fn parse_hex(hex: &str) -> Option<Color32> {
    let digits = hex.strip_prefix('#').filter(|d| d.len() == 6)?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    Some(Color32::from_rgb(
        (value >> 16) as u8,
        (value >> 8) as u8,
        value as u8,
    ))
}

struct TabButton<'a> {
    icon: Icon,
    /// The agent a terminal tab runs, drawn by its mark in place of the icon.
    agent: Option<&'static str>,
    /// Pinned with Orca's Pin Tab: a pin stands where the close button shows on hover.
    pinned: bool,
    /// Orca's Tab Color, a dot after the title.
    color: Option<Color32>,
    /// Orca's preview tab, in italics until it is kept.
    preview: bool,
    /// OSC 9;4 progress of the tab's sessions: state and percent.
    progress: Option<(u8, u8)>,
    /// A file tab whose file is gone, struck through.
    missing: bool,
    title: &'a str,
    /// What the hover card says under the title: the tab's state.
    tooltip: Option<String>,
    /// The hover card's program row: a terminal's command, or a file's path.
    program: Option<String>,
    active: bool,
    /// The selected tab of a group that does not have the keyboard: a softer pill.
    unfocused: bool,
    /// The widest the strip lets a tab be while its tabs do not all fit.
    cap: f32,
    /// What the close button does, for its tooltip. The tools of a workspace have none and stay.
    close: Option<&'a str>,
    dirty: bool,
    /// A program is at work in the tab's sessions.
    working: bool,
    /// A session of the tab holds output nobody has looked at.
    unseen: bool,
    /// A session rang the bell and waits to be used: Orca's Needs attention.
    rung: bool,
    /// Scroll the strip to this tab: it just came to the front.
    reveal: bool,
}

#[derive(PartialEq)]
enum TabEvent {
    None,
    Select,
    Close,
}

/// One of Orca's E′ pill tabs: 26 points tall in the 36-point strip, as wide as its title
/// between 88 and 220, filled only while selected or under the pointer.
/// The widest a strip's tabs may be so that `wanted` widths fit in `room`: Orca's pills
/// shrink evenly from the widest, down to 88, before the strip scrolls.
fn tab_cap(mut wanted: Vec<f32>, room: f32) -> f32 {
    wanted.sort_by(f32::total_cmp);
    let mut left = room;
    for (at, width) in wanted.iter().enumerate() {
        let rest = (wanted.len() - at) as f32;
        if width * rest > left {
            return (left / rest).max(88.0);
        }
        left -= width;
    }
    220.0
}

fn tab_button(ui: &mut Ui, tab: &TabButton) -> (TabEvent, egui::Response, f32) {
    let p = theme::palette(ui.ctx());
    // Something to say before the tab's own icon: a bell for what waits, a ring for work.
    let waiting = tab.rung || tab.unseen;
    let lead = waiting || tab.working;
    // 8 in, the icon and 4, the title, 4, then the color dot and the close button, 8 out.
    let before = 24.0 + if lead { 16.0 } else { 0.0 };
    let after = 4.0 + if tab.color.is_some() { 14.0 } else { 0.0 } + 24.0;
    let wanted = controls::truncated(
        ui,
        tab.title,
        theme::sans(12.0),
        Color32::PLACEHOLDER,
        f32::INFINITY,
    );
    let natural = (wanted.size().x + before + after).clamp(88.0, 220.0);
    let width = natural.min(tab.cap.max(88.0));
    // Placeholder ink: the state color is chosen after the hit test.
    let mut job = egui::text::LayoutJob::single_section(
        tab.title.to_owned(),
        egui::TextFormat {
            font_id: theme::sans(12.0),
            color: Color32::PLACEHOLDER,
            italics: tab.preview,
            strikethrough: if tab.missing {
                egui::Stroke::new(1.0_f32, p.muted_foreground)
            } else {
                egui::Stroke::NONE
            },
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: (width - before - after).max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let title = ui.fonts(|fonts| fonts.layout_job(job));
    // Dragging reorders the strip, so a tab senses drags as well as clicks.
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, HEADER_HEIGHT), Sense::click_and_drag());
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, true, tab.active, tab.title)
    });
    let pill = Rect::from_center_size(rect.center(), vec2(width, theme::PILL_HEIGHT));
    let close_rect =
        Rect::from_center_size(pos2(pill.right() - 16.0, pill.center().y), vec2(16.0, 16.0));
    // Added after the tab so it sits on top and takes its own clicks.
    let close = tab.close.map(|hint| {
        ui.interact(close_rect, response.id.with("close"), Sense::click())
            .on_hover_text(hint)
    });
    let over_tab = response.contains_pointer() || close.as_ref().is_some_and(|c| c.hovered());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let radius = theme::CARD_RADIUS;
        if tab.active {
            let fill = if tab.unfocused {
                p.pill_unfocused()
            } else {
                p.tab_active
            };
            painter.rect_filled(pill, radius, fill);
        } else if over_tab {
            painter.rect_filled(pill, radius, p.pill_hover());
        }
        if waiting {
            painter.rect_filled(pill, radius, icons::AMBER.gamma_multiply(0.1));
        }
        // Progress a program reports runs along the pill's foot: red while it fails, amber
        // while paused, a full faint bar when it gives no percent.
        if let Some((state, percent)) = tab.progress {
            let (color, share) = match state {
                2 => (p.destructive, f32::from(percent.max(1)) / 100.0),
                3 => (p.primary.gamma_multiply(0.5), 1.0),
                4 => (p.status_warning, f32::from(percent) / 100.0),
                _ => (p.primary, f32::from(percent) / 100.0),
            };
            let track = pill.shrink2(vec2(radius as f32, 0.0));
            let bar = Rect::from_min_size(
                pos2(track.left(), track.bottom() - 2.0),
                vec2(track.width() * share, 2.0),
            );
            painter.rect_filled(bar, 1, color);
        }
        let ink = if tab.active && tab.unfocused {
            p.foreground.gamma_multiply(0.82)
        } else if tab.active || over_tab {
            p.foreground
        } else {
            p.muted_foreground
        };
        let mut x = pill.left() + 8.0;
        let glyph = |x: f32| Rect::from_min_size(pos2(x, pill.center().y - 6.0), vec2(12.0, 12.0));
        if waiting {
            icons::paint(painter, glyph(x), Icon::Bell, icons::AMBER);
            x += 16.0;
        } else if tab.working {
            let time = ui.input(|i| i.time);
            icons::spinner(painter, glyph(x).center(), p.muted_foreground, time);
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
            x += 16.0;
        }
        let icon_ink = if tab.active {
            p.foreground
        } else {
            p.muted_foreground
        };
        match tab.agent {
            Some(agent) => icons::paint_agent(painter, glyph(x), agent, icon_ink),
            None => icons::paint(painter, glyph(x), tab.icon, icon_ink),
        }
        x += 16.0;
        let size = title.size();
        painter.galley(pos2(x, pill.center().y - size.y / 2.0), title, ink);
        if let Some(color) = tab.color {
            let dot = pos2(x + size.x + 8.0, pill.center().y);
            painter.circle_filled(dot, 4.0, color);
        }
        if let Some(close) = &close {
            if close.hovered() {
                painter.rect_filled(close_rect, theme::RADIUS, p.secondary);
            }
            // An unsaved tab shows its dot until the pointer reaches for the close button.
            if tab.dirty && !close.hovered() {
                painter.circle_filled(close_rect.center(), 3.5, p.foreground);
            } else if tab.pinned && !over_tab {
                icons::paint(
                    painter,
                    Rect::from_center_size(close_rect.center(), vec2(12.0, 12.0)),
                    Icon::Pin,
                    p.muted_foreground,
                );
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
        // Named after its tab: several close buttons sit in one strip.
        c.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, true, format!("Close {}", tab.title))
        });
        c.clicked()
    }) || (tab.close.is_some() && response.middle_clicked());
    let selected = response.clicked();
    if tab.reveal {
        response.scroll_to_me(None);
    }
    // Orca's tab hover card: the title, its state, then the program by its icon.
    let response = response.on_hover_ui(|ui| {
        ui.set_max_width(320.0);
        ui.label(RichText::new(tab.title).strong());
        if let Some(state) = &tab.tooltip {
            ui.label(RichText::new(state).size(12.0).weak());
        }
        if let Some(program) = &tab.program {
            ui.horizontal(|ui| {
                let (mark, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                let ink = ui.visuals().weak_text_color();
                match tab.agent {
                    Some(agent) => icons::paint_agent(ui.painter(), mark, agent, ink),
                    None => icons::paint(ui.painter(), mark, tab.icon, ink),
                }
                ui.label(RichText::new(program).size(12.0));
            });
        }
    });
    let event = if closed {
        TabEvent::Close
    } else if selected {
        TabEvent::Select
    } else {
        TabEvent::None
    };
    (event, response, natural)
}

/// Drops keyboard focus, so the next widget that asks for it gets it.
fn ui_focus_release(ctx: &egui::Context) {
    ctx.memory_mut(|memory| {
        if let Some(focused) = memory.focused() {
            memory.surrender_focus(focused);
        }
    });
}

impl Desktop {
    /// Keeps the tab list true to what is open: every document has a tab, tabs whose content is
    /// gone leave, and the editor follows the file tab in front.
    fn settle_tabs(&mut self) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let git = self.is_git();
        let tabs = self.benches.entry(workspace.clone()).or_default();
        let documents = self.explorer.as_ref().map_or(&[][..], |e| &e.documents);
        tabs.retain(|tab| match tab {
            Tab::File(path) => documents.iter().any(|d| &d.path == path),
            Tab::Changes => git,
            _ => true,
        });
        for document in documents {
            if !tabs
                .list
                .iter()
                .any(|t| matches!(t, Tab::File(p) if p == &document.path))
            {
                tabs.list.push(Tab::File(document.path.clone()));
            }
        }
        // The one editor follows the file tab in view: the front one, or else the one beside.
        let beside = tabs.beside().and_then(|side| tabs.list.get(side));
        let shown = [tabs.front(), beside].into_iter().flatten();
        let file = shown.filter_map(|tab| match tab {
            Tab::File(path) => Some(path),
            _ => None,
        });
        if let Some(path) = { file }.next()
            && let Some(explorer) = &mut self.explorer
            && let Some(active) = explorer.documents.iter().position(|d| &d.path == path)
        {
            explorer.active = active;
        }
    }

    /// Brings the tab of the explorer's active document to the front.
    pub(crate) fn front_active_document(&mut self) {
        let (Some(workspace), Some(explorer)) = (&self.workspace, &self.explorer) else {
            return;
        };
        let Some(document) = explorer.documents.get(explorer.active) else {
            return;
        };
        self.benches
            .entry(workspace.clone())
            .or_default()
            .reveal(Tab::File(document.path.clone()));
    }

    /// Closes a tab the way its kind requires: sessions stop, files pass the unsaved prompt.
    fn close_tab(&mut self, workspace: &Path, index: usize) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        match tabs.list.get(index) {
            Some(Tab::File(path)) => {
                // Navigation closes the explorer's active document, so point it at this one.
                if let Some(explorer) = &mut self.explorer
                    && let Some(active) = explorer.documents.iter().position(|d| &d.path == path)
                {
                    explorer.active = active;
                }
                tabs.focus(index);
                self.next = Some(Navigation::CloseTab);
            }
            Some(Tab::Terminal(_)) => {
                if let Tab::Terminal(split) = tabs.close(index) {
                    for terminal in split.leaves() {
                        if !terminal.ended
                            && let Err(e) = terminal.stop()
                        {
                            self.error = Some(e.to_string());
                        }
                    }
                }
                self.history.refresh();
            }
            Some(_) => {
                let closed = tabs.close(index);
                tabs.closed.push(closed);
            }
            None => {}
        }
    }

    /// Orca's Sleep: stops the workspace's terminals and closes their tabs; the rest stay.
    pub(crate) fn sleep_workspace(&mut self, workspace: &Path) {
        let count = self
            .benches
            .get(workspace)
            .map_or(0, |tabs| tabs.list.len());
        for index in (0..count).rev() {
            let terminal = self
                .benches
                .get(workspace)
                .is_some_and(|tabs| matches!(tabs.list.get(index), Some(Tab::Terminal(_))));
            if terminal {
                self.close_tab(workspace, index);
            }
        }
    }

    /// Orca's Switch Tab: lists the open workspace's tabs while Ctrl is held after Ctrl+Tab,
    /// and shows the one marked when Ctrl is let go. Escape leaves the front tab as it is.
    pub(crate) fn tab_switcher(&mut self, ctx: &egui::Context) {
        if self.page != Page::Workbench {
            self.switcher = None;
            return;
        }
        let tabs = self
            .workspace
            .as_ref()
            .and_then(|w| self.benches.get_mut(w));
        let Some(tabs) = tabs else {
            self.switcher = None;
            return;
        };
        tabs.settle_groups();
        tabs.seen();
        let Some(marked) = self.switcher else {
            return;
        };
        let order: Vec<usize> = if self.settings.tab_order_recent {
            tabs.by_recency()
        } else {
            (0..tabs.list.len()).collect()
        };
        if order.len() < 2 {
            self.switcher = None;
            return;
        }
        let back = ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
                egui::Key::Tab,
            )
        });
        let marked = (marked + if back { order.len() - 1 } else { 0 }) % order.len();
        self.switcher = Some(marked);
        let (held, escape) = ctx.input(|i| (i.modifiers.ctrl, i.key_pressed(egui::Key::Escape)));
        if escape {
            self.switcher = None;
            return;
        }
        if !held {
            tabs.focus(order[marked]);
            self.switcher = None;
            return;
        }
        let p = theme::palette(ctx);
        let mut picked = None;
        egui::Area::new(egui::Id::new("switch-tab"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 96.0))
            .show(ctx, |ui| {
                controls::dialog_frame(ctx).inner_margin(8).show(ui, |ui| {
                    ui.set_width(360.0);
                    ui.label(
                        RichText::new("Switch Tab")
                            .size(11.0)
                            .color(p.muted_foreground),
                    );
                    for (row, index) in order.iter().enumerate() {
                        let title = tabs.title(*index);
                        if ui.selectable_label(row == marked, title).clicked() {
                            picked = Some(*index);
                        }
                    }
                });
            });
        if let Some(index) = picked {
            tabs.focus(index);
            self.switcher = None;
        }
    }

    /// Closes a tab, unless it is pinned: then Orca's Close pinned tab? asks first, as long
    /// as Don't ask again was not ticked.
    pub(crate) fn close_or_ask(&mut self, workspace: &Path, index: usize) {
        let pinned = self
            .benches
            .get(workspace)
            .is_some_and(|tabs| index < tabs.pinned);
        let skipped = self
            .settings
            .skipped_confirmations
            .iter()
            .any(|key| key == CLOSE_PINNED_KEY);
        // Orca's Stop the running command? for a terminal with a program at work.
        let busy = self
            .benches
            .get(workspace)
            .and_then(|tabs| match tabs.list.get(index) {
                Some(Tab::Terminal(split)) => split
                    .leaves()
                    .iter()
                    .find(|t| t.working && !t.ended)
                    .map(|t| t.agent().is_some()),
                _ => None,
            });
        let ask_busy = !self
            .settings
            .skipped_confirmations
            .iter()
            .any(|key| key == CLOSE_BUSY_KEY);
        if pinned && !skipped {
            self.closing_pinned = Some(index);
        } else if let Some(agent) = busy.filter(|_| ask_busy) {
            self.closing_busy = Some((index, agent));
        } else {
            self.close_tab(workspace, index);
        }
    }

    fn busy_close_dialog(&mut self, ctx: &egui::Context, workspace: &Path) {
        let Some((index, agent)) = self.closing_busy else {
            return;
        };
        let (title, body, action) = if agent {
            (
                "Stop this agent?",
                "Its current work stops and won’t resume.",
                "Stop agent",
            )
        } else {
            ("Stop the running command?", "", "Stop and close")
        };
        match controls::confirm(ctx, CLOSE_BUSY_KEY, title, body, action) {
            Some(controls::Answer::Confirm { remember }) => {
                if remember {
                    self.settings
                        .skipped_confirmations
                        .push(CLOSE_BUSY_KEY.to_owned());
                }
                self.closing_busy = None;
                self.close_tab(workspace, index);
            }
            Some(controls::Answer::Cancel) => self.closing_busy = None,
            None => {}
        }
    }

    fn pinned_close_dialog(&mut self, ctx: &egui::Context, workspace: &Path) {
        let Some(index) = self.closing_pinned else {
            return;
        };
        let body = "This tab is pinned. Are you sure you want to close it?";
        match controls::confirm(ctx, CLOSE_PINNED_KEY, "Close pinned tab?", body, "Close") {
            Some(controls::Answer::Confirm { remember }) => {
                if remember {
                    let key = CLOSE_PINNED_KEY.to_owned();
                    self.settings.skipped_confirmations.push(key);
                }
                self.closing_pinned = None;
                self.close_tab(workspace, index);
            }
            Some(controls::Answer::Cancel) => self.closing_pinned = None,
            None => {}
        }
    }

    /// Closes every tab `keep` does not spare. A file with unsaved edits stays open: several
    /// prompts in a row would hide which file each one is about.
    fn close_tabs(&mut self, workspace: &Path, keep: impl Fn(usize) -> bool) {
        let count = self
            .benches
            .get(workspace)
            .map_or(0, |tabs| tabs.list.len());
        // From the end, so the positions `keep` is asked about are the ones on screen.
        for index in (0..count).rev() {
            if keep(index) {
                continue;
            }
            let unsaved = match self.benches.get(workspace).and_then(|t| t.list.get(index)) {
                Some(Tab::File(path)) => !self
                    .explorer
                    .as_mut()
                    .is_some_and(|explorer| explorer.close_saved(path)),
                _ => false,
            };
            if unsaved {
                continue;
            }
            let Some(tabs) = self.benches.get_mut(workspace) else {
                return;
            };
            match tabs.close(index) {
                Tab::Terminal(split) => {
                    for terminal in split.leaves() {
                        if !terminal.ended
                            && let Err(e) = terminal.stop()
                        {
                            self.error = Some(e.to_string());
                        }
                    }
                }
                closed => tabs.closed.push(closed),
            }
        }
        self.history.refresh();
    }

    /// Brings back the tab closed last.
    fn reopen_closed(&mut self, workspace: &Path) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        match tabs.closed.pop() {
            // The explorer has to read the file again, which can fail and then says why.
            Some(Tab::File(path)) => self.next = Some(Navigation::File(path)),
            Some(tab) => tabs.reveal(tab),
            None => {}
        }
    }

    /// The menu behind the strip's plus button: start a session or open a workspace tool.
    /// The + menu's row items in their order, the hidden ones left out unless asked for.
    fn plus_items(&self, hidden_too: bool) -> Vec<PlusItem> {
        let mut items: Vec<PlusItem> = PLUS_ITEMS
            .iter()
            .copied()
            .filter(|item| item.id != "changes" || self.is_git())
            .collect();
        let place = |item: &PlusItem| {
            let order = &self.settings.plus_order;
            order
                .iter()
                .position(|id| id == item.id)
                .unwrap_or(order.len())
        };
        items.sort_by_key(place);
        if !hidden_too {
            items.retain(|item| !self.settings.plus_hidden.iter().any(|id| id == item.id));
        }
        items
    }

    fn new_tab_menu(&mut self, ui: &mut Ui, workspace: &Path) {
        ui.set_min_width(240.0);
        let mut launch = None;
        let mut reveal = None;
        // Orca's search over the open tabs, files, addresses and agents.
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.plus_query)
                .hint_text("Search open tabs, history, files, URLs, agents…")
                .desired_width(f32::INFINITY),
        );
        if ui.memory(|m| m.focused().is_none()) {
            field.request_focus();
        }
        let query = self.plus_query.trim().to_owned();
        if !query.is_empty() {
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            match self.plus_search(ui, workspace, &query, enter) {
                Some(PlusAction::Launch(argv)) => launch = Some(argv),
                Some(PlusAction::Switch(index)) => {
                    if let Some(tabs) = self.benches.get_mut(workspace) {
                        tabs.focus(index);
                    }
                    ui.close();
                }
                Some(PlusAction::Open(path)) => {
                    self.next = Some(Navigation::File(path));
                    ui.close();
                }
                Some(PlusAction::Url(url)) => {
                    let tabs = self.benches.entry(workspace.to_owned()).or_default();
                    match tabs
                        .browser_pages
                        .create(&url, &self.settings.search_engine, ui.ctx())
                    {
                        Ok(id) => reveal = Some(Tab::BrowserPage(id)),
                        Err(e) => {
                            self.error = Some(e.to_string());
                            ui.close();
                        }
                    }
                }
                Some(PlusAction::Create(path)) => {
                    let parent = path.parent().map(Path::to_owned).unwrap_or_default();
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.prompt = Some(crate::sidebar::Prompt::Create {
                        directory: parent,
                        folder: false,
                        name: name.into_owned(),
                    });
                    ui.close();
                }
                None => {}
            }
            ui.separator();
        }
        let customizing_id = ui.id().with("plus-customize");
        let customizing: bool = ui.data(|d| d.get_temp(customizing_id)).unwrap_or(false);
        // Orca's row of icons, then Customize at its end.
        let mut chosen = None;
        ui.horizontal(|ui| {
            for item in self.plus_items(false) {
                let keys = item.command.and_then(|command| {
                    shortcuts::keys(ui.ctx(), &self.settings.shortcuts, command)
                });
                let tip = match keys {
                    Some(keys) => format!("{}  {keys}", item.label),
                    None => item.label.to_owned(),
                };
                let enabled = item.id != "terminal" || self.session_start.is_none();
                let button = ui.add_enabled_ui(enabled, |ui| {
                    controls::icon_button_tip(ui, item.icon, item.label, &tip)
                });
                if button.inner.clicked() {
                    chosen = Some(item.id);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if controls::small_icon_button(ui, Icon::Ellipsis, "Customize").clicked() {
                    ui.data_mut(|d| d.insert_temp(customizing_id, !customizing));
                }
            });
        });
        if customizing {
            self.plus_customize(ui);
        }
        match chosen {
            Some("terminal") => launch = Some(vec![]),
            Some("browser") => reveal = Some(Tab::new_browser()),
            Some("chat") => reveal = Some(Tab::new_chat()),
            Some("changes") => reveal = Some(Tab::Changes),
            // The file is named first, then made and opened: a document lives in a file.
            Some("markdown-new") => {
                self.prompt = Some(crate::sidebar::Prompt::Create {
                    directory: PathBuf::new(),
                    folder: false,
                    name: "Untitled.md".to_owned(),
                });
                ui.close();
            }
            Some("markdown-open") => {
                ui.close();
                self.open_markdown(workspace);
            }
            _ => {}
        }
        ui.separator();
        // The agents, each by its mark, then where they are set up.
        ui.add_enabled_ui(self.session_start.is_none(), |ui| {
            let ink = ui.visuals().widgets.inactive.fg_stroke.color;
            for agent in &self.agents {
                let mark = icons::agent_widget(agent.id, 14.0, ink)
                    .unwrap_or_else(|| icons::widget(Icon::Terminal, 14.0, ink));
                if ui
                    .add(egui::Button::image_and_text(mark, agent.id))
                    .clicked()
                {
                    launch = crate::agent_argv(agent, &self.settings, None).ok();
                }
            }
        });
        // Orca's agent launch picker.
        if controls::menu_item(ui, Icon::Search, "Select agent…").clicked() {
            self.open_agent_launch(workspace.to_owned());
            ui.close();
        }
        if controls::menu_item(ui, Icon::Settings, "Agent settings").clicked() {
            self.open_settings(ui.ctx(), Some(crate::settings::Pane::Agents));
            ui.close();
        }
        ui.separator();
        if controls::menu_item(ui, Icon::History, "Session history…").clicked() {
            self.history_open = true;
            ui.close();
        }
        if let Some(argv) = launch {
            self.start_session(ui.ctx(), workspace.to_owned(), argv, None);
            ui.close();
        }
        if let Some(tab) = reveal {
            self.benches
                .entry(workspace.to_owned())
                .or_default()
                .reveal(tab);
            ui.close();
        }
    }

    /// Orca's Open Markdown...: a Markdown file of the workspace, picked from disk.
    fn open_markdown(&mut self, workspace: &Path) {
        if cfg!(test) {
            return;
        }
        let picked = rfd::FileDialog::new()
            .set_directory(workspace)
            .add_filter("Markdown", &["md", "markdown"])
            .pick_file();
        let Some(picked) = picked else {
            return;
        };
        // The editor opens files of the workspace, by their place in it.
        let inside = workspace.canonicalize().ok().and_then(|root| {
            Some(
                picked
                    .canonicalize()
                    .ok()?
                    .strip_prefix(root)
                    .ok()?
                    .to_owned(),
            )
        });
        match inside {
            Some(path) => self.next = Some(Navigation::File(path)),
            None => self.error = Some("Choose a Markdown file inside this workspace.".to_owned()),
        }
    }

    /// The + menu search's rows for `query`, best first; Enter takes the first.
    fn plus_search(
        &mut self,
        ui: &mut Ui,
        workspace: &Path,
        query: &str,
        enter: bool,
    ) -> Option<PlusAction> {
        if self.plus_files.as_ref().map(|f| f.root.as_path()) != Some(workspace) {
            self.plus_files = Some(crate::search::FileList::start(
                ui.ctx(),
                workspace.to_owned(),
            ));
        }
        let files = self.plus_files.as_mut()?;
        files.poll();
        let wanted = query.to_lowercase();
        let mut rows: Vec<(String, &str, PlusAction)> = vec![];
        for agent in &self.agents {
            if agent.id.contains(&wanted)
                && let Ok(argv) = crate::agent_argv(agent, &self.settings, None)
            {
                rows.push((
                    agent.id.to_owned(),
                    "Launch agent",
                    PlusAction::Launch(argv),
                ));
            }
        }
        if let Some(tabs) = self.benches.get(workspace) {
            let open = (0..tabs.list.len()).map(|index| (index, tabs.title(index)));
            let matching = open.filter(|(_, title)| title.to_lowercase().contains(&wanted));
            for (index, title) in matching.take(3) {
                rows.push((title, "Switch to tab", PlusAction::Switch(index)));
            }
        }
        for path in crate::search::matches(&files.files, query, 5) {
            rows.push((
                path.display().to_string(),
                "Open file",
                PlusAction::Open(path),
            ));
        }
        // A URL or a search from the + menu opens a new browser page.
        let spaced = query.contains(char::is_whitespace);
        let address = query.contains("://")
            || query.starts_with("www.")
            || query.starts_with("localhost")
            || (!spaced
                && query.contains('.')
                && !Path::new(query)
                    .extension()
                    .is_some_and(|e| files.files.iter().any(|f| f.extension() == Some(e))));
        if address {
            rows.push((
                query.to_owned(),
                "Open URL",
                PlusAction::Url(query.to_owned()),
            ));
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
                PlusAction::Url(url.into()),
            ));
        }
        // A file name that is not there yet can be made.
        let named = Path::new(query);
        if !spaced && named.extension().is_some() && !workspace.join(named).exists() {
            let label = format!("Create file {query}");
            rows.push((label, "Create file", PlusAction::Create(named.to_owned())));
        }
        let mut chosen = None;
        for (index, (title, detail, action)) in rows.into_iter().enumerate() {
            let row = ui.add(egui::Button::new(title).shortcut_text(detail));
            if row.clicked() || (enter && index == 0) {
                chosen = Some(action);
            }
        }
        chosen
    }

    /// The quick commands for the open project: the global ones and its own.
    fn quick_commands_here(&self) -> Vec<crate::state::QuickCommand> {
        let project = self.project.as_ref().map(|p| p.path.to_string_lossy());
        let here = |c: &&crate::state::QuickCommand| {
            c.project
                .as_deref()
                .is_none_or(|path| Some(path) == project.as_deref())
        };
        self.settings
            .quick_commands
            .iter()
            .filter(here)
            .cloned()
            .collect()
    }

    /// Orca's Command button beside the + menu, shown once there is a quick command: each to
    /// run, copy, edit or delete, and a way to add another.
    fn quick_commands_menu(&mut self, ui: &mut Ui, workspace: &Path) {
        ui.set_min_width(260.0);
        let commands = self.quick_commands_here();
        let terminal = self.benches.get(workspace).is_some_and(|tabs| {
            matches!(tabs.front(), Some(Tab::Terminal(split)) if split.leaves().iter().any(|t| !t.ended))
        });
        let (mut run, mut edit, mut remove) = (None, None, None);
        for command in &commands {
            ui.horizontal(|ui| {
                let at = self
                    .settings
                    .quick_commands
                    .iter()
                    .position(|c| c == command);
                ui.add_enabled_ui(terminal, |ui| {
                    if controls::small_icon_button(ui, Icon::Play, "Run").clicked() {
                        run = Some(command.clone());
                    }
                });
                ui.label(command.name()).on_hover_text(&command.text);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if controls::small_icon_button(ui, Icon::Trash2, "Delete").clicked() {
                        remove = at;
                    }
                    if controls::small_icon_button(ui, Icon::Pencil, "Edit").clicked() {
                        edit = at;
                    }
                    let copy = format!("Copy {}", command.name());
                    if controls::small_icon_button(ui, Icon::Copy, &copy).clicked() {
                        crate::toast::copy(ui.ctx(), command.text.clone(), "command");
                    }
                });
            });
        }
        ui.separator();
        if controls::menu_item(ui, Icon::Plus, "Add command…").clicked() {
            self.quick_edit = Some((None, crate::state::QuickCommand::default()));
            ui.close();
        }
        if let Some(command) = run
            && let Some(Tab::Terminal(split)) = self.benches.get_mut(workspace).and_then(|tabs| {
                let front = tabs.front;
                tabs.list.get_mut(front)
            })
        {
            split
                .focused_mut()
                .quick(&command.text, command.append_enter);
            ui.close();
        }
        if let Some(at) = edit {
            self.quick_edit = Some((Some(at), self.settings.quick_commands[at].clone()));
            ui.close();
        }
        if let Some(at) = remove {
            self.settings.quick_commands.remove(at);
        }
    }

    /// Orca's Customize for the + menu: what the row shows, in what order, and what it hides.
    fn plus_customize(&mut self, ui: &mut Ui) {
        let items = self.plus_items(true);
        let hidden = |id: &str| self.settings.plus_hidden.iter().any(|h| h == id);
        let (shown, kept_back): (Vec<PlusItem>, Vec<PlusItem>) =
            items.iter().partition(|item| !hidden(item.id));
        let mut order: Vec<&'static str> = items.iter().map(|item| item.id).collect();
        let (mut hide, mut show, mut swap) = (None, None, None);
        ui.label(RichText::new("In the + menu").size(11.0).weak());
        for (at, item) in shown.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.add(icons::widget(item.icon, 14.0, ui.visuals().text_color()));
                ui.label(item.label);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Hide").clicked() {
                        hide = Some(item.id);
                    }
                    if at + 1 < shown.len()
                        && controls::small_icon_button(ui, Icon::ArrowDown, "Down").clicked()
                    {
                        swap = Some((item.id, shown[at + 1].id));
                    }
                    if at > 0 && controls::small_icon_button(ui, Icon::ArrowUp, "Up").clicked() {
                        swap = Some((item.id, shown[at - 1].id));
                    }
                });
            });
        }
        ui.label(RichText::new("Hidden").size(11.0).weak());
        if kept_back.is_empty() {
            ui.label(
                RichText::new("Drag items here to hide them")
                    .size(11.5)
                    .weak(),
            );
        }
        for item in &kept_back {
            ui.horizontal(|ui| {
                ui.label(item.label);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Show").clicked() {
                        show = Some(item.id);
                    }
                });
            });
        }
        if ui.button("Reset Order").clicked() {
            self.settings.plus_order.clear();
            self.settings.plus_hidden.clear();
        }
        if let Some((a, b)) = swap
            && let (Some(x), Some(y)) = (
                order.iter().position(|id| *id == a),
                order.iter().position(|id| *id == b),
            )
        {
            order.swap(x, y);
            self.settings.plus_order = order.iter().map(|id| (*id).to_owned()).collect();
        }
        if let Some(id) = hide {
            self.settings.plus_hidden.push(id.to_owned());
        }
        if let Some(id) = show {
            self.settings.plus_hidden.retain(|h| h != id);
        }
        ui.separator();
    }

    pub(crate) fn workbench(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        self.finish_session_start();
        self.shortcuts(ctx);
        // An address opened from a link shows in the browser tab.
        if self.browser.wants_front()
            && let Some(workspace) = &self.workspace
        {
            let tabs = self.benches.entry(workspace.clone()).or_default();
            tabs.reveal(Tab::Browser);
        }
        self.settle_tabs();
        // A page other than the workbench fills the column without the tab strip.
        if self.page != Page::Workbench {
            if self.page != Page::Settings {
                egui::TopBottomPanel::top("page-header")
                    .frame(controls::surface(p.background))
                    .exact_height(HEADER_HEIGHT)
                    .show(ctx, |ui| self.page_header(ui));
            }
            egui::CentralPanel::default()
                .frame(controls::surface(p.background))
                .show(ctx, |ui| {
                    self.guarded(ui, "page", |app, ui| {
                        match (app.page, app.workspace.clone()) {
                            (Page::Settings, _) => app.settings_page(ui),
                            (Page::Tasks, Some(path)) => app.tasks_page(ui, path),
                            (Page::Automations, Some(path)) => app.automations_page(ui, &path),
                            (Page::Skills, _) => app.skills_page(ui),
                            (Page::Artifacts, Some(path)) => app.artifacts_page(ui, &path),
                            _ => controls::empty_state(ui, "Open a workspace first."),
                        }
                    })
                });
            return;
        }
        // Orca's E′: the strip and the work area sit on the shell frame; the tabs are cards on it.
        egui::TopBottomPanel::top("tab-strip")
            .frame(controls::surface(p.frame()))
            .show_separator_line(false)
            .exact_height(HEADER_HEIGHT)
            .show(ctx, |ui| self.tab_strip(ui));
        egui::CentralPanel::default()
            .frame(controls::surface(p.frame()))
            .show(ctx, |ui| {
                self.guarded(ui, "workbench", |app, ui| app.contents(ui))
            });
    }

    /// The selected task source for the open workspace.
    fn tasks_page(&mut self, ui: &mut Ui, path: PathBuf) {
        let (start, page) = self.tasks.show(ui, &path, &mut self.markdown);
        if let Some(url) = page
            && let Err(e) = self.browser.open(&url, ui.ctx())
        {
            self.error = Some(e.to_string());
        }
        if let Some(start) = start {
            self.open_worktree_form();
            // The form opens only when a worktree can be created now.
            if let Some(Form::Worktree {
                branch,
                agent,
                prompt,
                full_access,
                from_issue,
                ..
            }) = &mut self.form
            {
                *branch = start.branch;
                *prompt = start.prompt;
                // The issue's author wrote the prompt: Full access waits for a choice.
                (*full_access, *from_issue) = (false, true);
                let prompted = self.agents.iter().find(|a| a.accepts_prompt_argument);
                *agent = prompted.map(|a| a.id);
            }
        }
    }

    /// Draws `draw` so that a panic in it costs only this part of the window: Orca's
    /// "This part of Orca hit an error." with Retry, until Retry draws it again.
    fn guarded(&mut self, ui: &mut Ui, part: &'static str, draw: impl FnOnce(&mut Self, &mut Ui)) {
        if let Some(message) = self.broken_parts.get(part).cloned() {
            let p = theme::palette(ui.ctx());
            ui.add_space((ui.available_height() * 0.3).max(24.0));
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("This part of Ruca hit an error.").size(15.0));
                ui.label(
                    RichText::new(
                        "The rest of the app is still running. Retry this surface or switch away and come back.",
                    )
                    .size(13.0)
                    .color(p.muted_foreground),
                );
                ui.label(RichText::new(&message).size(12.0).color(p.muted_foreground).monospace());
                ui.add_space(8.0);
                if controls::primary_button(ui, true, "Retry").clicked() {
                    self.broken_parts.remove(part);
                }
            });
            return;
        }
        let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| draw(self, ui)));
        if let Err(panic) = drawn {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_else(|| "It stopped unexpectedly.".to_owned());
            self.broken_parts.insert(part, message);
            ui.ctx().request_repaint();
        }
    }

    /// Orca's landing, where no workspace is open: the mark, the next step, and a warning when
    /// Git is missing.
    fn landing(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let runs = |program: &str| {
            std::process::Command::new(program)
                .arg("--version")
                .output()
                .is_ok_and(|out| out.status.success())
        };
        let git = *self.git_present.get_or_insert_with(|| runs("git"));
        let gh = *self.gh_present.get_or_insert_with(|| runs("gh"));
        ui.add_space((ui.available_height() * 0.28).max(24.0));
        ui.vertical_centered(|ui| {
            ui.add(
                egui::Image::new(egui::include_image!("../assets/ruca.png"))
                    .fit_to_exact_size(egui::vec2(64.0, 64.0))
                    .corner_radius(14),
            );
            ui.label(
                RichText::new("RUCA")
                    .size(12.0)
                    .extra_letter_spacing(4.0)
                    .color(p.muted_foreground),
            );
            ui.add_space(16.0);
            if self.projects.is_empty() {
                ui.label(RichText::new("Add a project to get started.").size(14.0));
                ui.add_space(8.0);
                if controls::primary_button(ui, true, "Add project").clicked() {
                    self.open_project_form();
                }
            } else if self.is_git() {
                if controls::primary_button(ui, self.creation.is_none(), "Create worktree")
                    .clicked()
                {
                    self.open_worktree_form();
                }
            } else {
                ui.label(RichText::new("Choose a workspace in the sidebar.").weak());
            }
            if !git && !self.git_warning_dismissed {
                self.git_warning_dismissed = missing_tool(
                    ui,
                    "Git is not installed",
                    "Worktrees, changes and branches need Git on the PATH.",
                    "Install Git",
                    "https://git-scm.com/downloads",
                );
            }
            if !gh && !self.gh_warning_dismissed {
                self.gh_warning_dismissed = missing_tool(
                    ui,
                    "GitHub CLI is not installed",
                    "Ruca uses the GitHub CLI (gh) to show pull requests, issues, and checks.",
                    "Install GitHub CLI",
                    "https://cli.github.com",
                );
            }
        });
    }

    /// Orca's page header: the page's name, and Close · Esc back to the workspaces.
    fn page_header(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        controls::window_drag(ui);
        ui.painter().hline(
            ui.max_rect().x_range(),
            ui.max_rect().bottom() - 0.5,
            p.hairline(),
        );
        let title = match self.page {
            Page::Tasks => "Tasks",
            Page::Automations => "Automations",
            Page::Skills => "Skills",
            Page::Artifacts => "Artifacts",
            _ => "",
        };
        // Escape leaves the page unless a field or a menu is taking the keys.
        let free = ui.memory(|m| m.focused().is_none()) && !egui::Popup::is_any_open(ui.ctx());
        let escape = free && ui.input(|i| i.key_pressed(egui::Key::Escape));
        ui.horizontal_centered(|ui| {
            // The window buttons reach over the start of the bar when the list is hidden.
            let list = self.sidebar_open && !self.settings.app_rail;
            let room = if list {
                0.0
            } else {
                (theme::TRAFFIC_LIGHTS - self.rail_width()).max(0.0)
            };
            ui.add_space(room + 12.0);
            ui.label(RichText::new(title).size(13.0).color(p.foreground).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
                let close = ui
                    .add(egui::Button::new(RichText::new("Close · Esc").size(12.0)).frame(false))
                    .on_hover_text("Back to the workspaces");
                if close.clicked() || escape {
                    self.page = Page::Workbench;
                }
            });
        });
    }

    fn tab_strip(&mut self, ui: &mut Ui) {
        controls::window_drag(ui);
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // Orca's Collapse pane, while a pane of the front tab takes the whole tab.
            let expanded = self
                .workspace
                .as_ref()
                .and_then(|w| self.benches.get_mut(w));
            if let Some(Tab::Terminal(split)) = expanded.and_then(|tabs| {
                let front = tabs.front;
                tabs.list.get_mut(front)
            }) && split.leaves().iter().any(|t| t.expanded)
            {
                ui.add_space(6.0);
                let tip = shortcuts::tip(
                    ui.ctx(),
                    &self.settings.shortcuts,
                    "Collapse pane",
                    Command::ExpandPane,
                );
                if controls::icon_button_tip(ui, Icon::Minimize2, "Collapse pane", &tip).clicked() {
                    for pane in split.leaves_mut() {
                        pane.expanded = false;
                    }
                }
            }
            if !self.right_sidebar_open && self.workspace.is_some() {
                ui.add_space(6.0);
                let tip = shortcuts::tip(
                    ui.ctx(),
                    &self.settings.shortcuts,
                    "Toggle right sidebar",
                    Command::ToggleRightSidebar,
                );
                if controls::icon_button_tip(ui, Icon::PanelRight, "Toggle right sidebar", &tip)
                    .clicked()
                {
                    self.right_sidebar_open = true;
                }
                ui.add_space(6.0);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                if !self.sidebar_open {
                    ui.add_space((theme::TRAFFIC_LIGHTS - self.rail_width()).max(0.0) + 8.0);
                    let tip = shortcuts::tip(
                        ui.ctx(),
                        &self.settings.shortcuts,
                        "Toggle sidebar",
                        Command::ToggleSidebar,
                    );
                    if controls::icon_button_tip(ui, Icon::PanelLeft, "Toggle sidebar", &tip)
                        .clicked()
                    {
                        self.sidebar_open = true;
                    }
                    ui.add_space(8.0);
                }
                if self.workspace.is_none() {
                    return;
                }
                let strip = egui::ScrollArea::horizontal()
                    .id_salt("tabs")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        // A fixed-height row: `horizontal` would center tabs on a shorter one.
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), HEADER_HEIGHT),
                            Layout::left_to_right(Align::Min),
                            |ui| self.tab_buttons(ui, false),
                        );
                    });
                // A pane dropped on the strip gets a tab of its own.
                let area = strip.inner_rect;
                let drop = ui.interact(area, ui.id().with("pane-drop"), Sense::hover());
                if drop.dnd_hover_payload::<Uuid>().is_some() {
                    let p = theme::palette(ui.ctx());
                    ui.painter()
                        .rect_stroke(area, 0, (2.0, p.primary), egui::StrokeKind::Inside);
                }
                if let Some(pane) = drop.dnd_release_payload::<Uuid>()
                    && let Some(workspace) = self.workspace.clone()
                {
                    self.detach_pane(&workspace, *pane);
                }
                strip_overflow(ui, strip);
            });
        });
    }

    /// The tabs of one group: the first, whose strip is the title bar's, or the second, whose
    /// strip heads its half of a split workbench.
    fn tab_buttons(&mut self, ui: &mut Ui, second: bool) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let Some(tabs) = self.benches.get(&workspace) else {
            return;
        };
        let p = theme::palette(ui.ctx());
        // A file opened from a sidebar may land on a tab scrolled out of the strip.
        let shown = (workspace.clone(), tabs.front);
        let reveal = self.revealed.as_ref() != Some(&shown);
        let count = tabs.list.len();
        let mut select = None;
        let mut close = None;
        let mut spare: Option<Box<dyn Fn(usize) -> bool>> = None;
        let mut pin: Option<(usize, bool)> = None;
        let mut rects = Vec::with_capacity(count);
        // Selected or under the pointer: no divider stands beside such a tab.
        let mut lit = Vec::with_capacity(count);
        // The tabs' widths as they would like them, for next frame's cap, and the room they
        // have beside the + and Command buttons of the first strip.
        let mut naturals = Vec::with_capacity(count);
        let cap_id = ui.id().with(("tab-cap", second));
        let cap: f32 = ui.data(|d| d.get_temp(cap_id)).unwrap_or(220.0);
        let room = ui.max_rect().width() - if second { 0.0 } else { 68.0 };
        let mut dragged = None;
        let mut dropped = false;
        // A tab to show beside the front one, or `None` to stop showing one there.
        let mut beside: Option<Option<usize>> = None;
        // A tab to move one place, and a terminal tab to name.
        let (mut moved, mut rename) = (None, None);
        // A terminal tab to split, down or not; a tab's new color, by who it is.
        let mut split_tab: Option<(usize, bool)> = None;
        let mut keep_preview = false;
        let mut renaming_file: Option<(PathBuf, String)> = None;
        let mut markdown_preview: Option<(usize, PathBuf)> = None;
        let mut recolor: Option<(String, Option<String>)> = None;
        // A tab to move into or out of the second group: where, by down and before.
        let mut to_group: Option<(usize, bool, bool, bool)> = None;
        let mut close_group = false;
        let fronts = tabs.group_fronts();
        // The places of the tabs this strip shows, in its order.
        let mut visible = vec![];
        for (i, tab) in tabs.list.iter().enumerate() {
            if tabs.in_group(i) != second {
                continue;
            }
            visible.push(i);
            let title = tabs.title(i);
            let (icon, close_hint) = match tab {
                Tab::Terminal(_) => (Icon::Terminal, "Close tab and stop its sessions"),
                Tab::NewSession => (Icon::Plus, "Close tab"),
                Tab::Chat | Tab::Draft(_) | Tab::Conversation(..) => (Icon::Chat, "Close tab"),
                Tab::Browser | Tab::BrowserPage(_) => (Icon::Globe, "Close tab"),
                Tab::Changes => (Icon::Diff, "Close tab"),
                Tab::Graph => (Icon::GitBranch, "Close tab"),
                Tab::Conflicts => (Icon::Diff, "Close tab"),
                Tab::File(path) | Tab::Image(path) => (
                    crate::file_icons::for_path(&path.to_string_lossy()),
                    "Close tab",
                ),
            };
            let file = match tab {
                Tab::File(path) | Tab::Image(path) => Some(path),
                _ => None,
            };
            // Orca's: the agent of the pane that names the tab, else one another pane runs.
            let agent = match tab {
                Tab::Draft(id) => tabs
                    .chat_drafts
                    .get(id)
                    .and_then(crate::chat::Chat::tab_agent),
                Tab::Conversation(id, _) => self
                    .conversations
                    .get(id)
                    .and_then(crate::chat::Chat::tab_agent),
                Tab::Terminal(split) => split
                    .focused()
                    .agent()
                    .or_else(|| split.leaves().iter().find_map(|terminal| terminal.agent())),
                _ => None,
            };
            let (working, unseen) = match tab {
                Tab::Terminal(split) => (
                    split.leaves().iter().any(|terminal| terminal.working),
                    split.leaves().iter().any(|terminal| terminal.unseen),
                ),
                _ => (false, false),
            };
            let rung = match tab {
                Tab::Terminal(split) => split.leaves().iter().any(|terminal| terminal.rung),
                _ => false,
            };
            // Orca's words for an agent's state.
            let state = match (rung, unseen, working) {
                (true, ..) => Some("Needs attention".to_owned()),
                (_, true, _) => Some("Done".to_owned()),
                (.., true) => Some("Working".to_owned()),
                _ => None,
            };
            let (event, response, natural) = tab_button(
                ui,
                &TabButton {
                    cap,
                    icon,
                    agent,
                    pinned: i < tabs.pinned,
                    color: tabs.colors.get(&tab.key()).and_then(|hex| parse_hex(hex)),
                    preview: file.is_some() && tabs.preview.as_ref() == file,
                    progress: match tab {
                        Tab::Terminal(split) => split
                            .leaves()
                            .iter()
                            .find_map(|terminal| terminal.progress()),
                        _ => None,
                    },
                    missing: file.is_some_and(|path| !workspace.join(path).exists()),
                    title: &title,
                    tooltip: state,
                    program: match tab {
                        Tab::Terminal(split) => Some(split.focused().title.clone()),
                        _ => file.map(|path| path.display().to_string()),
                    },
                    working,
                    unseen,
                    rung,
                    active: match fronts {
                        Some((first, other)) => i == first || i == other,
                        None => i == tabs.front || tabs.beside() == Some(i),
                    },
                    // The other group's selected tab, while the keyboard is in this one.
                    unfocused: fronts.is_some() && tabs.in_group(tabs.front) != second,
                    close: Some(close_hint),
                    dirty: file.is_some_and(|path| {
                        self.explorer.as_ref().is_some_and(|e| {
                            e.documents.iter().any(|d| &d.path == path && d.dirty())
                        })
                    }),
                    reveal: reveal && i == tabs.front,
                },
            );
            match event {
                TabEvent::Select => select = Some(i),
                TabEvent::Close => close = Some(i),
                TabEvent::None => {}
            }
            // Orca's double-click: a preview tab stays; a terminal tab takes a new title.
            if response.double_clicked() {
                if file.is_some() && tabs.preview.as_ref() == file {
                    keep_preview = true;
                } else if matches!(tab, Tab::Terminal(_)) {
                    rename = Some(i);
                }
            }
            rects.push(response.rect);
            naturals.push(natural);
            lit.push(
                response.contains_pointer()
                    || match fronts {
                        Some((first, other)) => i == first || i == other,
                        None => i == tabs.front || tabs.beside() == Some(i),
                    },
            );
            ui.add_space(theme::PILL_GAP);
            if response.dragged() || response.drag_stopped() {
                dragged = Some(i);
                dropped = response.drag_stopped();
            }
            response.context_menu(|ui| {
                let ctx = ui.ctx().clone();
                let keys = |command| {
                    shortcuts::keys(&ctx, &self.settings.shortcuts, command).unwrap_or_default()
                };
                // Orca's order: the split, pin, close, the title, then this app's own moves.
                if matches!(tab, Tab::Terminal(_)) {
                    ui.label(RichText::new("Split terminal").size(11.0).weak());
                    for (label, command, down) in [
                        ("Split terminal right", Command::SplitRight, false),
                        ("Split terminal down", Command::SplitDown, true),
                    ] {
                        let item = egui::Button::new(label).shortcut_text(keys(command));
                        if ui.add(item).clicked() {
                            split_tab = Some((i, down));
                            ui.close();
                        }
                    }
                    ui.separator();
                }
                // Orca's Move Tab to Split: the tab to the other half of a split workbench.
                ui.menu_button("Move Tab to Split", |ui| {
                    for (label, down, before) in [
                        ("Right", false, false),
                        ("Left", false, true),
                        ("Down", true, false),
                        ("Up", true, true),
                    ] {
                        if ui.button(label).clicked() {
                            to_group = Some((i, !second, down, before));
                            ui.close();
                        }
                    }
                });
                if tabs.group.is_some() && ui.button("Close split pane").clicked() {
                    close_group = true;
                    ui.close();
                }
                ui.separator();
                let pinned = i < tabs.pinned;
                if ui
                    .button(if pinned { "Unpin Tab" } else { "Pin Tab" })
                    .clicked()
                {
                    pin = Some((i, !pinned));
                    ui.close();
                }
                ui.separator();
                if ui
                    .add(egui::Button::new("Close").shortcut_text(keys(Command::CloseTab)))
                    .clicked()
                {
                    close = Some(i);
                    ui.close();
                }
                if ui
                    .add_enabled(count > 1, egui::Button::new("Close Others"))
                    .clicked()
                {
                    // Pinned tabs stay through the bulk closes, as in Orca.
                    let pins = tabs.pinned;
                    spare = Some(Box::new(move |other| other == i || other < pins));
                    ui.close();
                }
                if ui
                    .add_enabled(i + 1 < count, egui::Button::new("Close to the Right"))
                    .clicked()
                {
                    let pins = tabs.pinned;
                    spare = Some(Box::new(move |other| other <= i || other < pins));
                    ui.close();
                }
                // Orca's editor tab items: all editor tabs, then the file's own.
                if let Some(path) = file {
                    if ui.button("Close All Editor Tabs").clicked() {
                        let pins = tabs.pinned;
                        let editors: Vec<bool> = tabs
                            .list
                            .iter()
                            .map(|t| matches!(t, Tab::File(_) | Tab::Image(_)))
                            .collect();
                        spare = Some(Box::new(move |other| !editors[other] || other < pins));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Rename").clicked() {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        renaming_file = Some((path.clone(), name.into_owned()));
                        ui.close();
                    }
                    let markdown = path.extension().is_some_and(|e| {
                        e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown")
                    });
                    if markdown && ui.button("Open Markdown Preview").clicked() {
                        markdown_preview = Some((i, path.clone()));
                        ui.close();
                    }
                    crate::sidebar::location_menu(ui, &workspace.join(path));
                    if ui.button("Copy Relative Path").clicked() {
                        crate::toast::copy(ui.ctx(), path.display().to_string(), "relative path");
                        ui.close();
                    }
                }
                ui.separator();
                // `tab.rename`: the title goes to the pane that names the tab.
                if matches!(tab, Tab::Terminal(_))
                    && ui
                        .add(
                            egui::Button::new("Change Title")
                                .shortcut_text(keys(Command::RenameTab)),
                        )
                        .clicked()
                {
                    rename = Some(i);
                    ui.close();
                }
                // Orca's Copy Tab ID: a terminal tab's is its first session's.
                let id = match tab {
                    Tab::Terminal(split) => split.leaves().first().map(|t| t.id().to_string()),
                    _ => None,
                };
                if ui
                    .add_enabled(id.is_some(), egui::Button::new("Copy Tab ID"))
                    .clicked()
                {
                    if let Some(id) = id {
                        ui.ctx().copy_text(id);
                        crate::toast::info(ui.ctx(), "Tab ID copied");
                    }
                    ui.close();
                }
                ui.separator();
                if tabs.beside() == Some(i) {
                    if ui.button("Stop Showing Beside").clicked() {
                        beside = Some(None);
                        ui.close();
                    }
                } else if ui
                    .add_enabled(count > 1, egui::Button::new("Show Beside"))
                    .clicked()
                {
                    beside = Some(Some(i));
                    ui.close();
                }
                // `tab.moveLeft` and `tab.moveRight`: what dragging does, one place at a time.
                if ui
                    .add_enabled(i > 0, egui::Button::new("Move Left"))
                    .clicked()
                {
                    moved = Some((i, i - 1));
                    ui.close();
                }
                if ui
                    .add_enabled(i + 1 < count, egui::Button::new("Move Right"))
                    .clicked()
                {
                    moved = Some((i, i + 1));
                    ui.close();
                }
                // Orca's Tab Color swatches: none, then its nine colors.
                ui.separator();
                ui.label(RichText::new("Tab Color").size(11.0).weak());
                ui.horizontal(|ui| {
                    let current = tabs.colors.get(&tab.key()).cloned();
                    for (name, hex) in TAB_COLORS {
                        let (dot, hit) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
                        let hit = hit.on_hover_text(name);
                        hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
                        let chosen = current.as_deref() == hex;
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
                            recolor = Some((tab.key(), hex.map(str::to_owned)));
                            ui.close();
                        }
                    }
                });
            });
        }
        let gaps = theme::PILL_GAP * naturals.len() as f32;
        let wanted = tab_cap(naturals, room - gaps);
        if (wanted - cap).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(cap_id, wanted));
            ui.ctx().request_repaint();
        }
        // Orca's E′ dividers: a short line in the gap between two tabs neither of which is lit.
        for (at, pair) in rects.windows(2).enumerate() {
            if !lit[at] && !lit[at + 1] {
                let x = (pair[0].right() + pair[1].left()) / 2.0;
                let y = pair[0].y_range();
                ui.painter().vline(
                    x,
                    (y.min + 11.0)..=(y.max - 11.0),
                    egui::Stroke::new(1.0_f32, p.border),
                );
            }
        }
        // A dragged tab lands where the pointer is; a line shows the place while it moves.
        // Places in this strip, then the tabs at them.
        let target = dragged.and_then(|from| {
            let pointer = ui.ctx().pointer_latest_pos()?;
            // Below the strip the tab is over the work area, where it splits instead.
            let band = rects.first()?.y_range();
            if !band.contains(pointer.y) {
                return None;
            }
            let from_at = visible.iter().position(|i| *i == from)?;
            let to_at = rects
                .iter()
                .position(|rect: &Rect| pointer.x < rect.right())
                .unwrap_or(rects.len().saturating_sub(1));
            (to_at != from_at).then_some((from_at, to_at))
        });
        if let Some((from_at, to_at)) = target
            && !dropped
        {
            // In the middle of the gap, as Orca's blue marker.
            let x = if to_at < from_at {
                rects[to_at].left() - theme::PILL_GAP / 2.0
            } else {
                rects[to_at].right() + theme::PILL_GAP / 2.0
            };
            let y = rects[to_at].y_range();
            ui.painter().vline(
                x,
                (y.min + 5.0)..=(y.max - 5.0),
                (2.0, Color32::from_rgb(0x3b, 0x82, 0xf6)),
            );
        }
        let target = target.map(|(from_at, to_at)| (visible[from_at], visible[to_at]));

        // The + menu and the Command button belong to the first strip.
        if !second {
            let (rect, _) = ui.allocate_exact_size(vec2(36.0, HEADER_HEIGHT), Sense::hover());
            let mut button = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            let new_tab = controls::icon_button(&mut button, Icon::Plus, "New tab");
            // Customize works inside the menu; its other items close it themselves.
            let menu = egui::Popup::menu(&new_tab)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| self.new_tab_menu(ui, &workspace));
            if menu.is_none() {
                self.plus_query.clear();
            }
            // Orca's Command button: the quick commands, run in the front terminal. With none
            // saved it is hidden, and the slot holds Orca's Pane Actions to add one.
            let empty = self.quick_commands_here().is_empty();
            let (rect, _) = ui.allocate_exact_size(vec2(32.0, HEADER_HEIGHT), Sense::hover());
            let mut button = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("command-slot", empty))
                    .max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            if empty {
                let actions = controls::icon_button(&mut button, Icon::Ellipsis, "Pane Actions");
                egui::Popup::menu(&actions)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        if controls::menu_item(ui, Icon::Plus, "Add command…").clicked() {
                            self.quick_edit = Some((None, crate::state::QuickCommand::default()));
                            ui.close();
                        }
                    });
            } else {
                let commands = controls::icon_button(&mut button, Icon::Play, "Command");
                egui::Popup::menu(&commands)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| self.quick_commands_menu(ui, &workspace));
            }
        }
        self.revealed = Some(shown);

        // The work area learns of a tab dragged out of the strip, to split there.
        if let Some(index) = dragged {
            self.tab_dragging = Some((index, dropped));
        }
        if let Some((index, into_second, down, before)) = to_group
            && let Some(tabs) = self.benches.get_mut(&workspace)
        {
            tabs.move_to_group(index, into_second, down, before);
        }
        if close_group && let Some(tabs) = self.benches.get_mut(&workspace) {
            tabs.group = None;
        }
        if let Some(index) = select
            && let Some(tabs) = self.benches.get_mut(&workspace)
        {
            tabs.focus(index);
        }
        if let Some((from, to)) = target.filter(|_| dropped).or(moved)
            && let Some(tabs) = self.benches.get_mut(&workspace)
        {
            tabs.move_tab(from, to);
        }
        if let Some(index) = rename
            && let Some(tabs) = self.benches.get_mut(&workspace)
        {
            tabs.focus(index);
            self.run_command(ui.ctx(), Command::RenameTab);
        }
        if let Some(side) = beside
            && let Some(tabs) = self.benches.get_mut(&workspace)
        {
            match side {
                Some(index) => tabs.show_beside(index),
                None => tabs.side = None,
            }
        }
        if keep_preview && let Some(tabs) = self.benches.get_mut(&workspace) {
            tabs.preview = None;
        }
        if let Some((path, name)) = renaming_file {
            self.prompt = Some(crate::sidebar::Prompt::Rename { path, name });
        }
        if let Some((index, path)) = markdown_preview {
            if let Some(tabs) = self.benches.get_mut(&workspace) {
                tabs.focus(index);
            }
            self.previews.insert(path);
        }
        if let Some((key, color)) = recolor
            && let Some(tabs) = self.benches.get_mut(&workspace)
        {
            match color {
                Some(color) => tabs.colors.insert(key, color),
                None => tabs.colors.remove(&key),
            };
        }
        if let Some((index, down)) = split_tab
            && let Some(tabs) = self.benches.get_mut(&workspace)
        {
            tabs.focus(index);
            let command = if down {
                Command::SplitDown
            } else {
                Command::SplitRight
            };
            self.run_command(ui.ctx(), command);
        }
        if let Some(index) = close {
            self.close_or_ask(&workspace, index);
        }
        self.pinned_close_dialog(ui.ctx(), &workspace);
        self.busy_close_dialog(ui.ctx(), &workspace);
        if let Some((index, on)) = pin
            && let Some(tabs) = self.benches.get_mut(&workspace)
        {
            if on {
                tabs.pin(index);
            } else {
                tabs.unpin(index);
            }
        }
        if let Some(spare) = spare {
            self.close_tabs(&workspace, spare);
        }
    }

    fn contents(&mut self, ui: &mut Ui) {
        let Some(path) = self.workspace.clone() else {
            self.landing(ui);
            return;
        };
        self.edge_drop(ui, &path);
        let shown = self.benches.get(&path);
        // Orca's split workbench: the second group, with a strip of its own, on its side.
        let split = shown.and_then(|tabs| {
            let (first, second) = tabs.group_fronts()?;
            let group = tabs.group.as_ref()?;
            Some((first, second, group.down, group.before))
        });
        if let Some((first, second, down, before)) = split {
            self.split_contents(ui, path, first, second, down, before);
            return;
        }
        let (front, beside) = shown.map_or((0, None), |tabs| (tabs.front, tabs.beside()));
        let Some(beside) = beside else {
            self.tab_contents(ui, path, front, false, false);
            return;
        };
        // The front tab keeps the left; the tab shown beside it takes the right, past a gutter
        // with the handle Orca's groups have.
        let space = ui.available_width();
        let id = egui::Id::new("tab-beside");
        controls::panel_edge(ui, Stroke::NONE, Stroke::NONE, |ui, own| {
            egui::SidePanel::right(id)
                .frame(egui::Frame::NONE)
                .show_separator_line(false)
                .resizable(true)
                .default_width(space / 2.0)
                .width_range(200.0..=(space - 200.0).max(200.0))
                .show_inside(ui, |ui| {
                    own(ui);
                    self.tab_contents(ui, path.clone(), beside, true, false)
                })
        });
        let front = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show_inside(ui, |ui| {
                let rect = ui.max_rect();
                self.tab_contents(ui, path, front, true, false);
                rect
            })
            .inner;
        if let Some(handle) = controls::panel_handle(ui.ctx(), id) {
            let gutter = front.with_min_x(front.right() - theme::GUTTER);
            controls::gutter_handle(ui, &handle, gutter, false);
        }
    }

    /// Orca's drop on the work area's edges: a tab dragged from the strip toward a side shows
    /// the half it would take and, let go there, moves to a group on that side.
    fn edge_drop(&mut self, ui: &mut Ui, path: &Path) {
        let Some((index, released)) = self.tab_dragging else {
            return;
        };
        // A release is taken this frame, wherever it was; a drag that ended is forgotten.
        if released || ui.ctx().dragged_id().is_none() {
            self.tab_dragging = None;
        }
        let area = ui.max_rect();
        let Some(pointer) = ui
            .ctx()
            .pointer_latest_pos()
            .filter(|at| area.contains(*at))
        else {
            return;
        };
        // The side the pointer is nearest, as a fraction of the area across.
        let x = (pointer.x - area.left()) / area.width();
        let y = (pointer.y - area.top()) / area.height();
        let (down, before) = [
            (x, false, true),
            (1.0 - x, false, false),
            (y, true, true),
            (1.0 - y, true, false),
        ]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, down, before)| (down, before))
        .unwrap_or_default();
        let half = match (down, before) {
            (false, true) => area.with_max_x(area.center().x),
            (false, false) => area.with_min_x(area.center().x),
            (true, true) => area.with_max_y(area.center().y),
            (true, false) => area.with_min_y(area.center().y),
        };
        let p = theme::palette(ui.ctx());
        ui.painter().rect(
            half,
            0,
            p.primary.gamma_multiply(0.08),
            (2.0, p.primary),
            egui::StrokeKind::Inside,
        );
        if released && let Some(tabs) = self.benches.get_mut(path) {
            let second = !tabs.in_group(index);
            tabs.move_to_group(index, second, down, before);
        }
    }

    /// Opens a link from a terminal as it was clicked: a file in its tab, an address where
    /// links open, or in the other place; or offers Orca's actions for it.
    pub(crate) fn open_link(
        &mut self,
        ctx: &egui::Context,
        link: Link,
        click: crate::terminal::LinkClick,
    ) {
        use crate::terminal::LinkClick;
        match (link, click) {
            (link, LinkClick::Actions(at)) => self.link_actions = Some((link, at)),
            (Link::File(file), _) => self.next = Some(Navigation::File(file)),
            (link @ Link::Url(_), LinkClick::Open) if self.settings.links_in_ruca.is_none() => {
                // Asked once where links open, then remembered.
                self.link_asking = Some(link);
            }
            (Link::Url(url), click) => {
                let in_ruca = self.settings.links_in_ruca.unwrap_or(true);
                self.open_url(ctx, &url, in_ruca == (click == LinkClick::Open));
            }
        }
    }

    /// Opens an address in Ruca's browser tab, or in the system's browser.
    /// Orca's Open in Orca Browser for a page among the open workspace's own files.
    pub(crate) fn open_page(&mut self, file: &Path, ctx: &egui::Context) {
        let Some(root) = &self.workspace else { return };
        if let Err(e) = self.browser.open_file(root, file, ctx) {
            self.error = Some(e.to_string());
        }
    }

    fn open_url(&mut self, ctx: &egui::Context, url: &str, in_ruca: bool) {
        if in_ruca {
            if let Err(e) = self.browser.open(url, ctx) {
                self.error = Some(e.to_string());
            }
        } else {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
    }

    /// Orca's link actions where a link was clicked, and the question of where links open.
    pub(crate) fn link_dialogs(&mut self, ctx: &egui::Context) {
        if let Some((link, at)) = self.link_actions.clone() {
            let mut done = false;
            let area = egui::Area::new(egui::Id::new("link-actions"))
                .order(egui::Order::Foreground)
                .fixed_pos(at)
                .show(ctx, |ui| {
                    controls::dialog_frame(ctx)
                        .inner_margin(6)
                        .show(ui, |ui| match &link {
                            Link::Url(url) => {
                                if ui.button("Open in Ruca Browser").clicked() {
                                    self.open_url(ctx, url, true);
                                    done = true;
                                }
                                if ui.button("Open in default browser").clicked() {
                                    self.open_url(ctx, url, false);
                                    done = true;
                                }
                                if ui.button("Copy").clicked() {
                                    crate::toast::copy(ctx, url.clone(), "link");
                                    done = true;
                                }
                            }
                            Link::File(file) => {
                                if ui.button("Open file").clicked() {
                                    self.next = Some(Navigation::File(file.clone()));
                                    done = true;
                                }
                            }
                        })
                });
            let outside = ctx.input(|i| i.pointer.any_pressed())
                && !ctx
                    .pointer_interact_pos()
                    .is_some_and(|pos| area.response.rect.contains(pos));
            if done || outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.link_actions = None;
            }
        }
        if let Some(Link::Url(url)) = self.link_asking.clone() {
            let mut answer = None;
            let modal = egui::Modal::new("link-routing".into())
                .frame(controls::dialog_frame(ctx))
                .show(ctx, |ui| {
                    ui.set_width(420.0);
                    ui.label(RichText::new("Where should links open?").size(16.0).strong());
                    ui.label(
                        RichText::new(
                            "Links from the terminal can open in Ruca's browser or your system browser. You can change this in Settings.",
                        )
                        .size(13.0)
                        .weak(),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if controls::primary_button(ui, true, "Open in Ruca").clicked() {
                            answer = Some(true);
                        }
                        if controls::ghost_button(ui, true, "Open in default browser").clicked() {
                            answer = Some(false);
                        }
                    });
                });
            if let Some(in_ruca) = answer {
                self.settings.links_in_ruca = Some(in_ruca);
                self.link_asking = None;
                self.open_url(ctx, &url, in_ruca);
            } else if modal.should_close() {
                self.link_asking = None;
            }
        }
    }

    /// The workbench split in two groups: the second, below or beside, before or after the
    /// first, heads its half with its own strip. A press in a half gives its group the keyboard.
    fn split_contents(
        &mut self,
        ui: &mut Ui,
        path: PathBuf,
        first: usize,
        second: usize,
        down: bool,
        before: bool,
    ) {
        let p = theme::palette(ui.ctx());
        let pressed = ui.input(|i| {
            i.pointer
                .any_pressed()
                .then(|| i.pointer.interact_pos())
                .flatten()
        });
        let id = egui::Id::new("tab-group");
        let mut second_half = |ui: &mut Ui| {
            let rect = ui.max_rect();
            egui::TopBottomPanel::top("tab-group-strip")
                .frame(controls::surface(p.frame()))
                .show_separator_line(false)
                .exact_height(HEADER_HEIGHT)
                .show_inside(ui, |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("tab-group-tabs")
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.allocate_ui_with_layout(
                                vec2(ui.available_width(), HEADER_HEIGHT),
                                Layout::left_to_right(Align::Min),
                                |ui| self.tab_buttons(ui, true),
                            );
                        });
                });
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show_inside(ui, |ui| {
                    self.tab_contents(ui, path.clone(), second, true, down && before)
                });
            rect
        };
        // Orca's gutter between groups draws its own handle: egui's line stays off.
        let other = controls::panel_edge(ui, Stroke::NONE, Stroke::NONE, |ui, own| {
            if down {
                let space = ui.available_height();
                let panel = if before {
                    egui::TopBottomPanel::top(id)
                } else {
                    egui::TopBottomPanel::bottom(id)
                };
                panel
                    .frame(egui::Frame::NONE)
                    .show_separator_line(false)
                    .resizable(true)
                    .default_height(space / 2.0)
                    .height_range(120.0..=(space - 120.0).max(120.0))
                    .show_inside(ui, |ui| {
                        own(ui);
                        second_half(ui)
                    })
                    .inner
            } else {
                let space = ui.available_width();
                let panel = if before {
                    egui::SidePanel::left(id)
                } else {
                    egui::SidePanel::right(id)
                };
                panel
                    .frame(egui::Frame::NONE)
                    .show_separator_line(false)
                    .resizable(true)
                    .default_width(space / 2.0)
                    .width_range(200.0..=(space - 200.0).max(200.0))
                    .show_inside(ui, |ui| {
                        own(ui);
                        second_half(ui)
                    })
                    .inner
            }
        });
        let main = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show_inside(ui, |ui| {
                let rect = ui.max_rect();
                self.tab_contents(ui, path.clone(), first, true, down && !before);
                rect
            })
            .inner;
        // The gutter is the last 6pt of the group before it, over both cards' edges.
        let earlier = if before { other } else { main };
        let gutter = if down {
            earlier.with_min_y(earlier.bottom() - theme::GUTTER)
        } else {
            earlier.with_min_x(earlier.right() - theme::GUTTER)
        };
        if let Some(handle) = controls::panel_handle(ui.ctx(), id) {
            controls::gutter_handle(ui, &handle, gutter, down);
        }
        // The half pressed in has the keyboard: its tab comes to the front.
        let wanted = pressed.and_then(|at| {
            if other.contains(at) {
                Some(second)
            } else if main.contains(at) {
                Some(first)
            } else {
                None
            }
        });
        if let Some(index) = wanted
            && let Some(tabs) = self.benches.get_mut(&path)
            && tabs.front != index
        {
            tabs.focus(index);
        }
    }

    /// Draws the tab at `index` of the workspace's strip as Orca's E′ lays it on the frame: a
    /// terminal tab's panes are cards of their own, any other tab is one card. `groups` says
    /// the work area holds more than one, so the card shows its edge; `above` that another
    /// lies below it, past a gap. The frame shows at the window's right edge too.
    fn tab_contents(
        &mut self,
        ui: &mut Ui,
        path: PathBuf,
        index: usize,
        groups: bool,
        above: bool,
    ) {
        let p = theme::palette(ui.ctx());
        let gap = egui::Margin {
            right: theme::GUTTER as i8,
            bottom: if above { theme::GUTTER as i8 } else { 0 },
            ..Default::default()
        };
        let tab = self
            .benches
            .get(&path)
            .and_then(|tabs| tabs.list.get(index));
        let (fill, inset) = match tab {
            Some(Tab::Terminal(_)) => {
                egui::Frame::NONE
                    .outer_margin(gap)
                    .show(ui, |ui| self.tab_body(ui, path, index, groups));
                return;
            }
            // Orca's editor card: room above the text, and below for the scrollbars to clear
            // the rounded corners.
            Some(Tab::File(_)) => (
                p.editor_surface,
                egui::Margin {
                    top: 6,
                    bottom: 8,
                    ..Default::default()
                },
            ),
            Some(Tab::Changes) => (p.editor_surface, egui::Margin::ZERO),
            _ => (p.background, egui::Margin::ZERO),
        };
        let edge = if groups {
            theme::pane_border(fill, false)
        } else {
            Color32::TRANSPARENT
        };
        controls::card(fill, edge)
            .inner_margin(inset)
            .outer_margin(gap)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                self.tab_body(ui, path, index, groups);
            });
    }

    /// What Orca's row under a chat's composer says of the workspace at `path`, unless its
    /// setting hides the row: the name its card gives it and where its checkout stands.
    fn composer_details(&self, path: &Path) -> Option<crate::chat::Details> {
        let w = self.workspaces.iter().find(|w| w.path == path)?;
        self.settings
            .composer_details
            .then(|| crate::chat::Details {
                name: crate::sidebar::card_title(w, self.metadata.get(path)).to_owned(),
                kind: self.is_git().then_some(if w.is_main {
                    "Main checkout"
                } else {
                    "Worktree"
                }),
                branch: w.branch.clone(),
                head: w.head.clone(),
            })
    }

    fn tab_body(&mut self, ui: &mut Ui, path: PathBuf, index: usize, groups: bool) {
        // The sessions review notes can go to, read before the tab is borrowed.
        let running: Vec<(Uuid, String)> = self
            .benches
            .get(&path)
            .into_iter()
            .flat_map(|tabs| tabs.terminals())
            .flat_map(|split| split.leaves())
            .filter(|terminal| !terminal.ended)
            .map(|terminal| (terminal.id(), terminal.label().to_owned()))
            .collect();
        // One editor serves the workspace: a second file in view waits for its turn.
        let active = self
            .explorer
            .as_ref()
            .and_then(|e| e.documents.get(e.active));
        let active = active.map(|document| document.path.clone());
        let quick = self.quick_commands_here();
        let details = self.composer_details(&path);
        let front = self
            .benches
            .get_mut(&path)
            .and_then(|tabs| tabs.list.get_mut(index));
        // Orca's Continue in CLI from a chat, started once the tab is drawn.
        let mut resume = None;
        let here = path.clone();
        match front {
            // shortcut: one file is edited at a time, give each file tab its own editor state to show two.
            Some(Tab::File(file)) if Some(&*file) != active.as_ref() => {
                controls::empty_state(ui, "The other file in view is the one being edited.");
            }
            Some(Tab::Terminal(split)) => match split.show(ui, &quick, groups) {
                Some((pane, Action::Split { down })) => {
                    self.start_session(ui.ctx(), path, vec![], Some((pane, down)));
                }
                Some((pane, Action::Stop)) => self.close_pane(&path, pane),
                Some((pane, Action::Swap(other))) => {
                    let old = split.leaves()[0].id().to_string();
                    split.swap(&|t: &Terminal| t.id() == pane, &|t: &Terminal| {
                        t.id() == other
                    });
                    let new = split.leaves()[0].id().to_string();
                    if let Some(tabs) = self.benches.get_mut(&path) {
                        tabs.remap_key(&old, &new);
                    }
                }
                Some((pane, Action::Restart)) => {
                    let ended = split.leaves().into_iter().find(|t| t.id() == pane);
                    if let Some(argv) = ended.map(|t| t.restart_argv(&self.installed_agents)) {
                        self.start_session(ui.ctx(), path, argv, Some((pane, false)));
                        if let Some(launch) = &mut self.session_start {
                            launch.replaces = true;
                        }
                    }
                }
                Some((_, Action::Open(link, click))) => self.open_link(ui.ctx(), link, click),
                Some((_, Action::AddToChat(text))) => {
                    self.chat_panes
                        .entry(path.clone())
                        .or_default()
                        .add_to_composer(&crate::chat::quote(&text));
                    self.benches
                        .entry(path.clone())
                        .or_default()
                        .reveal(Tab::Chat);
                }
                // The split settles its own sizes.
                Some((_, Action::Equalize)) | None => {}
            },
            Some(Tab::Draft(id)) => {
                let id = *id;
                let tabs = self.benches.get_mut(&path).unwrap();
                let chat = tabs.chat_draft(id, &self.installed_agents);
                ui.push_id(("chat-draft", &path, id), |ui| {
                    chat.show(
                        ui,
                        &self.sessions,
                        &path,
                        &mut self.settings.chat_width,
                        details.as_ref(),
                    );
                });
            }
            Some(Tab::Chat) => {
                let chat = self.chat_panes.entry(path.clone()).or_default();
                let width = &mut self.settings.chat_width;
                chat.show(ui, &self.sessions, &path, width, details.as_ref());
                // Orca's Open in new tab: the conversation in a tab of its own.
                let opened = chat.take_open_tab();
                // Orca opens a reply's file links in the editor.
                if let Some(file) = crate::chat::take_file_link(ui.ctx(), &path) {
                    self.next = Some(Navigation::File(file));
                }
                if let Some(opened) = opened {
                    self.benches.entry(path.clone()).or_default().reveal(opened);
                }
                resume = self
                    .chat_panes
                    .get_mut(&path)
                    .and_then(|chat| chat.continue_cli.take());
            }
            Some(Tab::Conversation(id, title)) => {
                let chat = self
                    .conversations
                    .entry(*id)
                    .or_insert_with(|| crate::chat::Chat::of(*id));
                let width = &mut self.settings.chat_width;
                chat.show(ui, &self.sessions, &path, width, details.as_ref());
                resume = chat.continue_cli.take();
                // The tab keeps the chat's name as it changes.
                if let Some(now) = chat.title()
                    && now != *title
                {
                    *title = now;
                }
                if let Some(file) = crate::chat::take_file_link(ui.ctx(), &path) {
                    self.next = Some(Navigation::File(file));
                }
            }
            Some(Tab::Browser | Tab::BrowserPage(_)) => {
                let (browser, id) = match front {
                    Some(Tab::BrowserPage(id)) => {
                        let id = *id;
                        let tabs = self.benches.get_mut(&path).expect("the tab's workspace");
                        (tabs.browser_pages.open(id), Some(id))
                    }
                    _ => (&mut self.browser, None),
                };
                browser.engine = self.settings.search_engine.clone();
                // shortcut: the ports as the Ports panel last read them, scan here too if the page should list them unasked.
                browser.servers = self.ports.live(&path).iter().map(|l| l.port).collect();
                ui.push_id(("browser", &path, id), |ui| browser.show(ui));
                if std::mem::take(&mut browser.wants_settings) {
                    self.open_settings(ui.ctx(), Some(crate::settings::Pane::General));
                }
            }
            Some(Tab::Conflicts) => {
                let review = self
                    .conflict_reviews
                    .entry(path.clone())
                    .or_insert_with(|| crate::conflicts::ConflictReview::open(&path));
                if let Some(file) = review.show(ui) {
                    self.next = Some(Navigation::File(file));
                }
            }
            Some(Tab::Graph) => {
                let graph = self
                    .graphs
                    .entry(path.clone())
                    .or_insert_with(|| crate::history::History::open_graph(&path, ui.ctx()));
                graph.show(ui, self.settings.split_diff);
                if let Some(prompt) = graph.take_explain() {
                    self.open_agent_action(path.clone(), "explainChanges", &prompt);
                }
            }
            Some(Tab::Changes) => {
                // The choice of columns is a setting: it outlives the window.
                self.review.split = self.settings.split_diff;
                let ask = self.review.show(ui, &path, &running);
                self.settings.split_diff = self.review.split;
                match ask {
                    Some(crate::review::Ask::Paste(id, text)) => {
                        // The agent reads the notes in its prompt; sending them stays with
                        // the user.
                        let tabs = self.benches.get_mut(&path).into_iter();
                        let panes =
                            tabs.flat_map(|tabs| &mut tabs.list)
                                .filter_map(|tab| match tab {
                                    Tab::Terminal(split) => Some(split.leaves_mut()),
                                    _ => None,
                                });
                        if let Some(terminal) = panes.flatten().find(|t| t.id() == id) {
                            terminal.paste(&text);
                        }
                    }
                    Some(crate::review::Ask::Browse(url)) => {
                        if let Err(e) = self.browser.open(&url, ui.ctx()) {
                            self.error = Some(e.to_string());
                        }
                    }
                    Some(crate::review::Ask::Agent(action, prompt)) => {
                        self.open_agent_action(path.clone(), action, &prompt);
                    }
                    Some(crate::review::Ask::Chat(text)) => {
                        self.chat_panes
                            .entry(path.clone())
                            .or_default()
                            .add_to_composer(&text);
                        self.benches
                            .entry(path.clone())
                            .or_default()
                            .reveal(Tab::Chat);
                    }
                    Some(crate::review::Ask::Preview(file)) => {
                        // Orca's preview to the side: the diff stays in view beside what opens.
                        // It is this tab, which is not the front one once a preview has opened.
                        if let Some(tabs) = self.benches.get_mut(&path) {
                            tabs.side = Some(index);
                        }
                        if crate::diff::preview_of(&file) == Some(crate::diff::Preview::Page) {
                            self.open_page(&path.join(&file), ui.ctx());
                        } else {
                            self.previews.insert(file.clone());
                            self.next = Some(Navigation::File(file));
                        }
                    }
                    None => {}
                }
            }
            Some(Tab::File(_)) => self.editor(ui),
            Some(Tab::Image(file)) => {
                let file = file.clone();
                self.picture(ui, &path, &file);
            }
            // A workspace with no tab left offers the page that starts a session.
            Some(Tab::NewSession) | None => self.session_page(ui, path),
        }
        if let Some(argv) = resume {
            self.start_terminal(ui.ctx(), here, argv, None);
        }
    }

    fn editor(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        // Orca's editor font, for the code and its highlighting alike.
        let size = egui::TextStyle::Monospace.resolve(ui.style()).size;
        let font = theme::editor_font(ui.ctx(), size);
        ui.style_mut()
            .text_styles
            .insert(egui::TextStyle::Monospace, font);
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        let Some(doc) = explorer.documents.get_mut(explorer.active) else {
            return;
        };
        let mut save = false;
        let markdown = doc
            .path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"));
        let mut preview = markdown && self.previews.contains(&doc.path);
        // `editor.markdownPreview`, read here so a terminal keeps the same keys for paste.
        let mut toggle = markdown
            && ui.input_mut(|i| {
                i.consume_key(
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                    egui::Key::V,
                )
            });
        let full = self
            .workspace
            .as_ref()
            .map(|w| w.join(&doc.path))
            .unwrap_or_default();
        let (mut header_rename, mut header_renamed) = (None::<String>, None::<bool>);
        let title = controls::toolbar(ui, p.card, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                save = controls::primary_button(ui, doc.dirty(), "Save").clicked();
                if controls::ghost_button(ui, true, "Reload").clicked() {
                    self.next = Some(Navigation::Reload);
                }
                let label = if preview { "Source" } else { "Preview" };
                if markdown {
                    let switch = controls::ghost_button(ui, true, label);
                    toggle |= switch.clicked();
                    // Orca's view switcher menu: the view Markdown files open in.
                    switch.context_menu(|ui| {
                        ui.label(RichText::new("Default Markdown view").size(11.0).weak());
                        let view = &mut self.settings.markdown_view;
                        ui.selectable_value(view, "source".to_owned(), "Source");
                        ui.selectable_value(view, "preview".to_owned(), "Preview");
                    });
                    if controls::small_icon_button(ui, Icon::List, "Table of Contents").clicked() {
                        self.md_toc = !self.md_toc;
                    }
                }
                // Orca's More actions.
                let more = controls::small_icon_button(ui, Icon::Ellipsis, "More actions");
                egui::Popup::menu(&more)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.checkbox(&mut self.settings.word_wrap, "Word Wrap");
                        ui.checkbox(&mut self.settings.show_whitespace, "Show Whitespace");
                        if markdown {
                            let mut side = self.side_previews.contains(&doc.path);
                            if ui.checkbox(&mut side, "Preview to the Side").changed() {
                                if side {
                                    self.side_previews.insert(doc.path.clone());
                                } else {
                                    self.side_previews.remove(&doc.path);
                                }
                            }
                        }
                    });
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    // Orca's path: a click renames the file there, its menu copies it.
                    if let Some(typed) = &mut self.header_rename {
                        let field = ui.add(
                            egui::TextEdit::singleline(typed)
                                .font(theme::mono(12.0))
                                .desired_width(240.0),
                        );
                        if !field.has_focus() && !field.lost_focus() {
                            field.request_focus();
                        }
                        if field.lost_focus() {
                            header_renamed = Some(ui.input(|i| i.key_pressed(egui::Key::Enter)));
                        }
                        return field.id;
                    }
                    let name = doc
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let path = ui
                        .add(
                            Label::new(
                                RichText::new(doc.path.display().to_string())
                                    .font(theme::mono(12.0))
                                    .color(p.muted_foreground),
                            )
                            .truncate()
                            .sense(egui::Sense::click()),
                        )
                        .on_hover_text(format!("Rename file {name}"));
                    if path.clicked() {
                        header_rename = Some(name);
                    }
                    path.context_menu(|ui| {
                        if ui.button("Copy Path").clicked() {
                            crate::toast::copy(ui.ctx(), full.display().to_string(), "path");
                            ui.close();
                        }
                        if ui.button("Copy Relative Path").clicked() {
                            crate::toast::copy(
                                ui.ctx(),
                                doc.path.display().to_string(),
                                "relative path",
                            );
                            ui.close();
                        }
                        if ui.button("Rename").clicked() {
                            header_rename = Some(
                                doc.path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default(),
                            );
                            ui.close();
                        }
                        if markdown && ui.button("Open Markdown Preview").clicked() {
                            toggle = !preview;
                            ui.close();
                        }
                    });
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
        if header_rename.is_some() {
            self.header_rename = header_rename;
        }
        // Orca's banner for edits over a file that changed on disk.
        let mut disk = None;
        if doc.dirty() && doc.stale {
            let warn = theme::palette(ui.ctx()).status_warning;
            controls::toolbar(ui, p.card, |ui| {
                ui.colored_label(warn, "⚠");
                ui.label(
                    RichText::new(
                        "This file changed on disk while you have unsaved edits. Overwrite replaces the newer disk content.",
                    )
                    .size(12.0),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if controls::ghost_button(ui, true, "Keep My Edits")
                        .on_hover_text(
                            "Keeps your version. Your next save replaces the version on disk.",
                        )
                        .clicked()
                    {
                        disk = Some(Disk::Keep);
                    }
                    if controls::ghost_button(ui, true, "Overwrite").clicked() {
                        disk = Some(Disk::Overwrite);
                    }
                    if controls::ghost_button(ui, true, "Reload from Disk").clicked() {
                        disk = Some(Disk::Reload);
                    }
                });
            });
        }
        if let Some(disk) = disk {
            let Some(explorer) = &mut self.explorer else {
                return;
            };
            let done = match disk {
                Disk::Reload => explorer.reload(),
                Disk::Keep => explorer.keep_edits(),
                Disk::Overwrite => explorer.keep_edits().map(|()| {
                    self.save_file();
                }),
            };
            if let Err(e) = done {
                self.error = Some(e.to_string());
            }
            return;
        }
        // The header's rename, kept with Enter and dropped when the field is left.
        if let Some(done) = header_renamed
            && let Some(name) = self.header_rename.take()
            && done
        {
            let path = doc.path.clone();
            if path
                .file_name()
                .is_some_and(|n| n.to_string_lossy() != name.trim())
            {
                let name = name.trim().to_owned();
                if let Err(e) = self.change_entry(crate::sidebar::Prompt::Rename { path, name }) {
                    self.error = Some(e.to_string());
                }
            }
            return;
        }
        if toggle {
            preview = !preview;
            if !self.previews.remove(&doc.path) {
                self.previews.insert(doc.path.clone());
            }
        }
        // Orca's Markdown: its table of contents, and a preview in place or to the side.
        let side = markdown && self.side_previews.contains(&doc.path);
        // Orca's HorizontalCollapse: the contents fold in and out sideways, easing out fast,
        // and fade over 160ms in, 180ms out. Both run every frame, so each starts from where
        // it rests rather than at its end.
        let toc_id = egui::Id::new(("md-toc", &doc.path));
        let toc = controls::fold(
            ui.ctx(),
            toc_id.with("fold"),
            self.md_toc,
            easing::exponential_out,
        );
        let fade = ui.ctx().animate_bool_with_time_and_easing(
            toc_id.with("fade"),
            self.md_toc,
            if self.md_toc { 0.16 } else { 0.18 },
            easing::quadratic_out,
        );
        if markdown && (preview || side || toc > 0.0) {
            let path = doc.path.clone();
            let (front, body) = crate::markdown::split_front_matter(&doc.text);
            let first_line = doc.text[..doc.text.len() - body.len()].lines().count() + 1;
            let front = front.map(str::to_owned);
            let dir = path.parent().map(Path::to_owned).unwrap_or_default();
            let source_body = body.to_owned();
            if toc > 0.0 {
                let found = crate::markdown::sections(&source_body, first_line);
                let mut list = |ui: &mut Ui| {
                    // The panel keeps its width, as Orca's does, for the fold to open to.
                    ui.set_min_width(ui.available_width());
                    ui.label(RichText::new("Table of Contents").size(12.0).strong());
                    egui::ScrollArea::vertical()
                        .id_salt("md-toc-list")
                        .show(ui, |ui| {
                            for (index, section) in
                                found.iter().enumerate().filter(|(_, s)| s.level > 0)
                            {
                                ui.horizontal(|ui| {
                                    ui.add_space(12.0 * (section.level - 1) as f32);
                                    if ui.link(&section.title).clicked() {
                                        if preview {
                                            self.md_scroll_to = Some(index);
                                        } else {
                                            self.reveal_line = Some((path.clone(), section.line));
                                        }
                                    }
                                });
                            }
                        });
                };
                let frame = Frame::new().fill(p.card).inner_margin(Margin::same(8));
                if toc < 1.0 {
                    // While it moves, the list keeps its width and comes in with the panel's
                    // inner edge, titles first, as Orca's does from the other side; the
                    // panel's own width waits under its id.
                    let open = egui::containers::panel::PanelState::load(ui.ctx(), toc_id)
                        .map_or(220.0, |state| state.rect.width());
                    egui::SidePanel::right(toc_id.with("folding"))
                        .resizable(false)
                        .exact_width(open * toc)
                        .frame(frame)
                        .show_inside(ui, |ui| {
                            let shown = ui.max_rect();
                            let whole = shown.with_max_x(shown.left() + open - 16.0);
                            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(whole));
                            ui.multiply_opacity(fade);
                            list(&mut ui);
                        });
                } else {
                    // Orca's table of contents edge: a 4pt `ring` tint, 20% under the
                    // pointer and 30% while dragged.
                    let tint = |alpha: f32| Stroke::new(4.0_f32, p.ring.gamma_multiply(alpha));
                    controls::panel_edge(ui, tint(0.2), tint(0.3), |ui, own| {
                        egui::SidePanel::right(toc_id)
                            .default_width(220.0)
                            .frame(frame)
                            .show_inside(ui, |ui| {
                                own(ui);
                                list(ui);
                            });
                    });
                }
            }
            if preview || side {
                let explorer = self.explorer.as_ref();
                let root = self.workspace.clone().unwrap_or_default();
                let shown = crate::markdown::with_pictures(
                    ui.ctx(),
                    &source_body,
                    &root,
                    &dir,
                    &mut self.md_images,
                    |picture| explorer?.picture(picture).ok(),
                );
                let scroll_to = self.md_scroll_to.take();
                let cache = &mut self.markdown;
                let mut draw = |ui: &mut Ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(("preview", &path))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            Frame::new()
                                .inner_margin(Margin::symmetric(24, 16))
                                .show(ui, |ui| {
                                    ui.set_max_width(ui.available_width().min(820.0));
                                    crate::markdown::show(
                                        ui,
                                        cache,
                                        &shown,
                                        first_line,
                                        front.as_deref(),
                                        scroll_to,
                                    );
                                });
                        });
                };
                if preview {
                    draw(ui);
                    if save
                        | ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S))
                    {
                        self.save_file();
                    }
                    return;
                }
                // Orca's Preview to the Side: the source stays, the preview beside it.
                egui::SidePanel::right(egui::Id::new(("md-side", &path)))
                    .default_width(ui.available_width() / 2.0)
                    .resizable(true)
                    .frame(Frame::new())
                    .show_inside(ui, draw);
            }
        }
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        let Some(doc) = explorer.documents.get_mut(explorer.active) else {
            return;
        };
        // The find bar changes the text before it is laid out, and names what to show.
        let mut edited = false;
        let mut found = vec![];
        let mut reveal = None;
        let mut closed = false;
        if let Some(find) = &mut self.find {
            let now = find.found(&doc.text);
            let step = find.bar(ui, &now);
            match step {
                Some(Step::Next | Step::Previous) => {
                    reveal = match find::line_query(&find.query) {
                        Some(line) => {
                            let at = find::line_start(&doc.text, line);
                            Some(at..at)
                        }
                        None => find.step(&now, step == Some(Step::Next)),
                    };
                }
                Some(Step::Replace) => {
                    reveal = find.replace(&mut doc.text);
                    edited = true;
                }
                Some(Step::ReplaceAll) => {
                    find.replace_all(&mut doc.text);
                    edited = true;
                }
                Some(Step::Close) => closed = true,
                None => {}
            }
            found = find.found(&doc.text);
        }
        let current = self.find.as_ref().and_then(|find| find.current.clone());
        if closed {
            self.find = None;
        }
        // Closing the bar gives the editor the keyboard back.
        let mut focus = closed;
        // A line asked for from a search result, once its file is the one shown.
        if self
            .reveal_line
            .as_ref()
            .is_some_and(|(path, _)| path == &doc.path)
            && let Some((_, line)) = self.reveal_line.take()
        {
            let at = find::line_start(&doc.text, line);
            reveal = Some(at..at);
            focus = true;
        }
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
        let rows = ((ui.available_height() - 20.0) / row_height).max(16.0) as usize;
        // The gutter is as wide as the last line's number.
        let lines = doc.text.bytes().filter(|byte| *byte == b'\n').count() + 1;
        let digits = lines.to_string().len().max(2) as f32;
        let gutter = digits * ui.fonts(|fonts| fonts.glyph_width(&font, '0')) + 16.0;
        // Colors follow the file's extension. Every edit highlights the whole text again.
        // shortcut: larger files stay plain to keep typing responsive, highlight incrementally to lift the limit.
        let language = doc
            .path
            .extension()
            .and_then(|e| e.to_str())
            .filter(|_| doc.text.len() <= HIGHLIGHT_LIMIT)
            .map(str::to_owned);
        // Wrapped, the text is as wide as the pane; otherwise as wide as its lines. Measured
        // here: inside an area that scrolls sideways there is no edge to wrap at.
        let width = if self.settings.word_wrap {
            ui.available_width()
        } else {
            f32::INFINITY
        };
        let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
            let mut job = match &language {
                Some(language) => egui_extras::syntax_highlighting::highlight(
                    ui.ctx(),
                    ui.style(),
                    &egui_extras::syntax_highlighting::CodeTheme::from_style(ui.style()),
                    text.as_str(),
                    language,
                ),
                None => egui::text::LayoutJob::simple(
                    text.as_str().to_owned(),
                    egui::TextStyle::Monospace.resolve(ui.style()),
                    ui.visuals().text_color(),
                    wrap_width,
                ),
            };
            job.wrap.max_width = wrap_width;
            ui.fonts(|fonts| fonts.layout_job(job))
        };
        // Orca's inline blame of the cursor line, once it has been read.
        let inline = self
            .blame
            .of_file(&doc.path)
            .filter(|_| self.settings.inline_blame && !doc.dirty())
            .map(|(line, blame)| {
                (
                    line as usize,
                    blame.line(crate::blame::now()),
                    blame.clone(),
                )
            });
        let mut gutter_copy = None::<(usize, Gutter)>;
        let mut selection_note = None::<crate::diff::Note>;
        let mut added_to_chat = None::<String>;
        let gutter_width = gutter;
        let show_whitespace = self.settings.show_whitespace;
        let cursor = egui::ScrollArea::both()
            .id_salt((&self.workspace, &doc.path))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Matches are painted under the text, once the text says where they are.
                let marks = ui.painter().add(egui::Shape::Noop);

                let output = egui::TextEdit::multiline(&mut doc.text)
                    .id_salt((&self.workspace, &doc.path))
                    .code_editor()
                    .frame(false)
                    .margin(Margin {
                        left: (12.0 + gutter) as i8,
                        right: 12,
                        top: 8,
                        bottom: 8,
                    })
                    .desired_width(width)
                    .desired_rows(rows)
                    .layouter(&mut layouter)
                    .show(ui);
                let response = output.response.labelled_by(title);
                if response.changed() {
                    edited = true;
                    // The matches were found in the text this edit replaced.
                    found = match &self.find {
                        Some(find) => find.found(&doc.text),
                        None => vec![],
                    };
                }
                if focus {
                    response.request_focus();
                }
                let text = doc.text.as_str();
                let origin = output.galley_pos.to_vec2();
                // Orca's bracket matching: the bracket by the cursor and its partner, boxed.
                if let Some(range) = output.state.cursor.char_range()
                    && let Some((a, b)) = find::bracket_pair(&doc.text, range.primary.index)
                {
                    use egui::text::CCursor;
                    for at in [a, b] {
                        let left = output.galley.pos_from_cursor(CCursor::new(at));
                        let right = output.galley.pos_from_cursor(CCursor::new(at + 1));
                        let rect = egui::Rect::from_min_max(
                            left.min,
                            pos2(right.min.x.max(left.min.x + 4.0), left.max.y),
                        )
                        .translate(origin);
                        ui.painter().rect_stroke(
                            rect,
                            2.0,
                            (1.0, p.muted_foreground.gamma_multiply(0.7)),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                let clip = ui.clip_rect();
                // The galley counts characters, the matches bytes.
                let (mut byte, mut chars) = (0, 0);
                let ranges: Vec<_> = found
                    .iter()
                    .map(|m| {
                        chars += text[byte..m.start].chars().count();
                        byte = m.start;
                        (
                            chars..chars + text[m.clone()].chars().count(),
                            current.as_ref() == Some(m),
                        )
                    })
                    .collect();
                let highlight = Color32::from_rgb(0xfa, 0xcc, 0x15);
                let mut shapes = vec![];
                let (mut start, mut line, mut numbered) = (0, 1, true);
                for row in &output.galley.rows {
                    let count = row.char_count_including_newline();
                    let rect = row.rect().translate(origin);
                    if rect.bottom() >= clip.top() && rect.top() <= clip.bottom() {
                        if numbered {
                            ui.painter().text(
                                pos2(output.galley_pos.x - 12.0, rect.center().y),
                                egui::Align2::RIGHT_CENTER,
                                line,
                                font.clone(),
                                p.muted_foreground.gamma_multiply(0.7),
                            );
                            // Orca's gutter menu on the line's number.
                            let gutter = egui::Rect::from_x_y_ranges(
                                output.galley_pos.x - gutter_width..=output.galley_pos.x - 4.0,
                                rect.y_range(),
                            );
                            ui.interact(
                                gutter,
                                ui.id().with(("gutter", line)),
                                egui::Sense::click(),
                            )
                            .context_menu(|ui| {
                                for (label, kind) in [
                                    ("Copy Path to Line", Gutter::Path),
                                    ("Copy Rel. Path to Line", Gutter::Relative),
                                    ("Copy Remote URL", Gutter::Remote),
                                ] {
                                    if ui.button(label).clicked() {
                                        gutter_copy = Some((line, kind));
                                        ui.close();
                                    }
                                }
                            });
                        }
                        // Orca's Show Whitespace: a dot for a space, an arrow for a tab.
                        if show_whitespace {
                            for glyph in &row.glyphs {
                                let mark = match glyph.chr {
                                    ' ' => "·",
                                    '\t' => "→",
                                    _ => continue,
                                };
                                ui.painter().text(
                                    pos2(
                                        rect.left() + glyph.pos.x + glyph.advance_width / 2.0,
                                        rect.center().y,
                                    ),
                                    egui::Align2::CENTER_CENTER,
                                    mark,
                                    font.clone(),
                                    p.muted_foreground.gamma_multiply(0.5),
                                );
                            }
                        }
                        let first = ranges.partition_point(|(m, _)| m.end <= start);
                        for (m, current) in ranges[first..]
                            .iter()
                            .take_while(|(m, _)| m.start < start + count)
                        {
                            let left = rect.left() + row.x_offset(m.start.saturating_sub(start));
                            let right = rect.left() + row.x_offset(m.end - start);
                            let mark = Rect::from_x_y_ranges(left..=right, rect.y_range());
                            shapes.push(egui::Shape::rect_filled(
                                mark,
                                2.0,
                                highlight.gamma_multiply(0.25),
                            ));
                            // The current match is outlined: a stronger fill would hide it.
                            if *current {
                                shapes.push(egui::Shape::rect_stroke(
                                    mark,
                                    2.0,
                                    (1.0, highlight),
                                    egui::StrokeKind::Outside,
                                ));
                            }
                        }
                    }
                    let last = row.ends_with_newline
                        || std::ptr::eq(row, output.galley.rows.last().unwrap_or(row));
                    if let Some((at, said, blame)) = &inline
                        && *at == line
                        && last
                    {
                        let shown = ui.painter().text(
                            pos2(rect.right() + 24.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            said,
                            font.clone(),
                            p.muted_foreground.gamma_multiply(0.8),
                        );
                        ui.interact(shown, ui.id().with("inline-blame"), egui::Sense::hover())
                            .on_hover_ui(|ui| crate::blame::card(ui, blame));
                    }
                    start += count;
                    numbered = row.ends_with_newline;
                    line += usize::from(numbered);
                }
                ui.painter().set(marks, egui::Shape::Vec(shapes));
                if let Some(range) = reveal.filter(|range| text.get(range.clone()).is_some()) {
                    use egui::text::{CCursor, CCursorRange};
                    let from = text[..range.start].chars().count();
                    let to = from + text[range].chars().count();
                    let mut state = output.state.clone();
                    state.cursor.set_char_range(Some(CCursorRange::two(
                        CCursor::new(from),
                        CCursor::new(to),
                    )));
                    state.store(ui.ctx(), response.id);
                    let at = output.galley.pos_from_cursor(CCursor::new(from));
                    ui.scroll_to_rect(at.translate(origin), Some(Align::Center));
                }
                // egui's field collapses the selection on a right press: the one from before
                // is put back, for the menu to act on.
                let right = response.hovered() && ui.input(|i| i.pointer.secondary_pressed());
                let mut selected = output.state.cursor.char_range();
                let chars = text.chars().count();
                if right
                    && let Some(kept) = self.kept_selection.filter(|r| {
                        !r.is_empty() && r.primary.index.max(r.secondary.index) <= chars
                    })
                {
                    let mut state = output.state.clone();
                    state.cursor.set_char_range(Some(kept));
                    state.store(ui.ctx(), response.id);
                    selected = Some(kept);
                } else if !right {
                    self.kept_selection = selected;
                }
                // A selection's menu: Orca's Add to chat, and on Markdown its review note,
                // both from the selection's lines.
                if let Some(range) = selected.filter(|r| !r.is_empty()) {
                    let byte_of = |index: usize| {
                        text.char_indices()
                            .nth(index)
                            .map_or(text.len(), |(b, _)| b)
                    };
                    let first = byte_of(range.primary.index.min(range.secondary.index));
                    let last = byte_of(range.primary.index.max(range.secondary.index));
                    let line = text[..first].matches('\n').count() as u32 + 1;
                    let end_line = line
                        + text[first..last]
                            .trim_end_matches('\n')
                            .matches('\n')
                            .count() as u32;
                    response.context_menu(|ui| {
                        if ui.button("Add to chat").clicked() {
                            let lines = if end_line > line {
                                format!("{line}-{end_line}")
                            } else {
                                line.to_string()
                            };
                            added_to_chat = Some(format!(
                                "{}:{lines}\n```\n{}\n```",
                                doc.path.display(),
                                text[first..last].trim_end_matches('\n')
                            ));
                            ui.close();
                        }
                        if !markdown {
                            return;
                        }
                        ui.separator();
                        let typed = &mut self.selection_note;
                        ui.set_width(280.0);
                        ui.label(
                            RichText::new(format!("{}:{line}", doc.path.display()))
                                .font(theme::mono(12.0)),
                        );
                        ui.add(
                            egui::TextEdit::singleline(typed)
                                .hint_text("Note for the agent")
                                .desired_width(f32::INFINITY),
                        );
                        if controls::ghost_button(ui, !typed.trim().is_empty(), "Add Review Note")
                            .clicked()
                        {
                            selection_note = Some(crate::diff::Note {
                                path: doc.path.display().to_string(),
                                line,
                                text: typed.trim().to_owned(),
                                sent: false,
                            });
                            typed.clear();
                            ui.close();
                        }
                    });
                }
                // The next step starts from where the cursor is, focused or not.
                output.state.cursor.char_range().map(|range| {
                    text.char_indices()
                        .nth(range.primary.index)
                        .map_or(text.len(), |(byte, _)| byte)
                })
            })
            .inner;
        if let (Some(find), Some(cursor)) = (&mut self.find, cursor) {
            find.cursor = cursor;
        }
        if edited {
            self.edited_at = Some(std::time::Instant::now());
        }
        // Lines of a file with edits no longer match the ones Git would blame.
        self.caret = cursor.filter(|_| !doc.dirty()).map(|byte| {
            let line = doc.text.as_bytes()[..byte]
                .iter()
                .filter(|b| **b == b'\n')
                .count();
            (doc.path.clone(), line as u32 + 1)
        });
        save |= ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
        if save {
            self.save_file();
        }
        if let Some((line, kind)) = gutter_copy {
            self.copy_line_reference(ui.ctx(), line, kind);
        }
        if let Some(text) = added_to_chat
            && let Some(workspace) = self.workspace.clone()
        {
            self.chat_panes
                .entry(workspace.clone())
                .or_default()
                .add_to_composer(&text);
            self.benches
                .entry(workspace)
                .or_default()
                .reveal(crate::tabs::Tab::Chat);
        }
        if let Some(note) = selection_note
            && let Some(workspace) = self.workspace.clone()
        {
            self.review.notes.entry(workspace).or_default().push(note);
            crate::toast::info(ui.ctx(), "Added review note");
        }
    }

    /// Shows a picture of the workspace, scaled down to fit when it is larger than the pane.
    fn picture(&mut self, ui: &mut Ui, workspace: &Path, file: &Path) {
        let p = theme::palette(ui.ctx());
        let Some(explorer) = &self.explorer else {
            return;
        };
        let uri = format!("bytes://{}", workspace.join(file).display());
        // Orca's viewer: fit to the pane, or a scale of the picture's own size.
        let zoom = &mut self.picture_zoom;
        let mut copy = false;
        controls::toolbar(ui, p.card, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if controls::ghost_button(ui, true, "Reload").clicked() {
                    self.pictures.remove(&uri);
                    ui.ctx().forget_image(&uri);
                }
                copy = controls::ghost_button(ui, true, "Copy as PNG").clicked();
                if controls::small_icon_button(ui, Icon::Plus, "Zoom in").clicked() {
                    *zoom = Some((zoom.unwrap_or(1.0) * 1.25).min(16.0));
                }
                let shown = zoom.map_or_else(|| "Fit".to_owned(), |z| format!("{:.0}%", z * 100.0));
                ui.label(RichText::new(shown).size(12.0).weak());
                if controls::small_icon_button(ui, Icon::Minus, "Zoom out").clicked() {
                    *zoom = Some((zoom.unwrap_or(1.0) / 1.25).max(0.05));
                }
                if controls::ghost_button(ui, true, "Actual Size").clicked() {
                    *zoom = Some(1.0);
                }
                if controls::ghost_button(ui, zoom.is_some(), "Fit").clicked() {
                    *zoom = None;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(file.display().to_string())
                                .font(theme::mono(12.0))
                                .color(p.muted_foreground),
                        )
                        .truncate(),
                    );
                });
            });
        });
        let read = self.pictures.entry(uri.clone()).or_insert_with(|| {
            let bytes = explorer.picture(file).map_err(|e| e.to_string())?;
            Ok(bytes.into())
        });
        match read {
            Ok(bytes) => {
                if copy {
                    match image::load_from_memory(bytes) {
                        Ok(decoded) => {
                            let rgba = decoded.to_rgba8();
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            ui.ctx()
                                .copy_image(egui::ColorImage::from_rgba_unmultiplied(size, &rgba));
                            crate::toast::info(ui.ctx(), "Copied picture".to_owned());
                        }
                        Err(e) => self.error = Some(format!("Could not copy the picture: {e}")),
                    }
                }
                // Command with the wheel zooms; dragging pans.
                let wheel = ui.input(|i| (i.modifiers.command, i.smooth_scroll_delta.y));
                if wheel.0 && wheel.1 != 0.0 && ui.rect_contains_pointer(ui.max_rect()) {
                    let factor = if wheel.1 > 0.0 { 1.1 } else { 1.0 / 1.1 };
                    *zoom = Some((zoom.unwrap_or(1.0) * factor).clamp(0.05, 16.0));
                }
                let zoom = *zoom;
                egui::ScrollArea::both()
                    .id_salt(&uri)
                    .auto_shrink([false, false])
                    .scroll_source(egui::scroll_area::ScrollSource::ALL)
                    .show(ui, |ui| {
                        let image = egui::Image::from_bytes(uri.clone(), bytes.clone())
                            .alt_text(file.display().to_string());
                        match zoom {
                            None => {
                                ui.centered_and_justified(|ui| {
                                    ui.add(
                                        image
                                            .fit_to_original_size(1.0)
                                            .max_size(ui.available_size()),
                                    );
                                });
                            }
                            Some(scale) => {
                                ui.add(image.fit_to_original_size(scale));
                            }
                        }
                    });
            }
            Err(error) => controls::empty_state(ui, error),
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
        // An agent opened as chat gets its own unsent draft.
        if beside.is_none()
            && let Some(provider) = self.opens_as_chat(&argv)
        {
            self.open_chat_draft(workspace).start_new(provider);
            return;
        }
        self.start_terminal(ctx, workspace, argv, beside);
    }

    /// Starts `argv` in a terminal, whatever Open agents as says: what the agent launch
    /// picker's Launch terminal does.
    pub(crate) fn start_terminal(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        argv: Vec<OsString>,
        beside: Option<(Uuid, bool)>,
    ) {
        if self.session_start.is_some() {
            return;
        }
        if let Some(tabs) = self.benches.get_mut(&workspace) {
            tabs.initial_shell = false;
        }
        // A shell asked for without a program is the one the settings choose, if any.
        let shell = self.settings.terminal_shell.trim();
        let argv = if argv.is_empty() && !shell.is_empty() {
            match shell_argv(shell, &self.settings.shell_arguments) {
                Ok(argv) => argv,
                Err(e) => {
                    self.error = Some(e);
                    return;
                }
            }
        } else {
            argv
        };
        let sessions = self.sessions.clone();
        // A split starts where the pane it splits last said it is, as Orca's does.
        let reported = beside.and_then(|(pane, _)| {
            let tabs = self.benches.get(&workspace)?;
            let terminal = tabs
                .terminals()
                .flat_map(|split| split.leaves())
                .find(|t| t.id() == pane)?;
            terminal.reported_dir().filter(|dir| dir.is_dir())
        });
        let cwd = reported.unwrap_or_else(|| workspace.clone());
        self.session_start = Some(Launch {
            workspace,
            beside,
            replaces: false,
            title: None,
            result: Job::start(ctx, move || Terminal::open(&sessions, &cwd, &argv)),
        });
    }

    /// Places a started session beside the pane it was split from, or in a tab of its own.
    fn finish_session_start(&mut self) {
        let Some(launch) = &self.session_start else {
            return;
        };
        let Some(result) = launch.result.poll() else {
            return;
        };
        let launch = self.session_start.take().unwrap();
        let mut terminal = match result {
            Ok(mut terminal) => {
                if let Some(title) = launch.title {
                    terminal.title = title;
                }
                Some(terminal)
            }
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        };
        // A session started in place of an ended one says so, as Orca's does.
        if launch.replaces
            && let Some(started) = &mut terminal
        {
            let now = std::time::Instant::now();
            started.note = Some(("--- previous session unavailable, started fresh ---", now));
        }
        let tabs = self.benches.entry(launch.workspace).or_default();
        if let Some((pane, down)) = launch.beside
            && let Some(tab) = tabs.list.iter_mut().find(|tab| tab.has_session(pane))
            && let Tab::Terminal(split) = std::mem::replace(tab, Tab::NewSession)
        {
            let old = split.leaves()[0].id().to_string();
            let (split, rest) = split.insert(
                &|t: &Terminal| t.id() == pane,
                down,
                terminal.take().unwrap(),
            );
            terminal = rest;
            // A restart leaves the new pane where the ended one was.
            let split = if launch.replaces && terminal.is_none() {
                split.remove(&|t: &Terminal| t.id() == pane).0
            } else {
                Some(split)
            };
            if let Some(mut split) = split {
                // An expanded pane would hide the new one, however the split was asked for.
                for pane in split.leaves_mut() {
                    pane.expanded = false;
                }
                *tab = Tab::Terminal(split);
                let new = tab.key();
                tabs.remap_key(&old, &new);
            }
        }
        // No pane to split, or it closed while the session started: the session gets a tab.
        if let Some(terminal) = terminal {
            tabs.open_terminal(terminal);
        }
        self.error = None;
        self.history.refresh();
    }

    /// Moves a pane out of its split into a tab of its own in the same strip.
    fn detach_pane(&mut self, workspace: &Path, pane: Uuid) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let Some(index) = tabs.list.iter().position(|tab| tab.has_session(pane)) else {
            return;
        };
        if single(tabs.list.get(index)) {
            return;
        }
        let second = tabs.in_group(index);
        if let Some(terminal) = tabs.remove_pane(index, pane) {
            tabs.open_terminal_in_group(terminal, second);
        }
    }

    /// Stops one terminal pane; its tab goes with the last pane.
    fn close_pane(&mut self, workspace: &Path, pane: Uuid) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let Some(index) = tabs.list.iter().position(|tab| tab.has_session(pane)) else {
            return;
        };
        let removed = tabs.remove_pane(index, pane);
        if let Some(terminal) = removed
            && !terminal.ended
            && let Err(e) = terminal.stop()
        {
            self.error = Some(e.to_string());
        }
        self.history.refresh();
    }

    /// Runs the keyboard command pressed this frame.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        // Keys are waited for only while the shortcuts page is in front: leaving it by any
        // way gives up the change, so the app's keys never stay off.
        if self.page != Page::Settings || self.settings_pane != crate::settings::Pane::Shortcuts {
            self.rebinding = None;
            // Read again when the page opens next.
            (self.mission_control, self.mission_control_read) = (None, None);
        }
        if self.form.is_some()
            || self.prompt.is_some()
            || self.palette.is_some()
            || self.quick_open.is_some()
            // The keys pressed next are a command's new ones, not a command.
            || self.rebinding.is_some()
        {
            return;
        }
        self.zoom_keys(ctx);
        let terminal = self.terminal_has_keyboard();
        // A terminal on another page is not drawn and does not have the keys.
        if terminal && self.page == Page::Workbench {
            shortcuts::leave_to_system(ctx, &self.settings.shortcuts);
        }
        // Orca's Terminal first: a terminal in focus keeps the keys of commands that do not
        // run there.
        let terminal_first =
            self.page == Page::Workbench && self.settings.terminal_first && terminal;
        let chords = &self.settings.shortcuts;
        let Some(command) = shortcuts::pressed(ctx, chords, terminal_first, self.taps.tapped)
        else {
            return;
        };
        self.run_command(ctx, command);
    }

    /// The chat provider an agent's launch opens as, by Orca's Open agents as: only a launch
    /// of the agent as it is, with no prompt carried, and only for an agent the chat runs.
    pub(crate) fn opens_as_chat(&self, argv: &[OsString]) -> Option<ruca_sessions::chat::Provider> {
        let id = ruca_terminal::agents::agent_id(ruca_terminal::agents::program(argv)?)?;
        let chat = match self.settings.agents_open_as.as_str() {
            "chat" => true,
            "per-agent" => self
                .settings
                .agent_surfaces
                .get(id)
                .is_some_and(|s| s == "chat"),
            _ => false,
        };
        let agent = self.agents.iter().find(|a| a.id == id).filter(|_| chat)?;
        let plain = crate::agent_argv(agent, &self.settings, None).ok()?;
        (plain == argv).then_some(())?;
        crate::chat::provider_of(id)
    }

    /// Orca's Source Control agent: the one the settings name, else the default agent, else
    /// the first agent offered that can write a commit message headless.
    pub(crate) fn commit_agent(&self) -> Option<crate::review::CommitAgent> {
        let able = |id: &str| crate::review::headless_args(id, None).is_some();
        let named = |id: &str| self.agents.iter().find(|a| a.id == id && able(a.id));
        let agent = match self.settings.source_control_agent.trim() {
            "" => self
                .agent_preferences
                .default_tui_agent
                .as_deref()
                .and_then(named)
                .or_else(|| self.agents.iter().find(|a| able(a.id))),
            id => named(id),
        }?;
        let program = self
            .settings
            .agent_paths
            .get(agent.id)
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .map_or_else(|| agent.executable.clone(), PathBuf::from);
        let model = self.settings.source_control_model.trim();
        Some(crate::review::CommitAgent {
            id: agent.id,
            program,
            model: (!model.is_empty()).then(|| model.to_owned()),
        })
    }

    /// Orca's gutter copies of the file in front at `line`: its path, its relative path, or
    /// its page on the repository's host at the commit checked out.
    fn copy_line_reference(&mut self, ctx: &egui::Context, line: usize, kind: Gutter) {
        let (Some(workspace), Some(explorer)) = (&self.workspace, &self.explorer) else {
            return;
        };
        let Some(doc) = explorer.documents.get(explorer.active) else {
            return;
        };
        let relative = doc.path.display().to_string();
        let (text, what) = match kind {
            Gutter::Path => (
                format!("{}:{line}", workspace.join(&doc.path).display()),
                "path",
            ),
            Gutter::Relative => (format!("{relative}:{line}"), "relative path"),
            Gutter::Remote => match remote_url(workspace, &relative, line) {
                Some(url) => (url, "remote URL"),
                None => {
                    self.error = Some("This file has no remote to link to.".to_owned());
                    return;
                }
            },
        };
        crate::toast::copy(ctx, text, what);
    }

    /// Whether a terminal pane of the tab in front has the keyboard.
    pub(crate) fn terminal_has_keyboard(&self) -> bool {
        if self.page != Page::Workbench {
            return false;
        }
        self.workspace
            .as_ref()
            .and_then(|w| self.benches.get(w))
            .and_then(|tabs| tabs.front())
            .is_some_and(|tab| {
                matches!(tab, Tab::Terminal(split) if split.leaves().iter().any(|t| t.focused))
            })
    }

    /// Orca's zoom: Command with plus, minus or zero sizes the terminal font while a terminal
    /// has the keyboard, and the whole window otherwise; an overlay says the size for a moment.
    fn zoom_keys(&mut self, ctx: &egui::Context) {
        let command = egui::Modifiers::COMMAND;
        let step = ctx.input_mut(|i| {
            // egui lets Shift pass when matching; Command+Shift+0 and minus are other keys.
            let shift = i.modifiers.shift;
            if i.consume_key(command, egui::Key::Plus)
                || i.consume_key(command, egui::Key::Equals)
                || i.consume_key(command | egui::Modifiers::SHIFT, egui::Key::Equals)
            {
                Some(1.0)
            } else if !shift && i.consume_key(command, egui::Key::Minus) {
                Some(-1.0)
            } else if !shift && i.consume_key(command, egui::Key::Num0) {
                Some(0.0)
            } else {
                None
            }
        });
        let Some(step) = step else {
            return;
        };
        let terminal = self.terminal_has_keyboard();
        let note = if terminal {
            let size = &mut self.settings.terminal_font_size;
            *size = if step == 0.0 {
                14.0
            } else {
                (*size + step).clamp(9.0, 24.0)
            };
            format!("Terminal font {}px", *size as u32)
        } else {
            let zoom = if step == 0.0 {
                1.0
            } else {
                (ctx.zoom_factor() + step * 0.1).clamp(0.5, 2.0)
            };
            ctx.set_zoom_factor(zoom);
            format!("Zoom {}%", (zoom * 100.0).round() as u32)
        };
        self.zoom_note = Some((note, std::time::Instant::now()));
    }

    /// The zoom overlay, for a second after the keys.
    pub(crate) fn zoom_overlay(&mut self, ctx: &egui::Context) {
        let Some((note, at)) = &self.zoom_note else {
            return;
        };
        if at.elapsed().as_secs_f32() > 1.2 {
            self.zoom_note = None;
            return;
        }
        egui::Area::new(egui::Id::new("zoom-note"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_TOP, vec2(0.0, 72.0))
            .interactable(false)
            .show(ctx, |ui| {
                controls::dialog_frame(ctx).inner_margin(8).show(ui, |ui| {
                    ui.label(RichText::new(note.as_str()).size(13.0));
                });
            });
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// Carries out a command, pressed or picked from Orca's palette.
    pub(crate) fn run_command(&mut self, ctx: &egui::Context, command: Command) {
        if command == Command::Settings {
            self.open_settings(ctx, None);
            return;
        }
        if self.page == Page::Settings && command != Command::ToggleSidebar {
            if command == Command::Find && !egui::Popup::is_any_open(ctx) {
                self.find_settings();
            }
            return;
        }
        if self.page != Page::Workbench
            && !matches!(
                command,
                Command::ToggleSidebar
                    | Command::OpenTasks
                    | Command::ToggleBoard
                    | Command::NewWorkspace
                    | Command::HistoryBack
                    | Command::HistoryForward
                    | Command::JumpPalette
                    | Command::FocusWorkspaces
            )
        {
            return;
        }
        let git = self.is_git();
        match command {
            // On a rail page the list is hidden: the toggle goes back to the workspaces, open.
            Command::ToggleSidebar
                if self.settings.app_rail
                    && matches!(
                        self.page,
                        Page::Tasks | Page::Automations | Page::Skills | Page::Artifacts
                    ) =>
            {
                self.page = Page::Workbench;
                self.sidebar_open = true;
            }
            Command::ToggleSidebar => self.sidebar_open = !self.sidebar_open,
            Command::ToggleRightSidebar => self.right_sidebar_open = !self.right_sidebar_open,
            Command::Explorer => self.toggle_activity(Activity::Explorer),
            Command::SourceControl if git => self.toggle_activity(Activity::SourceControl),
            Command::PreviousWorkspace => self.step_workspace(false),
            Command::NextWorkspace => self.step_workspace(true),
            // Orca's Select Workspace 1–9: the sidebar's workspace at that place.
            Command::SelectWorkspace(number) => {
                if let Some((project, path)) = self.card_order.get(number - 1).cloned() {
                    self.page = Page::Workbench;
                    self.next = Some(if self.project.as_ref() == Some(&project) {
                        Navigation::Workspace(path)
                    } else {
                        Navigation::Open(project, path)
                    });
                }
            }
            Command::JumpPalette => self.palette = Some(String::new()),
            Command::FocusWorkspaces => {
                self.page = Page::Workbench;
                self.sidebar_open = true;
                let current = self
                    .card_order
                    .iter()
                    .position(|(_, path)| Some(path) == self.workspace.as_ref());
                self.list_cursor = Some(current.unwrap_or(0));
                ui_focus_release(ctx);
            }
            Command::HistoryBack => self.step_history(true),
            Command::HistoryForward => self.step_history(false),
            Command::NewWorkspace => self.open_worktree_form(),
            Command::RenameWorkspace => {
                let open = self.workspace.as_ref();
                let open = open.and_then(|path| self.workspaces.iter().find(|w| w.path == *path));
                if let Some(workspace) = open.cloned() {
                    self.open_details(workspace);
                }
            }
            Command::CollapseProjects => self.collapse_projects(),
            Command::Ports => self.toggle_activity(Activity::Ports),
            // Orca's Open Tasks: not from settings, and only with a Git project to ask.
            Command::OpenTasks
                if self.page != Page::Settings
                    && self
                        .projects
                        .iter()
                        .any(|p| p.kind == ruca_workspace::ProjectKind::Git) =>
            {
                self.page = Page::Tasks;
            }
            // Orca's Toggle Workspace Board: a profile without the board has none to toggle.
            Command::ToggleBoard
                if self.page != Page::Settings && self.settings.workspace_board =>
            {
                self.page = Page::Workbench;
                self.sidebar_open = true;
                self.board_open = !self.board_open;
            }
            Command::Find
                if self.page == Page::Workbench
                    && self.right_sidebar_open
                    && self.activity == Activity::Explorer
                    && self.explorer.is_some()
                    && self.search.owns_focus(ctx) =>
            {
                if !self.explorer_find_blocked(ctx) {
                    self.search.focus_query();
                    ctx.request_repaint();
                }
                return;
            }
            Command::Search => {
                // Orca's Find: the Explorer's field takes the keyboard, and the text of what
                // it holds is searched.
                self.right_sidebar_open = true;
                self.activity = Activity::Explorer;
                self.search.find();
            }
            _ => {}
        }
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        if command == Command::QuickOpen {
            // The front file, the other open ones, then those closed lately.
            let mut recent: Vec<PathBuf> = vec![];
            if let Some(tabs) = self.benches.get(&workspace) {
                let front = tabs.list.get(tabs.front).into_iter();
                let closed = tabs.closed.iter().rev();
                for tab in front.chain(&tabs.list).chain(closed) {
                    if let Tab::File(path) | Tab::Image(path) = tab
                        && !recent.contains(path)
                    {
                        recent.push(path.clone());
                    }
                }
            }
            self.quick_open = Some(crate::search::QuickOpen::start(ctx, workspace, recent));
            return;
        }
        let tabs = self.benches.entry(workspace.clone()).or_default();
        let front = tabs.front;
        let pane = match tabs.front() {
            Some(Tab::Terminal(split)) => Some(split.focused().id()),
            _ => None,
        };
        match (command, pane) {
            // Orca's New Terminal starts a shell at once.
            (Command::NewTerminal, _) => {
                self.start_session(ctx, workspace, vec![], None);
            }
            (Command::NewBrowser, _) => tabs.reveal(Tab::new_browser()),
            // Closing a pinned tab's last pane closes the tab, which Orca asks about first.
            (Command::CloseTab, Some(_)) if front < tabs.pinned && single(tabs.front()) => {
                self.close_or_ask(&workspace, front);
            }
            (Command::CloseTab, Some(pane)) => self.close_pane(&workspace, pane),
            (Command::CloseTab, None) => self.close_or_ask(&workspace, front),
            (Command::CloseAllTabs, _) => self.close_tabs(&workspace, |_| false),
            (Command::ReopenClosedTab, _) => self.reopen_closed(&workspace),
            (Command::NextSameType | Command::PreviousSameType, _) => {
                let forward = command == Command::NextSameType;
                if let Some(kind) = tabs.front().map(Tab::kind) {
                    tabs.step_where(forward, |tab| tab.kind() == kind);
                }
            }
            (Command::NextTerminal | Command::PreviousTerminal, _) => {
                let forward = command == Command::NextTerminal;
                tabs.step_where(forward, |tab| matches!(tab, Tab::Terminal(_)));
            }
            (Command::NewMarkdown, _) => {
                self.prompt = Some(crate::sidebar::Prompt::Create {
                    directory: PathBuf::new(),
                    folder: false,
                    name: "Untitled.md".to_owned(),
                });
            }
            (Command::OpenMarkdown, _) => self.open_markdown(&workspace),
            // Orca's Send Review Notes to Agent opens where they are sent from, the changes
            // tab, when some are not sent yet; the choice of agent stays with the user.
            (Command::SendReviewNotes, _)
                if self.page == Page::Workbench && self.review.reveal_notes(&workspace) =>
            {
                tabs.reveal(Tab::Changes);
            }
            (Command::NewAgent, _) => {
                let agent = self.agents.first();
                let argv =
                    agent.and_then(|agent| crate::agent_argv(agent, &self.settings, None).ok());
                if let Some(argv) = argv {
                    self.start_session(ctx, workspace, argv, None);
                }
            }
            (Command::NextTab, _) => tabs.step(true),
            (Command::PreviousTab, _) => tabs.step(false),
            // Orca's Switch Tab: the first press marks the tab before, each next one the one after.
            (Command::RecentTab, _) => self.switcher = Some(self.switcher.map_or(1, |m| m + 1)),
            (Command::SelectTab(number), _) => tabs.focus(number - 1),
            (Command::SplitRight | Command::SplitDown, Some(pane)) => {
                let down = command == Command::SplitDown;
                self.start_session(ctx, workspace, vec![], Some((pane, down)));
            }
            (Command::Find, None) => match tabs.front() {
                Some(Tab::File(_)) => {
                    // Opening takes the keyboard from the editor so the bar can claim it.
                    self.find.get_or_insert_default();
                    ui_focus_release(ctx);
                }
                Some(Tab::Draft(id)) if self.page == Page::Workbench => {
                    tabs.chat_draft(*id, &self.installed_agents).open_find();
                }
                Some(Tab::Chat) if self.page == Page::Workbench => {
                    self.chat_panes.entry(workspace).or_default().open_find();
                }
                Some(Tab::Conversation(id, _)) if self.page == Page::Workbench => {
                    self.conversations
                        .entry(*id)
                        .or_insert_with(|| crate::chat::Chat::of(*id))
                        .open_find();
                }
                _ => {}
            },
            (Command::Find, Some(_)) => {
                if let Some(Tab::Terminal(split)) = tabs.list.get_mut(front) {
                    // Opening takes the keyboard from the terminal so the bar can claim it.
                    let pane = split.focused_mut();
                    pane.find.get_or_insert_default();
                    ui_focus_release(ctx);
                }
            }
            (Command::RenameTab, Some(_)) => {
                if let Some(Tab::Terminal(split)) = tabs.list.get_mut(front) {
                    let pane = split.focused_mut();
                    // As Orca's, the field starts from the title the tab shows.
                    pane.naming = Some(pane.header().0);
                }
            }
            (Command::ExpandPane, Some(_)) => {
                if let Some(Tab::Terminal(split)) = tabs.list.get_mut(front) {
                    let pane = split.focused_mut();
                    pane.expanded = !pane.expanded;
                }
            }
            (Command::NextPane | Command::PreviousPane, Some(_)) => {
                if let Some(Tab::Terminal(split)) = tabs.list.get_mut(front) {
                    split.focus_step(command == Command::NextPane);
                }
            }
            // Only a terminal pane splits or passes the keyboard on; the rest ran above.
            _ => {}
        }
    }

    /// Shows the right sidebar on `activity`, or hides it when it already shows that.
    fn toggle_activity(&mut self, activity: Activity) {
        if self.right_sidebar_open && self.activity == activity {
            self.right_sidebar_open = false;
        } else {
            self.right_sidebar_open = true;
            self.show_activity(activity);
        }
    }

    /// The page that starts a session and lists the workspace's sessions.
    /// Orca's landing in an empty workbench: search, a new agent, Terminal, Browser, Markdown
    /// and, while searching, the files that match.
    fn session_page(&mut self, ui: &mut Ui, path: PathBuf) {
        if self.opening_terminal(&path) {
            controls::empty_state(ui, "Starting terminal…");
            return;
        }
        let mut chosen: Option<Landing> = None;
        ui.add_space((ui.available_height() * 0.2).max(16.0));
        ui.vertical_centered(|ui| {
            ui.set_max_width(360.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.landing_query)
                    .hint_text("Search")
                    .desired_width(f32::INFINITY),
            );
            if ui.memory(|m| m.focused().is_none()) {
                field.request_focus();
            }
            let wanted = self.landing_query.trim().to_lowercase();
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            let matches = |label: &str| wanted.is_empty() || label.to_lowercase().contains(&wanted);
            let mut rows: Vec<(String, &'static str, Landing)> = vec![];
            // The default agent first, the others when asked for by name.
            for (at, agent) in self.agents.iter().enumerate() {
                let label = format!("New {} agent", agent.id);
                if (at == 0 && wanted.is_empty()) || (!wanted.is_empty() && matches(&label)) {
                    let section = if wanted.is_empty() {
                        "New Agent"
                    } else {
                        "Agents"
                    };
                    rows.push((label, section, Landing::Agent(at)));
                }
            }
            for (label, landing) in [
                ("Chat", Landing::Chat),
                ("Terminal", Landing::Terminal),
                ("Browser", Landing::Browser),
                ("Markdown", Landing::Markdown),
            ] {
                if matches(label) {
                    rows.push((label.to_owned(), "New", landing));
                }
            }
            if !wanted.is_empty() {
                if self.plus_files.as_ref().map(|f| f.root.as_path()) != Some(path.as_path()) {
                    self.plus_files = Some(crate::search::FileList::start(ui.ctx(), path.clone()));
                }
                if let Some(files) = &mut self.plus_files {
                    files.poll();
                    for file in crate::search::matches(&files.files, &wanted, 6) {
                        rows.push((file.display().to_string(), "Files", Landing::File(file)));
                    }
                }
            }
            if rows.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new("No matches").size(12.5).weak());
            }
            let mut section = None;
            for (index, (label, heading, landing)) in rows.into_iter().enumerate() {
                if section != Some(heading) {
                    section = Some(heading);
                    ui.add_space(6.0);
                    ui.label(RichText::new(heading).size(11.0).weak());
                }
                let busy = matches!(landing, Landing::Agent(_) | Landing::Terminal)
                    && self.session_start.is_some();
                let row = ui.add_enabled(!busy, egui::Button::new(label).frame(false));
                if row.clicked() || (enter && index == 0 && !busy) {
                    chosen = Some(landing);
                }
            }
        });
        if chosen.is_some() {
            self.landing_query.clear();
        }
        match chosen {
            Some(Landing::Agent(at)) => {
                let agent = &self.agents[at];
                if let Ok(argv) = crate::agent_argv(agent, &self.settings, None) {
                    self.start_session(ui.ctx(), path, argv, None);
                }
            }
            Some(Landing::Chat) => self
                .benches
                .entry(path)
                .or_default()
                .reveal(Tab::new_chat()),
            Some(Landing::Terminal) => self.start_session(ui.ctx(), path, vec![], None),
            Some(Landing::Browser) => self
                .benches
                .entry(path)
                .or_default()
                .reveal(Tab::new_browser()),
            Some(Landing::Markdown) => {
                self.prompt = Some(crate::sidebar::Prompt::Create {
                    directory: PathBuf::new(),
                    folder: false,
                    name: "Untitled.md".to_owned(),
                });
            }
            Some(Landing::File(file)) => self.next = Some(Navigation::File(file)),
            None => {}
        }
    }

    /// Brings the tab that shows the session to the front, or attaches it in a new tab.
    fn attach_session(&mut self, workspace: PathBuf, id: Uuid) {
        let tabs = self.benches.entry(workspace).or_default();
        if let Some(open) = tabs.list.iter().position(|tab| tab.has_session(id)) {
            tabs.focus(open);
            return;
        }
        match self.sessions.open(id).and_then(Terminal::attach) {
            Ok(terminal) => {
                tabs.open_terminal(terminal);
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
                    launch = crate::agent_argv(agent, &self.settings, None).ok();
                }
            }
            if controls::ghost_button(ui, true, "Refresh programs").clicked() {
                self.installed_agents = installed();
                self.agents = crate::offered(&self.installed_agents, &self.agent_preferences);
            }
        });
        if let Some(argv) = launch {
            self.start_session(ui.ctx(), path, argv, None);
        }
    }

    /// The session history over the window, opened from the plus menu.
    pub(crate) fn history_dialog(&mut self, ctx: &egui::Context) {
        if !self.history_open {
            return;
        }
        let Some(path) = self.workspace.clone() else {
            self.history_open = false;
            return;
        };
        let modal = egui::Modal::new("session-history".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(560.0);
                ui.label(RichText::new("Sessions").size(16.0).strong());
                ui.add_space(4.0);
                self.terminal_launcher(ui, path.clone());
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .max_height(420.0)
                    .show(ui, |ui| {
                        match self.history.show(ui, &self.sessions, &path) {
                            Ok(Some(id)) => {
                                self.attach_session(path.clone(), id);
                                self.history_open = false;
                            }
                            Ok(None) => {}
                            Err(e) => self.error = Some(e.to_string()),
                        }
                    });
                ui.add_space(6.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if controls::ghost_button(ui, true, "Close").clicked() {
                        self.history_open = false;
                    }
                });
            });
        // A session started from the launcher closes the history too.
        if modal.should_close() || self.session_start.is_some() {
            self.history_open = false;
        }
    }
}

/// What Orca's disk change banner was asked: the disk's version, the edits kept, or the
/// edits written over it now.
#[derive(Clone, Copy)]
enum Disk {
    Reload,
    Keep,
    Overwrite,
}

/// What the gutter's menu copies.
#[derive(Clone, Copy)]
enum Gutter {
    Path,
    Relative,
    Remote,
}

/// The page of `file` at `line` on the host of the `origin` remote, at the commit checked
/// out: `https://github.com/owner/repo/blob/<commit>/<file>#L<line>`.
fn remote_url(workspace: &Path, file: &str, line: usize) -> Option<String> {
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(workspace)
            .args(args)
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        (out.status.success() && !text.is_empty()).then_some(text)
    };
    let remote = git(&["remote", "get-url", "origin"])?;
    let commit = git(&["rev-parse", "HEAD"])?;
    Some(format!(
        "{}/blob/{commit}/{file}#L{line}",
        web_url(&remote)?
    ))
}

/// A remote's address as its web page: `git@host:owner/repo.git` and
/// `https://host/owner/repo.git` both give `https://host/owner/repo`.
fn web_url(remote: &str) -> Option<String> {
    let remote = remote.trim().trim_end_matches('/').trim_end_matches(".git");
    if let Some(rest) = remote.strip_prefix("git@") {
        let (host, path) = rest.split_once(':')?;
        return Some(format!("https://{host}/{path}"));
    }
    if let Some(rest) = remote.strip_prefix("ssh://") {
        let rest = rest.split_once('@').map_or(rest, |(_, r)| r);
        let (host, path) = rest.split_once('/')?;
        let host = host.split(':').next()?;
        return Some(format!("https://{host}/{path}"));
    }
    remote.starts_with("https://").then(|| {
        // Credentials in the address stay out of the link.
        match remote["https://".len()..].split_once('@') {
            Some((_, rest)) if !rest.contains('/') || rest.find('/') > Some(0) => {
                format!("https://{rest}")
            }
            _ => remote.to_owned(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_that_do_not_fit_shrink_evenly_from_the_widest_down_to_88() {
        // Room for all: no cap below the widest a pill gets.
        assert_eq!(tab_cap(vec![100.0, 120.0], 400.0), 220.0);
        // The two widest give way evenly; the narrow one keeps its width.
        assert_eq!(tab_cap(vec![100.0, 200.0, 220.0], 400.0), 150.0);
        // Never under 88: past that the strip scrolls.
        assert_eq!(tab_cap(vec![200.0, 200.0, 200.0], 150.0), 88.0);
    }

    #[test]
    fn a_remote_s_address_becomes_its_web_page() {
        let page = "https://github.com/owner/repo";
        assert_eq!(
            web_url("git@github.com:owner/repo.git").as_deref(),
            Some(page)
        );
        assert_eq!(
            web_url("https://github.com/owner/repo.git").as_deref(),
            Some(page)
        );
        assert_eq!(
            web_url("ssh://git@github.com:22/owner/repo.git").as_deref(),
            Some(page)
        );
        assert_eq!(
            web_url("https://token@github.com/owner/repo").as_deref(),
            Some(page)
        );
        assert_eq!(web_url("/local/path"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_custom_shell_is_found_with_its_arguments_or_said_to_be_missing() {
        let argv = shell_argv("/bin/sh", " -l  -i ").unwrap();
        assert_eq!(argv, ["/bin/sh", "-l", "-i"].map(OsString::from));
        assert_eq!(
            shell_argv("/no/such/shell", ""),
            Err("Shell not found: /no/such/shell".to_owned())
        );
    }
}
