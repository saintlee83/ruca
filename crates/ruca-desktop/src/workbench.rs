//! The workbench column: the tab strip and the pane of the tab in front.

pub(crate) mod agent_drop;
mod agent_fork;
pub(crate) use agent_fork::AgentFork;
mod brackets;
pub(crate) mod changes_mode;
mod commands;
pub(crate) mod conflict_blocks;
mod create_menu;
mod disk_change;
pub(crate) use disk_change::DiskChange;
mod editor_keys;
mod editor_look;
#[cfg(test)]
mod editor_tests;
mod editor_view;
mod file_diff;
pub(crate) mod file_drop;
mod folding;
#[cfg(test)]
mod front_keys_tests;
pub(crate) mod go_to_line;
mod gone_files;
pub(crate) use gone_files::GoneFiles;
mod json_problems;
mod markdown_notes;
pub(crate) mod note_links;
pub(crate) mod note_moves;
pub(crate) mod note_pictures;
mod preview_find;
mod printed_path;
mod quick;
mod strip_filling;
mod tab_closing;
pub(crate) mod tab_drop;
#[cfg(test)]
mod tab_flow_tests;
mod tab_input;
mod tab_menu;
mod tab_rename;
mod tab_switcher;
#[cfg(target_os = "macos")]
pub(crate) mod terminal_app;
mod terminal_chat;
mod terminal_launch;
mod terminal_reopen;
pub(crate) mod text_layout;
pub(crate) mod tools;
pub(crate) mod typing;
mod word_wrap;
pub(crate) use strip_filling::Filling;
pub(crate) use tab_closing::{ClosingTabs, ReturnInput};
pub(crate) use tab_input::{QueuedSwitch, composition};
pub(crate) use tab_menu::reference as tab_reference;
pub(crate) use tab_rename::TabRename;
pub(crate) use tab_switcher::TabSwitcher;

use crate::Page;
use crate::controls;
use crate::editor_text;
use crate::find;
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::navigation::Navigation;
use crate::regions::Region;
use crate::right_sidebar::Activity;
use crate::shortcuts::{self, Command};
use crate::side_room::Side;
use crate::split::{Action, Divider, Ratio};
use crate::tabs::Tab;
use crate::terminal::image_paste::{self, Pasted};
use crate::terminal::{Link, Terminal};
use crate::theme::{self, HEADER_HEIGHT};
use crate::{Desktop, Form};
use eframe::egui::{
    self, Align, Color32, Frame, Label, Layout, Margin, Rangef, Rect, RichText, Sense, Stroke, Ui,
    WidgetInfo, WidgetType, emath::easing, pos2, vec2,
};
use ruca_sessions::Uuid;
use std::ffi::OsString;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
pub(crate) use terminal_launch::LaunchTarget;

/// The largest file the editor colors.
pub(crate) const HIGHLIGHT_LIMIT: usize = 256 * 1024;

pub(crate) mod picture;

/// Whether the path names a picture the window can show instead of opening it as text.
pub(crate) fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        [
            "png", "jpg", "jpeg", "bmp", "ico", "tif", "tiff", "svg", "gif", "webp",
        ]
        .iter()
        .any(|known| e.eq_ignore_ascii_case(known))
    })
}

fn is_markdown(path: &Path) -> bool {
    let kind = path.extension();
    kind.is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"))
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

/// Orca hides the chevrons on a strip narrower than this.
const CHEVRONS_FROM: f32 = 260.0;

/// Orca's overflowing strip: chevrons at the ends with more tabs past them, and a thumb along
/// the bottom for the part in view.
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
    for (shown, x, icon, label, by) in ends {
        if !shown || view.width() < CHEVRONS_FROM {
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

/// The command a custom shell starts with: the program as a path or a name, which
/// [`crate::login_path::shell`] looks for before the start, then its arguments split at spaces;
/// or Orca's Shell not found.
fn shell_argv(shell: &str, arguments: &str) -> Result<Vec<OsString>, String> {
    let path = Path::new(shell);
    let found = if path.is_absolute() {
        path.is_file()
    } else {
        crate::login_path::is_read_now() || crate::settings::tool(shell).is_some()
    };
    if !found {
        return Err(format!("Shell not found: {shell}"));
    }
    let mut argv = vec![shell.into()];
    argv.extend(arguments.split_whitespace().map(OsString::from));
    Ok(argv)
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
    /// A web page's own icon, in place of the globe.
    favicon: Option<egui::TextureId>,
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
    /// A chat keeps room for its status mark, so its width stays the same without one.
    chat: bool,
    /// Its title is being typed.
    editing: bool,
}

fn paint_favicon(painter: &egui::Painter, rect: Rect, icon: Option<egui::TextureId>) {
    if let Some(icon) = icon {
        let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(icon, rect, all, Color32::WHITE);
    }
}

#[derive(PartialEq)]
enum TabEvent {
    None,
    Select,
    DoubleClickTitle,
    Close,
}

/// Where Orca's selected tab docks in an overflowing strip: against the end of `view` it would
/// scroll past, beside that end's chevron. `None` where its own place, `slot`, is in sight, or
/// where no other tab would fit beside it. `ends` is the whole strip, scrolled as it is.
fn docked(slot: Rect, view: Rect, ends: Rangef) -> Option<Rect> {
    let chevron = if view.width() < CHEVRONS_FROM {
        0.0
    } else {
        24.0
    };
    let left = view.left() + (view.left() - ends.min).clamp(0.0, chevron);
    let right = view.right() - (ends.max - view.right()).clamp(0.0, chevron);
    if right - left < slot.width() * 2.0 + theme::PILL_GAP {
        return None;
    }
    let by = slot.left().clamp(left, right - slot.width()) - slot.left();
    (by.abs() > 0.5).then(|| slot.translate(vec2(by, 0.0)))
}

/// What a tab holds before its title and after it: 8 in, the icon and 4, the title, 4, then
/// the color dot and the close button, 8 out.
fn tab_sides(tab: &TabButton) -> (f32, f32) {
    // Something to say before the tab's own icon: a bell for what waits, a ring for work.
    let lead = tab.rung || tab.unseen || tab.working;
    (
        24.0 + if lead { 16.0 } else { 0.0 },
        4.0 + if tab.color.is_some() { 14.0 } else { 0.0 } + 24.0,
    )
}

/// The width a tab would like, and the one it gets.
fn tab_width(ui: &Ui, tab: &TabButton) -> (f32, f32) {
    let (mut before, after) = tab_sides(tab);
    if tab.chat {
        before = 40.0;
    }
    let wanted = controls::truncated(
        ui,
        tab.title,
        theme::sans(12.0),
        Color32::PLACEHOLDER,
        f32::INFINITY,
    );
    let natural = (wanted.size().x + before + after).clamp(88.0, 220.0);
    let mut width = natural.min(tab.cap.max(88.0));
    if tab.editing {
        // Preserve room for input when the strip shrinks and status icons appear.
        width = width.max(142.0);
    }
    (natural, width)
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

fn tab_button(
    ui: &mut Ui,
    tab: &TabButton,
    id: egui::Id,
    rect: Rect,
    edit: Option<&mut TabRename>,
) -> (TabEvent, egui::Response) {
    let p = theme::palette(ui.ctx());
    let waiting = tab.rung || tab.unseen;
    let (before, after) = tab_sides(tab);
    let (editing, width) = (tab.editing, rect.width());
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
    let sense = if editing {
        Sense::hover()
    } else {
        Sense::click_and_drag()
    };
    let response = ui.interact(rect, id, sense);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, true, tab.active, tab.title)
    });
    // The close button's dot says to the eye that a tab is not saved.
    let unsaved = tab.dirty.then_some("Unsaved changes");
    let state: Vec<_> = unsaved.into_iter().chain(tab.tooltip.as_deref()).collect();
    if !state.is_empty() {
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_description(state.join(". ")));
    }
    let pill = Rect::from_center_size(rect.center(), vec2(width, theme::PILL_HEIGHT));
    let close_rect =
        Rect::from_center_size(pos2(pill.right() - 16.0, pill.center().y), vec2(16.0, 16.0));
    let label_rect = Rect::from_min_max(
        pos2(pill.left() + before, pill.top() + 2.0),
        pos2(pill.right() - after, pill.bottom() - 2.0),
    );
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
            let bell = if p.dark {
                icons::AMBER
            } else {
                p.status_warning
            };
            icons::paint(painter, glyph(x), Icon::Bell, bell);
            x += 16.0;
        } else if tab.working {
            let time = crate::motion::clock(ui.ctx(), std::time::Duration::from_millis(50));
            icons::spinner(painter, glyph(x).center(), p.muted_foreground, time);
            x += 16.0;
        }
        let icon_ink = if tab.active {
            p.foreground
        } else {
            p.muted_foreground
        };
        match tab.agent {
            Some(agent) => icons::paint_agent(painter, glyph(x), agent, icon_ink),
            None if tab.favicon.is_some() => paint_favicon(painter, glyph(x), tab.favicon),
            None => icons::paint(painter, glyph(x), tab.icon, icon_ink),
        }
        x += 16.0;
        let size = title.size();
        if !editing {
            painter.galley(pos2(x, pill.center().y - size.y / 2.0), title, ink);
        }
        if let Some(color) = tab.color {
            let end = if editing {
                label_rect.right()
            } else {
                x + size.x
            };
            let dot = pos2(end + 8.0, pill.center().y);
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
    if let Some(edit) = edit {
        edit.show(ui, label_rect);
    }
    let closed = close.is_some_and(|c| {
        // Named after its tab: several close buttons sit in one strip.
        c.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, true, format!("Close {}", tab.title))
        });
        c.clicked()
    }) || (tab.close.is_some() && response.middle_clicked());
    let selected = response.clicked();
    // Orca's tab hover card: the title, its state, then the program by its icon.
    let response = response.on_hover_ui(|ui| {
        if editing {
            return;
        }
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
                    None if tab.favicon.is_some() => paint_favicon(ui.painter(), mark, tab.favicon),
                    None => icons::paint(ui.painter(), mark, tab.icon, ink),
                }
                ui.label(RichText::new(program).size(12.0));
            });
        }
    });
    let event = if closed {
        TabEvent::Close
    } else if response.double_clicked()
        && response
            .interact_pointer_pos()
            .is_some_and(|p| label_rect.contains(p))
    {
        TabEvent::DoubleClickTitle
    } else if selected {
        TabEvent::Select
    } else {
        TabEvent::None
    };
    (event, response)
}

