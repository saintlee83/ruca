//! The settings tab.

mod agent_docs;
pub(crate) mod fork_sync;
mod general;
mod github_sign_in;
pub(crate) mod install;
mod integrations;
#[cfg(test)]
mod jira_case;
mod layout;
pub(crate) mod mcp;
mod panes;
pub(crate) mod project;
pub(crate) mod project_secrets;
pub(crate) mod rules;
pub(crate) mod scripts;
mod scrollback;
pub(crate) mod setup;
mod visit;
mod webhook_keys;
pub(crate) mod worktree_base;
pub(crate) mod worktree_location;
use crate::Desktop;
use crate::controls::{self, RowFill};
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::shortcuts::{self, Command};
use crate::terminal::feel::settings as feel;
use crate::theme;
use eframe::egui::{self, Frame, Margin, Rect, RichText, Ui, pos2, vec2};
pub(crate) use github_sign_in::{way as github_way, way_asked as github_way_asked};
pub(crate) use integrations::Integrations;
pub(crate) use layout::{
    card, end_row_before_combo, group, group_with, named, quiet, row, section,
};
use std::path::Path;
pub(crate) use visit::Visit;

/// One line of the diagnostics: `pass`, `warn` or `fail`, and what was found.
pub(crate) type Check = (String, String);

/// A program where the login shell looks: an app started from the Finder has few folders.
pub(crate) fn tool(name: &str) -> Option<std::path::PathBuf> {
    use ruca_workspace::diagnostics::{absolute, locate};
    let search = ruca_terminal::agents::search_path()?;
    locate(name, &absolute(&search).ok()?).filter(|path| path.is_absolute())
}

/// Checks this machine and the open workspace, as `ruca doctor` does.
pub(crate) fn diagnose(
    store: &ruca_workspace::Store,
    workspace: Option<&Path>,
    project: Option<&Path>,
) -> Vec<Check> {
    use ruca_workspace::{accounts::gh_sign_in, diagnostics};
    let line = |status: &str, message: String| (status.to_owned(), message);
    let mut checks = vec![match tool("git") {
        Some(path) => line("pass", format!("git found at {}.", path.display())),
        None => line(
            "fail",
            "git is missing on PATH: repositories cannot be read.".into(),
        ),
    }];
    checks.push(match gh_sign_in::describe(store, project) {
        Ok(label) => line("pass", format!("GitHub requests use {label}.")),
        Err(why) => line(
            "warn",
            format!("GitHub allows 60 requests an hour without a sign-in. For one, {why}."),
        ),
    });
    let Some(path) = workspace else {
        return checks;
    };
    let report = cap_std::fs::Dir::open_ambient_dir(path, cap_std::ambient_authority())
        .and_then(|dir| diagnostics::inspect(&dir, path, |name| tool(name).is_some()));
    match report {
        Ok(report) => {
            for check in report.checks {
                let text = |key: &str| check[key].as_str().unwrap_or_default().to_owned();
                // What to do about a failed check follows what failed.
                let message = [text("message"), text("remediation")].join(" ");
                checks.push((text("status"), message.trim().to_owned()));
            }
        }
        Err(e) => checks.push(line(
            "warn",
            format!("The workspace could not be checked: {e}"),
        )),
    }
    checks
}

/// A settings page of Orca's, by the section it is listed under.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) enum Pane {
    #[default]
    General,
    Agents,
    Chat,
    Bots,
    Integrations,
    Git,
    Terminal,
    QuickCommands,
    Appearance,
    Input,
    Notifications,
    Shortcuts,
    Stats,
    Advanced,
    Plugins,
}

/// Orca's groups, in its order, with the pages of each that Ruca has.
const GROUPS: &[(&str, &[Pane])] = &[
    ("AI Capabilities", &[Pane::Agents, Pane::Chat, Pane::Bots]),
    ("Set Up", &[Pane::General, Pane::Integrations]),
    (
        "Workflows",
        &[Pane::Git, Pane::Terminal, Pane::QuickCommands],
    ),
    (
        "Interface",
        &[
            Pane::Appearance,
            Pane::Input,
            Pane::Notifications,
            Pane::Shortcuts,
            Pane::Stats,
        ],
    ),
    ("Advanced", &[Pane::Advanced, Pane::Plugins]),
];