/// Drops keyboard focus, so the next widget that asks for it gets it.
pub(crate) fn ui_focus_release(ctx: &egui::Context) {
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
        self.settle_review();
        let Some(workspace) = &self.workspace else {
            return;
        };
        let git = self.is_git();
        let review = self.conflict_reviews.get(workspace);
        let tabs = self.benches.entry(workspace.clone()).or_default();
        if let Some(explorer) = &mut self.explorer {
            for index in [Some(tabs.front), tabs.beside()].into_iter().flatten() {
                if let Some(Tab::File(path)) = tabs.list.get(index) {
                    explorer.open_expected(path);
                }
            }
        }
        let explorer = self.explorer.as_ref();
        let documents = explorer.map_or(&[][..], |e| &e.documents);
        // Without its folder, a workspace keeps the tabs of its files.
        let expects = |path: &PathBuf| explorer.is_none_or(|e| e.expects(path));
        // A renamed, removed or externally replaced note no longer belongs to the creator.
        tabs.untitled.retain(|path, note| {
            expects(path) || documents.iter().any(|d| &d.path == path && note.owns(d))
        });
        tabs.retain(|tab| match tab {
            Tab::File(path) => expects(path) || documents.iter().any(|d| &d.path == path),
            Tab::Changes | Tab::Diff(_) | Tab::CommitDiff(_) => git,
            _ => true,
        });
        for document in documents {
            if !tabs
                .list
                .iter()
                .any(|t| matches!(t, Tab::File(p) if p == &document.path))
                && !review.is_some_and(|review| review.holds(&document.path))
            {
                tabs.list.push(Tab::File(document.path.clone()));
            }
        }
        // Only visible editors need a live Git read. A hidden tab retains
        // what it showed and rechecks HEAD when shown again.
        let secondary = tabs.beside();
        for (file, mode) in &mut tabs.changes {
            if ![Some(tabs.front), secondary]
                .into_iter()
                .flatten()
                .any(|index| matches!(tabs.list.get(index),Some(Tab::File(path)) if path==file))
            {
                mode.rest();
            }
        }
        // Explorer actions follow the front file, or the visible file beside another kind of tab.
        let beside = tabs.beside().and_then(|side| tabs.list.get(side));
        let shown = [tabs.front(), beside].into_iter().flatten();
        let file = shown.filter_map(|tab| match tab {
            Tab::File(path) => Some(path.as_path()),
            Tab::Conflicts => review?.file(),
            _ => None,
        });
        if let Some(path) = { file }.next()
            && let Some(explorer) = &mut self.explorer
            && let Some(active) = explorer.documents.iter().position(|d| d.path == path)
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
    pub(crate) fn close_tab(&mut self, workspace: &Path, index: usize) {
        let unsaved = self.unsaved_in_review(workspace);
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        match tabs.list.get(index) {
            Some(Tab::File(path)) => {
                let mut explorer = self.explorer.as_mut();
                if explorer.as_mut().is_none_or(|e| e.close_saved(path)) {
                    let path = path.clone();
                    let closed = tabs.close(index);
                    let note = tabs.untitled.remove(&path).zip(explorer);
                    let removed = note.is_some_and(|(note, explorer)| {
                        note.close(explorer, &path).unwrap_or_else(|err| {
                            self.error = Some(err.to_string());
                            false
                        })
                    });
                    if !removed {
                        tabs.remember_closed(closed);
                    }
                } else {
                    self.next = Some(Navigation::CloseFile {
                        workspace: workspace.to_owned(),
                        path: path.clone(),
                    });
                }
            }
            Some(Tab::Starting(_)) => {
                // There is no live tab to reopen. The launch checks its slot
                // before attaching and stops a session if that slot is gone.
                tabs.close(index);
            }
            Some(Tab::Terminal(_)) => self.remove_terminal_tab(workspace, index, true),
            Some(Tab::Conflicts) if unsaved.is_some() => {
                self.next = unsaved.map(|path| Navigation::CloseFile {
                    workspace: workspace.to_owned(),
                    path,
                });
            }
            Some(_) => {
                let closed = tabs.close(index);
                if matches!(closed, Tab::Graph) {
                    self.graphs.remove(workspace);
                }
                tabs.remember_closed(closed);
            }
            None => {}
        }
    }

    /// Orca's Sleep: stops the workspace's terminals and closes their tabs; the rest stay.
    pub(crate) fn sleep_workspace(&mut self, workspace: &Path) {
        self.fill_all_now();
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let mut removed = false;
        for index in (0..tabs.list.len()).rev() {
            match &tabs.list[index] {
                Tab::Terminal(split) => {
                    let mut failed = false;
                    for terminal in split.leaves() {
                        if !terminal.ended
                            && let Err(error) = terminal.stop()
                        {
                            failed = true;
                            self.error = Some(error.to_string());
                        }
                    }
                    // Keep an unresponsive worker reachable for another try.
                    if failed {
                        continue;
                    }
                }
                Tab::Starting(_) => {}
                _ => continue,
            }
            tabs.close(index);
            removed = true;
        }
        if removed {
            tabs.initial_shell = false;
            let asleep = tabs.terminals().next().is_none();
            tabs.asleep = asleep;
            self.history.refresh();
        }
    }

    /// Brings back the tab closed last.
    pub(crate) fn reopen_closed(&mut self, ctx: &egui::Context, workspace: &Path) {
        use crate::tabs::ClosedTab;
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let tab = match tabs.closed.pop() {
            Some(ClosedTab::Terminal(snapshot)) => {
                let rows = self.settings.scrollback_rows;
                let owner = workspace.to_owned();
                return self.reopen_terminal(ctx, workspace, snapshot, move |store, cwd, argv| {
                    Terminal::open(store, &owner, cwd, argv, &[], rows)
                });
            }
            Some(ClosedTab::Tool(tab)) => *tab,
            None => return,
        };
        match tab {
            // The explorer has to read the file again, which can fail and then says why.
            Tab::File(path) => {
                self.next = Some(Navigation::FileInGroup {
                    workspace: workspace.to_owned(),
                    path,
                    second: tabs.in_group(tabs.front),
                })
            }
            tab => tabs.reveal(tab),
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

    /// Orca's Open Markdown...: a Markdown file of the workspace, picked from disk.
    pub(crate) fn open_picked_markdown(&mut self, workspace: &Path, second: bool, picked: PathBuf) {
        // The editor opens files of the workspace, by their place in it.
        let root = workspace.to_owned();
        let inside = ruca_workspace::reach::within(workspace, move || {
            let (root, picked) = (root.canonicalize().ok()?, picked.canonicalize().ok()?);
            Some(picked.strip_prefix(root).ok()?.to_owned())
        });
        let inside = match inside {
            Ok(inside) => inside,
            Err(e) => return self.error = Some(e.to_string()),
        };
        match inside {
            Some(path) => {
                self.next = Some(Navigation::FileInGroup {
                    workspace: workspace.to_owned(),
                    path,
                    second,
                })
            }
            None => self.error = Some("Choose a Markdown file inside this workspace.".to_owned()),
        }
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
        self.check_create_menu(ctx);
        #[cfg(target_os = "macos")]
        self.receive_browser_events(ctx);
        self.shortcuts(ctx);
        // An address opened from a link shows in the browser tab.
        if self.browser.wants_front()
            && let Some(workspace) = &self.workspace
        {
            let tabs = self.benches.entry(workspace.clone()).or_default();
            tabs.reveal(Tab::Browser);
        }
        self.settle_tabs();
        self.forget_closed(ctx);
        self.restore_tab_input(ctx);
        if self.page != Page::Artifacts {
            self.artifacts.leave();
        }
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
                    let page = |app: &mut Self, ui: &mut Ui| match (app.page, app.workspace.clone())
                    {
                        (Page::Settings, _) => app.settings_page(ui),
                        (Page::Tasks, Some(path)) => app.tasks_page(ui, path),
                        (Page::Automations, Some(path)) => app.automations_page(ui, &path),
                        (Page::Skills, _) => app.skills_page(ui),
                        (Page::Artifacts, Some(path)) => app.artifacts_page(ui, &path),
                        _ => controls::empty_state(ui, "Open a workspace first."),
                    };
                    find::offer(ctx, find::Place::Front, || self.guarded(ui, "page", page))
                });
            self.finish_tab_rename(ctx);
            return;
        }
        self.remember_tab_menu_focus(ctx);
        self.look_for_gone_files(ctx);
        // Orca's E′: the strip and the work area sit on the shell frame; the tabs are cards on it.
        let split = self
            .workspace
            .as_ref()
            .and_then(|path| self.benches.get(path))
            .is_some_and(|tabs| tabs.group_fronts().is_some());
        if !split {
            egui::TopBottomPanel::top("tab-strip")
                .frame(controls::surface(p.frame()))
                .show_separator_line(false)
                .exact_height(HEADER_HEIGHT)
                .show(ctx, |ui| self.tab_strip(ui, false));
        }
        egui::CentralPanel::default()
            .frame(controls::surface(p.frame()))
            .show(ctx, |ui| {
                self.guarded(ui, "workbench", |app, ui| app.contents(ui))
            });
        self.finish_tab_drop(ctx);
        self.finish_tab_rename(ctx);
        self.advance_tab_closes(ctx);
        self.restore_tab_menu_focus(ctx);
    }

    /// The selected task source for the open workspace.
    pub(crate) fn tasks_page(&mut self, ui: &mut Ui, path: PathBuf) {
        if self.project_tasks.active() {
            use crate::issues::scope::Action;
            match self.selected_tasks(ui) {
                Some(Action::Open(project, target)) => {
                    self.open_task_target(ui.ctx(), project, target)
                }
                Some(Action::Help(project, help)) => {
                    self.offer_review_help(ui.ctx(), project, *help)
                }
                Some(Action::Create(project, start)) => {
                    self.start_task_in(ui.ctx(), Some(project), start)
                }
                Some(Action::Browser(url)) => {
                    if let Err(e) = self.browser.open(&url, ui.ctx()) {
                        self.error = Some(e.to_string());
                    }
                }
                None => {}
            }
            return;
        }
        let project = self.task_project(ui.ctx());
        self.tasks.links = project
            .as_ref()
            .map(|project| self.task_links_for(project))
            .unwrap_or_default();
        let (start, page) = self.tasks.show(ui, &path, &mut self.markdown);
        if std::mem::take(&mut self.tasks.add_project) {
            self.open_project_form();
            return;
        }
        if let Some(help) = self.tasks.links.help.take()
            && let Some(project) = self.project.clone()
        {
            self.offer_review_help(ui.ctx(), project, help);
            return;
        }
        if let Some(target) = self.tasks.links.open.take()
            && let Some(project) = project.clone()
        {
            self.open_task_target(ui.ctx(), project, target);
            return;
        }
        if let Some(url) = page
            && let Err(e) = self.browser.open(&url, ui.ctx())
        {
            self.error = Some(e.to_string());
        }
        if let Some(start) = start {
            self.start_task_in(ui.ctx(), project, start);
        }
    }

    pub(crate) fn start_task_in(
        &mut self,
        ctx: &egui::Context,
        project: Option<crate::Project>,
        start: crate::issues::Start,
    ) {
        if self.form.is_some() {
            return;
        }
        self.open_worktree_form_in(project);
        // The form opens only for a Git project.
        if let Some(Form::Worktree {
            name,
            branch,
            agent,
            prompt,
            full_access,
            from_issue,
            source,
            setup,
            ..
        }) = &mut self.form
        {
            (*branch, *prompt) = source.use_task(ctx, start, setup);
            if !self.project_tasks.active()
                && self.tasks.source == crate::issues::Source::Jira
                && source
                    .task
                    .as_ref()
                    .is_none_or(|task| task.review.is_none())
            {
                crate::creation::jira_name(name, branch, self.settings.jira_uppercase_key);
            }
            // The issue's author wrote the prompt: Full access waits for a choice.
            (*full_access, *from_issue) = (false, true);
            let prompted = self.agents.iter().find(|a| a.accepts_prompt_argument);
            *agent = prompted.map(|a| a.id);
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
            #[cfg(target_os = "macos")]
            crate::lifecycle::record(c"panel panic caught");
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_else(|| "It stopped unexpectedly.".to_owned());
            self.broken_parts.insert(part, message);
            ui.ctx().request_repaint();
        }
    }

    /// What keeps Git and the GitHub CLI from running. Nothing is said before that is known.
    fn tools_run(&mut self, ctx: &egui::Context) -> [Option<tools::Trouble>; 2] {
        use ruca_sessions::chat::shell_env::{Status, status};
        if let Some(found) = self.trying_tools.as_ref().and_then(Job::poll) {
            self.trying_tools = None;
            self.tools_run = Some(found.unwrap_or_default());
        }
        // The login shell first says where to look, and then repaints.
        if self.tools_run.is_none() && self.trying_tools.is_none() && status() != Status::Reading {
            self.trying_tools = Some(Job::start(ctx, || Ok(tools::both())));
        }
        self.tools_run.clone().unwrap_or_default()
    }

    /// The login shell was read again: what is known, or still asked, is from the folders before.
    pub(crate) fn try_tools_again(&mut self, ctx: &egui::Context) {
        if self.tools_run.is_some() || self.trying_tools.is_some() {
            self.trying_tools = Some(Job::start(ctx, || Ok(tools::both())));
        }
    }

    /// Orca's landing, where no workspace is open: the mark, the next step, and a warning when
    /// Git is missing.
    fn landing(&mut self, ui: &mut Ui, top: f32) {
        let p = theme::palette(ui.ctx());
        let [git, gh] = self.tools_run(ui.ctx());
        ui.add_space(top);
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
            if self.projects.is_empty() && self.catalog_recovery.unreadable() {
                ui.label(RichText::new("Ruca cannot read its project list.").size(14.0));
            } else if self.projects.is_empty() {
                ui.label(RichText::new("Add a project to get started.").size(14.0));
                ui.add_space(8.0);
                if controls::primary_button(ui, true, "Add project").clicked() {
                    self.open_project_form();
                }
            } else if self.is_git() {
                if controls::primary_button(ui, true, "Create worktree").clicked() {
                    self.open_worktree_form();
                }
            } else {
                ui.label(RichText::new("Choose a workspace in the sidebar.").weak());
            }
            for (trouble, tool, dismissed) in [
                (git, tools::GIT, &mut self.git_warning_dismissed),
                (gh, tools::GH, &mut self.gh_warning_dismissed),
            ] {
                let Some(trouble) = trouble.filter(|_| !*dismissed) else {
                    continue;
                };
                match tools::card(ui, &tool, &trouble, self.trying_tools.is_some()) {
                    Some(tools::Answer::Dismiss) => *dismissed = true,
                    Some(tools::Answer::CheckAgain) => {
                        self.trying_tools = Some(Job::start(ui.ctx(), || Ok(tools::look_again())));
                    }
                    None => {}
                }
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
        let free = ui.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none())
            && !crate::focus::in_field(ui.ctx())
            && !egui::Popup::is_any_open(ui.ctx());
        let escape = free
            && !(self.page == Page::Artifacts && self.artifacts.owns_escape())
            && !(self.page == Page::Skills && self.skills.owns_escape())
            && crate::diff::open_find(ui.ctx()).is_none()
            && ui.input(|i| i.key_pressed(egui::Key::Escape));
        ui.horizontal_centered(|ui| {
            // The window buttons reach over the start of the bar when the list is hidden.
            let list = self.sidebar_open && !self.settings.app_rail;
            let room = if list {
                0.0
            } else {
                (theme::TRAFFIC_LIGHTS - self.rail_width()).max(0.0)
            };
            ui.add_space(room + 12.0);
            if !list {
                self.app_menu_in_row(ui);
            }
            ui.label(RichText::new(title).size(13.0).color(p.foreground).strong());
            if self.page == Page::Tasks && self.tasks.source == crate::issues::Source::GitHub {
                self.project_tasks.picker(
                    ui,
                    &self.projects,
                    self.project.as_ref(),
                    self.tasks.view,
                );
            }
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

    fn tab_strip(&mut self, ui: &mut Ui, second: bool) {
        // Side-by-side strips share the title row. In a vertical split only
        // the upper strip owns the window controls, whichever group is first.
        let group = self
            .workspace
            .as_ref()
            .and_then(|path| self.benches.get(path)?.group.as_ref());
        let left = group.is_none_or(|g| second == g.before);
        let right = group.is_none_or(|g| if g.down { left } else { !left });
        if left || right {
            controls::window_drag(ui);
        }
        let header = ui.max_rect();
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // Orca's Collapse pane, while a pane of the front tab takes the whole tab.
            let expanded = self
                .workspace
                .as_ref()
                .and_then(|w| self.benches.get_mut(w));
            if let Some(Tab::Terminal(split)) = expanded.and_then(|tabs| {
                let front = tabs.front;
                if tabs.in_group(front) != second {
                    return None;
                }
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
            if right && !self.right_sidebar_open && self.workspace.is_some() {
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
                    self.toggle_right_sidebar();
                }
                ui.add_space(6.0);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                if left && !self.sidebar_open {
                    ui.add_space((theme::TRAFFIC_LIGHTS - self.rail_width()).max(0.0) + 8.0);
                    self.app_menu_in_row(ui);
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
                let Some(workspace) = self.workspace.clone() else {
                    return;
                };
                // Leave the trigger outside the scrolling area, beside short
                // strips and always reachable on a completely full strip.
                let commands = quick::Button::for_strip(self, ui, &workspace, second);
                let slot = 36.0 + commands.width();
                let room = (ui.available_width() - slot).max(0.0);
                // Orca's plain wheel: up and down scroll the strip too.
                ui.style_mut().always_scroll_the_only_direction = true;
                let strip = egui::ScrollArea::horizontal()
                    .id_salt(("tabs", &workspace, second))
                    .max_width(room)
                    .min_scrolled_width(0.0)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show_viewport(ui, |ui, view| {
                        let view = view.translate(ui.max_rect().min.to_vec2());
                        ui.set_height(HEADER_HEIGHT);
                        ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                            self.tab_buttons(ui, second, room, view, header)
                        });
                    });
                ui.style_mut().always_scroll_the_only_direction = false;
                strip_overflow(ui, strip);
                self.strip_actions(ui, &workspace, second, commands);
            });
        });
    }

    fn strip_actions(
        &mut self,
        ui: &mut Ui,
        workspace: &Path,
        second: bool,
        commands: quick::Button,
    ) {
        let (rect, _) = ui.allocate_exact_size(vec2(36.0, HEADER_HEIGHT), Sense::hover());
        let mut button = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("new-tab", workspace, second))
                .max_rect(rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        let trigger = controls::icon_button(&mut button, Icon::Plus, "New tab");
        self.create_menu(&trigger, workspace, second);
        commands.show(self, ui, workspace, second);
    }

    /// `view` is the part of the strip in sight, on the screen, and `header` the row it is in.
    fn tab_buttons(&mut self, ui: &mut Ui, second: bool, room: f32, view: Rect, header: Rect) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let reviewed = self.unsaved_in_review(&workspace).is_some();
        let Some(tabs) = self.benches.get_mut(&workspace) else {
            return;
        };
        let mut editor = tabs.renaming.take();
        let p = theme::palette(ui.ctx());
        // A file opened from a sidebar may land on a tab scrolled out of the strip.
        let shown = (workspace.clone(), tabs.front);
        let reveal = self.revealed.as_ref() != Some(&shown);
        let mut select = None;
        let mut close = None;
        let mut menu_action = None;
        let strip = tabs.group_indices(second);
        let titles: Vec<_> = strip.iter().map(|&i| tabs.title(i)).collect();
        let mut buttons = Vec::with_capacity(strip.len());
        // Selected or under the pointer: no divider stands beside such a tab.
        let mut lit = vec![false; strip.len()];
        // The tabs' widths as they would like them, for next frame's cap, and the room they
        // have beside the + and Command buttons of the first strip.
        let mut naturals = Vec::with_capacity(strip.len());
        let cap_id = ui.id().with(("tab-cap", second));
        let cap: f32 = ui.data(|d| d.get_temp(cap_id)).unwrap_or(220.0);
        let mut rename = None;
        let mut keep_preview = None;
        let fronts = tabs.group_fronts();
        for (place, &i) in strip.iter().enumerate() {
            let tab = &tabs.list[i];
            let (icon, close_hint) = match tab {
                Tab::Terminal(_) => (Icon::Terminal, "Close tab and stop its sessions"),
                Tab::Starting(_) => (Icon::Terminal, "Close tab"),
                Tab::NewSession => (Icon::Plus, "Close tab"),
                Tab::Chat | Tab::Draft(_) | Tab::Conversation(..) => (Icon::Chat, "Close tab"),
                Tab::Room(..) => (Icon::named("Users"), "Close tab"),
                Tab::Browser | Tab::BrowserPage(_) => (Icon::Globe, "Close tab"),
                Tab::Changes | Tab::Diff(_) | Tab::CommitDiff(_) => (Icon::Diff, "Close tab"),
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
                    .running_agent()
                    .or_else(|| split.leaves().iter().find_map(|leaf| leaf.running_agent())),
                _ => None,
            };
            let chat = match tab {
                Tab::Conversation(id, _) => Some(*id),
                Tab::Chat => self
                    .chat_panes
                    .get(&workspace)
                    .and_then(crate::chat::Chat::conversation),
                _ => None,
            }
            .and_then(|id| self.inbox.chat(&workspace, id));
            let (working, unseen) = match tab {
                Tab::Terminal(split) => (
                    split.leaves().iter().any(|terminal| terminal.working),
                    split
                        .leaves()
                        .iter()
                        .any(|terminal| self.inbox.unread(terminal)),
                ),
                _ => chat.map_or((false, false), |(status, unread)| {
                    (status == "Working", unread)
                }),
            };
            let rung = match tab {
                Tab::Terminal(split) => split.leaves().iter().any(|terminal| terminal.needs_you()),
                _ => chat.is_some_and(|(status, _)| status == "Needs attention"),
            };
            let page = match tab {
                Tab::Browser => Some(&self.browser),
                Tab::BrowserPage(id) => tabs.browser_pages.get(*id),
                _ => None,
            };
            // A page in view shows its dialog itself.
            let asks = page.is_some_and(crate::browser::Browser::waiting)
                && i != tabs.front
                && tabs.beside() != Some(i)
                && fronts.is_none_or(|(a, b)| i != a && i != b);
            let unseen = unseen || asks;
            // Orca's words for an agent's state.
            let state = match (rung, unseen, working) {
                (true, ..) => Some("Needs attention".to_owned()),
                (.., true) => Some("Working".to_owned()),
                (_, true, _) if asks => Some("Page is waiting for a response".to_owned()),
                (_, true, _) => Some("Done".to_owned()),
                _ => None,
            };
            let missing = file.is_some_and(|path| {
                let unread = |e: &crate::explorer::Explorer| e.why_not_open(path).is_some();
                self.explorer.as_ref().is_some_and(unread) || self.gone_files.has(path)
            });
            let document = file.and_then(|path| {
                self.explorer
                    .as_ref()?
                    .documents
                    .iter()
                    .find(|doc| &doc.path == path)
            });
            let editable_file =
                !missing && matches!(tab, Tab::File(_)) && document.is_some_and(|d| !d.read_only);
            buttons.push((
                TabButton {
                    favicon: page.and_then(crate::browser::Browser::icon),
                    cap,
                    icon,
                    agent,
                    pinned: i < tabs.pinned,
                    color: tabs.colors.get(&tab.key()).and_then(|hex| parse_hex(hex)),
                    preview: (file.is_some() && tabs.preview.as_ref() == file)
                        || matches!(tab, Tab::Diff(view) if view.preview),
                    progress: match tab {
                        Tab::Terminal(split) => split
                            .leaves()
                            .iter()
                            .find_map(|terminal| terminal.progress()),
                        _ => None,
                    },
                    missing,
                    title: &titles[place],
                    tooltip: state,
                    program: match tab {
                        Tab::Terminal(split) => Some(split.focused().title.clone()),
                        Tab::Diff(view) => Some(view.target.path.clone()),
                        _ => file.map(|path| path.display().to_string()),
                    },
                    working,
                    unseen,
                    rung,
                    chat: matches!(tab, Tab::Chat | Tab::Conversation(..)),
                    active: match fronts {
                        Some((first, other)) => i == first || i == other,
                        None => i == tabs.front || tabs.beside() == Some(i),
                    },
                    // The other group's selected tab, while the keyboard is in this one.
                    unfocused: fronts.is_some() && tabs.in_group(tabs.front) != second,
                    close: Some(close_hint),
                    dirty: document.is_some_and(|d| d.dirty())
                        || reviewed && matches!(tab, Tab::Conflicts),
                    editing: editor.as_ref().is_some_and(|edit| edit.key == tab.key()),
                },
                editable_file,
            ));
        }
        let slots: Vec<_> = buttons
            .iter()
            .map(|(button, _)| {
                let (natural, width) = tab_width(ui, button);
                naturals.push(natural);
                let slot = ui.allocate_space(vec2(width, HEADER_HEIGHT));
                ui.add_space(theme::PILL_GAP);
                slot
            })
            .collect();
        let rects: Vec<Rect> = slots.iter().map(|(_, rect)| *rect).collect();
        // The selected tab is drawn last, over the tabs scrolling under it. While a tab is
        // dragged each stays in its place, which is where a drop is measured.
        let own = fronts.map_or(tabs.front, |(a, b)| if second { b } else { a });
        let still = tab_drop::dragging(ui.ctx());
        let docked = strip.iter().position(|i| *i == own).and_then(|place| {
            let ends = Rangef::new(rects[0].left(), rects.last()?.right() + theme::PILL_GAP);
            Some((place, docked(rects[place], view, ends).filter(|_| !still)?))
        });
        let dock = docked.map(|(place, _)| place);
        let lines = ui.painter().add(egui::Shape::Noop);
        let order = (0..strip.len()).filter(|place| Some(*place) != dock);
        for place in order.chain(dock) {
            let i = strip[place];
            let tab = &tabs.list[i];
            let (button, editable_file) = &buttons[place];
            let editable_file = *editable_file;
            let file = match tab {
                Tab::File(path) | Tab::Image(path) => Some(path),
                _ => None,
            };
            let (id, mut rect) = slots[place];
            if i == tabs.front {
                self.regions.tab = Some(id);
                if reveal {
                    ui.scroll_to_rect(rect, None);
                }
            }
            if let Some((_, at)) = docked.filter(|_| Some(place) == dock) {
                // Orca's backing in the strip's color hides the tabs beneath, out to the edge.
                let edge = if at.left() > rect.left() {
                    at.with_min_x(view.left())
                        .with_max_x(at.right() + theme::PILL_GAP)
                } else {
                    at.with_min_x(at.left() - theme::PILL_GAP)
                        .with_max_x(view.right())
                };
                ui.painter().rect_filled(edge, 0, p.frame());
                rect = at;
            }
            let edit = editor.as_mut().filter(|edit| edit.key == tab.key());
            let (event, response) = tab_button(ui, button, id, rect, edit);
            match event {
                TabEvent::Select | TabEvent::DoubleClickTitle => select = Some(i),
                TabEvent::Close => close = Some(i),
                TabEvent::None => {}
            }
            // A preview becomes permanent first. Double-clicking a file's
            // icon alone must never start an on-disk rename.
            if response.double_clicked() {
                if (file.is_some() && tabs.preview.as_ref() == file)
                    || matches!(tab, Tab::Diff(view) if view.preview)
                {
                    keep_preview = Some(i);
                } else if tab.accepts_title()
                    || (editable_file && event == TabEvent::DoubleClickTitle)
                {
                    rename = Some(i);
                }
            }
            lit[place] = button.active || response.contains_pointer();
            if response.drag_started() {
                response.dnd_set_drag_payload(tab_drop::Drag::Tab(workspace.clone(), tab.key()));
            }
            if let Some(action) = tab_menu::show(
                &response,
                &workspace,
                tabs,
                &strip,
                place,
                editable_file,
                button.missing,
                &self.settings.shortcuts,
                &self.browser,
            ) {
                menu_action = Some((i, action));
            }
        }
        let gaps = theme::PILL_GAP * naturals.len() as f32;
        let wanted = tab_cap(naturals, room - gaps);
        if (wanted - cap).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(cap_id, wanted));
            ui.ctx().request_repaint();
        }
        // Orca's E′ dividers: a short line in the gap between two tabs neither of which is lit.
        let apart = |&(at, _): &(usize, &[Rect])| !lit[at] && !lit[at + 1];
        let between = rects.windows(2).enumerate().filter(apart).map(|(_, pair)| {
            let x = (pair[0].right() + pair[1].left()) / 2.0;
            let y = pair[0].y_range();
            egui::Shape::vline(
                x,
                (y.min + 11.0)..=(y.max - 11.0),
                egui::Stroke::new(1.0_f32, p.border),
            )
        });
        ui.painter().set(lines, egui::Shape::Vec(between.collect()));
        tab_drop::strip(ui, tabs, second, header, view, rects);
        if tabs.in_group(tabs.front) == second {
            self.revealed = Some(shown);
        }
        tabs.renaming = editor;
        if menu_action.is_some() || select.is_some() || close.is_some() {
            // The terminal of the tab in front then gets the keyboard, but not the key.
            ui.input_mut(|i| crate::split::drop_ending_key(&mut i.events));
        }
        if let Some((index, action)) = menu_action {
            self.apply_tab_menu(ui.ctx(), &workspace, strip, index, action);
            return;
        }
        if let Some(index) = select {
            let previous = self.departing_input();
            if let Some(tabs) = self.benches.get_mut(&workspace) {
                tabs.focus(index);
                self.selected_chat_input(ui.ctx(), previous);
            }
        }
        if let Some(index) = rename
            && let Some(tabs) = self.benches.get_mut(&workspace)
        {
            tabs.edit_tab_title(index, self.explorer.as_ref());
            ui.ctx().request_repaint();
        }
        if let Some(index) = keep_preview
            && let Some(tabs) = self.benches.get_mut(&workspace)
        {
            if let Some(Tab::Diff(view)) = tabs.list.get_mut(index) {
                view.preview = false;
            } else {
                tabs.preview = None;
            }
        }
        if let Some(index) = close {
            self.close_or_ask(&workspace, index);
        }
    }

    fn contents(&mut self, ui: &mut Ui) {
        let Some(path) = self.workspace.clone() else {
            let top = (ui.available_height() * 0.28).max(24.0);
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| self.landing(ui, top));
            return;
        };
        let shown = self.benches.get(&path);
        // Orca's split workbench: the second group, with a strip of its own, on its side.
        let split = shown.and_then(|tabs| {
            tabs.group_fronts()?;
            let group = tabs.group.as_ref()?;
            Some((group.down, group.before, group.ratio))
        });
        if let Some((down, before, ratio)) = split {
            self.split_contents(ui, path, down, before, ratio);
            return;
        }
        tab_drop::body(ui, false);
        let (front, beside) =
            shown.map_or((0, None), |tabs| (tabs.front, tabs.beside_layout(&path)));
        let Some(beside) = beside else {
            self.tab_contents(ui, path, front, false, false);
            return;
        };
        // The front tab keeps the left; the tab shown beside it takes the right, past a gutter
        // with the handle Orca's groups have.
        let id = beside.panel;
        // A keyboard tab switch can change the left side during a drag.
        // Cancel only this divider's gesture before egui applies the pointer.
        let pair = egui::Id::new(&beside.keys);
        let changed = ui.data_mut(|data| {
            let shown = data.get_temp_mut_or_insert_with(id.with("visible-pair"), || pair);
            std::mem::replace(shown, pair) != pair
        });
        if changed && controls::panel_handle(ui.ctx(), id).is_some_and(|h| h.dragged()) {
            ui.ctx().stop_dragging();
        }
        let mut ratio = beside.ratio;
        Divider::beside(id).show(ui, Frame::NONE, &mut ratio, |ui| {
            self.tab_contents(ui, path.clone(), beside.index, true, false)
        });
        if ratio != beside.ratio
            && let Some(tabs) = self.benches.get_mut(&path)
            && tabs
                .beside_layout(&path)
                .is_some_and(|current| current.keys == beside.keys)
        {
            tabs.remember_beside_ratio(ratio);
        }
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
            (Link::File(file), _) => self.request_terminal_file(file),
            (Link::Place(place), _) => self.next = Some(Navigation::Place(place)),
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
    fn open_url(&mut self, ctx: &egui::Context, url: &str, in_ruca: bool) {
        if in_ruca {
            if let Err(e) = self.browser.open(url, ctx) {
                self.error = Some(e.to_string());
            }
        } else {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
    }

    /// Escape closes the link actions or the tab switcher, which lie over the window and are no
    /// menu of egui's. Called before what is behind them is drawn, which must not get the key.
    pub(crate) fn front_escape(&mut self, ctx: &egui::Context) {
        if self.link_actions.is_none() && self.switcher.is_none() {
            return;
        }
        let pressed = ctx.input_mut(|i| {
            let before = i.events.len();
            // The switcher is there while Ctrl is held.
            i.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::Escape,
                        pressed: true,
                        ..
                    }
                )
            });
            i.events.len() < before
        });
        if pressed {
            (self.link_actions, self.switcher) = (None, None);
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
                            Link::File(_) | Link::Place(_) => {
                                if ui.button("Open").clicked() {
                                    let click = crate::terminal::LinkClick::Open;
                                    self.open_link(ctx, link.clone(), click);
                                    done = true;
                                }
                            }
                        })
                });
            let outside = ctx.input(|i| i.pointer.any_pressed())
                && !ctx
                    .pointer_interact_pos()
                    .is_some_and(|pos| area.response.rect.contains(pos));
            if done || outside {
                self.link_actions = None;
            }
        }
        if let Some(Link::Url(url)) = self.link_asking.clone() {
            let mut answer = None;
            let modal = egui::Modal::new("link-routing".into())
                .frame(controls::dialog_frame(ctx))
                .show(ctx, |ui| {
                    controls::dialog_width(ui, 420.0);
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

    /// Each half owns its strip, popup and content. Pressing a body activates that group.
    fn split_contents(
        &mut self,
        ui: &mut Ui,
        path: PathBuf,
        down: bool,
        before: bool,
        mut ratio: Ratio,
    ) {
        let p = theme::palette(ui.ctx());
        let divider = Divider::group(&path, down, before);
        let other = divider.show(ui, Frame::NONE, &mut ratio, |ui| {
            let rect = ui.max_rect();
            egui::TopBottomPanel::top("tab-group-strip")
                .frame(controls::surface(p.frame()))
                .show_separator_line(false)
                .exact_height(HEADER_HEIGHT)
                .show_inside(ui, |ui| self.tab_strip(ui, true));
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show_inside(ui, |ui| self.group_body(ui, &path, true, down && before));
            rect
        });
        if let Some(group) = self.benches.get_mut(&path).and_then(|t| t.group.as_mut())
            && group.down == down
            && group.before == before
        {
            group.ratio = ratio;
        }
        let main = ui.available_rect_before_wrap();
        egui::TopBottomPanel::top("main-group-strip")
            .frame(controls::surface(p.frame()))
            .show_separator_line(false)
            .exact_height(HEADER_HEIGHT)
            .show_inside(ui, |ui| self.tab_strip(ui, false));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show_inside(ui, |ui| {
                self.group_body(ui, &path, false, down && !before);
            });
        // The gutter is the last 6pt of the group before it, over both cards' edges.
        let earlier = if before { other } else { main };
        let gutter = if down {
            earlier.with_min_y(earlier.bottom() - theme::GUTTER)
        } else {
            earlier.with_min_x(earlier.right() - theme::GUTTER)
        };
        if let Some(handle) = controls::panel_handle(ui.ctx(), divider.id) {
            controls::gutter_handle(ui, &handle, gutter, down);
        }
    }

    /// Read the selection after its strip handled this frame. A popup overlaps
    /// the body, but belongs to another layer and must not activate the tab below.
    fn group_body(&mut self, ui: &mut Ui, path: &Path, second: bool, above: bool) {
        let Some(tabs) = self.benches.get_mut(path) else {
            return;
        };
        let index = match tabs.group_fronts() {
            Some((a, b)) => {
                if second {
                    b
                } else {
                    a
                }
            }
            None if second => return,
            None => tabs.front,
        };
        tab_drop::body(ui, second);
        if tabs.front != index
            && ui.input(|i| i.pointer.any_pressed())
            && ui.rect_contains_pointer(ui.max_rect())
        {
            tabs.focus(index);
        }
        self.tab_contents(ui, path.to_owned(), index, true, above);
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
        // One of the strip above was drawn before.
        crate::focus::spend_escape(ui.ctx());
        // The explorer undoes file changes while nothing else has the keyboard, so it must not
        // take over from a text or a drawing that was clicked since.
        if ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(ui.max_rect()) {
            self.tree_keys = false;
        }
        if self.session_drop(ui, &path, index) {
            return;
        }
        let p = theme::palette(ui.ctx());
        let gap = egui::Margin {
            right: theme::GUTTER as i8,
            bottom: if above { theme::GUTTER as i8 } else { 0 },
            ..Default::default()
        };
        self.offer_editor_drop(ui, ui.max_rect() - gap, &path, index);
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
            Some(Tab::Changes | Tab::Diff(_) | Tab::CommitDiff(_)) => {
                (p.editor_surface, egui::Margin::ZERO)
            }
            _ => (p.background, egui::Margin::ZERO),
        };
        let edge = if groups {
            theme::pane_border(fill, false)
        } else {
            Color32::TRANSPARENT
        };
        let tabs = self.benches.get(&path);
        let front = tabs.is_some_and(|tabs| tabs.front == index);
        let ctx = ui.ctx().clone();
        let card = controls::card(fill, edge)
            .inner_margin(inset)
            .outer_margin(gap)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                let draw = || self.tab_body(ui, path, index, groups);
                if front {
                    find::offer(&ctx, find::Place::Front, draw)
                } else {
                    draw()
                }
            });
        controls::round_card(ui, card.response.rect - gap, edge);
    }

    /// What Orca's row under a chat's composer says of the workspace at `path`, unless its
    /// setting hides the row: the name its card gives it and where its checkout stands.
    pub(crate) fn composer_details(&self, path: &Path) -> Option<crate::chat::details::Details> {
        let w = self.workspaces.iter().find(|w| w.path == path)?;
        self.settings
            .composer_details
            .then(|| crate::chat::details::Details {
                name: crate::sidebar::card_title(w, self.metadata.get(path)).to_owned(),
                kind: self.is_git().then_some(if w.is_main {
                    "Main checkout"
                } else {
                    "Worktree"
                }),
                branch: w.branch.clone(),
                head: w.head.clone(),
                working: self.native_session_marks(path).0
                    || self
                        .benches
                        .get(path)
                        .into_iter()
                        .flat_map(|tabs| tabs.terminals())
                        .flat_map(|split| split.leaves())
                        .any(|terminal| terminal.working),
                shared: self.composer_row.clone(),
            })
    }

    /// The files of the workspace at `path` that were open lately: the front one, the other open
    /// ones, then those closed lately.
    fn recent_files(&self, path: &Path) -> Vec<PathBuf> {
        let mut recent: Vec<PathBuf> = vec![];
        if let Some(tabs) = self.benches.get(path) {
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
        recent
    }

    /// Takes in the branch switch a chat's details row asked for, once it ended.
    pub(crate) fn finish_branch_switch(&mut self, ctx: &egui::Context) {
        let done = self.composer_row.borrow_mut().finished();
        match done {
            Some((path, Ok((branch, said)))) => {
                crate::toast::info(ctx, said);
                self.review.invalidate();
                let moved = crate::review::Activation::Branch(branch);
                self.activate_review(ctx, &path, Some(moved));
            }
            Some((path, Err(error))) => {
                // The user may have moved on: name the workspace it is about.
                let name = path.file_name().unwrap_or_default().display();
                self.error = Some(format!("Could not switch the branch of {name}: {error}"));
                self.review.invalidate();
            }
            None => {}
        }
    }

    fn tab_body(&mut self, ui: &mut Ui, path: PathBuf, index: usize, groups: bool) {
        // The sessions review notes can go to, read before the tab is borrowed.
        let running: Vec<(Uuid, String)> = self
            .benches
            .get(&path)
            .into_iter()
            .flat_map(|tabs| tabs.terminals())
            .flat_map(|split| split.leaves())
            .filter(|terminal| !terminal.ended && !terminal.chat_visible())
            .map(|terminal| (terminal.id(), terminal.label().to_owned()))
            .collect();
        let focused = self
            .benches
            .get(&path)
            .is_some_and(|tabs| tabs.front == index);
        let quick = self.quick_commands_here();
        let details = self.composer_details(&path);
        let fork_agents = (self.is_git()
            && self
                .workspaces
                .iter()
                .any(|w| w.path == path && w.branch.is_some() && w.head.is_some()))
        .then_some(self.installed_agents.as_slice());
        // Show Beside allows a secondary terminal to receive input without
        // selecting its tab. Only an actual split has separate active groups.
        let inactive_group = !focused
            && self
                .benches
                .get(&path)
                .is_some_and(|tabs| tabs.group.is_some());
        let peers = self.peers(&path);
        let recent = self.recent_files(&path);
        // Paths in a terminal are links only while the key is held.
        let others = if ui.input(|i| i.modifiers.command) {
            self.known_workspaces()
        } else {
            vec![]
        };
        if self.tree_has_keys(ui.ctx()) || self.list_cursor.is_some() {
            crate::focus::claim(ui.ctx());
        }
        let mut front = self
            .benches
            .get_mut(&path)
            .and_then(|tabs| tabs.list.get_mut(index));
        if inactive_group && let Some(Tab::Terminal(split)) = &mut front {
            // Restored panes can both request focus on first paint. Only the
            // selected group may deliver input, regardless of panel draw order.
            for terminal in split.leaves_mut() {
                terminal.defer_focus();
                ui.memory_mut(|m| m.surrender_focus(terminal.input_id()));
            }
        }
        // Orca's Continue in CLI from a chat, started once the tab is drawn.
        let mut resume = None;
        let mut sign_in = None;
        let mut history = None;
        let mut file_action = None;
        let mut automation = None;
        let mut bot_card = None;
        let mut opened = None;
        let here = path.clone();
        let links = self
            .explorer
            .as_ref()
            .map(|explorer| crate::terminal::LinkWorkspace {
                path: path.as_path(),
                root: &explorer.root,
            });
        let chat_workspace = crate::chat::Workspace {
            active: focused && self.return_input.is_none(),
            drafts: self.chat_text.host(match front.as_deref() {
                Some(Tab::Draft(id)) => Some(*id),
                _ => None,
            }),
            cwd: &path,
            files: links,
            changed_files: self.settings.chat_changed_files,
            behavior: crate::chat::behavior::Behavior {
                since: self.queues.since,
                ..self.settings.chat_behavior
            },
            pictures: Some(&self.bot_list.pictures),
            peers: &peers,
        };
        match front {
            Some(Tab::Terminal(split)) => match split.show(
                ui,
                &quick,
                groups,
                crate::split::PaneContext {
                    links,
                    others: &others,
                    fork_agents,
                    layout: None,
                    chat: crate::chat::cli::Place {
                        sessions: &self.sessions,
                        workspace: chat_workspace,
                        width: &self.settings.chat_width,
                        appearance: &self.settings.chat_appearance,
                    },
                },
            ) {
                Some((pane, Action::ForkAgent)) => {
                    self.prepare_agent_fork(ui.ctx(), &path, index, pane)
                }
                Some((pane, Action::Split { down })) => {
                    self.start_session(ui.ctx(), path, vec![], Some((pane, down)));
                }
                Some((pane, Action::Stop)) => self.close_pane(&path, pane),
                Some((pane, Action::Move(to))) => {
                    if let Some(tabs) = self.benches.get_mut(&path) {
                        tabs.move_by_menu(index, pane, to);
                        ui.ctx().request_repaint();
                    }
                }
                Some((pane, Action::SwitchChat)) => {
                    self.switch_terminal_view(ui.ctx(), &path, index, pane)
                }
                Some((pane, Action::Restart)) => {
                    let ended = split.leaves().into_iter().find(|t| t.id() == pane);
                    if let Some(terminal) = ended {
                        let count = self.session_starts.len();
                        if let Some(source) = terminal.chat_source() {
                            let second = self.active_group(&path);
                            self.start_terminal_in_group(
                                ui.ctx(),
                                path,
                                vec![],
                                Some((pane, false)),
                                second,
                                Some(source),
                            );
                        } else {
                            let argv = terminal.restart_argv(&self.installed_agents);
                            self.start_session(ui.ctx(), path, argv, Some((pane, false)));
                        }
                        if let Some(launch) = self.session_starts.get_mut(count) {
                            launch.replaces = true;
                        }
                    }
                }
                Some((_, Action::Open(link, click))) => self.open_link(ui.ctx(), link, click),
                Some((_, Action::File(action, from))) => {
                    self.chat_file_action(ui.ctx(), &here, index, &from, action);
                }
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
                Some((_, Action::AddQuickCommand)) => {
                    self.quick_edit = Some((None, crate::state::QuickCommand::default()));
                }
                // Actions handled by the split itself.
                Some((_, Action::Equalize | Action::CopyPaneId)) | None => {}
            },
            Some(Tab::Draft(id)) => {
                let id = *id;
                let tabs = self.benches.get_mut(&path).unwrap();
                let chat = tabs.chat_draft(id, &self.installed_agents);
                chat.set_recent(recent);
                ui.push_id(("chat-draft", &path, id), |ui| {
                    chat.show_styled(
                        ui,
                        &self.sessions,
                        chat_workspace,
                        &mut self.settings.chat_width,
                        &mut self.settings.chat_appearance,
                        details.as_ref(),
                    );
                });
                file_action = chat.file_action.take();
                automation = chat.take_automation();
                bot_card = chat.take_bot_card();
                resume = chat.continue_cli.take();
                sign_in = chat.sign_in.take();
                history = chat.history.take();
            }
            Some(Tab::Chat) => {
                let chat = self.chat_panes.entry(path.clone()).or_default();
                chat.set_recent(recent);
                let width = &mut self.settings.chat_width;
                chat.show_styled(
                    ui,
                    &self.sessions,
                    chat_workspace,
                    width,
                    &mut self.settings.chat_appearance,
                    details.as_ref(),
                );
                // Orca's Open in new tab: the conversation in a tab of its own.
                opened = chat.take_open_tab();
                history = chat.history.take();
                file_action = chat.file_action.take();
                automation = chat.take_automation();
                bot_card = chat.take_bot_card();
                sign_in = chat.sign_in.take();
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
                chat.set_recent(recent);
                let width = &mut self.settings.chat_width;
                chat.show_styled(
                    ui,
                    &self.sessions,
                    chat_workspace,
                    width,
                    &mut self.settings.chat_appearance,
                    details.as_ref(),
                );
                resume = chat.continue_cli.take();
                sign_in = chat.sign_in.take();
                opened = chat.take_open_tab();
                history = chat.history.take();
                // The tab keeps the chat's name as it changes.
                if let Some(now) = chat.title()
                    && now != *title
                {
                    *title = now;
                }
                file_action = chat.file_action.take();
                automation = chat.take_automation();
                bot_card = chat.take_bot_card();
            }
            Some(Tab::Room(group, id, title)) => {
                let room = self
                    .bot_list
                    .rooms
                    .entry(*id)
                    .or_insert_with(|| crate::chat::room::Room::new(*group, *id));
                room.show(
                    ui,
                    &self.sessions,
                    chat_workspace,
                    &self.settings.chat_width,
                    &self.settings.chat_appearance,
                    &mut self.settings.bots.group_replies,
                );
                if let Some(now) = room.title().filter(|now| *now != title.as_str()) {
                    *title = now.to_owned();
                }
                file_action = room.file_action.take();
                if std::mem::take(&mut room.seen) {
                    self.bot_list.invalidate();
                }
            }
            Some(Tab::Browser | Tab::BrowserPage(_)) => {
                let id = match front {
                    Some(Tab::BrowserPage(id)) => Some(*id),
                    _ => None,
                };
                self.browser_panel(ui, &path, id, focused, &running);
            }
            Some(Tab::Conflicts) => self.conflicts_tab(ui, &path, focused),
            Some(Tab::Graph) => {
                use crate::history::{CommitDiff, Graph, Open};
                let graph = self
                    .graphs
                    .entry(path.clone())
                    .or_insert_with(|| Graph::open(&path, ui.ctx()));
                let state = self.review.file_generation;
                match graph.show(ui, focused, &self.workspaces, state) {
                    Some(Open::Commit(id)) => {
                        let tabs = self.benches.get_mut(&path).unwrap();
                        tabs.focus(index);
                        tabs.reveal(Tab::CommitDiff(CommitDiff::new(id)));
                    }
                    Some(Open::File(request)) => {
                        self.benches.get_mut(&path).unwrap().focus(index);
                        self.open_change(ui.ctx(), &path, request);
                    }
                    Some(Open::Explain(prompt)) => {
                        self.open_agent_action(path, "explainChanges", &prompt)
                    }
                    Some(Open::Workspace(target)) => {
                        self.next = Some(Navigation::Workspace(target))
                    }
                    Some(Open::Changed) => self.review.invalidate(),
                    None => {}
                }
            }
            Some(Tab::CommitDiff(view)) => {
                view.show(ui, &path, &mut self.settings.split_diff, focused);
            }
            Some(tab @ (Tab::Changes | Tab::Diff(_))) => {
                // The choice of columns is a setting: it outlives the window.
                self.review.split = self.settings.split_diff;
                let documents = self.explorer.iter().flat_map(|e| &e.documents);
                self.review.unsaved = changes_mode::unsaved(documents);
                let ask = match tab {
                    Tab::Diff(view) => self.review.show_file(ui, &path, view, focused, &running),
                    _ => self.review.show(ui, &path, &running, focused),
                };
                self.settings.split_diff = self.review.split;
                match ask {
                    Some(crate::review::Ask::Paste(id, batch)) => {
                        // The agent reads the notes in its prompt; sending them stays with
                        // the user.
                        let tabs = self.benches.get_mut(&path).into_iter();
                        let panes =
                            tabs.flat_map(|tabs| &mut tabs.list)
                                .filter_map(|tab| match tab {
                                    Tab::Terminal(split) => Some(split.leaves_mut()),
                                    _ => None,
                                });
                        if let Some(terminal) = panes.flatten().find(|t| t.id() == id && !t.ended) {
                            match terminal.paste_notes(&batch.message(), vec![]) {
                                Ok(()) => self.review.delivered(&path, batch),
                                Err(why) => crate::toast::info(ui.ctx(), why),
                            }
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
                    Some(crate::review::Ask::ReviewAgent(batch)) => {
                        self.open_review_notes(path.clone(), batch);
                    }
                    Some(crate::review::Ask::Chat(batch)) => {
                        self.chat_panes
                            .entry(path.clone())
                            .or_default()
                            .add_to_composer(&batch.message());
                        self.review.delivered(&path, batch);
                        self.benches
                            .entry(path.clone())
                            .or_default()
                            .reveal(Tab::Chat);
                    }
                    Some(crate::review::Ask::Explorer(file)) => {
                        self.show_in_explorer(ui.ctx(), &path, file);
                    }
                    Some(crate::review::Ask::Preview(file)) => {
                        // Orca's preview to the side: the diff stays in view beside what opens.
                        // It is this tab, which is not the front one once a preview has opened.
                        if crate::diff::preview_of(&file) == Some(crate::diff::Preview::Page) {
                            self.preview_page(ui.ctx(), &path, &path.join(&file), index, true);
                        } else {
                            if let Some(tabs) = self.benches.get_mut(&path) {
                                tabs.side = Some(index);
                            }
                            self.previews.insert(file.clone());
                            self.next = Some(Navigation::File(file));
                        }
                    }
                    Some(crate::review::Ask::Edit(edit)) => {
                        self.edit_from_diff(ui.ctx(), &path, index, &edit);
                    }
                    None => {}
                }
            }
            Some(Tab::File(file)) => {
                let file = file.clone();
                self.file_editor(ui, &path, &file, focused, None);
            }
            Some(Tab::Image(file)) => {
                let file = file.clone();
                self.picture(ui, &path, &file);
            }
            // A workspace with no tab left offers the page that starts a session.
            Some(Tab::Starting(_)) => controls::empty_state(ui, "Starting terminal…"),
            Some(Tab::NewSession) | None => self.session_page(ui, path),
        }
        if let Some(id) = automation {
            self.open_automation(id);
        }
        if let Some(target) = bot_card {
            self.open_bot_card(ui.ctx(), target);
        }
        if let Some(action) = file_action {
            self.chat_file_action(ui.ctx(), &here, index, &here, action);
        }
        if let Some(opened) = opened {
            self.open_from_chat(here.clone(), index, opened);
        }
        // Orca's /resume: the session history, searched for what followed the command.
        if let Some(search) = history {
            self.right_sidebar_open = true;
            self.show_activity(Activity::Agents);
            self.agent_search = search;
            self.agent_list.shown = crate::agent_list::PAGE;
            ui.ctx().request_repaint();
        }
        if let Some(sign_in) = sign_in {
            self.start_with_variables(ui.ctx(), here.clone(), sign_in.argv, sign_in.variables);
        }
        if let Some(resume) = resume {
            self.continue_in_cli(ui.ctx(), here, index, resume);
        }
    }

    pub(crate) fn chat_file_action(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        index: usize,
        from: &Path,
        action: crate::chat::FileAction,
    ) {
        use crate::chat::FileAction;
        let (FileAction::Copy(href) | FileAction::Open(href) | FileAction::Preview(href)) = &action;
        let Some(explorer) = self
            .explorer
            .as_ref()
            .filter(|_| self.workspace.as_deref() == Some(workspace))
        else {
            return;
        };
        if let Err(e) = ruca_workspace::reach::answers(workspace) {
            self.error = Some(e.to_string());
            return;
        }
        let scope = crate::terminal::LinkWorkspace {
            path: workspace,
            root: &explorer.root,
        };
        let Some(file) = crate::chat::file_link_from(href, scope, from) else {
            self.error =
                Some("This link does not identify a file in the current workspace.".into());
            return;
        };
        if matches!(action, FileAction::Copy(_)) {
            crate::toast::copy(ctx, workspace.join(file.path).display().to_string(), "path");
        } else {
            let second = self
                .benches
                .get(workspace)
                .is_some_and(|tabs| tabs.in_group(index));
            if matches!(action, FileAction::Preview(_)) {
                match crate::diff::preview_of(&file.path) {
                    Some(crate::diff::Preview::Page) if crate::browser::html(&file.path) => {
                        self.preview_page(
                            ctx,
                            workspace,
                            &workspace.join(&file.path),
                            index,
                            false,
                        );
                    }
                    Some(crate::diff::Preview::Markdown) => {
                        self.previews.insert(file.path.clone());
                        self.next = Some(Navigation::FileInGroup {
                            workspace: workspace.to_owned(),
                            path: file.path,
                            second,
                        });
                    }
                    _ => self.error = Some("This file cannot be previewed.".into()),
                }
                return;
            }
            self.next = Some(Navigation::TerminalFile {
                workspace: workspace.to_owned(),
                second,
                file,
            });
        }
    }

    fn editor(
        &mut self,
        ui: &mut Ui,
        index: usize,
        id: egui::Id,
        focused: bool,
        view: &mut editor_view::View,
    ) {
        let p = theme::palette(ui.ctx());
        // Orca's editor font, for the code and its highlighting alike.
        let font = editor_text::font(ui.ctx());
        ui.style_mut()
            .text_styles
            .insert(egui::TextStyle::Monospace, font);
        let git = self.is_git();
        let Some(explorer) = &self.explorer else {
            return;
        };
        let Some(doc) = explorer.documents.get(index) else {
            return;
        };
        // A comparison owns the keyboard, including raw Save and Find
        // shortcuts that bypass egui's modal hit testing.
        let focused = focused && !self.disk_change.comparing();
        let mut save = false;
        let mut tabs = self
            .workspace
            .as_ref()
            .and_then(|w| self.benches.get_mut(w));
        let untitled = tabs
            .as_deref()
            .and_then(|tabs| tabs.untitled.get(&doc.path))
            .is_some_and(|note| note.owns(doc));
        // The review shows the conflicts of the text itself.
        let plain = view.conflicts.is_none();
        let markdown = is_markdown(&doc.path) && plain;
        let allowed = git
            && plain
            && self
                .workspace
                .as_deref()
                .is_some_and(|root| changes_mode::available(ui.ctx(), root, doc, untitled));
        if !allowed
            && plain
            && let Some(tabs) = tabs.as_deref_mut()
        {
            tabs.changes.remove(&doc.path);
        }
        let mut changes = allowed
            && tabs
                .as_deref()
                .is_some_and(|t| t.changes.contains_key(&doc.path));
        let mut requested = None;
        let mut preview = markdown && !changes && self.previews.contains(&doc.path);
        if focused {
            file_drop::focus_editor(ui, id, preview);
        }
        let mut front_visible = tabs
            .as_deref()
            .is_none_or(|tabs| !tabs.hidden_front_matter.contains(&doc.path));
        let front_owner = id.with("front-matter-owner");
        let fields = [
            id.with("source"),
            preview_find::body(id),
            preview_find::field(id),
            ui.make_persistent_id("find-query"),
            ui.make_persistent_id("find-replacement"),
        ];
        go_to_line::share_fields(ui.ctx(), id, fields);
        // `editor.markdownPreview`, read here so a terminal keeps the same keys for paste.
        let mut toggle = focused
            && markdown
            && ui.input_mut(|i| {
                i.consume_key(
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                    egui::Key::V,
                )
            });
        // A place in the source waits, so the rendered view gives way to it.
        toggle |= focused
            && preview
            && (self.search.waits_for(&doc.path)
                || matches!(&self.reveal_line, Some((path, _)) if *path == doc.path)
                || ui.data(|d| {
                    d.get_temp::<crate::terminal::SourcePosition>(id.with("terminal-position"))
                        .is_some()
                }));
        let full = self
            .workspace
            .as_ref()
            .map(|w| w.join(&doc.path))
            .unwrap_or_default();
        let (mut header_rename, mut header_renamed) = (None::<String>, None::<bool>);
        let mut show_html = false;
        let html = crate::browser::html(&doc.path) && plain;
        let (state, state_hint) = if doc.read_only {
            (Some("Read-only"), None)
        } else if self.note_pictures.saving_into(&doc.path) {
            (Some("Saving picture…"), None)
        } else {
            let workspace = self.workspace.as_deref().filter(|_| doc.dirty());
            workspace
                .map(|workspace| self.unsaved_files.mark(workspace, doc))
                .unzip()
        };
        let state = state.map(|state| RichText::new(state).size(12.0).color(p.foreground));
        let switch_label = if preview { "Source" } else { "Preview" };
        let edit_label = if markdown { "Source" } else { "Edit" };
        let edits = !markdown || changes;
        let name_text = RichText::new(doc.path.display().to_string()).font(theme::mono(12.0));
        let title = controls::toolbar(ui, p.card, |ui| {
            let gap = ui.spacing().item_spacing.x;
            let wide = |text: &RichText| {
                let text = egui::WidgetText::from(text.clone());
                let whole = egui::TextWrapMode::Extend;
                let body = egui::TextStyle::Body;
                let galley = text.into_galley(ui, Some(whole), f32::INFINITY, body);
                galley.size().x + gap
            };
            let state_width = state.as_ref().map_or(0.0, &wide);
            let button = |label: &str| controls::button_width(ui, label) + gap;
            let icon = 20.0 + gap;
            // The name, its state, Save and the menu are always there. What does not fit beside
            // them goes into the menu.
            let kept = wide(&name_text).min(120.0) + state_width + button("Save") + icon;
            let mut stays = controls::staying(
                ui.available_width() - kept,
                [
                    markdown.then(|| button(switch_label)),
                    allowed
                        .then(|| button("Changes") + if edits { button(edit_label) } else { 0.0 }),
                    (markdown && !changes).then_some(icon),
                    html.then_some(icon),
                    Some(button("Reload")),
                ],
            );
            // While the menu is open nothing leaves it: a save that ends would move its entries.
            let kept_as = ui.id().with("folded");
            let last = ui.data(|d| d.get_temp::<(egui::Id, [bool; 5])>(kept_as));
            if let Some((menu, before)) = last
                && egui::Popup::is_id_open(ui.ctx(), menu)
            {
                stays = std::array::from_fn(|at| stays[at] && before[at]);
            }
            let [switches, compares, contents, page, reloads] = stays;
            let hint = shortcuts::tip(
                ui.ctx(),
                &self.settings.shortcuts,
                "Uncommitted changes",
                Command::ToggleChangesView,
            );
            // The view asked for: the changes, or the file itself.
            let compare = |ui: &mut Ui| {
                let view = ui.add(egui::Button::new("Changes").selected(changes));
                let mut wanted = view.on_hover_text(&hint).clicked().then_some(true);
                if edits {
                    let edit = ui.add(egui::Button::new(edit_label).selected(!changes));
                    wanted = edit.clicked().then_some(false).or(wanted);
                }
                wanted.filter(|wanted| *wanted != changes)
            };
            let html_hint = "Open the saved page in Ruca Browser";
            // Orca's view switcher menu: the view Markdown files open in.
            let default_view = |ui: &mut Ui, view: &mut String| {
                ui.label(RichText::new("Default Markdown view").size(11.0).weak());
                ui.selectable_value(view, "source".to_owned(), "Source");
                ui.selectable_value(view, "preview".to_owned(), "Preview");
            };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                save = controls::primary_button(ui, doc.dirty() || untitled, "Save").clicked();
                controls::part(ui, reloads, |ui| {
                    if controls::ghost_button(ui, true, "Reload").clicked() && focused {
                        self.next = Some(Navigation::Reload);
                    }
                });
                controls::part(ui, compares, |ui| requested = compare(ui));
                controls::part(ui, page, |ui| {
                    show_html = controls::small_icon_button(ui, Icon::Globe, "Preview HTML")
                        .on_hover_text(html_hint)
                        .clicked();
                });
                controls::part(ui, switches, |ui| {
                    let switch = controls::ghost_button(ui, true, switch_label);
                    toggle |= switch.clicked();
                    switch.context_menu(|ui| default_view(ui, &mut self.settings.markdown_view));
                });
                controls::part(ui, contents, |ui| {
                    if controls::small_icon_button(ui, Icon::List, "Table of Contents").clicked() {
                        view.md_toc = !view.md_toc;
                    }
                });
                // Orca's More actions.
                let more = controls::small_icon_button(ui, Icon::Ellipsis, "More actions");
                // Retain the source or preview Find field while its menu owns focus.
                if markdown && focused && (more.is_pointer_button_down_on() || more.clicked()) {
                    let owner = ui.memory(|m| {
                        m.focused()
                            .filter(|active| fields.contains(active))
                            .or_else(|| {
                                fields
                                    .into_iter()
                                    .find(|&field| m.had_focus_last_frame(field))
                            })
                    });
                    if owner.is_some() || ui.input(|i| i.pointer.any_pressed()) {
                        ui.data_mut(|d| d.insert_temp(front_owner, owner));
                    }
                }
                let menu = egui::Popup::default_response_id(&more);
                ui.data_mut(|d| d.insert_temp(kept_as, (menu, stays)));
                let menu = egui::Popup::menu(&more)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                menu.show(|ui| {
                    controls::menu_entries(ui, 24.0, |ui| {
                        // What the bar has no room for.
                        if !reloads {
                            let press = |ui: &mut Ui, folded: bool, label: &str| {
                                let pressed = folded && ui.button(label).clicked();
                                if pressed {
                                    ui.close();
                                }
                                pressed
                            };
                            toggle |= press(ui, markdown && !switches, switch_label);
                            if allowed && !compares {
                                requested = compare(ui);
                                if requested.is_some() {
                                    ui.close();
                                }
                            }
                            if press(ui, markdown && !changes && !contents, "Table of Contents") {
                                view.md_toc = !view.md_toc;
                            }
                            if html && !page {
                                let entry = ui.button("Preview HTML").on_hover_text(html_hint);
                                if entry.clicked() {
                                    show_html = true;
                                    ui.close();
                                }
                            }
                            if press(ui, true, "Reload") && focused {
                                self.next = Some(Navigation::Reload);
                            }
                            ui.separator();
                            if markdown && !switches {
                                default_view(ui, &mut self.settings.markdown_view);
                                ui.separator();
                            }
                        }
                        let wrap = if changes {
                            &mut self.settings.diff_word_wrap
                        } else {
                            &mut self.settings.word_wrap
                        };
                        ui.checkbox(wrap, "Word Wrap");
                        ui.checkbox(&mut self.settings.show_whitespace, "Show Whitespace");
                        if markdown && !changes {
                            let mut side = self.side_previews.contains(&doc.path);
                            if ui.checkbox(&mut side, "Preview to the Side").changed() {
                                if side {
                                    self.side_previews.insert(doc.path.clone());
                                } else {
                                    self.side_previews.remove(&doc.path);
                                }
                            }
                            if (preview || side)
                                && crate::markdown::split_front_matter(&doc.text).0.is_some()
                                && ui.checkbox(&mut front_visible, "Front Matter").changed()
                                && let Some(tabs) = tabs.as_deref_mut()
                            {
                                if front_visible {
                                    tabs.hidden_front_matter.remove(&doc.path);
                                } else {
                                    tabs.hidden_front_matter.insert(doc.path.clone());
                                }
                                ui.close();
                                if focused {
                                    let owner = ui
                                        .data_mut(|d| {
                                            d.remove_temp::<Option<egui::Id>>(front_owner)
                                        })
                                        .flatten()
                                        .unwrap_or_else(|| {
                                            if preview {
                                                preview_find::body(id)
                                            } else {
                                                id.with("source")
                                            }
                                        });
                                    ui.memory_mut(|m| m.request_focus(owner));
                                }
                            }
                            if (preview || side)
                                && let Some(root) = &self.workspace
                                && ui
                                    .add_enabled(
                                        self.pdf_export.is_none(),
                                        egui::Button::new("Export as PDF"),
                                    )
                                    .clicked()
                            {
                                let source = crate::markdown::pdf::Source {
                                    root: root.clone(),
                                    path: doc.path.clone(),
                                    text: doc.text.to_string(),
                                    front: front_visible,
                                };
                                crate::picker::pdf(ui.ctx(), source);
                                ui.close();
                            }
                        }
                    });
                });
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    // Orca's path: a click renames the file there, its menu copies it.
                    if focused && let Some(typed) = &mut self.header_rename {
                        let field = egui::TextEdit::singleline(typed)
                            .font(theme::mono(12.0))
                            .desired_width(240.0);
                        let field = ui.add(controls::name_edit(("file-name", &full), field));
                        controls::name(&field, "File name");
                        if !field.has_focus() && !field.lost_focus() {
                            field.request_focus();
                            crate::right_sidebar::tree::select_stem(ui.ctx(), field.id, typed);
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
                    let room = ui.available_width() - state_width;
                    let path = controls::within(ui, room, |ui| {
                        let path = Label::new(name_text.color(p.muted_foreground));
                        ui.add(path.sense(egui::Sense::click()))
                    })
                    .on_hover_text(format!("Rename file {name}"));
                    // Not named a button: its tab is one of the same name.
                    ui.ctx().accesskit_node_builder(path.id, |node| {
                        node.set_description("Rename file");
                    });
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
                        if html && ui.button("Open in Ruca Browser").clicked() {
                            show_html = true;
                            ui.close();
                        }
                        if markdown && ui.button("Open Markdown Preview").clicked() {
                            toggle = !preview;
                            ui.close();
                        }
                    });
                    if let Some(state) = state {
                        let state = ui.add(Label::new(state).selectable(false));
                        if let Some(hint) = state_hint {
                            state.on_hover_text(hint);
                        }
                    }
                    path.id
                })
                .inner
            })
            .inner
        });
        if show_html
            && let Some(workspace) = self.workspace.clone()
            && let Some(source) = tabs.as_deref().and_then(|tabs| {
                tabs.list
                    .iter()
                    .position(|t| matches!(t,Tab::File(path) if path == &doc.path))
            })
        {
            self.preview_page(ui.ctx(), &workspace, &full, source, false);
            return;
        }
        if focused && header_rename.is_some() {
            self.header_rename = header_rename;
        }
        if doc.dirty()
            && doc.stale
            && let Some(action) = disk_change::banner(ui)
            && focused
        {
            self.disk_action(ui.ctx(), index, action);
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
                && let Some(workspace) = self.workspace.clone()
            {
                let name = name.trim().to_owned();
                if let Err(e) = self.change_entry(crate::sidebar::Prompt::Rename {
                    workspace,
                    path,
                    name,
                }) {
                    self.error = Some(e.to_string());
                }
            }
            return;
        }
        if toggle || requested.is_some() {
            changes = requested.unwrap_or(false);
            if let Some(tabs) = tabs {
                changes_mode::switch(tabs, &doc.path, changes);
            }
            preview = toggle && !preview;
            if preview {
                self.previews.insert(doc.path.clone());
            } else if !changes {
                self.previews.remove(&doc.path);
            }
            if focused {
                changes_mode::focus(ui.ctx(), id, preview);
            }
        }
        // Orca's Markdown: its table of contents, and a preview in place or to the side.
        let side = markdown && !changes && self.side_previews.contains(&doc.path);
        // Orca's HorizontalCollapse: the contents fold in and out sideways, easing out fast,
        // and fade over 160ms in, 180ms out. Both run every frame, so each starts from where
        // it rests rather than at its end.
        let toc_id = id.with("md-toc");
        let toc = controls::fold(
            ui.ctx(),
            toc_id.with("fold"),
            view.md_toc,
            easing::exponential_out,
        );
        let fade = ui.ctx().animate_bool_with_time_and_easing(
            toc_id.with("fade"),
            view.md_toc,
            crate::motion::time(ui.ctx(), if view.md_toc { 0.16 } else { 0.18 }),
            easing::quadratic_out,
        );
        if markdown
            && let Some(name) =
                ui.data_mut(|d| d.remove_temp::<String>(crate::markdown::wanted_anchor(id)))
        {
            let (_, body) = crate::markdown::split_front_matter(&doc.text);
            let first_line = doc.text[..doc.text.len() - body.len()].lines().count() + 1;
            match crate::markdown::anchored(body, first_line, &name) {
                Some((index, _)) if preview || side => view.md_scroll_to = Some(index),
                Some((_, line)) => self.reveal_line = Some((doc.path.clone(), line)),
                None => {
                    self.error = Some(format!("No heading in this document is named #{name}."));
                }
            }
        }
        if markdown && !changes && (preview || side || toc > 0.0) {
            let path = doc.path.clone();
            let root = self.workspace.clone().unwrap_or_default();
            let parsed = crate::markdown::parsed::kept(ui.ctx(), id, &doc.text, &root, &doc.path);
            let (front, _) = parsed.split(&doc.text);
            let front = front.filter(|_| front_visible);
            let dir = path.parent().map(Path::to_owned).unwrap_or_default();
            if toc > 0.0 {
                let found = &parsed.sections;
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
                                            view.md_scroll_to = Some(index);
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
                parsed.give_pictures(ui.ctx(), &mut self.md_images, |picture| {
                    let (revision, bytes) = explorer.picture(picture).ok()?;
                    Some((bytes, revision))
                });
                let notes = parsed.notes.then(|| self.note_index.get(ui.ctx(), &root));
                crate::markdown::notes::share(ui.ctx(), notes.flatten());
                let scroll_to = view.md_scroll_to.take();
                let cache = &mut self.markdown;
                let content = preview_find::Content {
                    parsed: &parsed,
                    source: &doc.text,
                    path: markdown_notes::path(&path, !untitled),
                    front,
                    scroll_to,
                };
                let mut draw = |ui: &mut Ui| {
                    let (hide_front, note) = content.show(ui, id, focused, cache);
                    if let Some(note) = note {
                        self.review
                            .notes
                            .entry(root.clone())
                            .or_default()
                            .push(note);
                        crate::toast::info(ui.ctx(), "Added review note");
                    }
                    if hide_front && let Some(tabs) = self.benches.get_mut(&root) {
                        tabs.hidden_front_matter.insert(path.clone());
                        ui.ctx().request_repaint();
                    }
                };
                if preview {
                    draw(ui);
                    self.open_preview_link(ui.ctx(), id, &root, &dir);
                    if focused
                        && (save
                            | ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)
                            }))
                    {
                        self.save_file(ui.ctx());
                    }
                    return;
                }
                // Orca's Preview to the Side: the source stays, the preview beside it.
                egui::SidePanel::right(id.with("md-side"))
                    .default_width(ui.available_width() / 2.0)
                    .resizable(true)
                    .frame(Frame::new())
                    .show_inside(ui, draw);
                self.open_preview_link(ui.ctx(), id, &root, &dir);
            }
        }
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        let Some(doc) = explorer.documents.get_mut(index) else {
            return;
        };
        let mut kept = text_layout::Kept::load(ui.ctx(), id);
        // What is known of the text, unless something but the text field changed it since.
        let known = kept.layout.as_ref().filter(|l| l.text() == *doc.text);
        // The find bar changes the text before it is laid out, and names what to show.
        let editor_keys::Shown {
            mut found,
            current,
            mut reveal,
            mut edited,
            mut focus,
        } = editor_keys::find_bar(
            ui,
            id,
            view,
            doc,
            known.map(|l| &l.galley.job),
            focused && !(side && preview_find::owns(ui.ctx(), id)),
        );
        // Replacing changed the text.
        let known = known.filter(|_| !edited);
        // Explorer can open this file before either Git surface is mounted.
        let conflicts = known.is_none_or(|l| l.conflicts);
        let conflicts = if conflicts && plain {
            doc.text.as_str()
        } else {
            ""
        };
        if let Some(marker) = crate::conflicts::editor_navigation(ui, id, conflicts) {
            reveal = Some(marker);
            focus = true;
        }
        if let Some(blocks) = &mut view.conflicts {
            reveal = blocks.jumped(&doc.text).or(reveal);
            if focused {
                conflict_blocks::Blocks::take_undo(ui, id.with("source"));
            }
        }
        // A line asked for, once its file is the one shown. It is for the file's own tab.
        if focused
            && plain
            && self
                .reveal_line
                .as_ref()
                .is_some_and(|(path, _)| path == &doc.path)
            && let Some((_, line)) = self.reveal_line.take()
        {
            let at = find::line_start(&doc.text, line);
            reveal = Some(at..at);
            focus = true;
        }
        if focused
            && let Some(position) = ui.data_mut(|d| {
                d.remove_temp::<crate::terminal::SourcePosition>(id.with("terminal-position"))
            })
        {
            let at = position.byte(&doc.text);
            reveal = Some(at..at);
            focus = true;
        }
        if focused
            && plain
            && let Some(found) = self.search.take_place(&doc.path, &doc.text)
        {
            reveal = Some(found);
            focus = true;
        }
        if let Some(problem) = json_problems::chosen(ui.ctx(), id) {
            reveal = Some(problem);
            focus = true;
        }
        let mut display = self
            .workspace
            .as_deref()
            .filter(|_| plain)
            .and_then(|root| {
                let mode = self.benches.get_mut(root)?.changes.get_mut(&doc.path)?;
                mode.sought |= reveal.is_some();
                mode.prepare(
                    ui,
                    root,
                    doc,
                    self.review.file_generation,
                    &mut self.settings.split_diff,
                )
            });
        if reveal.is_some()
            && let Some(display) = &mut display
        {
            display.reveal = false;
        }
        let split = display.is_some() && self.settings.split_diff;
        let left_width = if split {
            (ui.available_width() * 0.5).floor()
        } else {
            0.
        };
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
        let rows = ((ui.available_height() - 20.0) / row_height).max(16.0) as usize;
        // The gutter is as wide as the last line's number.
        let lines = known.map_or_else(|| doc.text.matches('\n').count() + 1, |l| l.end().line);
        let digits = lines.to_string().len().max(2);
        // Large numbers of large text are smaller than it.
        let room = word_wrap::GUTTER - 16.0;
        let number = editor_text::fitting(ui.ctx(), &font, digits, room);
        let digit = ui.fonts(|fonts| fonts.glyph_width(&number, '0'));
        let gutter = (digits as f32 * digit).min(room) + 16.0;
        // Colors follow the file's extension. After an edit the whole text is read again.
        // shortcut: larger files stay plain, a worker would take seconds for each edit, read only what changed to lift the limit.
        let language = doc
            .path
            .extension()
            .and_then(|e| e.to_str())
            .filter(|_| doc.text.len() <= HIGHLIGHT_LIMIT)
            .map(str::to_owned);
        let wrap = if changes {
            self.settings.diff_word_wrap
        } else {
            self.settings.word_wrap
        };
        let scroll_id = id.with(if changes {
            "changes-scroll"
        } else {
            "source-scroll"
        });
        let pane = ui.available_rect_before_wrap();
        let mut wrap = word_wrap::WordWrap::new(ui, scroll_id, wrap, left_width, gutter);
        // Orca's inline blame of the cursor line, once it has been read.
        let inline = self
            .blame
            .of_file(&doc.path)
            .filter(|_| !changes && self.settings.inline_blame && !doc.dirty())
            .map(|(line, blame)| {
                (
                    line as usize,
                    blame.line(crate::blame::now()),
                    blame.clone(),
                )
            });
        let mut gutter_copy = None::<(RangeInclusive<usize>, Gutter)>;
        let mut selection_note = None::<crate::diff::Note>;
        let mut added_to_chat = None::<String>;
        let gutter_width = gutter;
        let show_whitespace = self.settings.show_whitespace;
        let folding = display.is_none();
        let folds_id = id.with("folds");
        let mut folds = match &mut view.conflicts {
            Some(blocks) => std::mem::take(&mut blocks.folds),
            None => ui
                .data_mut(|d| d.remove_temp::<folding::Folds>(folds_id))
                .unwrap_or_default(),
        };
        if let Some(range) = &reveal
            && let (Some(before), Some(shown)) =
                (doc.text.get(..range.start), doc.text.get(range.clone()))
        {
            let first = before.matches('\n').count() + 1;
            folds.reveal(first..=first + shown.matches('\n').count());
        }
        // egui goes too far when it is asked again while the pane still moves, as once Git answers.
        let awaited = display.as_ref().is_some_and(|display| display.reveal);
        let at_once = changes && (awaited || reveal.is_some());
        let cursor = editor_view::scroll(
            ui,
            // `wrap` scrolls it further by this name.
            scroll_id,
            egui::ScrollArea::both().animated(!at_once),
            |parent| {
                wrap.clip_pane(parent);
                let mut rect = parent.available_rect_before_wrap();
                rect.min.x += left_width;
                let mut child = parent.new_child(egui::UiBuilder::new().max_rect(rect));
                let ui = &mut child;
                if split {
                    let mut clip = parent.clip_rect();
                    clip.min.x = (clip.left() + left_width).min(clip.right());
                    ui.set_clip_rect(clip);
                }
                let clip = ui.clip_rect();
                let text_clip = wrap.clip(clip);
                ui.set_clip_rect(text_clip);
                let comparison = parent.painter().add(egui::Shape::Noop);
                let (laid, wrapped) = (&mut kept.layout, wrap.on);
                let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
                    let text = text.as_str();
                    let wrap_width = if wrapped { wrap_width } else { f32::INFINITY };
                    let now = text_layout::Layout::of(ui, laid.as_ref(), text, wrap_width);
                    let galley = laid.insert(now).galley.clone();
                    if let Some(view) = display.as_mut() {
                        view.layout(ui, galley, split, wrap_width)
                    } else {
                        if let Some(blocks) = &mut view.conflicts {
                            blocks.sync(ui, &galley, &mut folds);
                        }
                        folds.layout(ui, galley)
                    }
                };
                // Matches are painted under the text, once the text says where they are.
                let marks = ui.painter().add(egui::Shape::Noop);

                // Keep the hit target registered in both groups so the very first
                // press can place the caret. Only the front document can mutate, and not
                // one opened anyway: its edits could never be saved.
                let source = id.with("source");
                let caret = |ui: &Ui| {
                    egui::TextEdit::load_state(ui.ctx(), source)
                        .and_then(|state| state.cursor.char_range())
                };
                let before = caret(ui);
                let typed =
                    focused && typing::keys(ui, source, &doc.path, &mut doc.text, doc.read_only);
                let mut background;
                let text: &mut dyn egui::TextBuffer = if focused && !doc.read_only {
                    &mut doc.text
                } else {
                    background = doc.text.as_str();
                    &mut background
                };
                let can_note = markdown
                    && focused
                    && !untitled
                    && ui.memory(|m| m.top_modal_layer().is_none());
                let note_key = can_note
                    && ui.memory(|m| m.has_focus(id.with("source")))
                    && !egui::Popup::is_any_open(ui.ctx())
                    && markdown_notes::shortcut(ui);
                let caret = caret(ui);
                // One of `typing`'s keys only selects.
                let keyed = typed || caret != before;
                let mut output = egui::TextEdit::multiline(text)
                    .id(id.with("source"))
                    .code_editor()
                    // egui computes the end eagerly, even when it already has
                    // a cursor. Preserve its default for the very first focus.
                    .cursor_at_end(caret.is_none())
                    .frame(false)
                    .margin(wrap.margin)
                    .desired_width(f32::INFINITY)
                    .desired_rows(rows)
                    .layouter(&mut layouter)
                    .show(ui);
                if typed {
                    // As after an edit of its own.
                    output.response.mark_changed();
                }
                if markdown
                    && focused
                    && !doc.read_only
                    && let Some(root) = &self.workspace
                {
                    let places = [root, &*doc.path];
                    typing::offer(ui, &output, &doc.text, &mut self.note_index, places);
                }
                ui.ctx().accesskit_node_builder(output.response.id, |node| {
                    node.set_description("To leave the editor, press Escape, then Tab.");
                });
                let Some(laid) = &kept.layout else {
                    return None;
                };
                kept.colors
                    .update(ui, &laid.galley.job, language.as_deref());
                kept.problems
                    .update(ui, &laid.galley.job, &doc.path, self.workspace.as_deref());
                let shown = text_layout::rows_in_view(&output, clip);
                // What was there before is a label, whose operators would look different.
                let ligatures = !changes && editor_text::ligatures(ui.ctx());
                kept.paint(ui, marks, &output, shown.clone(), ligatures);
                ui.set_clip_rect(clip);
                wrap.drawn(ui, &mut output, laid);
                if focused && plain && crate::search::symbols::supported(doc) {
                    crate::search::symbols::click(&output, doc.text.stamp());
                    crate::text_menu::drawn_source(&output, doc.text.stamp());
                } else {
                    crate::text_menu::drawn(&output, markdown, true);
                }
                if doc.read_only {
                    // Once the file can be edited, undo must not bring back what could not be read.
                    output.state.clear_undoer();
                }
                parent.expand_to_include_rect(ui.min_rect());
                let mut gone = None;
                let find = view.find.as_mut();
                if let Some(view) = display.as_mut() {
                    let mut backdrop = vec![];
                    gone = view.paint(parent, &output, left_width, wrap.edge, &mut backdrop, find);
                    parent.painter().set(comparison, egui::Shape::Vec(backdrop));
                } else if let Some(find) = find {
                    find.removed = find::Removed::default();
                }
                if let Some(blocks) = &mut view.conflicts {
                    // A press on one in the group beside selects that group, and is one already.
                    let can = !doc.read_only && !self.disk_change.comparing();
                    let under = blocks.draw(parent, &output, laid, &mut folds, wrap.edge, can);
                    parent.painter().set(comparison, egui::Shape::Vec(under));
                }
                if folding {
                    folds.step_over(ui, &mut output, caret);
                }
                let (pair, jumped) = if focused && reveal.is_none() && !focus {
                    brackets::interact(ui, &mut output, &doc.path)
                } else {
                    (None, false)
                };
                if folding {
                    folds.uncover(ui, &output);
                }
                wrap.follow(parent, &output, caret, keyed || folds.follow() || jumped);
                let response = output.response.labelled_by(title);
                if focused && response.changed() {
                    edited = true;
                    // The matches were found in the text this edit replaced.
                    found = match &mut view.find {
                        Some(find) => find.found_in(&doc.text, Some(&laid.galley.job)),
                        None => Default::default(),
                    };
                }
                if focus {
                    response.request_focus();
                }
                let text = doc.text.as_str();
                let origin = output.galley_pos.to_vec2();
                let over_gutter = ui.rect_contains_pointer(Rect::from_x_y_ranges(
                    wrap.edge - gutter_width - 12.0..=wrap.edge,
                    clip.y_range(),
                ));
                let mut toggled = None;
                let mut shapes = vec![];
                let case = view.find.as_ref().is_some_and(|find| find.case);
                let caret = output.state.cursor.char_range();
                let mut look =
                    editor_look::Look::new(ui, &response, caret, laid, case, current.as_ref());
                look.alike = !markdown;
                look.problems = kept.problems.found.clone();
                let rows = &output.galley.rows;
                let seen = text_clip.translate(-origin).x_range();
                if let Some((line, said, _)) = &inline
                    && !wrap.on
                {
                    // Wherever its row is: what is as wide as this must not change with that.
                    let end = rows[laid.last_row(*line)].rect().right() + origin.x;
                    let said =
                        ui.painter()
                            .layout_no_wrap(said.clone(), font.clone(), p.muted_foreground);
                    parent.expand_to_include_x(end + said.size().x + 60.0);
                }
                for index in shown {
                    let row = &rows[index];
                    let (start, end) = (laid.start(index), laid.start(index + 1).byte);
                    let line = start.line;
                    let numbered = index == 0 || rows[index - 1].ends_with_newline;
                    let rect = row.rect().translate(origin);
                    let last = row.ends_with_newline || index + 1 == rows.len();
                    let folded = folding && last && folds.is_folded(line);
                    // A row inside a fold has no height.
                    let shown = rect.height() > 0.0;
                    if shown {
                        if numbered {
                            ui.painter().text(
                                pos2(wrap.edge - 12.0, rect.center().y),
                                egui::Align2::RIGHT_CENTER,
                                line,
                                number.clone(),
                                look.number(line),
                            );
                            // Orca's gutter menu on the line's number.
                            let gutter = egui::Rect::from_x_y_ranges(
                                wrap.edge - gutter_width..=wrap.edge - 4.0,
                                rect.y_range(),
                            );
                            ui.interact(
                                gutter,
                                ui.id().with(("gutter", line)),
                                // Tab would stop at every line of the file.
                                egui::Sense::CLICK,
                            )
                            .context_menu(|ui| {
                                let lines =
                                    editor_keys::gutter_lines(laid, view.kept_selection, line);
                                let to = if lines.start() < lines.end() {
                                    format!("Lines {}", editor_keys::said(&lines))
                                } else {
                                    "Line".to_owned()
                                };
                                for (label, kind) in [
                                    (format!("Copy Path to {to}"), Gutter::Path),
                                    (format!("Copy Rel. Path to {to}"), Gutter::Relative),
                                    ("Copy Remote URL".to_owned(), Gutter::Remote),
                                ] {
                                    if ui.button(label).clicked() {
                                        gutter_copy = Some((lines.clone(), kind));
                                        ui.close();
                                    }
                                }
                            });
                            let lane =
                                Rect::from_x_y_ranges(wrap.edge - 12.0..=wrap.edge, rect.y_range());
                            let rest = &text[start.byte..];
                            // The last line cannot start a block. In a file with a
                            // single long line, searching for a newline scans it all.
                            if folding
                                && line < laid.end().line
                                && folds.chevron(ui, line, rest, lane, over_gutter)
                            {
                                toggled = Some(line);
                            }
                        }
                        ui.set_clip_rect(text_clip);
                        if folded && folds.marker(ui, line, rect) {
                            toggled = Some(line);
                        }
                        // A glyph belongs to one visual row even when its trailing
                        // cursor would wrap to the next. Paint below Find and selection.
                        if let Some(pair) = pair {
                            for at in pair {
                                if let Some(glyph) =
                                    at.checked_sub(start.char).and_then(|i| row.glyphs.get(i))
                                {
                                    let bounds = glyph.logical_rect().translate(rect.min.to_vec2());
                                    shapes.push(egui::Shape::rect_filled(
                                        bounds,
                                        2.,
                                        p.ring.gamma_multiply(0.12),
                                    ));
                                    shapes.push(egui::Shape::rect_stroke(
                                        bounds,
                                        2.,
                                        (1., p.ring.gamma_multiply(0.72)),
                                        egui::StrokeKind::Inside,
                                    ));
                                }
                            }
                        }
                        // A long line may be out of view for the most part.
                        let columns = text_layout::columns_in_view(row, seen);
                        // Orca's Show Whitespace: a dot for a space, an arrow for a tab.
                        if show_whitespace {
                            for glyph in &row.glyphs[columns.clone()] {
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
                        // The galley counts characters, the matches bytes.
                        let first = laid.place(start.char + columns.start).byte;
                        let end = if columns.end < row.glyphs.len() {
                            laid.place(start.char + columns.end).byte
                        } else {
                            end
                        };
                        look.row(text, line, row, rect, columns.start, first..end);
                        let (mut byte, mut column) = (first, columns.start);
                        let mut edge = |at: usize| {
                            let at = at.clamp(byte, end);
                            column += text[byte..at].chars().count();
                            byte = at;
                            rect.left() + row.x_offset(column)
                        };
                        let first = found.partition_point(|m| m.end <= first);
                        for m in found[first..].iter().take_while(|m| m.start < end) {
                            let mark =
                                Rect::from_x_y_ranges(edge(m.start)..=edge(m.end), rect.y_range());
                            find::mark(&mut shapes, mark, current.as_ref() == Some(m));
                        }
                    }
                    if let Some((at, said, blame)) = &inline
                        && *at == line
                        && last
                        && shown
                    {
                        let end = if folded {
                            folding::marker_rect(rect)
                        } else {
                            rect
                        };
                        let shown = ui.painter().text(
                            pos2(end.right() + 24.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            said,
                            font.clone(),
                            p.muted_foreground,
                        );
                        ui.interact(shown, ui.id().with("inline-blame"), egui::Sense::hover())
                            .on_hover_ui(|ui| crate::blame::card(ui, blame));
                    }
                    ui.set_clip_rect(clip);
                }
                let painter = ui.painter_at(text_clip);
                // The ends of the selection are known. In a long line it takes a while to find them.
                let ends = look.ends;
                let place = |at: usize| {
                    let known = ends.iter().flatten().find(|end| end.char == at);
                    known.map_or_else(|| laid.place(at), |end| *end)
                };
                painter.set(marks, egui::Shape::Vec(look.finish(ui, text_clip, shapes)));
                if let Some(line) = toggled {
                    folds.toggle(line, &output.galley, &mut output.state);
                    output.state.clone().store(ui.ctx(), response.id);
                    if focused {
                        response.request_focus();
                    }
                    ui.ctx().request_repaint();
                }
                if let Some(range) = reveal.filter(|range| text.get(range.clone()).is_some()) {
                    use egui::text::{CCursor, CCursorRange};
                    let from = text[..range.start].chars().count();
                    let to = from + text[range].chars().count();
                    let shown = CCursorRange::two(CCursor::new(from), CCursor::new(to));
                    output.state.cursor.set_char_range(Some(shown));
                    output.state.clone().store(ui.ctx(), response.id);
                    let [from, to] = [from, to].map(|at| {
                        let at = output.galley.pos_from_cursor(CCursor::new(at));
                        at.translate(origin)
                    });
                    let [from, to] = gone.unwrap_or([from, to]);
                    wrap.reveal(parent, from, to);
                }
                // egui's field collapses the selection on a right press: the one from before
                // is put back, for the menu to act on.
                let right = response.hovered() && ui.input(|i| i.pointer.secondary_pressed());
                let mut selected = output.state.cursor.char_range();
                let chars = laid.end().char;
                if right
                    && let Some(kept) = view.kept_selection.filter(|r| {
                        !r.is_empty() && r.primary.index.max(r.secondary.index) <= chars
                    })
                {
                    let mut state = output.state.clone();
                    state.cursor.set_char_range(Some(kept));
                    state.store(ui.ctx(), response.id);
                    selected = Some(kept);
                } else if !right {
                    view.kept_selection = selected;
                }
                // A selection's menu: Orca's Add to chat, and on Markdown its review note,
                // both from the selection's lines.
                if let Some(range) = selected.filter(|r| !r.is_empty()) {
                    // Put + beside the last selected character. A caret at
                    // column one belongs to the following unselected row.
                    let last = range.sorted_cursors()[1].index.saturating_sub(1);
                    let end = output
                        .galley
                        .pos_from_cursor(egui::text::CCursor::new(last));
                    let [from, to] = range.sorted_cursors().map(|at| place(at.index));
                    (added_to_chat, selection_note) = markdown_notes::Source {
                        path: &doc.path,
                        text,
                        range: from.byte..to.byte,
                        lines: [from.line, to.line],
                        at: pos2(wrap.edge - gutter_width, output.galley_pos.y + end.top()),
                        enabled: can_note,
                        shortcut: note_key,
                    }
                    .show(ui, &response);
                }
                // The next step starts from where the cursor is, focused or not.
                let caret = output.state.cursor.char_range()?;
                if let Some(find) = &mut view.find {
                    let [start, end] = caret.sorted_cursors().map(|at| place(at.index).byte);
                    find.cursor = start..end;
                }
                Some(place(caret.primary.index))
            },
        );
        wrap.finish(ui);
        kept.problems.show(ui, id, pane, &doc.text);
        kept.store(ui.ctx(), id);
        if let Some(blocks) = &mut view.conflicts {
            blocks.folds = folds;
            edited |= blocks.settle(ui.ctx(), id.with("source"), &mut doc.text);
        } else {
            ui.data_mut(|d| d.insert_temp(folds_id, folds));
        }
        if edited {
            self.edited_at = Some(std::time::Instant::now());
        }
        // Lines of a file with edits no longer match the ones Git would blame.
        let blamed = (!changes && !doc.dirty()).then(|| doc.path.clone());
        if markdown && !doc.read_only {
            let (note, field) = (doc.path.clone(), id.with("source"));
            let all = |files: &[PathBuf]| files.iter().all(|file| note_pictures::accepts(file));
            if focused && let Some(pasted) = image_paste::pasted(ui, field, field, all) {
                let pasted = match pasted {
                    Pasted::Picture(read) => vec![note_pictures::Picture::Pasted(read)],
                    Pasted::Files(files) => files
                        .into_iter()
                        .map(note_pictures::Picture::File)
                        .collect(),
                };
                // What an input method composes is selected too, but not for this.
                let replaced = !typing::composing(ui.ctx(), field);
                self.give_pictures(ui.ctx(), &note, field, pasted, replaced);
            }
            let dropped = crate::chat::attach::dropped(ui, pane).into_iter();
            let dropped = dropped.filter(|path| note_pictures::accepts(path));
            let dropped: Vec<_> = dropped.map(note_pictures::Picture::File).collect();
            if !dropped.is_empty() {
                self.give_pictures(ui.ctx(), &note, field, dropped, false);
            }
        }
        if !focused {
            return;
        }
        self.caret = blamed
            .zip(cursor)
            .map(|(path, cursor)| (path, cursor.line as u32));
        save |= ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
        if save {
            self.save_file(ui.ctx());
        }
        if let Some((lines, kind)) = gutter_copy {
            self.copy_line_reference(ui.ctx(), &lines, kind);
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

    /// Opens the file a clicked link of a Markdown preview names, seen from the document's own
    /// folder `dir`, or goes to the heading it names in the document of the editor `id`.
    fn open_preview_link(
        &mut self,
        ctx: &egui::Context,
        id: egui::Id,
        workspace: &Path,
        dir: &Path,
    ) {
        let link = ctx.data_mut(|d| d.remove_temp::<String>(crate::markdown::clicked_link()));
        let (Some(href), Some(explorer)) = (link, &self.explorer) else {
            return;
        };
        let want = |id, name: &str| {
            let at = crate::markdown::wanted_anchor(id);
            ctx.data_mut(|d| d.insert_temp(at, name.to_owned()));
            ctx.request_repaint();
        };
        if let Some(target) = crate::markdown::notes::target(&href) {
            let Some(notes) = self.note_index.get(ctx, workspace) else {
                crate::toast::info(ctx, "Ruca is still looking for the notes here. Try again.");
                return;
            };
            match notes.find(target) {
                Ok((note, heading)) => {
                    if let Some(heading) = heading
                        && let Some(tabs) = self.benches.get(workspace)
                    {
                        let name = crate::markdown::anchor(heading);
                        want(tabs.editor_id(workspace, &note.path), &name);
                    }
                    self.request_terminal_file(crate::terminal::Source {
                        path: note.path.clone(),
                        position: None,
                    });
                }
                Err(why) => match crate::markdown::notes::heading(target) {
                    Some(heading) => want(id, &crate::markdown::anchor(heading)),
                    None => self.error = Some(format!("[[{target}]]: {why}")),
                },
            }
            return;
        }
        let (target, name) = href.split_once('#').unwrap_or((&href, ""));
        if target.is_empty() && !name.starts_with("orca-native-chat-file") {
            want(id, name);
            return;
        }
        if let Err(e) = ruca_workspace::reach::answers(workspace) {
            self.error = Some(e.to_string());
            return;
        }
        let scope = crate::terminal::LinkWorkspace {
            path: workspace,
            root: &explorer.root,
        };
        match crate::chat::file_link_from(&href, scope, &workspace.join(dir)) {
            Some(file) => {
                if file.position.is_none()
                    && !target.is_empty()
                    && !name.is_empty()
                    && let Some(tabs) = self.benches.get(workspace)
                {
                    want(tabs.editor_id(workspace, &file.path), name);
                }
                self.request_terminal_file(file);
            }
            None => {
                self.error =
                    Some("This link does not identify a file in the current workspace.".into());
            }
        }
    }

    /// Runs the keyboard command pressed this frame.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        let queued = self.queued_tab_switch.take();
        let undoing = std::mem::take(&mut self.app_menu.typed);
        // Keys are waited for only while the shortcuts page is in front: leaving it by any
        // way gives up the change, so the app's keys never stay off.
        if self.page != Page::Settings || self.settings_pane != crate::settings::Pane::Shortcuts {
            self.rebinding = None;
            // Read again when the page opens next.
            (self.mission_control, self.mission_control_read) = (None, Default::default());
        }
        if self.form.is_some()
            || self.onboarding.is_some()
            || self.agent_fork.is_some()
            || self.prompt.is_some()
            || self.markdown_dialog.is_some()
            || self.disk_change.comparing()
            || self.palette.is_some()
            || self.quick_open.is_some()
            || self.closing.is_some()
            || self.plus_target.is_some()
            || matches!(self.next, Some(Navigation::CloseFile { .. }))
            || ctx.memory(|m| m.top_modal_layer().is_some())
            || self.app_menu.is_open(ctx)
            // The keys pressed next are a command's new ones, not a command.
            || self.rebinding.is_some()
        {
            return;
        }
        if let Some(switch) = queued
            && switch.resume(self, ctx)
        {
            return;
        }
        if undoing {
            return;
        }
        #[cfg(target_os = "macos")]
        if self.browser_shortcuts(ctx) {
            return;
        }
        self.zoom_keys(ctx);
        self.step_keys(ctx);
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
        let mut away = self.away(ctx);
        if !chords.contains_key(&shortcuts::name(Command::ToggleChangesView))
            || !self.changes_shortcut_available(ctx)
        {
            away.push(Command::ToggleChangesView);
        }
        if !self.line_shortcut_available(ctx) {
            away.push(Command::GoToLine);
        }
        // Monaco adds a line above with its usual keys, and there is no pane here.
        if self.code_has_keyboard(ctx) {
            away.push(Command::ExpandPane);
        }
        let Some((command, at)) = shortcuts::pressed_at(
            ctx,
            chords,
            terminal_first,
            self.taps.tapped,
            &away,
            self.composer_has_keyboard(ctx),
        ) else {
            return;
        };
        if self.finish_input_first(ctx, command, at) {
            return;
        }
        // Explain only key presses that the terminal could have received.
        // Pane navigation, modifier double taps and menu actions never compete
        // with the shell. Check the current widget as well as the last frame.
        if terminal
            && !terminal_first
            && !command.in_terminal()
            && self.taps.tapped.is_none()
            && let Some(id) = ctx.memory(|m| m.focused())
            && matches!(self.front_tab(), Some(Tab::Terminal(panes))
                if panes.leaves().iter().any(|pane| pane.input_id() == id))
            && self
                .settings
                .terminal_shortcut_notices
                .insert(shortcuts::name(command))
        {
            let bindings = shortcuts::current(&self.settings.shortcuts, command)
                .iter()
                .map(|chord| shortcuts::said(ctx, chord))
                .filter(|keys| !keys.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            crate::toast::card(
                ctx,
                shortcuts::OPEN_POLICY,
                "Terminal shortcut handled",
                format!("{} ({bindings})", command.title()),
                Some(("Open Shortcuts".into(), shortcuts::OPEN_POLICY)),
                crate::toast::Card {
                    dismissible: true,
                    ..Default::default()
                },
                20.0,
            );
        }
        if self.taps.tapped.is_some() {
            crate::focus::by_keys(ctx);
        }
        self.run_command(ctx, command);
    }

    /// The chat provider an agent's launch opens as, by Orca's Open agents as: only a launch
    /// of the agent as it is, with no prompt carried, and only for an agent the chat runs.
    pub(crate) fn opens_as_chat(&self, argv: &[OsString]) -> Option<ruca_sessions::chat::Provider> {
        let id = ruca_terminal::agents::agent_id(ruca_terminal::agents::program(argv)?)?;
        let chat = crate::creation::chat_by_default(&self.settings, id);
        let agent = self.agents.iter().find(|a| a.id == id).filter(|_| chat)?;
        let plain = crate::agent_argv(agent, &self.settings, None).ok()?;
        (plain == argv).then_some(())?;
        crate::chat::provider_of(id)
    }

    /// Orca's Source Control agent: the one the settings name, else the default agent, else
    /// the first agent offered that can write a commit message headless.
    pub(crate) fn commit_agent(&self) -> Option<crate::review::CommitAgent> {
        self.commit_agent_in(None)
    }

    /// The same for the project at `project`, which can have a choice of its own.
    pub(crate) fn commit_agent_in(
        &self,
        project: Option<&Path>,
    ) -> Option<crate::review::CommitAgent> {
        let writer = self.settings.writer(project);
        if writer.agent == crate::review::custom_command::CHOICE {
            return Some(crate::review::CommitAgent {
                id: crate::review::custom_command::NAME,
                program: PathBuf::new(),
                model: None,
                command: Some(writer.command.to_owned()),
                runs: self.agent_runs.clone(),
            });
        }
        let able = |id: &str| crate::review::headless_args(id, None).is_some();
        let named = |id: &str| self.agents.iter().find(|a| a.id == id && able(a.id));
        let agent = match writer.agent.trim() {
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
        let model = writer.model.trim();
        Some(crate::review::CommitAgent {
            id: agent.id,
            program,
            model: (!model.is_empty()).then(|| model.to_owned()),
            command: None,
            runs: self.agent_runs.clone(),
        })
    }

    /// Orca's gutter copies of the file in front at `lines`: its path, its relative path, or
    /// its page on the repository's host.
    fn copy_line_reference(
        &self,
        ctx: &egui::Context,
        lines: &RangeInclusive<usize>,
        kind: Gutter,
    ) {
        let (Some(workspace), Some(explorer)) = (&self.workspace, &self.explorer) else {
            return;
        };
        let Some(doc) = explorer.documents.get(explorer.active) else {
            return;
        };
        let said = editor_keys::said(lines);
        let (text, what) = match kind {
            Gutter::Path => (
                format!("{}:{said}", workspace.join(&doc.path).display()),
                "path",
            ),
            Gutter::Relative => (format!("{}:{said}", doc.path.display()), "relative path"),
            Gutter::Remote => {
                let (root, lines) = (workspace.clone(), lines.clone());
                let file = crate::slash_path(&doc.path).into_owned();
                return crate::history::page::ask(ctx, Some("remote URL"), move || {
                    remote_url(&root, &file, &lines)
                });
            }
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
                matches!(tab, Tab::Terminal(split) if split.leaves().iter().any(|t| t.focused && !t.chat_visible()))
            })
    }

    /// Whether the message field of the chat in front has the keyboard.
    fn composer_has_keyboard(&self, ctx: &egui::Context) -> bool {
        self.page == Page::Workbench
            && matches!(
                self.front_tab(),
                Some(Tab::Chat | Tab::Draft(_) | Tab::Conversation(..) | Tab::Room(..))
            )
            && self
                .tab_content_input()
                .is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }

    /// Command with plus, minus or zero sizes a focused picture, terminal, editor
    /// or chat. The whole window takes the shortcut otherwise.
    fn zoom_keys(&mut self, ctx: &egui::Context) {
        let Some(step) = picture::zoom_step(ctx) else {
            return;
        };
        let terminal = self.terminal_has_keyboard();
        if !terminal
            && self.page == Page::Workbench
            && let (Some(workspace), Some(Tab::Image(file))) = (&self.workspace, self.front_tab())
            && picture::zoom_key(ctx, workspace, file, step)
        {
            return;
        }
        let in_pane = self.page == Page::Workbench
            && matches!(self.front_tab(), Some(Tab::Terminal(split))
                if split.focused().focused && split.focused().chat_visible());
        let chat = !self.settings.chat_appearance.match_terminal
            && (in_pane || self.composer_has_keyboard(ctx));
        let note = if self.code_has_keyboard(ctx) {
            let size = &mut self.settings.editor_font_size;
            *size = editor_text::step(*size, step);
            format!("Editor text {size}px")
        } else if chat {
            let size = self.settings.chat_appearance.step(step);
            format!("Chat text {size}px")
        } else if terminal {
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
        if self.floating.command(command) {
            ctx.request_repaint();
            return;
        }
        if command == Command::Settings {
            self.open_settings(ctx, None);
            return;
        }
        if command == Command::OpenPlugins {
            self.open_settings(ctx, Some(crate::settings::Pane::Plugins));
            return;
        }
        if let Command::NextRegion | Command::PreviousRegion = command {
            self.step_region(ctx, command == Command::PreviousRegion);
            return;
        }
        if self.page == Page::Settings && command != Command::ToggleSidebar {
            if command == Command::Find && !egui::Popup::is_any_open(ctx) {
                self.find_settings();
            }
            return;
        }
        if command == Command::Find && self.page != Page::Workbench {
            self.find_in_front(ctx, find::Ask::Open);
            return;
        }
        if command == Command::Find && self.finds_activity(ctx) {
            find::ask(ctx, find::Place::Activity, find::Ask::Open);
            return;
        }
        if self.page != Page::Workbench
            && !matches!(
                command,
                Command::ToggleSidebar
                    | Command::OpenTasks
                    | Command::ToggleBoard
                    | Command::ToggleSleeping
                    | Command::NewWorkspace
                    | Command::HistoryBack
                    | Command::HistoryForward
                    | Command::PreviousWorkspace
                    | Command::NextWorkspace
                    | Command::JumpPalette
                    | Command::FocusWorkspaces
            )
        {
            return;
        }
        if command == Command::ToggleChangesView {
            self.toggle_changes(ctx);
            return;
        }
        if shortcuts::conditional().any(|c| c == command) {
            self.act(ctx, command);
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
                self.show_side(Side::Left);
            }
            // These two only show what was there, as in VS Code: the keyboard does not go along,
            // but it leaves what closes.
            Command::ToggleSidebar => {
                if self.sidebar_open {
                    self.panel_by_key(ctx, Region::Sidebar, false);
                }
                self.sidebar_open = !self.sidebar_open;
            }
            Command::ToggleRightSidebar => {
                if self.right_sidebar_open {
                    self.panel_by_key(ctx, Region::Right, false);
                }
                self.toggle_right_sidebar();
            }
            Command::Explorer => self.toggle_activity(ctx, Activity::Explorer),
            Command::SourceControl if git || self.has_folder_tools() => {
                self.toggle_activity(ctx, Activity::SourceControl)
            }
            Command::PreviousWorkspace => self.step_workspace(false),
            Command::NextWorkspace => self.step_workspace(true),
            // Orca's Select workspace 1–9: the sidebar's workspace at that place.
            Command::SelectWorkspace(number) => {
                if let Some((project, path)) = self.listed_order().into_iter().nth(number - 1) {
                    self.page = Page::Workbench;
                    self.next = Some(if self.project.as_ref() == Some(&project) {
                        Navigation::Workspace(path)
                    } else {
                        Navigation::Open(project, path)
                    });
                }
            }
            Command::JumpPalette => self.palette = Some(String::new()),
            Command::ToggleSleeping => {
                self.settings.hide_sleeping_workspaces = !self.settings.hide_sleeping_workspaces;
                self.scroll_to_current = true;
                ctx.request_repaint();
            }
            Command::FocusWorkspaces => {
                self.page = Page::Workbench;
                self.activity_view = false;
                self.show_side(Side::Left);
                self.focus_list(ctx);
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
            Command::Ports => self.toggle_activity(ctx, Activity::Ports),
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
                self.show_side(Side::Left);
                self.panel_by_key(ctx, Region::Board, !self.board_open);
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
            Command::Search => self.find_in_files(ctx),
            _ => {}
        }
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        #[cfg(target_os = "macos")]
        if command == Command::Find && self.find_in_browser(ctx) {
            return;
        }
        if command == Command::GoToLine && self.front_editor().is_none() {
            return;
        }
        if matches!(command, Command::QuickOpen | Command::GoToLine) {
            let recent = self.recent_files(&workspace);
            // Each visit searches the current contents of the workspace.
            self.plus_files = None;
            let mut palette = crate::search::QuickOpen::new(workspace, recent);
            if command == Command::GoToLine {
                palette.query.push(':');
            }
            self.quick_open = Some(palette);
            return;
        }
        let switch_from = matches!(
            command,
            Command::SelectTab(_)
                | Command::NextTab
                | Command::PreviousTab
                | Command::NextTerminal
                | Command::PreviousTerminal
                | Command::NextSameType
                | Command::PreviousSameType
                | Command::ReopenClosedTab
        )
        .then(|| (self.front_tab().map(Tab::key), self.departing_input()));
        let tabs = self.benches.entry(workspace.clone()).or_default();
        let front = tabs.front;
        let pane = match tabs.front() {
            Some(Tab::Terminal(split)) => Some(split.focused().id()),
            _ => None,
        };
        match (command, pane) {
            // Orca's New Terminal starts a shell at once.
            (Command::NewTerminal, _) => {
                let second = tabs.in_group(front);
                self.new_terminal_in_group(ctx, workspace, second);
            }
            (Command::NewBrowser, _) => {
                let tab = tabs.new_browser(&self.settings.browser_home_page);
                tabs.reveal(tab);
            }
            (Command::NewBrowserSplitRight, _) => {
                tabs.new_browser_split_right(&self.settings.browser_home_page);
            }
            (Command::CloseTab, Some(pane)) if !single(tabs.front()) => {
                self.close_pane(&workspace, pane);
            }
            (Command::CloseTab, _) => self.close_or_ask(&workspace, front),
            // The shortcut covers the workspace. The tab's menu covers its strip.
            (Command::CloseAllTabs, _) => {
                let all = 0..tabs.list.len();
                self.close_scope(&workspace, tab_closing::Scope::Editors, all);
            }
            (Command::ReopenClosedTab, _) => self.reopen_closed(ctx, &workspace),
            (Command::NextSameType | Command::PreviousSameType, _) => {
                let forward = command == Command::NextSameType;
                if let Some(kind) = tabs.front().map(Tab::kind) {
                    tabs.step_where(forward, |tab| tab.kind() == kind);
                }
            }
            (Command::NextTerminal | Command::PreviousTerminal, _) => {
                let forward = command == Command::NextTerminal;
                tabs.step_where(forward, |tab| {
                    matches!(tab, Tab::Terminal(_) | Tab::Starting(_))
                        || tab.kind() == Tab::Chat.kind()
                });
            }
            (Command::NewMarkdown, _) => {
                let second = tabs.in_group(front);
                self.new_markdown_in_group(&workspace, second);
            }
            (Command::OpenMarkdown, _) => {
                let second = tabs.in_group(front);
                crate::picker::markdown(ctx, &workspace, second);
            }
            // Orca's Send Review Notes to Agent opens where they are sent from, the changes
            // tab, when some are not sent yet; the choice of agent stays with the user.
            (Command::SendReviewNotes, _)
                if self.page == Page::Workbench && self.review.reveal_notes(&workspace) =>
            {
                tabs.reveal(Tab::Changes);
            }
            (Command::NewAgent, _) => {
                let default = self.agent_preferences.default_tui_agent.as_deref();
                let agent = self
                    .agents
                    .iter()
                    .find(|a| Some(a.id) == default)
                    .or_else(|| self.agents.first());
                let argv =
                    agent.and_then(|agent| crate::agent_argv(agent, &self.settings, None).ok());
                if let Some(argv) = argv {
                    self.start_session(ctx, workspace, argv, None);
                }
            }
            (Command::NextTab, _) => tabs.step(true),
            (Command::PreviousTab, _) => tabs.step(false),
            (Command::RecentTab, _) => {
                let backward = ctx.input(|i| i.modifiers.shift);
                self.mark_switch_tab(ctx, backward);
            }
            (Command::SelectTab(number), _) => {
                if let Some(at) = number
                    .checked_sub(1)
                    .and_then(|i| tabs.active_indices().get(i).copied())
                {
                    tabs.focus(at);
                }
            }
            (Command::SplitRight | Command::SplitDown, Some(pane)) => {
                let down = command == Command::SplitDown;
                self.start_session(ctx, workspace, vec![], Some((pane, down)));
            }
            (Command::Find, None) => match tabs.front() {
                Some(Tab::File(_) | Tab::Conflicts) => self.open_find(ctx, false),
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
                Some(Tab::Room(_, id, _)) if self.page == Page::Workbench => {
                    if let Some(room) = self.bot_list.rooms.get_mut(id) {
                        room.open_find();
                    }
                }
                Some(Tab::Changes | Tab::Diff(_) | Tab::CommitDiff(_) | Tab::Graph) => {
                    self.find_in_front(ctx, find::Ask::Open);
                }
                _ => {}
            },
            (Command::Find, Some(_)) => {
                if let Some(Tab::Terminal(split)) = tabs.list.get_mut(front) {
                    // Opening takes the keyboard from the terminal so the bar can claim it.
                    let pane = split.focused_mut();
                    if !pane.find_in_chat() {
                        pane.open_find();
                        ui_focus_release(ctx);
                    }
                }
            }
            (Command::RenameTab, _) if tabs.front().is_some() => {
                self.rename_menu_tab(&workspace, front);
                ctx.request_repaint();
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
        if let Some((origin, previous)) = switch_from
            && self.front_tab().map(Tab::key) != origin
        {
            self.selected_chat_input(ctx, previous);
        }
    }

    /// Shows the right sidebar on `activity`, or hides it when it already shows that.
    fn toggle_activity(&mut self, ctx: &egui::Context, activity: Activity) {
        let shown = self.right_sidebar_open && self.activity == activity;
        self.panel_by_key(ctx, Region::Right, !shown);
        if shown {
            self.toggle_right_sidebar();
        } else {
            self.show_side(Side::Right);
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
            ui.set_max_width((ui.available_width() - 24.0).min(360.0));
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.landing_query)
                    .hint_text("Search")
                    .desired_width(f32::INFINITY),
            );
            // Asked first: giving the field the keyboard again hides that Enter ended it.
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            // The explorer's keys need no focus, as for Undo once the dialog of a deletion closes,
            // nor do those of the workspace list. A menu or a dialog has the keys for itself.
            let list = self.tree_keys && self.tree_shown() || self.list_cursor.is_some();
            // Nor does the field take the keyboard while the board is open, which Escape closes.
            let free = !list && !self.board_open && !egui::Popup::is_any_open(ui.ctx());
            if free && ui.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none()) {
                field.request_focus();
            }
            let wanted = self.landing_query.trim().to_lowercase();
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
            let (mut searching, mut note) = (false, None);
            if !wanted.is_empty() {
                if self.plus_files.as_ref().map(|f| f.root.as_path()) != Some(path.as_path()) {
                    self.plus_files = Some(crate::search::FileList::start(ui.ctx(), path.clone()));
                }
                if let Some(files) = &mut self.plus_files {
                    files.poll();
                    note = files.note();
                    let finder = crate::search::Finder::EmptyWorkspace;
                    let (found, current) = files.find(ui.ctx(), finder, &wanted, 6, enter);
                    searching = !current;
                    for file in found.iter().flat_map(|found| &found.paths) {
                        let landing = Landing::File(file.clone());
                        rows.push((file.display().to_string(), "Files", landing));
                    }
                }
            }
            if rows.is_empty() && !searching {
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
                // By its name too: files that arrive during a click must not take it.
                let id = (heading, label.clone());
                let button = egui::Button::new(label).frame(false);
                let row = ui.push_id(id, |ui| ui.add(button)).inner;
                if row.clicked() || (enter && index == 0) {
                    chosen = Some(landing);
                }
            }
            if let Some(note) = note {
                ui.add_space(6.0);
                let label = ui.label(RichText::new(note).size(11.0).weak());
                controls::say_label(&label, ui, note);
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
            Some(Landing::Terminal) => self.new_terminal_in_group(ui.ctx(), path, false),
            Some(Landing::Browser) => {
                let tabs = self.benches.entry(path).or_default();
                let tab = tabs.new_browser(&self.settings.browser_home_page);
                tabs.reveal(tab);
            }
            Some(Landing::Markdown) => self.new_markdown_in_group(&path, false),
            Some(Landing::File(file)) => self.next = Some(Navigation::File(file)),
            None => {}
        }
    }

    /// Brings the tab that shows the session to the front, or attaches it in a new tab.
    pub(crate) fn attach_session(&mut self, workspace: PathBuf, id: Uuid, second: bool) {
        if self.shows_terminal(&workspace, id) {
            self.focus_agent_pane(&workspace, id);
            return;
        }
        let tabs = self.benches.entry(workspace).or_default();
        match self.sessions.open(id).and_then(|session| {
            Terminal::attach_with_scrollback(session, self.settings.scrollback_rows)
        }) {
            Ok(terminal) => {
                tabs.open_terminal_in_group(terminal, second);
                self.error = None;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn terminal_launcher(&mut self, ui: &mut Ui, path: PathBuf, second: bool) {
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
                self.find_agents();
            }
        });
        if let Some(argv) = launch {
            if argv.is_empty() {
                self.new_terminal_in_group(ui.ctx(), path, second);
            } else {
                self.start_session_in_group(ui.ctx(), path, argv, second);
            }
            self.history_open = None;
        }
    }

    /// The session history over the window, opened from the plus menu.
    pub(crate) fn history_dialog(&mut self, ctx: &egui::Context) {
        let Some((path, second)) = self.history_open.clone() else {
            return;
        };
        if self.workspace.as_ref() != Some(&path) {
            self.history_open = None;
            return;
        }
        let modal = egui::Modal::new("session-history".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 560.0);
                ui.label(RichText::new("Sessions").size(16.0).strong());
                ui.add_space(4.0);
                controls::dialog_body(ui, 120.0, |ui| {
                    self.terminal_launcher(ui, path.clone(), second);
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .max_height(420.0)
                        .show(ui, |ui| {
                            match self.history.show(ui, &self.sessions, &path, || {
                                crate::terminal_owners::Owners::from_layout(
                                    &self.benches,
                                    &self.saved,
                                    &self.legacy_pane_owners,
                                )
                            }) {
                                Ok(Some(id)) => {
                                    self.attach_session(path.clone(), id, second);
                                    self.history_open = None;
                                }
                                Ok(None) => {}
                                Err(e) => self.error = Some(e.to_string()),
                            }
                        });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if controls::ghost_button(ui, true, "Close").clicked() {
                            self.history_open = None;
                        }
                    });
                });
            });
        // A session started from the launcher closes the history too.
        if modal.should_close() {
            self.history_open = None;
        }
    }
}

/// What the gutter's menu copies.
#[derive(Clone, Copy)]
enum Gutter {
    Path,
    Relative,
    Remote,
}

/// The page of `file` at `lines` on the host of a remote, without what is secret in its address.
/// GitHub, GitLab and Bitbucket get the commit checked out if it was pushed, or else a branch.
fn remote_url(
    workspace: &Path,
    file: &str,
    lines: &RangeInclusive<usize>,
) -> std::io::Result<String> {
    use ruca_workspace::index::hosted;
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
    let none = || {
        std::io::Error::other(
            "No web page is known for this file. Push its branch, or fetch first.",
        )
    };
    let commit = git(&["rev-parse", "HEAD"]).ok_or_else(none)?;
    // The page goes by the name that Git has, which the disk can spell in another way.
    let named = ruca_workspace::spelling::in_index(workspace, &[file])?.pop();
    let named = named
        .flatten()
        .map(|name| crate::slash_path(&name).into_owned());
    let file = named.as_deref().unwrap_or(file);
    if let Some(origin) = git(&["remote", "get-url", "origin"])
        && hosted::format_commit_url(Some(&origin), &commit)?.is_none()
        && let Some(url) =
            page_at_server(&origin).and_then(|page| page_of_lines(&page, &commit, file, lines))
    {
        return Ok(url);
    }
    let [first, last] = [lines.start(), lines.end()].map(|line| *line as u32);
    hosted::file_url(workspace, file, first, Some(last))?.ok_or_else(none)
}