impl Pane {
    /// Every pane, in the navigation's order.
    pub(crate) fn all() -> impl Iterator<Item = Pane> {
        GROUPS.iter().flat_map(|(_, panes)| panes.iter().copied())
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Integrations => "Integrations",
            Self::General => "General",
            Self::Agents => "Agents",
            Self::Chat => "Chat",
            Self::Bots => "Bots",
            Self::Git => "Git & Source Control",
            Self::Terminal => "Terminal",
            Self::QuickCommands => "Quick Commands",
            Self::Appearance => "Appearance",
            Self::Input => "Input & Editing",
            Self::Notifications => "Notifications",
            Self::Shortcuts => "Shortcuts",
            Self::Stats => "Stats & Usage",
            Self::Advanced => "Advanced",
            Self::Plugins => "Plugins",
        }
    }

    /// Orca's line under the section's title.
    fn description(self) -> &'static str {
        match self {
            Self::Integrations => "Task sources, command-line tools and pull request updates.",
            Self::General => "Workspace defaults, app setup, and maintenance.",
            Self::Agents => "Manage AI agents, set a default, and customize commands.",
            Self::Chat => {
                "Choose whether to keep unsent messages on this device and how chats are named."
            }
            Self::Bots => "Choose defaults for new bots and manage local bot profiles.",
            Self::Git => "Branch naming, base refs, and Source Control order.",
            Self::Terminal => "Shells, renderer, sessions, and terminal behavior.",
            Self::QuickCommands => "Saved terminal commands, scoped globally or per project.",
            Self::Appearance => {
                "Theme, zoom, app and terminal appearance, sidebars, and status bar."
            }
            Self::Input => "Selection and editing behavior.",
            Self::Notifications => "Native desktop notifications for agent and terminal events.",
            Self::Shortcuts => "Keyboard shortcuts for common actions.",
            Self::Stats => "Ruca stats: agents started, time agents ran and pull requests opened.",
            Self::Advanced => "Low-level compatibility settings for troubleshooting.",
            Self::Plugins => "Manage background plugins and app themes on this computer.",
        }
    }

    /// The single settings a search lists, by the names they are drawn with: a search result
    /// scrolls to the one drawn with its name.
    pub(crate) fn settings(self) -> &'static [&'static str] {
        match self {
            Self::Integrations => &[
                "Task sources",
                "GitHub",
                "Sign-in for all projects",
                "GitLab",
                "Linear",
                "Jira",
                "PR check frequency",
                webhook_keys::LABEL,
            ],
            Self::General => general::ENTRIES,
            Self::Agents => &[
                #[cfg(unix)]
                crate::agent_hooks::LABEL,
                #[cfg(unix)]
                crate::agent_hooks::CODEX_NAMES,
                #[cfg(unix)]
                crate::agent_hooks::trust::LABEL,
                "Open agents as",
                "Installed",
                "Refresh",
                agent_docs::TITLE,
                #[cfg(target_os = "macos")]
                "Keep computer awake",
                #[cfg(target_os = "macos")]
                crate::status_bar::SCREEN,
                "Cache timer",
                "Timer duration",
                crate::agent_list::INSIDE,
                crate::agent_list::OUTSIDE,
                "Clear search data",
            ],
            Self::Chat => &[
                crate::chat::drafts::CHANGED_FILES,
                crate::chat::behavior::OPENED_PULLS,
                crate::chat::drafts::LABEL,
                crate::unsaved_files::LABEL,
                crate::chat::naming::LABEL,
                crate::chat::behavior::PERMISSION,
                crate::chat::behavior::CONTINUE_LIMITS,
                crate::chat::behavior::COMPACT_IDLE,
                crate::chat::behavior::QUEUE,
                crate::chat::behavior::SCROLL,
                crate::chat::behavior::MARK_NEW,
                crate::chat::behavior::LINK_PREVIEWS,
                crate::chat::behavior::WEB_PREVIEWS,
                crate::chat::behavior::VISUALS,
                crate::chat::behavior::SPELLING,
                crate::chat::behavior::PROMPTS,
                crate::chat::behavior::SUMMARIES,
                crate::chat::behavior::MARKDOWN,
                crate::chat::behavior::CONTINUE,
                crate::chat::shell_variables::LABEL,
            ],
            Self::Bots => &[
                "Show bots",
                "Place bots above Projects",
                "Default agent",
                "New chat permissions",
                "Local bots",
            ],
            Self::Git => &[
                "Branch prefix",
                "Keep local main up to date",
                crate::creation::naming::LABEL,
                "Draft by default",
                "Open pull request after creation",
                "Source Control agent",
                "Custom command",
                "Action recipes",
                "Default compare base",
                "Source control group order",
                "Jira issue key case",
            ],
            Self::Terminal => &[
                "Font size",
                "Cursor shape",
                "Copy on select",
                "Blinking cursor",
                feel::OPACITY,
                "Font family",
                "Font weight",
                "Font ligatures",
                "Line height",
                "Scrollback rows",
                #[cfg(target_os = "macos")]
                crate::workbench::terminal_app::LABEL,
                "Terminal shell",
                "Shell",
                "Shell arguments",
                "Window",
                "Horizontal padding",
                "Vertical padding",
                feel::HIDE,
                "Rendering",
                feel::CONTRAST,
                feel::BOLD,
                feel::INLINE,
                feel::PREVIEWS,
                "Interaction",
                feel::SPEED,
                feel::NORMAL,
                feel::FAST,
                feel::TUI,
                feel::TO_END,
                feel::FOLLOW,
                feel::TRIM,
                "Allow TUI clipboard writes (OSC 52)",
                "Right-click to paste",
                "Word separators",
                #[cfg(target_os = "macos")]
                "Option as Alt",
                "Link routing",
                "Open http(s) links in Ruca's built-in browser",
                "Terminal URL clicks",
                "Plain click",
                "Middle click",
                "Terminal panes",
                "Inactive pane opacity",
                "Terminal themes",
                "Dark theme",
                "Light theme",
                "Import settings",
                "Color overrides",
            ],
            Self::QuickCommands => &["Add Quick Command"],
            Self::Appearance => &[
                "Chat appearance",
                "Match terminal interface",
                "Contrast",
                "Font family",
                "Text size",
                "Code text size",
                "Line height",
                "Width",
                "Reset chat appearance",
                "Show Tasks button",
                "Show Automations button",
                "Show Skills button",
                "Show Artifacts button",
                "Worktree cards",
                "Card style",
                "Dim read workspaces",
                "Keep pinned workspaces in their groups",
                "Project icon",
                "Project name",
                "Branch or folder",
                "Notes and status",
                "Activity summary",
                "Linked issues",
                "Pull requests and checks",
                "Live ports",
                "Agent activity",
                "Left sidebar appearance",
                "Sidebar tint",
                "Tint strength",
                "Status bar",
                "Show Git-ignored files",
                "Follow symlinked directories",
                "Theme",
                "Dark theme",
                "Light theme",
                "Show app name in the title bar",
                "App rail",
                "UI zoom",
                "Tab order",
                "Install theme pack…",
                "Display folder and branch details",
            ],
            Self::Input => &[
                "Preview tabs",
                "Autosave",
                "Autosave delay",
                "Format on save",
                "Insert final newline",
                "End of line",
                "Editor font size",
                "Editor font family",
                "Editor font weight",
                "Editor line height",
                "Editor font ligatures",
                "Editor word wrap",
                "Inline Git blame",
                "Default diff view",
                "Show whitespace in diffs",
                "Diff word wrap",
                "Collapse unchanged lines",
                "Default diff file tree",
            ],
            Self::Notifications => &[
                "Enable notifications",
                "Low disk space",
                "Agent task complete",
                "Agent needs input",
                "Terminal bell",
                "Notify about hidden workspaces",
                #[cfg(target_os = "macos")]
                crate::dock_badge::LABEL,
                "Suppress while focused",
                "Notification sound",
                "Notification sound volume",
                "Send test notification",
            ],
            Self::Shortcuts => &[
                "Shortcuts in terminal",
                "keybindings.json",
                "Reset shortcuts",
            ],
            Self::Stats => &["Agents spawned", "Time agents worked", "PRs created"],
            Self::Advanced => &["Terminal attention", "Diagnostics"],
            Self::Plugins => &["Plugins", "Add plugin from a folder…", "Installed"],
        }
    }

    pub(crate) fn matches_setting(self, setting: &str, wanted: &str) -> bool {
        if self == Self::Git
            && setting == "Jira issue key case"
            && "jira issue key branch naming uppercase lowercase".contains(wanted)
        {
            return true;
        }
        if self == Self::General && general::matches(setting, wanted) {
            return true;
        }
        if self == Self::Chat && crate::chat::behavior::matches(setting, wanted) {
            return true;
        }
        if self == Self::Terminal && feel::matches(setting, wanted) {
            return true;
        }
        if self == Self::Input {
            let aliases = match setting {
                "Default diff view" => "diff inline side-by-side split",
                "Show whitespace in diffs" => {
                    "diff whitespace spaces tab characters tabs trim indentation leading whitespace trailing whitespace"
                }
                "Collapse unchanged lines" => {
                    "diff collapse hide unchanged unchanged lines fold context lines hunk"
                }
                "Default diff file tree" => "combined diff sidebar file tree",
                _ => "",
            };
            if !aliases.is_empty() && aliases.contains(wanted) {
                return true;
            }
        }
        if self == Self::Appearance {
            let aliases = match setting {
                "Chat appearance" => "chat ui",
                "Match terminal interface" => "chat match terminal interface chat terminal colors",
                "Font family" => "chat font family chat typeface chat typography",
                "Text size" => "chat text size chat font size chat zoom chat accessibility",
                "Code text size" => "chat code text size chat code size chat code font size",
                "Line height" => "chat line height chat line spacing leading",
                "Contrast" => "chat contrast",
                "Width" => "chat width comfortable wide full",
                "Show Skills button" => crate::skills::WORDS,
                _ => "",
            };
            if !aliases.is_empty() && aliases.contains(wanted) {
                return true;
            }
        }
        #[cfg(target_os = "macos")]
        if setting == crate::workbench::terminal_app::LABEL
            && crate::workbench::terminal_app::matches(wanted)
        {
            return true;
        }
        setting.to_lowercase().contains(wanted)
    }

    /// The words a section is found by, besides its name and its settings.
    pub(crate) fn words(self) -> &'static str {
        match self {
            Self::General => {
                "updates check workspace directory folder per project confirmations open in apps editor"
            }
            Self::Agents => {
                "agent default arguments model claude codex installed hooks status working waiting done"
            }
            Self::Chat => {
                "chat restore drafts unsent unsaved editor crash recover text local save private privacy file changes per turn changed files edits names title agent"
            }
            Self::Bots => "bot settings home chat permissions hidden pictures avatar sidebar",
            Self::Git => "branch prefix username",
            Self::Terminal => {
                "font size cursor shape bar block underline copy on select scrollback rows buffer \
                 window padding panes inactive opacity dim divider thickness link routing url \
                 click browser middle shell default custom arguments osc 52 clipboard paste \
                 right word separators select option alt font family weight ligatures powerline nerd icons line height \
                 blinking cursor themes dark light import ghostty kitty warp color overrides"
            }
            Self::QuickCommands => "command run quick prompt agent scope enter",
            Self::Appearance => {
                "theme pack dark light color app rail tab order switch recent tasks automations \
                 ui zoom scale composer bottom row branch folder chat appearance font family text size contrast line height width"
            }
            Self::Input => {
                "editor autosave save wrap lines preview tabs delay format newline end of line eol \
                 font family typeface size zoom weight bold line height spacing ligatures"
            }
            Self::Notifications => {
                "notify background quiet agent task complete needs input permission question bell test storage disk space"
            }
            Self::Integrations => {
                "task sources github gitlab gh glab linear jira api rate limits budget cli accounts sign in login token pr check frequency"
            }
            Self::Shortcuts => {
                "keyboard shortcuts keys bindings hotkeys keybinds keybindings keymaps hot keys key bindings key maps"
            }
            Self::Stats => "activity usage agents started time",
            Self::Advanced => "diagnostics doctor git token disk",
            Self::Plugins => "plugin extension worker theme pack install local only this computer",
        }
    }

    /// Whether the section's name or the settings it holds mention `wanted`, in lower case.
    fn matches(self, wanted: &str) -> bool {
        self.title().to_lowercase().contains(wanted)
            || self.words().contains(wanted)
            || self
                .settings()
                .iter()
                .any(|s| self.matches_setting(s, wanted))
    }

    fn icon(self) -> Icon {
        match self {
            Self::General => Icon::Sliders,
            Self::Agents => Icon::Bot,
            Self::Chat => Icon::Chat,
            Self::Bots => Icon::Bot,
            Self::Git => Icon::GitBranch,
            Self::Terminal => Icon::Terminal,
            Self::QuickCommands => Icon::Play,
            Self::Appearance => Icon::Palette,
            Self::Input => Icon::TextCursorInput,
            Self::Notifications => Icon::Bell,
            Self::Integrations => Icon::Plug,
            Self::Shortcuts => Icon::Keyboard,
            Self::Stats => Icon::BarChart,
            Self::Advanced => Icon::Wrench,
            Self::Plugins => Icon::Plug,
        }
    }
}

/// What a shortcut row asks: to wait for keys (for the binding at a place, or a new one,
/// and whether it already waits), to remove a binding, to reset or to turn the command off.
#[derive(Clone, Copy)]
enum ShortcutChange {
    Record(Command, Option<usize>, bool),
    Remove(Command, usize),
    Reset(Command),
    Disable(Command),
}

/// The sub-page of General that holds the workspace folder.
pub(crate) const WORKSPACE_FOLDER: &str = "Workspace folder";

/// A single setting the search found, under its page.
fn found_row(ui: &mut Ui, fill: RowFill, setting: &str) -> egui::Response {
    let (rect, response) = controls::row(ui, 28.0, false, true, fill, setting);
    controls::text(
        ui,
        pos2(rect.left() + 38.0, rect.center().y),
        rect.width() - 46.0,
        setting,
        theme::sans(12.5),
        theme::palette(ui.ctx()).muted_foreground,
    );
    response
}

/// Orca's settings navigation row: a name, what it is set to, and a chevron to its page.
fn nav_row(ui: &mut Ui, title: &str, detail: &str) -> egui::Response {
    let p = theme::palette(ui.ctx());
    controls::rule(ui);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 44.0), egui::Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(
            rect.expand2(vec2(8.0, 0.0)),
            6.0,
            theme::mix(p.foreground, 0.05, p.background),
        );
    }
    controls::text(
        ui,
        pos2(rect.left(), rect.center().y - 9.0),
        rect.width() - 32.0,
        title,
        theme::sans(14.0),
        p.foreground,
    );
    controls::text(
        ui,
        pos2(rect.left(), rect.center().y + 10.0),
        rect.width() - 32.0,
        detail,
        theme::sans(12.5),
        p.muted_foreground,
    );
    icons::paint(
        ui.painter(),
        Rect::from_center_size(pos2(rect.right() - 8.0, rect.center().y), vec2(16.0, 16.0)),
        Icon::ChevronRight,
        p.muted_foreground,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, title));
    response
}

impl Desktop {
    pub(crate) fn settings_page(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        // A project removed meanwhile has no page.
        if let Some(page) = &self.settings_project
            && !self.projects.iter().any(|p| p.path == page.project.path)
        {
            self.settings_project = None;
        }
        if self.settings_pane != Pane::Shortcuts {
            self.rebinding = None;
        }
        // The page keeps its room in a narrow window.
        let wide = (ui.available_width() - 320.0).clamp(150.0, 280.0);
        egui::SidePanel::left("settings-navigation")
            .resizable(false)
            .exact_width(wide)
            .frame(controls::surface(p.worktree_sidebar))
            .show_inside(ui, |ui| self.settings_navigation(ui));
        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show_inside(ui, |ui| {
                // Orca's breadcrumb: Settings / the section, and Close settings.
                egui::TopBottomPanel::top("settings-breadcrumb")
                    .exact_height(48.0)
                    .frame(Frame::new().inner_margin(Margin::symmetric(20, 0)))
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        let rect = ui.max_rect();
                        ui.painter().hline(
                            ui.max_rect().expand2(vec2(20.0, 0.0)).x_range(),
                            rect.bottom() - 0.5,
                            p.hairline(),
                        );
                        ui.horizontal_centered(|ui| {
                            ui.label(
                                RichText::new("Settings")
                                    .size(13.0)
                                    .color(p.muted_foreground),
                            );
                            ui.label(RichText::new("/").size(13.0).color(p.muted_foreground));
                            let title = match &self.settings_project {
                                Some(page) => page.project.name.as_str(),
                                None => self.settings_pane.title(),
                            };
                            if let Some(sub) = self.settings_sub {
                                // Orca's middle crumb: back from the sub-page to its section.
                                let parent = egui::Button::new(
                                    RichText::new(title).size(13.0).color(p.muted_foreground),
                                )
                                .frame(false);
                                if ui.add(parent).clicked() {
                                    self.settings_sub = None;
                                }
                                ui.label(RichText::new("/").size(13.0).color(p.muted_foreground));
                                ui.label(RichText::new(sub).size(13.0).color(p.foreground));
                            } else {
                                ui.label(RichText::new(title).size(13.0).color(p.foreground));
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if controls::small_icon_button(
                                        ui,
                                        Icon::Close,
                                        "Close settings",
                                    )
                                    .clicked()
                                    {
                                        self.close_settings(ui.ctx());
                                    }
                                },
                            );
                        });
                    });
                let shown_project = self
                    .settings_project
                    .as_ref()
                    .map(|page| page.project.path.clone());
                egui::ScrollArea::vertical()
                    .id_salt((
                        "settings",
                        self.settings_pane,
                        self.settings_sub,
                        shown_project,
                        self.plugins.page_key().map(str::to_owned),
                    ))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let inset = if ui.available_width() < 600. { 16 } else { 40 };
                        Frame::new()
                            .inner_margin(Margin::symmetric(inset, 32))
                            .show(ui, |ui| {
                                controls::column(ui, 720.0, |ui| {
                                    // A plugin's page has its own header.
                                    if self.settings_project.is_some()
                                        || self.settings_pane != Pane::Plugins
                                        || self.plugins.page_key().is_none()
                                    {
                                        self.settings_heading(ui);
                                    }
                                    let layer = ui.layer_id();
                                    let start =
                                        ui.ctx().graphics_mut(|g| g.entry(layer).next_idx());
                                    // Landing on a setting paints the whole page once, off-screen
                                    // rows too, to find it; that pass is discarded.
                                    if matches!(self.settings_target, Some((_, None))) {
                                        ui.set_clip_rect(Rect::EVERYTHING);
                                    }
                                    if let Some(page) = &self.settings_project {
                                        // Undo stays with the fields of this project.
                                        let project = egui::Id::new(&page.project.path);
                                        ui.push_id(project, |ui| self.project_settings(ui));
                                    } else {
                                        self.settings_pane_body(ui);
                                    }
                                    self.highlight_setting(ui, layer, start);
                                });
                            });
                    });
            });
    }

    /// Orca's section header: the title, its line, and a rule.
    fn settings_heading(&self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let (title, description) = match &self.settings_project {
            Some(page) => (
                page.project.name.clone(),
                page.project.path.display().to_string(),
            ),
            None if self.settings_sub == Some(WORKSPACE_FOLDER) => (
                WORKSPACE_FOLDER.to_owned(),
                "Where new workspaces are created.".to_owned(),
            ),
            None => (
                self.settings_pane.title().to_owned(),
                self.settings_pane.description().to_owned(),
            ),
        };
        let heading = RichText::new(title).size(24.0).strong().color(p.foreground);
        if self.settings_project.is_none() && self.settings_pane == Pane::Plugins {
            ui.horizontal(|ui| {
                ui.label(heading);
                crate::plugins::alpha_tag(ui);
            });
        } else {
            ui.label(heading);
        }
        ui.add_space(6.0);
        ui.label(
            RichText::new(description)
                .size(14.0)
                .color(p.muted_foreground),
        );
        ui.add_space(18.0);
        let top = ui.cursor().top();
        ui.painter()
            .hline(ui.max_rect().x_range(), top, p.hairline());
        ui.add_space(8.0);
    }

    /// Orca's page of one project's settings: its identity, the branch new worktrees start
    /// from, its formatter, its scripts, its sparse checkout presets, and removing it.
    fn project_settings(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let open = self.settings_project.as_ref();
        let base_waits = open.is_some_and(|page| self.saves_base(&page.project.path));
        let Some(page) = &mut self.settings_project else {
            return;
        };
        let git = page.project.kind == ruca_workspace::ProjectKind::Git;
        // One whose disk was silent when the page opened is listed once that answers.
        if page.bare.is_none() {
            let listing = self.listings.get(&page.project.path);
            page.bare = listing.and_then(crate::sidebar::Listing::is_bare);
        }
        // What Save leaves behind counts as what the page shows, with the base being chosen.
        let saving =
            page.base_picker.saving() || self.saving_projects.iter().any(|s| s.of(&page.project));
        let mut visibility = None;
        // Orca reads the configs of the open workspace if it is one of the project's.
        let open_here = self.project.as_ref().map(|p| &p.path) == Some(&page.project.path);
        let workspace = self.workspace.as_ref().filter(|_| open_here);
        let mcp_root = match workspace {
            // Configs are never read from or written into a bare repository, or what can be one.
            None if page.bare != Some(false) => None,
            workspace => Some(workspace.unwrap_or(&page.project.path).clone()),
        };
        let field = |ui: &mut Ui, label: &str, text: &mut String, hint: &str| {
            let label = ui.label(RichText::new(label).size(14.0));
            ui.add(
                egui::TextEdit::singleline(text)
                    .hint_text(hint)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id);
        };
        // Save stays in reach at the top of a long page.
        let save = ui
            .with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                let save = controls::primary_button(ui, !saving, "Save").clicked();
                if git && controls::ghost_button(ui, true, "Worktree visibility…").clicked() {
                    visibility = Some(page.project.clone());
                }
                save
            })
            .inner;
        group(ui, "Identity", |ui| {
            quiet(
                ui,
                "Project-specific display details for the sidebar and tabs.",
            );
            quiet(
                ui,
                match (git, page.bare) {
                    (true, Some(true)) => "Type: Bare Git repository. It has worktrees only.",
                    (true, _) => "Type: Git repository",
                    (false, _) => "Type: Folder",
                },
            );
            if !git {
                quiet(
                    ui,
                    "Opened as folder. Git features are unavailable for this workspace.",
                );
            }
            field(ui, "Display name", &mut page.name, "");
            if git {
                let before = page.base.clone();
                let base = &mut page.base;
                page.base_picker
                    .show(ui, &self.store, &page.project, base, base_waits);
                // It is saved by itself, and Save has nothing to write of it.
                if *base != before
                    && let Some(saved) = &mut page.saved
                {
                    saved.1.clone_from(base);
                }
                worktree_location::show(ui, &self.settings, &page.project, &mut page.location);
            }
        });
        if git {
            page.fork
                .show(ui, &page.project, &mut self.running_fork_syncs);
        }
        page.check.poll(ui.ctx(), &mut page.formatter.changed);
        // A Save pressed before that could be read does not mean the changed program.
        let now = ui.input(|i| i.time);
        let since = &mut page.check.told;
        *since = since.or(Some(now)).filter(|_| page.formatter.changed);
        let told = since.is_some_and(|since| now - since > 1.0);
        group(ui, "Formatter command", |ui| {
            let hint = "the full path of a program that formats what it reads";
            field(ui, "Command", &mut page.formatter.program, hint);
            let hint = "such as --stdin-filepath ${relativeFile}";
            field(ui, "Arguments", &mut page.formatter.arguments, hint);
            let label = ui.label(RichText::new("Include globs (one per line)").size(14.0));
            ui.add(
                egui::TextEdit::multiline(&mut page.formatter.include)
                    .hint_text("**/*.rs")
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id);
            quiet(
                ui,
                "A file of these patterns is formatted when it is saved by hand.",
            );
            if page.formatter.changed {
                let changed =
                    "The program is not the one that was chosen. Saving chooses it as it is now.";
                ui.colored_label(p.status_warning, changed);
            } else if page.check.pending() {
                quiet(
                    ui,
                    "Checking that the program is still the one that was chosen…",
                );
            }
        });
        // Orca's Worktree shared paths, saved as each is added or removed.
        let mut shared = None;
        if git && page.bare == Some(false) {
            group(ui, "Worktree shared paths", |ui| {
                quiet(
                    ui,
                    "Paths to materialize from the primary checkout into newly created worktrees.",
                );
                if page.shared.is_empty() {
                    quiet(ui, "No shared paths configured for this repository.");
                }
                for (index, path) in page.shared.iter().enumerate() {
                    controls::rule(ui);
                    ui.horizontal_wrapped(|ui| {
                        ui.monospace(path);
                        let remove = format!("Remove {path}");
                        if controls::small_icon_button(ui, Icon::Close, &remove).clicked() {
                            let mut kept = page.shared.clone();
                            kept.remove(index);
                            shared = Some(kept);
                        }
                    });
                }
                controls::rule(ui);
                ui.horizontal_wrapped(|ui| {
                    let field = egui::TextEdit::singleline(&mut page.adding)
                        .hint_text("Type a path (e.g. .env or node_modules)…")
                        .desired_width(320.0);
                    let field = ui.add(controls::name_edit("shared-path", field));
                    let field = named(field, "Shared path");
                    let typed = page.adding.trim();
                    let entered =
                        field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui
                        .add_enabled(!typed.is_empty(), egui::Button::new("Add"))
                        .clicked()
                        || entered)
                        && !typed.is_empty()
                    {
                        let mut more = page.shared.clone();
                        more.push(typed.to_owned());
                        shared = Some(more);
                    }
                });
            });
        }
        if git {
            group(ui, "Sparse checkout presets", |ui| {
                quiet(
                    ui,
                    "Manage saved directory sets for sparse worktree creation.",
                );
                let mut gone = None;
                for (index, (preset, dirs)) in page.presets.iter_mut().enumerate() {
                    controls::rule(ui);
                    ui.horizontal(|ui| {
                        named(
                            ui.add(
                                egui::TextEdit::singleline(preset)
                                    .hint_text("Preset name")
                                    .desired_width(200.0),
                            ),
                            "Preset name",
                        );
                        if controls::ghost_button(ui, true, "Delete").clicked() {
                            gone = Some(index);
                        }
                    });
                    named(
                        ui.add(
                            egui::TextEdit::multiline(dirs)
                                .hint_text("src/app\ndocs")
                                .desired_rows(2)
                                .desired_width(f32::INFINITY),
                        ),
                        "Preset directories",
                    );
                }
                if let Some(index) = gone {
                    page.presets.remove(index);
                    crate::focus::fields_changed(ui);
                }
                if ui.button("New preset").clicked() {
                    page.presets.push((String::new(), String::new()));
                }
            });
        }
        if let Some(index) = self
            .projects
            .iter()
            .position(|p| p.path == page.project.path)
        {
            let marks = crate::sidebar::project_marks(&self.projects);
            group(ui, "Project icon", |ui| {
                page.icon.show(ui, &page.project, &marks[index]);
            });
        }
        if git {
            group(ui, "Setup script", |ui| {
                page.setup.show(ui, &self.store, &page.project);
            });
            page.own.show_archive(ui);
            page.own.show_issue(ui);
        }
        page.own.show_group(ui);
        let secret_launch = page.own.secrets.show(
            ui,
            &mut self.settings,
            &page.project,
            &self.groups,
            workspace,
        );
        let able = self.agents.iter().map(|a| a.id);
        let able: Vec<_> = able
            .filter(|id| crate::review::headless_args(id, None).is_some())
            .collect();
        page.own.show_ai(ui, &self.settings, &able);
        if git {
            page.own.show_pulls(ui, &self.settings);
        }
        let config = mcp_root.and_then(|root| page.mcp.show(ui, &root));
        #[cfg(unix)]
        let mut trust = None;
        #[cfg(unix)]
        group(ui, "Agent folder trust", |ui| {
            let on = self.settings.agent_workspace_trust;
            trust = crate::agent_hooks::trust::project_setting(ui, on, page.agents_ask_trust);
        });
        group(ui, "Danger Zone", |ui| {
            quiet(
                ui,
                "Ruca forgets the project; its files and branches stay on disk.",
            );
            let remove = controls::destructive_button(ui, true, "Remove…").clicked();
            if remove {
                self.prompt = Some(crate::sidebar::Prompt::RemoveProject(page.project.clone()));
            }
        });
        if let Some(paths) = shared {
            let path = page.project.path.clone();
            match self.store.set_shared_links(&path, &paths) {
                Ok(settings) => {
                    page.shared = settings.symlink_paths;
                    page.adding.clear();
                    self.error = None;
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        #[cfg(unix)]
        if let Some(ask) = trust {
            match self.store.set_agents_ask_trust(&page.project.path, ask) {
                Ok(()) => {
                    page.agents_ask_trust = ask;
                    self.error = None;
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(grant) = secret_launch {
            self.open_secret_terminal(ui.ctx(), grant);
        }
        if let Some(config) = config {
            self.open_file(ui.ctx(), config);
        }
        if let Some(project) = visibility {
            self.worktree_visibility(project);
        }
        if save && let Some(mut page) = self.settings_project.take() {
            self.error = self
                .save_project_page(ui.ctx(), &mut page, told)
                .err()
                .map(|e| e.to_string());
            self.settings_project = Some(page);
        }
    }

    /// Orca's search result landing: the setting drawn with the name picked is scrolled into
    /// view and lit, fading out. A name not drawn, its setting hidden by another, is let go.
    fn highlight_setting(
        &mut self,
        ui: &mut Ui,
        layer: egui::LayerId,
        start: egui::layers::ShapeIdx,
    ) {
        const FADE: f64 = 1.6;
        let Some((name, since)) = &mut self.settings_target else {
            return;
        };
        let found = ui.ctx().graphics_mut(|g| {
            g.entry(layer)
                .all_entries()
                .skip(start.0)
                .find_map(|c| match &c.shape {
                    egui::Shape::Text(t) if t.galley.text() == name.as_str() => {
                        Some(t.visual_bounding_rect())
                    }
                    _ => None,
                })
        });
        let now = ui.input(|i| i.time);
        let Some(since) = since else {
            match found {
                Some(found) => {
                    ui.scroll_to_rect(found, Some(egui::Align::Center));
                    *since = Some(now);
                    ui.ctx()
                        .request_discard("a settings search lands on a setting");
                }
                None => self.settings_target = None,
            }
            return;
        };
        let age = now - *since;
        if age > FADE {
            self.settings_target = None;
            return;
        }
        ui.ctx().request_repaint();
        let Some(found) = found else { return };
        let p = theme::palette(ui.ctx());
        let alpha = (1.0 - age / FADE) as f32;
        let row = Rect::from_x_y_ranges(ui.max_rect().x_range(), found.expand(8.0).y_range())
            .expand2(vec2(8.0, 0.0));
        ui.painter().rect(
            row,
            6.0,
            p.ring.gamma_multiply(0.12 * alpha),
            egui::Stroke::new(1.0_f32, p.ring.gamma_multiply(alpha)),
            egui::StrokeKind::Outside,
        );
    }

    fn settings_navigation(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        ui.spacing_mut().item_spacing.y = 0.0;
        controls::strip(ui, 48.0, 12.0, |ui| {
            self.app_menu_in_row(ui);
            let back = controls::row(
                ui,
                30.0,
                false,
                true,
                RowFill {
                    hover: theme::mix(p.foreground, 0.08, p.worktree_sidebar),
                    current: p.worktree_sidebar_accent,
                },
                "Back to app",
            );
            icons::paint(
                ui.painter(),
                Rect::from_center_size(
                    pos2(back.0.left() + 16.0, back.0.center().y),
                    vec2(16.0, 16.0),
                ),
                Icon::ArrowLeft,
                p.muted_foreground,
            );
            controls::text(
                ui,
                pos2(back.0.left() + 32.0, back.0.center().y),
                back.0.width() - 40.0,
                "Back to app",
                theme::sans(13.0),
                p.muted_foreground,
            );
            if back.1.clicked() {
                self.close_settings(ui.ctx());
            } else {
                self.settings_escape(ui);
            }
        });
        ui.painter()
            .hline(ui.max_rect().x_range(), ui.cursor().top(), p.hairline());
        // Orca's settings search: narrows the sections to those whose name or contents match.
        Frame::new()
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let clear = !self.settings_search.is_empty();
                    self.settings_search_field(
                        ui,
                        ui.available_width() - if clear { 40.0 } else { 0.0 },
                    );
                    if clear
                        && controls::small_icon_button(ui, Icon::Close, "Clear search").clicked()
                    {
                        self.settings_search.clear();
                    }
                });
            });
        let wanted = self.settings_search.trim().to_lowercase();
        egui::ScrollArea::vertical()
            .id_salt("settings-sections")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(12, 16))
                    .show(ui, |ui| {
                        let fill = RowFill {
                            hover: theme::mix(p.foreground, 0.08, p.worktree_sidebar),
                            current: p.worktree_sidebar_accent,
                        };
                        let mut shown = false;
                        for (group, panes) in GROUPS {
                            let panes: Vec<Pane> = panes
                                .iter()
                                .copied()
                                .filter(|pane| wanted.is_empty() || pane.matches(&wanted))
                                .collect();
                            if panes.is_empty() {
                                continue;
                            }
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.add_space(12.0);
                                ui.label(
                                    RichText::new(group.to_uppercase())
                                        .size(11.0)
                                        .extra_letter_spacing(2.0)
                                        .color(p.muted_foreground),
                                );
                            });
                            ui.add_space(8.0);
                            for pane in &panes {
                                let current =
                                    self.settings_pane == *pane && self.settings_project.is_none();
                                let (rect, response) =
                                    controls::row(ui, 32.0, current, true, fill, pane.title());
                                let ink = if current {
                                    p.foreground
                                } else {
                                    theme::mix(p.foreground, 0.8, p.worktree_sidebar)
                                };
                                icons::paint(
                                    ui.painter(),
                                    Rect::from_center_size(
                                        pos2(rect.left() + 20.0, rect.center().y),
                                        vec2(16.0, 16.0),
                                    ),
                                    pane.icon(),
                                    ink,
                                );
                                controls::text(
                                    ui,
                                    pos2(rect.left() + 38.0, rect.center().y),
                                    rect.width() - 46.0,
                                    pane.title(),
                                    theme::sans(13.0),
                                    ink,
                                );
                                if response.clicked() {
                                    self.settings_pane = *pane;
                                    self.leave_project_page(ui.ctx());
                                    self.settings_sub = None;
                                    self.plugins.close_page();
                                    self.settings_target = None;
                                }
                                ui.add_space(4.0);
                                // Orca's single settings the search finds, under their section.
                                let found = pane.settings().iter().filter(|s| {
                                    !wanted.is_empty() && pane.matches_setting(s, &wanted)
                                });
                                for setting in found {
                                    if found_row(ui, fill, setting).clicked() {
                                        self.settings_pane = *pane;
                                        self.leave_project_page(ui.ctx());
                                        self.settings_sub = general::destination(*pane, setting);
                                        self.plugins.close_page();
                                        self.settings_target = Some(((*setting).to_owned(), None));
                                    }
                                    ui.add_space(2.0);
                                }
                            }
                            shown = true;
                            ui.add_space(16.0);
                        }
                        // Orca's Projects: a page per project.
                        let mut projects = self.projects.clone();
                        let rows = rules::found(&wanted);
                        projects.retain(|p| {
                            p.name.to_lowercase().contains(&wanted)
                                || rows.iter().any(|(of, _)| of.has(self, p))
                        });
                        if !projects.is_empty() {
                            shown = true;
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.add_space(12.0);
                                ui.label(
                                    RichText::new("PROJECTS")
                                        .size(11.0)
                                        .extra_letter_spacing(2.0)
                                        .color(p.muted_foreground),
                                );
                            });
                            ui.add_space(8.0);
                        }
                        for project in projects {
                            let current = self
                                .settings_project
                                .as_ref()
                                .is_some_and(|page| page.project.path == project.path);
                            let (rect, response) =
                                controls::row(ui, 32.0, current, true, fill, &project.name);
                            let ink = if current {
                                p.foreground
                            } else {
                                theme::mix(p.foreground, 0.8, p.worktree_sidebar)
                            };
                            let icon = if project.kind == ruca_workspace::ProjectKind::Git {
                                Icon::GitBranch
                            } else {
                                Icon::Folder
                            };
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(
                                    pos2(rect.left() + 20.0, rect.center().y),
                                    vec2(16.0, 16.0),
                                ),
                                icon,
                                ink,
                            );
                            controls::text(
                                ui,
                                pos2(rect.left() + 38.0, rect.center().y),
                                rect.width() - 46.0,
                                &project.name,
                                theme::sans(13.0),
                                ink,
                            );
                            if response.clicked() {
                                self.settings_target = None;
                                self.settings_sub = None;
                                self.open_project_page(ui.ctx(), project.clone());
                            }
                            ui.add_space(4.0);
                            for (of, setting) in &rows {
                                if !of.has(self, &project) {
                                    continue;
                                }
                                if found_row(ui, fill, setting).clicked() {
                                    self.settings_sub = None;
                                    self.settings_target = Some(((*setting).to_owned(), None));
                                    self.open_project_page(ui.ctx(), project.clone());
                                }
                                ui.add_space(2.0);
                            }
                        }
                        if !shown {
                            ui.label(
                                RichText::new(format!(
                                    "No settings match “{}”",
                                    self.settings_search.trim()
                                ))
                                .size(13.0)
                                .color(p.muted_foreground),
                            );
                        }
                    });
            });
    }

    fn settings_pane_body(&mut self, ui: &mut Ui) {
        if self.settings_sub == Some(WORKSPACE_FOLDER) {
            return self.workspace_folder(ui);
        }
        match self.settings_pane {
            Pane::General => self.general_settings(ui),
            Pane::Agents => self.agent_settings(ui),
            Pane::Bots => self.bot_settings(ui),
            Pane::Chat => {
                self.chat_settings(ui);
                self.unsaved_file_settings(ui);
                group(ui, "Behavior", |ui| {
                    crate::chat::behavior::settings(ui, &mut self.settings.chat_behavior);
                    crate::chat::shell_variables::settings(
                        ui,
                        &mut self.settings.chat_shell_variables,
                    );
                });
            }
            Pane::Git => self.git_settings(ui),
            Pane::Terminal => self.terminal_settings(ui),
            Pane::QuickCommands => self.quick_command_settings(ui),
            Pane::Appearance => self.appearance_settings(ui),
            Pane::Input => self.input_settings(ui),
            Pane::Notifications => self.notification_settings(ui),
            Pane::Shortcuts => self.shortcut_settings(ui),
            Pane::Stats => self.stats_settings(ui),
            Pane::Integrations => self.integration_settings(ui),
            Pane::Plugins => self.plugins_settings(ui),
            Pane::Advanced => self.advanced_settings(ui),
        }
    }

    /// Gives the command that waits for them the keys pressed this frame. Escape leaves it
    /// as it was.
    /// Orca's command block: its name, Modified or Disabled, how it stands with a terminal in
    /// focus, each of its keys to change or remove, and Add, Reset and Disable or Enable.
    fn shortcut_row(
        &self,
        ui: &mut Ui,
        command: Command,
        keys: &[shortcuts::Chord],
        blocked: bool,
    ) -> Option<ShortcutChange> {
        let chords = &self.settings.shortcuts;
        let title = command.title();
        if command == Command::SwitchInputSource && !cfg!(any(windows, target_os = "macos")) {
            controls::rule(ui);
            ui.label(RichText::new(title).size(13.5));
            quiet(
                ui,
                "Use your system keyboard settings to switch input languages on this desktop.",
            );
            return None;
        }
        let modified = shortcuts::modified(chords, command);
        let mut change = None;
        controls::rule(ui);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(title).size(13.5))
                .on_hover_text(command.action());
            if modified {
                ui.label(
                    RichText::new(if keys.is_empty() {
                        "Disabled"
                    } else {
                        "Modified"
                    })
                    .size(11.0)
                    .weak(),
                );
            }
            let (status, about) = if command == Command::ToggleChangesView {
                (
                    "Editor only",
                    "Runs in a text editor inside a Git workspace.",
                )
            } else if matches!(
                command,
                Command::GoToLine | Command::GoToDefinition | Command::SymbolBack
            ) {
                ("Editor only", "Runs in a text editor.")
            } else if command == Command::DeleteWorkspace {
                (
                    "Workspace list only",
                    "Runs while the workspace list has keyboard focus.",
                )
            } else if command == Command::ToggleDotfiles {
                (
                    "Explorer only",
                    "Runs while the file tree has keyboard focus.",
                )
            } else if command == Command::SwitchInputSource {
                ("Terminal", "Runs from terminal panes.")
            } else if command.in_terminal() {
                (
                    "Terminal active",
                    "Still runs while a terminal has keyboard focus.",
                )
            } else if self.settings.terminal_first {
                (
                    "Terminal first",
                    "Disabled while a terminal or TUI has keyboard focus.",
                )
            } else {
                (
                    "Ruca first",
                    "Also runs while a terminal or TUI has keyboard focus.",
                )
            };
            ui.label(RichText::new(status).size(11.0).weak())
                .on_hover_text(about);
        });
        ui.horizontal_wrapped(|ui| {
            if matches!(command, Command::SelectTab(_) | Command::SelectWorkspace(_)) {
                for keys in keys {
                    let keys = shortcuts::said(ui.ctx(), keys) + " to 9";
                    ui.label(RichText::new(keys).monospace().weak());
                }
                return;
            }
            for (index, keys) in keys.iter().enumerate() {
                let said = shortcuts::said(ui.ctx(), keys);
                let waiting = self.rebinding == Some((command, Some(index)));
                let shown = if waiting {
                    "Press keys…".to_owned()
                } else {
                    said.clone()
                };
                let mut button = ui.button(RichText::new(shown).monospace());
                // Orca names a double-tap in full.
                if let Some((modifier, None)) = keys.keys() {
                    let once = ui.ctx().format_modifiers(modifier);
                    button = button.on_hover_text(format!("Double-tap {once}"));
                }
                if button
                    .on_hover_text(format!("Change shortcut for {title}"))
                    .clicked()
                {
                    change = Some(ShortcutChange::Record(command, Some(index), waiting));
                }
                let remove = format!("Remove {title} shortcut {said}");
                if controls::small_icon_button(ui, Icon::Close, &remove).clicked() {
                    change = Some(ShortcutChange::Remove(command, index));
                }
            }
            let adding = self.rebinding == Some((command, None));
            if adding {
                ui.label(RichText::new("Press keys…").monospace());
            }
            let add = if keys.is_empty() {
                format!("Add shortcut for {title}")
            } else {
                format!("Add another shortcut for {title}")
            };
            if controls::small_icon_button(ui, Icon::Plus, &add).clicked() {
                change = Some(ShortcutChange::Record(command, None, adding));
            }
            if modified
                && let Some(label) = self.keybindings.reset_label(command)
                && controls::ghost_button(ui, true, label).clicked()
            {
                change = Some(ShortcutChange::Reset(command));
            }
            if keys.is_empty() {
                return;
            }
            // Whole on the next line when there is no room left on this one, which the button's
            // own scope does not see to.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let label = "Disable shortcut";
            let font = egui::TextStyle::Button.resolve(ui.style());
            let ink = egui::Color32::PLACEHOLDER;
            let text = controls::truncated(ui, label, font, ink, f32::INFINITY);
            let width = text.size().x + 2.0 * ui.spacing().button_padding.x;
            if width > ui.available_size_before_wrap().x {
                ui.end_row();
            }
            if controls::ghost_button(ui, true, label).clicked() {
                change = Some(ShortcutChange::Disable(command));
            }
        });
        // Orca's line under the row: how to record while waiting, else its warning.
        if self.rebinding.is_some_and(|(c, _)| c == command) {
            let tap = if cfg!(target_os = "macos") {
                "⇧⇧"
            } else {
                "⇧ ⇧"
            };
            let hint =
                format!("Press a shortcut, or double-tap a modifier (e.g. {tap}). Esc cancels.");
            ui.label(RichText::new(hint).size(12.0).weak());
        } else if blocked {
            let warning = RichText::new(shortcuts::MISSION_CONTROL).size(12.0);
            ui.label(warning.color(theme::palette(ui.ctx()).destructive));
        }
        change
    }

    fn change_shortcut(&mut self, change: ShortcutChange) {
        let chords = &mut self.settings.shortcuts;
        match change {
            // A second click on the keys waited for stops waiting.
            ShortcutChange::Record(command, at, waiting) => {
                self.rebinding = (!waiting).then_some((command, at));
            }
            ShortcutChange::Remove(command, at) => {
                let mut kept = shortcuts::current(chords, command);
                if at < kept.len() {
                    kept.remove(at);
                }
                self.update_shortcuts(Some((command, Some(&kept))));
            }
            ShortcutChange::Reset(command) => self.update_shortcuts(Some((command, None))),
            ShortcutChange::Disable(command) => self.update_shortcuts(Some((command, Some(&[])))),
        }
    }

    fn rebind(&mut self, ui: &mut Ui) {
        let Some((command, at)) = self.rebinding else {
            return;
        };
        let pressed = ui.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => Some((*modifiers, Some(*key))),
                _ => None,
            })
        });
        // Orca's recorder also takes a modifier double-tapped alone.
        let Some((modifiers, key)) = pressed.or(self.taps.tapped.map(|tap| (tap, None))) else {
            return;
        };
        // Whatever is drawn after this does not take the keys for its own.
        if let Some(key) = key {
            ui.input_mut(|input| input.consume_key(modifiers, key));
        }
        self.rebinding = None;
        if key == Some(egui::Key::Escape) {
            return;
        }
        let chords = &mut self.settings.shortcuts;
        let chord = match key {
            Some(key) => shortcuts::Chord::of(command, modifiers, key).map_err(str::to_owned),
            None => Ok(shortcuts::Chord::of_binding(modifiers, None)),
        };
        let chord = chord.and_then(|chord| {
            let other = shortcuts::taken(chords, modifiers, key, command)
                .map(Command::title)
                .or_else(|| shortcuts::fixed(modifiers, key));
            match other {
                Some(other) => Err(format!("Those keys are for \"{other}\".")),
                None => Ok(chord),
            }
        });
        match chord {
            Ok(chord) => {
                // Orca's Change replaces those keys; Add puts them after the others.
                let mut all = shortcuts::current(chords, command);
                if all
                    .iter()
                    .enumerate()
                    .any(|(index, old)| Some(index) != at && old.same_as(&chord))
                {
                    self.error = Some("This shortcut is already assigned to the command.".into());
                    return;
                }
                match at {
                    Some(at) if at < all.len() => all[at] = chord,
                    _ => all.push(chord),
                }
                self.update_shortcuts(Some((command, Some(&all))));
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// Orca's agents catalog: each installed agent with its switch, Default and Set as default,
    /// and its details: binary path, launch arguments and environment. Refresh looks again.
    fn agent_settings(&mut self, ui: &mut Ui) {
        // Orca's Open agents as.
        group(ui, "New agents", |ui| {
            let surfaces = [
                ("chat", "Chat"),
                ("terminal", "Terminal"),
                ("per-agent", "Choose per agent"),
            ];
            let current: &'static str = surfaces
                .iter()
                .find(|(s, _)| *s == self.settings.agents_open_as)
                .map_or("terminal", |(s, _)| s);
            let about = match current {
                "chat" => {
                    "New agents will launch in chat mode by default. Chat: rich messages, visuals and images."
                }
                "per-agent" => "Each agent opens as its own choice below.",
                _ => "New agents will launch as CLI by default. Terminal: each agent's own CLI.",
            };
            let surface = row(ui, "Open agents as", about, |ui| {
                controls::segmented(ui, current, &surfaces)
            });
            if let Some(surface) = surface {
                self.settings.agents_open_as = surface.to_owned();
            }
        });
        #[cfg(unix)]
        group(ui, "Agent status", |ui| self.agent_hook_settings(ui));
        #[cfg(unix)]
        group(ui, "Folder trust", |ui| {
            crate::agent_hooks::trust::setting(ui, &mut self.settings.agent_workspace_trust);
        });
        // The default to set, or an agent to show or hide.
        let mut default = None;
        let mut shown = None;
        let preferences = &self.agent_preferences;
        let settings = &mut self.settings;
        let detected = format!("{} detected", self.installed_agents.len());
        let beside = |ui: &mut Ui| {
            quiet(ui, &detected);
            ui.button("Refresh")
                .on_hover_text("Re-read your shell PATH and re-detect installed agents")
                .clicked()
        };
        let refresh = group_with(ui, "Installed", beside, |ui| {
            if self.installed_agents.is_empty() {
                quiet(
                    ui,
                    "No agents detected. If one is installed, the probe may have timed out.",
                );
            }
            for agent in &self.installed_agents {
                let id = agent.id;
                let offered = !preferences.disabled_tui_agents.contains(id);
                let leads = preferences.default_tui_agent.as_deref() == Some(id);
                controls::rule(ui);
                ui.horizontal(|ui| {
                    agent_docs::mark(ui, id);
                    ui.label(RichText::new(id).size(14.0))
                        .on_hover_text(agent.executable.display().to_string());
                    if leads {
                        ui.label(RichText::new("Default").size(11.0).weak());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut on = offered;
                        let switch = controls::switch(ui, &mut on, &format!("{id} availability"));
                        if switch.on_hover_text(format!("Offer {id}")).changed() {
                            shown = Some((id, on));
                        }
                        // Orca's Choose per agent, for those the chat runs.
                        if settings.agents_open_as == "per-agent"
                            && crate::chat::provider_of(id).is_some()
                        {
                            let surface = settings
                                .agent_surfaces
                                .entry(id.to_owned())
                                .or_insert_with(|| "terminal".to_owned());
                            ui.selectable_value(surface, "terminal".to_owned(), "Terminal");
                            ui.selectable_value(surface, "chat".to_owned(), "Chat");
                        }
                        let (label, set) = if leads {
                            ("Clear default agent", "auto")
                        } else {
                            ("Set as default", id)
                        };
                        if ui.add_enabled(offered, egui::Button::new(label)).clicked() {
                            default = Some(set);
                        }
                    });
                });
                let header = egui::CollapsingHeader::new(RichText::new("Details").size(12.5));
                controls::section(ui, header, ("agent-details", id), |ui| {
                    install::button(ui, id, true);
                    quiet(
                        ui,
                        "Override the binary path or name, and edit the default launch arguments or environment for this agent.",
                    );
                    let path = settings.agent_paths.entry(id.to_owned()).or_default();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Binary path").size(13.5));
                        named(
                            ui.add(
                                egui::TextEdit::singleline(path)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text(agent.executable.display().to_string())
                                    .desired_width(320.0),
                            ),
                            "Binary path",
                        );
                    });
                    quiet(
                        ui,
                        &format!(
                            "If the {id} CLI is installed outside PATH, enter the full path to its executable on this host."
                        ),
                    );
                    // What the agent is started with every time: a model, a permission mode.
                    // Without a choice an agent starts in Orca's Full access; the field shows it.
                    let mut extra = settings
                        .agent_arguments
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| crate::full_access_arguments(id).to_owned());
                    let changed = ui
                        .horizontal(|ui| {
                            ui.label(RichText::new("Arguments").size(13.5));
                            named(
                                ui.add(
                                    egui::TextEdit::singleline(&mut extra)
                                        .font(egui::TextStyle::Monospace)
                                        .hint_text("arguments")
                                        .desired_width(320.0),
                                ),
                                "Arguments",
                            )
                            .on_hover_text(format!(
                                "Arguments {id} is started with, separated by spaces"
                            ))
                            .changed()
                        })
                        .inner;
                    // An emptied field is a choice too: the agent starts with nothing added.
                    if changed {
                        settings.agent_arguments.insert(id.to_owned(), extra);
                    }
                    // Orca's Environment.
                    ui.label(RichText::new("Environment").size(13.5));
                    let env = settings.agent_env.entry(id.to_owned()).or_default();
                    let mut gone = None;
                    for (index, (name, value)) in env.iter_mut().enumerate() {
                        ui.horizontal_wrapped(|ui| {
                            named(
                                ui.add(
                                    egui::TextEdit::singleline(name)
                                        .font(egui::TextStyle::Monospace)
                                        .hint_text("Environment variable name")
                                        .desired_width(160.0),
                                ),
                                "Environment variable name",
                            );
                            named(
                                ui.add(
                                    egui::TextEdit::singleline(value)
                                        .font(egui::TextStyle::Monospace)
                                        .hint_text("Value")
                                        .desired_width(200.0),
                                ),
                                "Environment variable value",
                            );
                            if ui.button("Remove").clicked() {
                                gone = Some(index);
                            }
                            if !name.is_empty() && !crate::env_name(name) {
                                ui.colored_label(ui.visuals().warn_fg_color, "Not a variable name");
                            }
                        });
                    }
                    if let Some(index) = gone {
                        env.remove(index);
                        crate::focus::fields_changed(ui);
                    }
                    if ui.button("Add variable").clicked() {
                        env.push((String::new(), String::new()));
                    }
                });
            }
        });
        agent_docs::available(ui, &self.installed_agents);
        // Empty entries are no choice: the settings file keeps only what was set.
        settings
            .agent_paths
            .retain(|_, path| !path.trim().is_empty());
        settings.agent_env.retain(|_, env| !env.is_empty());
        if refresh {
            self.find_agents();
        }
        let (enable, disable) = match shown {
            Some((id, true)) => (vec![id.to_owned()], vec![]),
            Some((id, false)) => (vec![], vec![id.to_owned()]),
            None => (vec![], vec![]),
        };
        // Saved only when one changed; the sections below draw either way.
        if default.is_some() || shown.is_some() {
            let known = ruca_terminal::agents::supported;
            match self
                .store
                .update_agent_preferences(default, &enable, &disable, known)
            {
                Ok(saved) => {
                    self.agents = crate::offered(&self.installed_agents, &saved);
                    self.agent_preferences = saved;
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        // Orca's Keep computer awake row, the status bar's coffee cup as a setting.
        if cfg!(target_os = "macos") {
            let modes = [("on", "On"), ("auto", "Agent"), ("off", "Off")];
            let current: &'static str = modes
                .iter()
                .find(|(m, _)| *m == self.settings.keep_awake)
                .map_or("off", |(m, _)| m);
            group(ui, "Keep computer awake", |ui| {
                if let Some(mode) = controls::segmented(ui, current, &modes) {
                    self.settings.keep_awake = mode.to_owned();
                }
                quiet(
                    ui,
                    "Choose On, Agent, or Off. Agent mode prevents idle sleep while agents work, so long runs finish with the lid open. Closing the lid still puts this Mac to sleep.",
                );
                let kept = self.settings.keeps_awake();
                let mut screen = kept && self.settings.keep_screen_on;
                let changed = ui.add_enabled_ui(kept, |ui| {
                    controls::switch_row(ui, &mut screen, crate::status_bar::SCREEN).changed()
                });
                if changed.inner {
                    self.settings.keep_screen_on = screen;
                }
                quiet(
                    ui,
                    "The screen stays on while Ruca keeps this computer awake. When this is off, the screen can turn off and lock.",
                );
            });
        }
        // Orca's Prompt cache timer.
        group(ui, "Prompt cache timer", |ui| {
            quiet(
                ui,
                "Claude caches your conversation to reduce costs. When idle too long the cache expires and the next message resends full context at higher cost. This shows a countdown so you know when to resume.",
            );
            controls::switch_row(ui, &mut self.settings.cache_timer, "Cache timer");
            quiet(
                ui,
                "Show a countdown in the sidebar after a Claude agent becomes idle.",
            );
            if self.settings.cache_timer {
                let durations = [(300_000, "5 minutes"), (3_600_000, "1 hour")];
                let ttl = row(
                    ui,
                    "Timer duration",
                    "Match this to your provider's cache TTL. The default is 5 minutes.",
                    |ui| controls::segmented(ui, self.settings.cache_ttl_ms, &durations),
                );
                if let Some(ttl) = ttl {
                    self.settings.cache_ttl_ms = ttl;
                }
            }
        });
        // Orca's Session Search: the index that searches inside sessions, on this computer.
        self.agent_list.work_on_index(ui.ctx(), &self.sessions);
        let index = &mut self.agent_list.index;
        index.look(ui.ctx(), &self.sessions);
        let mut on = index.on().unwrap_or(false);
        group(ui, "Session Search", |ui| {
            let ready = index.on().is_some() && !index.changing();
            let switch = ui.add_enabled_ui(ready, |ui| {
                controls::switch_row(ui, &mut on, crate::agent_list::INSIDE).changed()
            });
            if switch.inner {
                index.turn(ui.ctx(), &self.sessions, on);
            }
            // Who turned on the search of Ruca's own chats did not agree to a copy of the others.
            let mut outside = index.outside();
            let ready = index.on() == Some(true) && !index.changing();
            let switch = ui.add_enabled_ui(ready, |ui| {
                controls::switch_row(ui, &mut outside, crate::agent_list::OUTSIDE).changed()
            });
            if switch.inner {
                index.turn_outside(ui.ctx(), &self.sessions, outside);
            }
            quiet(
                ui,
                "For example those of Claude or Codex in a terminal, which are otherwise found by their titles only. Ruca then keeps a copy of what you and the agent said there in its data on this computer: the newest sessions, up to 256 MB of text (about twice that on the disk), without tool output and without the credentials it recognizes. Turn this or the search off, or clear the search data, to delete the copy.",
            );
            let state = if index.on().is_none() {
                "Checking…".into()
            } else if index.incomplete() || index.sweeping() {
                format!(
                    "{}. Until that is done, a search can miss messages.",
                    index.state()
                )
            } else {
                format!("{} indexed", index.state())
            };
            quiet(ui, &format!("This computer · {state}"));
            index.problem(ui);
            controls::rule(ui);
            let clear = egui::Button::new("Clear search data");
            if ui.add_enabled(!index.changing(), clear).clicked() {
                self.clearing_search = true;
            }
        });
        if self.clearing_search {
            let answer =
                egui::Modal::new(egui::Id::new("clear-search-data")).show(ui.ctx(), |ui| {
                    ui.label(RichText::new("Clear search data on this computer?").strong());
                    if self.agent_list.index.outside() {
                        ui.set_max_width(360.);
                        ui.label("Ruca deletes its copy of sessions from outside Ruca, and no longer searches inside them until you turn that on again.");
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Clear").clicked() {
                            return Some(true);
                        }
                        ui.button("Cancel").clicked().then_some(false)
                    })
                    .inner
                });
            if answer.inner.is_some() || answer.should_close() {
                self.clearing_search = false;
            }
            if answer.inner == Some(true) {
                self.agent_list.index.clear(ui.ctx(), &self.sessions);
            }
        }
    }

    /// Keeps the themes once they are read, also when another page is open by then.
    pub(crate) fn take_imported_themes(&mut self, ctx: &egui::Context, wait: std::time::Duration) {
        let job = self.importing_themes.as_ref();
        let Some(read) = job.and_then(|job| job.settle(wait)) else {
            return;
        };
        self.importing_themes = None;
        match read {
            Ok(themes) => {
                let count = themes.len();
                let kept = &mut self.settings.custom_terminal_themes;
                for theme in themes {
                    kept.retain(|t| t.name != theme.name);
                    kept.push(theme);
                }
                crate::toast::info(ctx, format!("Imported {count} themes"));
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// Orca's Terminal themes: a palette for a dark and a light app, imports from other
    /// terminals, and colors laid over the palette in use.
    fn terminal_theme_settings(&mut self, ui: &mut Ui) {
        use crate::{
            terminal_import::Source,
            terminal_themes::{BUILT_IN, from_warp_folder},
        };
        self.terminal_import_dialog(ui.ctx());
        let custom: Vec<String> = self
            .settings
            .custom_terminal_themes
            .iter()
            .map(|t| t.name.clone())
            .collect();
        group(ui, "Terminal themes", |ui| {
            for (label, chosen) in [
                ("Dark theme", &mut self.settings.terminal_dark_theme),
                ("Light theme", &mut self.settings.terminal_light_theme),
            ] {
                row(ui, label, "", |ui| {
                    let shown = if chosen.is_empty() {
                        "App colors".to_owned()
                    } else {
                        chosen.clone()
                    };
                    egui::ComboBox::from_id_salt(label)
                        .selected_text(shown)
                        .height(320.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(chosen, String::new(), "App colors");
                            for name in BUILT_IN
                                .iter()
                                .map(|t| t.name)
                                .chain(custom.iter().map(String::as_str))
                            {
                                ui.selectable_value(chosen, name.to_owned(), name);
                            }
                        });
                });
            }
            let about = "Ghostty and Kitty bring their theme, font, cursor and padding, and you see them first. Warp brings its themes.";
            row(ui, "Import settings", about, |ui| {
                for (label, source) in [
                    ("Import from Ghostty", Source::Ghostty),
                    ("Import from Kitty", Source::Kitty),
                ] {
                    let ready = self.terminal_import.idle();
                    if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                        self.terminal_import.start(ui.ctx(), source);
                    }
                }
                let warp = egui::Button::new("Import from Warp");
                if ui
                    .add_enabled(self.importing_themes.is_none(), warp)
                    .clicked()
                {
                    self.importing_themes = Some(Job::start(ui.ctx(), from_warp_folder));
                }
            });
            controls::rule(ui);
            let header = egui::CollapsingHeader::new(RichText::new("Color overrides").size(14.0));
            controls::section(ui, header, "terminal-color-overrides", |ui| {
                let names = [
                    "Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White",
                ];
                let keys: Vec<(String, String)> = [
                    ("background", "Background".to_owned()),
                    ("foreground", "Foreground".to_owned()),
                    ("cursor", "Cursor".to_owned()),
                    ("selection", "Selection".to_owned()),
                ]
                .into_iter()
                .map(|(k, n)| (k.to_owned(), n))
                .chain((0..16).map(|n| {
                    let bright = if n >= 8 { "Bright " } else { "" };
                    (format!("color{n}"), format!("{bright}{}", names[n % 8]))
                }))
                .collect();
                let in_use = self.terminal_palette(ui.ctx());
                let overrides = &mut self.settings.terminal_overrides;
                for (key, name) in keys {
                    let current = match key.as_str() {
                        "background" => in_use.background,
                        "foreground" => in_use.foreground,
                        "cursor" => in_use.cursor,
                        "selection" => in_use.selection,
                        other => in_use.ansi[other[5..].parse::<usize>().unwrap_or(0)],
                    };
                    ui.horizontal(|ui| {
                        let [_, r, g, b] = current.to_be_bytes();
                        let mut rgb = [r, g, b];
                        if ui.color_edit_button_srgb(&mut rgb).changed() {
                            let hex = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
                            overrides.retain(|(k, _)| *k != key);
                            overrides.push((key.clone(), hex));
                        }
                        ui.label(name);
                        if overrides.iter().any(|(k, _)| *k == key)
                            && ui.small_button("Reset").clicked()
                        {
                            overrides.retain(|(k, _)| *k != key);
                        }
                    });
                }
            });
        });
    }

    /// Orca's Add Quick Command and Edit Quick Command dialog.
    pub(crate) fn quick_command_dialog(&mut self, ctx: &egui::Context) {
        let Some((place, command)) = &mut self.quick_edit else {
            return;
        };
        let projects: Vec<(String, String)> = self
            .projects
            .iter()
            .map(|p| (p.path.to_string_lossy().into_owned(), p.name.clone()))
            .collect();
        let mut done = None;
        // Undo stays with the command that is edited.
        let edited = place.and_then(|at| self.settings.quick_commands.get(at));
        let edited = edited.map(|c| (&c.label, &c.text, &c.project));
        let modal = egui::Modal::new(egui::Id::new(("quick-command", edited)))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 460.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                let title = if place.is_some() {
                    "Edit Quick Command"
                } else {
                    "Add Quick Command"
                };
                ui.heading(title);
                controls::dialog_body(ui, 150.0, |ui| {
                    ui.label("Label");
                    named(
                        ui.add(
                            egui::TextEdit::singleline(&mut command.label)
                                .hint_text("Start dev server")
                                .desired_width(f32::INFINITY),
                        ),
                        "Label",
                    );
                    ui.label("Action");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut command.agent, false, "Terminal Command");
                        ui.selectable_value(&mut command.agent, true, "Agent Prompt");
                    });
                    if command.agent {
                        ui.label("Prompt");
                        named(
                            ui.add(
                                egui::TextEdit::multiline(&mut command.text)
                                    .hint_text("Ask the agent to investigate this workspace")
                                    .desired_rows(4)
                                    .desired_width(f32::INFINITY),
                            ),
                            "Prompt",
                        );
                        ui.label(
                            RichText::new("Multi-line prompts are fine — keep them focused.")
                                .size(12.0)
                                .weak(),
                        );
                    } else {
                        ui.label("Command");
                        named(
                            ui.add(
                                egui::TextEdit::singleline(&mut command.text)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text("npm run dev")
                                    .desired_width(f32::INFINITY),
                            ),
                            "Command",
                        );
                    }
                    ui.label("Scope");
                    let shown = command
                        .project
                        .as_ref()
                        .map_or("Global".to_owned(), |path| {
                            let named = projects.iter().find(|(p, _)| p == path);
                            named.map_or("Project not in list".to_owned(), |(_, name)| name.clone())
                        });
                    let chooser = egui::ComboBox::from_id_salt("quick-command-scope")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut command.project, None, "Global");
                            for (path, name) in &projects {
                                ui.selectable_value(&mut command.project, Some(path.clone()), name);
                            }
                        });
                    controls::name(&chooser.response, "Scope");
                    ui.checkbox(&mut command.append_enter, "Append Enter — run immediately");
                    ui.label(
                        RichText::new("Submit immediately instead of only inserting text.")
                            .size(12.0)
                            .weak(),
                    );
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let ready = !command.text.trim().is_empty();
                        if controls::primary_button(ui, ready, "Save").clicked() {
                            done = Some(true);
                        }
                        if controls::ghost_button(ui, true, "Cancel").clicked() {
                            done = Some(false);
                        }
                    });
                });
            });
        if modal.should_close() {
            done.get_or_insert(false);
        }
        match done {
            Some(true) => {
                let (place, command) = self.quick_edit.take().unwrap();
                match place {
                    Some(at) if at < self.settings.quick_commands.len() => {
                        self.settings.quick_commands[at] = command;
                    }
                    _ => self.settings.quick_commands.push(command),
                }
            }
            Some(false) => self.quick_edit = None,
            None => {}
        }
    }

    fn appearance_settings(&mut self, ui: &mut Ui) {
        let packs: Vec<(String, String, bool)> = self
            .appearance
            .iter()
            .flat_map(|a| &a.packs)
            .filter(|(_, data)| data.enabled)
            .flat_map(|(pack, data)| {
                data.themes.iter().map(move |(id, theme)| {
                    (format!("{pack}/{id}"), theme.title.clone(), theme.dark)
                })
            })
            .collect();
        group(ui, "Interface", |ui| {
            // Orca's Theme: which mode shows, and the theme of each.
            let modes = [("system", "System"), ("dark", "Dark"), ("light", "Light")];
            let current: &'static str = modes
                .iter()
                .find(|(mode, _)| *mode == self.settings.appearance)
                .map_or("system", |(mode, _)| mode);
            let mode = row(ui, "Theme", "", |ui| {
                controls::segmented(ui, current, &modes)
            });
            if let Some(mode) = mode {
                self.settings.appearance = mode.to_owned();
            }
            for (dark, label) in [(true, "Dark theme"), (false, "Light theme")] {
                let built_in = if dark { "Dark" } else { "Light" };
                let slot = if dark {
                    &mut self.settings.dark_theme
                } else {
                    &mut self.settings.light_theme
                };
                let shown = match slot.as_str() {
                    "" => built_in,
                    "terminal" => "Match terminal",
                    key => packs
                        .iter()
                        .find(|(k, ..)| k == key)
                        .map_or(built_in, |(_, title, _)| title.as_str()),
                };
                row(ui, label, "App colors for this mode.", |ui| {
                    egui::ComboBox::from_id_salt(label)
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(slot, String::new(), built_in);
                            ui.selectable_value(
                                slot,
                                "terminal".to_owned(),
                                "Match terminal (dynamic)",
                            );
                            let mine: Vec<_> = packs.iter().filter(|(.., d)| *d == dark).collect();
                            if !mine.is_empty() {
                                ui.label(RichText::new("More themes").size(11.0).weak());
                            }
                            for (key, title, _) in mine {
                                ui.selectable_value(slot, key.clone(), title);
                            }
                        });
                });
            }
            // The window's scale, also on Command with plus, minus and zero.
            row(ui, "UI zoom", "", |ui| {
                let zoom = ui.ctx().zoom_factor();
                if ui.button("Zoom out").clicked() {
                    ui.ctx().set_zoom_factor((zoom - 0.1).clamp(0.5, 2.0));
                }
                ui.label(format!("{}%", (zoom * 100.0).round() as u32));
                if ui.button("Zoom in").clicked() {
                    ui.ctx().set_zoom_factor((zoom + 0.1).clamp(0.5, 2.0));
                }
            });
            // Orca's Tab order, for Switch Tab on Ctrl+Tab.
            let orders = [(true, "Most recent"), (false, "Tab strip order")];
            let recent = row(
                ui,
                "Tab order",
                "Cycle through tabs by last use or by position.",
                |ui| controls::segmented(ui, self.settings.tab_order_recent, &orders),
            );
            if let Some(recent) = recent {
                self.settings.tab_order_recent = recent;
            }
            controls::rule(ui);
            let install = ui.button("Install theme pack…");
            if let Some(dir) = crate::picker::folder(&install, "theme-pack", None) {
                match self.store.install_theme_pack(&dir) {
                    // Cleared so the next frame reads the catalog with the new pack.
                    Ok(_) => self.appearance = None,
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
        });
        group(ui, "Chat appearance", |ui| {
            crate::chat::appearance::settings(
                ui,
                &mut self.settings.chat_appearance,
                &mut self.settings.chat_width,
            );
            // Orca's Chat UI › Behavior: the row under the composer.
            controls::switch_row(
                ui,
                &mut self.settings.composer_details,
                "Display folder and branch details",
            );
        });
        group(ui, "Window & sidebar", |ui| {
            let s = &mut self.settings;
            controls::switch_row(ui, &mut s.show_app_name, "Show app name in the title bar");
            controls::switch_row(ui, &mut s.app_rail, "App rail");
            quiet(
                ui,
                "Icon navigation at the window's left edge for workspaces, Tasks and Automations.",
            );
            // Where Tasks and Automations show, in the rail or the sidebar: Orca's Hide from
            // sidebar and the rail's Customize turn these off.
            controls::switch_row(ui, &mut s.rail_tasks, "Show Tasks button");
            controls::switch_row(ui, &mut s.rail_automations, "Show Automations button");
            controls::switch_row(ui, &mut s.rail_skills, "Show Skills button");
            quiet(
                ui,
                "The skills of your agents, and one that tells them about the ruca command.",
            );
            controls::switch_row(ui, &mut s.rail_artifacts, "Show Artifacts button");
            // Orca's View > Status Bar.
            controls::switch_row(ui, &mut s.status_bar, "Status bar");
        });
        // Orca's Sidebar: the cards in detail or compact, and the left sidebar's tint.
        group(ui, "Sidebar", |ui| {
            let layouts = [(false, "Detailed"), (true, "Compact")];
            let compact = row(ui, "Worktree cards", "", |ui| {
                controls::segmented(ui, self.settings.compact_cards, &layouts)
            });
            if let Some(compact) = compact {
                self.settings.compact_cards = compact;
            }
            let multiple = crate::sidebar::project_badges::multiple(
                &self.projects,
                &self.settings.hidden_projects,
            );
            crate::sidebar::display::controls_for_cards(ui, &mut self.settings, multiple, false);
            let modes = [(false, "Default"), (true, "Tinted")];
            let tinted = row(
                ui,
                "Left sidebar appearance",
                "Keep the left sidebar default or tint it. To follow the terminal, pick Match Terminal as the Light or Dark theme.",
                |ui| controls::segmented(ui, self.settings.sidebar_tinted, &modes),
            );
            if let Some(tinted) = tinted {
                self.settings.sidebar_tinted = tinted;
            }
            if self.settings.sidebar_tinted {
                row(
                    ui,
                    "Sidebar tint",
                    "Color added to the sidebar background.",
                    |ui| ui.color_edit_button_srgb(&mut self.settings.sidebar_tint),
                );
                row(
                    ui,
                    "Tint strength",
                    "Adjust the sidebar tint intensity.",
                    |ui| {
                        named(
                            ui.add(
                                egui::Slider::new(
                                    &mut self.settings.sidebar_tint_strength,
                                    0.0..=0.5,
                                )
                                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                            ),
                            "Tint strength",
                        )
                    },
                );
            }
        });
        // Orca's File explorer.
        group(ui, "File explorer", |ui| {
            controls::switch_row(
                ui,
                &mut self.settings.show_git_ignored,
                "Show Git-ignored files",
            );
            quiet(ui, "Files matched by .gitignore.");
            controls::switch_row(
                ui,
                &mut self.settings.follow_symlinks,
                "Follow symlinked directories",
            );
            quiet(
                ui,
                "Open a linked folder in the tree when it leads inside the workspace.",
            );
        });
    }
}