/// A file on a server of one's own, which is taken for GitLab by its name and else for GitHub:
/// several lines are `#L3-5` on the first and `#L3-L5` on the other.
fn page_of_lines(
    page: &str,
    commit: &str,
    file: &str,
    lines: &RangeInclusive<usize>,
) -> Option<String> {
    let mut url = url::Url::parse(page).ok()?;
    let gitlab = url.host_str()?.contains("gitlab");
    let last = if gitlab { "-" } else { "-L" };
    let anchor = format!("L{}", editor_keys::said(lines).replace('-', last));
    let mut path = url.path_segments_mut().ok()?;
    path.extend(["blob", commit]).extend(file.split('/'));
    drop(path);
    url.set_fragment(Some(&anchor));
    Some(url.into())
}

/// A remote's address as its web page: `git@host:owner/repo.git` and
/// `https://host/owner/repo.git` both give `https://host/owner/repo`.
fn page_at_server(remote: &str) -> Option<String> {
    let remote = remote.trim().trim_end_matches('/').trim_end_matches(".git");
    let ssh = remote.strip_prefix("ssh://");
    let (server, path) = match ssh.or(remote.strip_prefix("https://")) {
        Some(rest) => rest.split_once('/')?,
        None => remote.strip_prefix("git@")?.split_once(':')?,
    };
    // Credentials in the address stay out of the link.
    let mut host = server.rsplit('@').next()?;
    if ssh.is_some() {
        host = host.split(':').next()?;
    }
    Some(format!("https://{host}/{path}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jira_case_only_affects_new_suggestions_and_never_grants_prompt_permissions()
    -> std::io::Result<()> {
        use crate::issues::{Source, Start};
        let root = tempfile::tempdir()?;
        let path = root.path().join("project");
        std::fs::create_dir(&path)?;
        assert!(
            std::process::Command::new("git")
                .current_dir(&path)
                .args(["init", "-q", "-b", "main"])
                .status()?
                .success()
        );
        let store = crate::Store::new(root.path().join("state"));
        store.add(&path)?;
        let mut app = Desktop::new(store)?;
        let ctx = egui::Context::default();
        let make = || Start {
            task: None,
            branch: "dev_12-456".into(),
            prompt: "Review DEV_12-456. 대화".into(),
        };
        for (source, upper, expected_name, expected_branch) in [
            (Source::Jira, false, "dev_12-456", "dev_12-456"),
            (Source::Jira, true, "DEV_12-456", "DEV_12-456"),
            (Source::Linear, true, "", "dev_12-456"),
            (Source::GitHub, true, "", "dev_12-456"),
            (Source::GitLab, true, "", "dev_12-456"),
        ] {
            app.tasks.source = source;
            app.settings.jira_uppercase_key = upper;
            app.start_task_in(&ctx, app.project.clone(), make());
            let Some(Form::Worktree {
                name,
                branch,
                prompt,
                from_issue,
                full_access,
                ..
            }) = app.form.as_mut()
            else {
                panic!("missing form")
            };
            assert_eq!(name, expected_name);
            assert_eq!(branch, expected_branch);
            assert_eq!(*prompt, make().prompt);
            assert!(*from_issue && !*full_access);
            *name = "내 업무".into();
            *branch = "MyChoice/Topic".into();
            app.settings.jira_uppercase_key = !upper;
            app.start_task_in(&ctx, app.project.clone(), make());
            let Some(Form::Worktree { name, branch, .. }) = app.form.take() else {
                panic!("missing form")
            };
            assert_eq!(name, "내 업무");
            assert_eq!(crate::branch_for(&name, &branch, "", 0), "MyChoice/Topic");
        }
        assert!(app.creation.is_none());
        Ok(())
    }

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
        // No part of a password that has an @ in it is left over.
        for address in [
            "git@git.example.invalid:owner/repo.git",
            "https://git.example.invalid/owner/repo.git",
            "https://me:se@cret@git.example.invalid/owner/repo.git",
            "ssh://me:se@cret@git.example.invalid:2222/owner/repo.git",
        ] {
            assert_eq!(
                page_at_server(address).as_deref(),
                Some("https://git.example.invalid/owner/repo")
            );
        }
        assert_eq!(page_at_server("/local/path"), None);
        for (page, lines, end) in [
            ("https://git.example.invalid/gitlab/repo", 3..=3, "#L3"),
            ("https://git.example.invalid/gitlab/repo", 3..=5, "#L3-L5"),
            ("https://gitlab.example.invalid/owner/repo", 3..=5, "#L3-5"),
        ] {
            assert_eq!(
                page_of_lines(page, "abc", "a b/c#1?.rs", &lines),
                Some(format!("{page}/blob/abc/a%20b/c%231%3F.rs{end}"))
            );
        }
    }

    #[test]
    fn the_landing_warns_of_a_missing_tool_only_once_it_has_looked() -> std::io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(ruca_workspace::Store::new(root.path().join("state")))?;
        assert_eq!(app.tools_run(&egui::Context::default()), [None, None]);
        assert!(
            app.trying_tools.take().is_some(),
            "it looks in the background"
        );
        app.try_tools_again(&egui::Context::default());
        assert!(app.trying_tools.is_none(), "nobody asked yet");
        app.tools_run = Some([None, Some(tools::Trouble::Missing)]);
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        h.run_steps(3);
        h.get_by_label("GitHub CLI is not installed");
        assert!(h.query_by_label("Git is not installed").is_none());

        // One that is there and fails is not called missing.
        h.state_mut().tools_run = Some([Some(tools::Trouble::License), None]);
        h.run_steps(2);
        h.get_by_label("Accept the Xcode license to use Git");
        h.get_by_label("sudo xcodebuild -license");
        assert!(h.query_by_label("Git is not installed").is_none());
        assert!(h.query_by_label("Install Git").is_none());
        h.state_mut().tools_run = Some([Some(tools::Trouble::Fails("dyld: no".into())), None]);
        h.run_steps(2);
        h.get_by_label("Git is installed but does not run");
        h.get_by_label_contains("It says:\ndyld: no");
        // The card stays until there is an answer.
        h.get_by_label("Check Git again").click();
        h.run_steps(1);
        assert!(h.state().trying_tools.is_some());
        let (tx, rx) = std::sync::mpsc::channel();
        h.state_mut().trying_tools = Some(Job::start(&h.ctx, move || {
            rx.recv().map_err(std::io::Error::other)
        }));
        h.run_steps(2);
        h.get_by_label("Checking Git…").click();
        h.run_steps(2);
        h.get_by_label("Git is installed but does not run");
        let both = Some(tools::Trouble::Fails("line\n".repeat(6)));
        tx.send([both.clone(), both]).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while h.state().trying_tools.is_some() {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.run_steps(1);
        }
        // Both can be read in a small window.
        h.set_size(egui::vec2(640.0, 400.0));
        h.run_steps(3);
        h.get_by_label("Check GitHub CLI again").scroll_to_me();
        h.run_steps(20);
        let last = h.get_by_label("Check GitHub CLI again").rect();
        assert!(last.top() > 0.0 && last.bottom() <= 400.0, "{last:?}");
        h.set_size(egui::vec2(1280.0, 800.0));
        h.state_mut().gh_warning_dismissed = true;
        h.run_steps(3);
        h.get_by_label("Dismiss").click();
        h.run_steps(2);
        assert!(
            h.query_by_label("Git is installed but does not run")
                .is_none()
        );
        // The login shell is read again while an earlier look goes on.
        let ctx = h.ctx.clone();
        let earlier = || Ok([Some(tools::Trouble::Missing), None]);
        h.state_mut().trying_tools = Some(Job::start(&ctx, earlier));
        h.state_mut().try_tools_again(&ctx);
        assert!(h.state().tools_run.is_some(), "the cards stay");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while h.state().trying_tools.is_some() {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.run_steps(1);
        }
        let [git, _] = h.state().tools_run.clone().unwrap();
        assert_ne!(git, Some(tools::Trouble::Missing), "it is the later answer");
        Ok(())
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