/// Orca's duration on the Stats page: `3d 4h`, `5h 12m` or `7m`.
fn worked_for(ms: u64) -> String {
    let minutes = ms / 60_000;
    let (hours, days) = (minutes / 60, minutes / 1440);
    match () {
        _ if days > 0 => format!("{days}d {}h", hours % 24),
        _ if hours > 0 => format!("{hours}h {}m", minutes % 60),
        _ => format!("{minutes}m"),
    }
}

/// Use the viewer's calendar day, including the offset at the first event.
fn calendar_date(ms: u64, zone: jiff::tz::TimeZone) -> Option<String> {
    let at = jiff::Timestamp::from_millisecond(ms.try_into().ok()?).ok()?;
    Some(at.to_zoned(zone).strftime("%b %-d, %Y").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stats_read_as_orca_s() {
        assert_eq!(worked_for(7 * 60_000), "7m");
        assert_eq!(worked_for((5 * 60 + 12) * 60_000), "5h 12m");
        assert_eq!(worked_for((76 * 60) * 60_000), "3d 4h");
        let utc = |ms| calendar_date(ms, jiff::tz::TimeZone::UTC).unwrap();
        assert_eq!(utc(20_787 * 86_400_000), "Nov 30, 2026");
        assert_eq!(utc(19_782 * 86_400_000), "Feb 29, 2024");
        assert_eq!(utc(0), "Jan 1, 1970");
    }

    #[test]
    fn tracking_since_follows_local_midnight_without_changing_the_machine_timezone() {
        use jiff::tz::{TimeZone, offset};
        let korea = TimeZone::fixed(offset(9));
        let west = TimeZone::fixed(offset(-8));
        let instant = 20_787 * 86_400_000_u64 + 15 * 3_600_000;
        assert_eq!(
            calendar_date(instant - 1, korea.clone()).as_deref(),
            Some("Nov 30, 2026")
        );
        assert_eq!(
            calendar_date(instant, korea).as_deref(),
            Some("Dec 1, 2026")
        );
        assert_eq!(
            calendar_date(instant, west.clone()).as_deref(),
            Some("Nov 30, 2026")
        );
        assert_eq!(calendar_date(0, west).as_deref(), Some("Dec 31, 1969"));
        assert!(calendar_date(u64::MAX, TimeZone::UTC).is_none());
    }

    #[test]
    fn diagnostics_cover_the_machine_and_what_the_workspace_needs() -> std::io::Result<()> {
        // Without a workspace: Git and the GitHub token.
        let profile = tempfile::tempdir()?;
        let store = ruca_workspace::Store::new(profile.path().join("profile"));
        let machine = diagnose(&store, None, None);
        assert_eq!(machine.len(), 2);
        assert!(machine[0].1.starts_with("git "));

        let folder = tempfile::tempdir()?;
        std::fs::write(folder.path().join("Cargo.toml"), "[package]\n")?;
        let checks = diagnose(&store, Some(folder.path()), None);
        let said = |part: &str| checks.iter().any(|(_, message)| message.contains(part));
        assert!(said("(required by Cargo.toml)"), "{checks:?}");
        assert!(said("available on the workspace volume"), "{checks:?}");
        let known = |status: &str| ["pass", "warn", "fail"].contains(&status);
        assert!(checks.iter().all(|(status, _)| known(status)));

        // A workspace that is gone is reported, not hidden.
        let gone = diagnose(&store, Some(&folder.path().join("gone")), None);
        assert!(gone[2].1.starts_with("The workspace could not be checked"));
        Ok(())
    }
}
