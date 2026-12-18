//! The settings tab.

mod integrations;
mod scrollback;
mod visit;
use crate::Desktop;
use crate::controls::{self, RowFill};
use crate::icons::{self, Icon};
use crate::shortcuts::{self, Command};
use crate::theme;
use crate::updates::Updates;
use eframe::egui::{self, Frame, Margin, Rect, RichText, Ui, pos2, vec2};
pub(crate) use integrations::Integrations;
use std::path::Path;
pub(crate) use visit::Visit;

/// One line of the diagnostics: `pass`, `warn` or `fail`, and what was found.
pub(crate) type Check = (String, String);

/// Checks this machine and the open workspace, as `ruca doctor` does.
pub(crate) fn diagnose(workspace: Option<&Path>) -> Vec<Check> {
    use ruca_workspace::diagnostics;
    let search = diagnostics::search_path().unwrap_or_default();
    let line = |status: &str, message: String| (status.to_owned(), message);
    let mut checks = vec![match diagnostics::locate("git", &search) {
        Some(path) => line("pass", format!("git found at {}.", path.display())),
        None => line(
            "fail",
            "git is missing on PATH: repositories cannot be read.".into(),
        ),
    }];
    let token = ["GH_TOKEN", "GITHUB_TOKEN"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    checks.push(if token {
        line("pass", "A GitHub token is set.".into())
    } else {
        line(
            "warn",
            "Neither GH_TOKEN nor GITHUB_TOKEN is set: GitHub allows 60 requests an hour without one."
                .into(),
        )
    });
    let Some(path) = workspace else {
        return checks;
    };
    let report =
        cap_std::fs::Dir::open_ambient_dir(path, cap_std::ambient_authority()).and_then(|dir| {
            diagnostics::inspect(&dir, path, |tool| {
                diagnostics::locate(tool, &search).is_some()
            })
        });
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
    ("AI Capabilities", &[Pane::Agents]),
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
            Self::Plugins => "Add, turn on and remove plugins: background code and app themes.",
        }
    }

    /// The single settings a search lists, by the names they are drawn with: a search result
    /// scrolls to the one drawn with its name.
    fn settings(self) -> &'static [&'static str] {
        match self {
            Self::Integrations => &[
                "Task sources",
                "GitHub",
                "GitLab",
                "Linear",
                "Jira",
                "PR check frequency",
            ],
            Self::General => &[
                "Workspace folder",
                "Open in apps",
                "Confirmations",
                "Check for updates…",
            ],
            Self::Agents => &[
                "Open agents as",
                "Installed",
                "Refresh",
                "Keep computer awake",
                "Cache timer",
                "Search inside sessions",
                "Clear search data",
            ],
            Self::Git => &[
                "Branch prefix",
                "Keep local main up to date",
                "Source Control agent",
                "Action recipes",
                "Default compare base",
                "Source control group order",
            ],
            Self::Terminal => &[
                "Font size",
                "Cursor shape",
                "Copy on select",
                "Blinking cursor",
                "Font family",
                "Font ligatures",
                "Line height",
                "Scrollback rows",
                #[cfg(target_os = "macos")]
                crate::workbench::terminal_app::LABEL,
                "Terminal shell",
                "Shell arguments",
                "Window",
                "Interaction",
                "Allow TUI clipboard writes (OSC 52)",
                "Right-click to paste",
                "Word separators",
                "Option as Alt",
                "Link routing",
                "Terminal URL clicks",
                "Terminal panes",
                "Inactive pane opacity",
                "Terminal themes",
                "Import themes",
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
                "Show tasks button",
                "Show automations button",
                "Show skills button",
                "Show artifacts button",
                "Worktree cards",
                "Left sidebar appearance",
                "Show Git-ignored files",
                "Follow symlinked directories",
                "Theme",
                "Dark theme",
                "Light theme",
                "Show app name in the title bar",
                "App rail",
                "UI zoom",
                "Tab order",
                "Display folder and branch details",
            ],
            Self::Input => &[
                "Preview tabs",
                "Autosave",
                "Autosave delay",
                "Format on save",
                "Insert final newline",
                "End of line",
                "Editor font family",
                "Editor word wrap",
                "Inline git blame",
                "Default diff view",
                "Diff word wrap",
            ],
            Self::Notifications => &[
                "Enable notifications",
                "Low disk space",
                "Agent task complete",
                "Terminal bell",
                "Notify about hidden workspaces",
                "Suppress while focused",
                "Notification sound",
                "Send test notification",
            ],
            Self::Shortcuts => &["Shortcuts in terminal", "Reset shortcuts"],
            Self::Stats => &["Agents spawned", "Time agents worked", "PRs created"],
            Self::Advanced => &["Terminal attention", "Diagnostics"],
            Self::Plugins => &["Plugins", "Add plugin from a folder…", "Installed"],
        }
    }

    fn matches_setting(self, setting: &str, wanted: &str) -> bool {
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

    /// Whether the section's name or the settings it holds mention `wanted`, in lower case.
    fn matches(self, wanted: &str) -> bool {
        let words = match self {
            Self::General => {
                "updates check workspace directory folder per project confirmations open in apps editor"
            }
            Self::Agents => "agent default arguments model claude codex installed",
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
                "editor autosave save wrap lines preview tabs delay format newline end of line eol"
            }
            Self::Notifications => {
                "notify background quiet agent task complete bell test storage disk space"
            }
            Self::Integrations => {
                "task sources github gitlab gh glab linear jira api rate limits budget cli accounts pr check frequency"
            }
            Self::Shortcuts => {
                "keyboard shortcuts keys bindings hotkeys keybinds keybindings keymaps hot keys key bindings key maps"
            }
            Self::Stats => "activity usage agents started time",
            Self::Advanced => "diagnostics doctor git token disk",
            Self::Plugins => "plugin extension worker theme pack install",
        };
        self.title().to_lowercase().contains(wanted)
            || words.contains(wanted)
            || self
                .settings()
                .iter()
                .any(|s| self.matches_setting(s, wanted))
    }

    fn icon(self) -> Icon {
        match self {
            Self::General => Icon::Sliders,
            Self::Agents => Icon::Bot,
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

/// Orca's settings navigation row: a name, what it is set to, and a chevron to its page.
fn nav_row(ui: &mut Ui, title: &str, detail: &str) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 52.0), egui::Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(
            rect.expand2(vec2(8.0, 0.0)),
            6.0,
            theme::mix(p.foreground, 0.05, p.background),
        );
    }
    ui.painter()
        .hline(rect.x_range(), rect.bottom(), p.hairline());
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

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(16.0);
    ui.label(RichText::new(title).size(15.0));
    ui.add_space(2.0);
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
        egui::SidePanel::left("settings-navigation")
            .resizable(false)
            .exact_width(280.0)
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
                    .id_salt(("settings", self.settings_pane, shown_project))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::new()
                            .inner_margin(Margin::symmetric(40, 32))
                            .show(ui, |ui| {
                                controls::column(ui, 720.0, |ui| {
                                    // Orca's section header: the title, its line, and a rule.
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
                                    let heading = RichText::new(title)
                                        .size(24.0)
                                        .strong()
                                        .color(p.foreground);
                                    if self.settings_project.is_none()
                                        && self.settings_pane == Pane::Plugins
                                    {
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
                                    let layer = ui.layer_id();
                                    let start =
                                        ui.ctx().graphics_mut(|g| g.entry(layer).next_idx());
                                    // Landing on a setting paints the whole page once, off-screen
                                    // rows too, to find it; that pass is discarded.
                                    if matches!(self.settings_target, Some((_, None))) {
                                        ui.set_clip_rect(Rect::EVERYTHING);
                                    }
                                    if self.settings_project.is_some() {
                                        self.project_settings(ui);
                                    } else {
                                        self.settings_pane_body(ui);
                                    }
                                    self.highlight_setting(ui, layer, start);
                                });
                            });
                    });
            });
    }

    /// Orca's page of one project's settings: its identity, the branch new worktrees start
    /// from, its formatter, its scripts, its sparse checkout presets, and removing it.
    fn project_settings(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let Some(page) = &mut self.settings_project else {
            return;
        };
        let git = page.project.kind == ruca_workspace::ProjectKind::Git;
        let quiet = |ui: &mut Ui, text: &str| {
            ui.label(RichText::new(text).size(12.5).color(p.muted_foreground));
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
                controls::primary_button(ui, true, "Save").clicked()
            })
            .inner;
        section(ui, "Identity");
        quiet(
            ui,
            "Project-specific display details for the sidebar and tabs.",
        );
        quiet(
            ui,
            &format!("Type: {}", if git { "Git repository" } else { "Folder" }),
        );
        if !git {
            quiet(
                ui,
                "Opened as folder. Git features are unavailable for this workspace.",
            );
        }
        field(ui, "Display name", &mut page.name, "");
        if git {
            let hint = "the repository's default branch";
            field(ui, "Default worktree base", &mut page.base, hint);
            quiet(ui, "New worktrees start from this branch.");
        }
        section(ui, "Formatter command");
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
        }
        if git && let Ok(hooks) = self.store.repo_hooks(&page.project, None) {
            // Orca's scripts, read from the project's orca.yaml; edited there.
            for (title, script) in [
                ("Setup script", &hooks.setup),
                ("Archive script", &hooks.archive),
            ] {
                if let Some(script) = script {
                    section(ui, title);
                    quiet(ui, script.source);
                    egui::ScrollArea::vertical()
                        .id_salt(title)
                        .max_height(120.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&script.content)
                                        .font(theme::mono(12.0))
                                        .weak(),
                                )
                                .wrap(),
                            );
                        });
                }
            }
        }
        // Orca's Worktree shared paths, saved as each is added or removed.
        let mut shared = None;
        if git {
            section(ui, "Worktree shared paths");
            quiet(
                ui,
                "Paths to materialize from the primary checkout into newly created worktrees.",
            );
            if page.shared.is_empty() {
                quiet(ui, "No shared paths configured for this repository.");
            }
            for (index, path) in page.shared.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.monospace(path);
                    let remove = format!("Remove {path}");
                    if controls::small_icon_button(ui, Icon::Close, &remove).clicked() {
                        let mut kept = page.shared.clone();
                        kept.remove(index);
                        shared = Some(kept);
                    }
                });
            }
            ui.horizontal(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut page.adding)
                        .hint_text("Type a path (e.g. .env or node_modules)…")
                        .desired_width(320.0),
                );
                let typed = page.adding.trim();
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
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
        }
        if git {
            section(ui, "Sparse checkout presets");
            quiet(
                ui,
                "Manage saved directory sets for sparse worktree creation.",
            );
            let mut gone = None;
            for (index, (preset, dirs)) in page.presets.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(preset)
                            .hint_text("Preset name")
                            .desired_width(200.0),
                    );
                    if controls::ghost_button(ui, true, "Delete").clicked() {
                        gone = Some(index);
                    }
                });
                ui.add(
                    egui::TextEdit::multiline(dirs)
                        .hint_text("src/app\ndocs")
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
            }
            if let Some(index) = gone {
                page.presets.remove(index);
            }
            if ui.button("New preset").clicked() {
                page.presets.push((String::new(), String::new()));
            }
        }
        section(ui, "Remove project");
        quiet(
            ui,
            "Ruca forgets the project; its files and branches stay on disk.",
        );
        let remove = controls::destructive_button(ui, true, "Remove…").clicked();
        if remove {
            self.prompt = Some(crate::sidebar::Prompt::RemoveProject(page.project.clone()));
        }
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
        if save && let Some(mut page) = self.settings_project.take() {
            let saved = self.save_project(
                &page.project,
                &page.name,
                page.base.trim(),
                &page.formatter,
                &page.presets,
            );
            match saved {
                Ok(()) => {
                    self.error = None;
                    page.project.name = page.name.trim().to_owned();
                }
                Err(e) => self.error = Some(e.to_string()),
            }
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
                                    self.settings_project = None;
                                    self.settings_sub = None;
                                    self.settings_target = None;
                                }
                                ui.add_space(4.0);
                                // Orca's single settings the search finds, under their section.
                                let found = pane.settings().iter().filter(|s| {
                                    !wanted.is_empty() && pane.matches_setting(s, &wanted)
                                });
                                for setting in found {
                                    let (rect, response) =
                                        controls::row(ui, 28.0, false, true, fill, setting);
                                    controls::text(
                                        ui,
                                        pos2(rect.left() + 38.0, rect.center().y),
                                        rect.width() - 46.0,
                                        setting,
                                        theme::sans(12.5),
                                        p.muted_foreground,
                                    );
                                    if response.clicked() {
                                        self.settings_pane = *pane;
                                        self.settings_project = None;
                                        self.settings_sub = None;
                                        self.settings_target = Some(((*setting).to_owned(), None));
                                    }
                                    ui.add_space(2.0);
                                }
                            }
                            shown = true;
                            ui.add_space(16.0);
                        }
                        // Orca's Projects: a page per project.
                        let projects: Vec<_> = self
                            .projects
                            .iter()
                            .filter(|p| {
                                wanted.is_empty() || p.name.to_lowercase().contains(&wanted)
                            })
                            .cloned()
                            .collect();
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
                                self.settings_project = Some(self.project_page(project));
                            }
                            ui.add_space(4.0);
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

    /// Orca's Workspace folder page: where new worktrees go, one shared folder or a folder
    /// inside each project.
    fn workspace_folder(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Workspace directory").size(14.0));
            ui.add(
                egui::TextEdit::singleline(&mut self.settings.workspace_directory)
                    .hint_text("Ruca's data directory")
                    .desired_width(320.0),
            );
            if let Some(folder) =
                crate::picker::folder(&ui.button("Browse"), "workspace-directory", None)
            {
                self.settings.workspace_directory = folder.display().to_string();
            }
        });
        ui.label(
            RichText::new(
                "Root directory where workspace folders are created. Use a relative path (e.g. .ruca/worktrees) for a per-project location, or an absolute path for one shared folder.",
            )
            .size(12.5)
            .weak(),
        );
        let relative = std::path::Path::new(self.settings.workspace_directory.trim()).is_relative()
            && !self.settings.workspace_directory.trim().is_empty();
        ui.add_enabled_ui(!relative, |ui| {
            controls::switch_row(
                ui,
                &mut self.settings.folder_per_project,
                "Folder per project",
            )
            .on_hover_text("Create workspaces inside a repo-named subfolder.");
        });
    }

    fn settings_pane_body(&mut self, ui: &mut Ui) {
        if self.settings_sub == Some(WORKSPACE_FOLDER) {
            return self.workspace_folder(ui);
        }
        match self.settings_pane {
            Pane::General => {
                // Orca's Browser settings: the engine for words typed in the address bar.
                section(ui, "Browser");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Default search engine").size(14.0));
                    let current: &'static str = crate::browser::ENGINES
                        .iter()
                        .find(|(e, _)| *e == self.settings.search_engine)
                        .map_or("google", |(e, _)| e);
                    if let Some(engine) = controls::segmented(ui, current, &crate::browser::ENGINES)
                    {
                        self.settings.search_engine = engine.to_owned();
                    }
                });
                ui.label(
                    RichText::new(
                        "Search engine used when typing non-URL text in the address bar.",
                    )
                    .size(12.5)
                    .weak(),
                );
                section(ui, "Workspaces");
                // Orca's Workspace folder, a page of its own.
                let place = match self.settings.workspace_directory.trim() {
                    "" => "Ruca's data directory".to_owned(),
                    place => place.to_owned(),
                };
                if nav_row(ui, WORKSPACE_FOLDER, &place).clicked() {
                    self.settings_sub = Some(WORKSPACE_FOLDER);
                }
                // Orca's Open in apps: which found editors the menus offer, and custom ones.
                section(ui, "Open in apps");
                for (name, _) in crate::sidebar::editors() {
                    let hidden = &mut self.settings.open_in_hidden;
                    let mut shown = !hidden.iter().any(|h| h == name);
                    if ui.checkbox(&mut shown, *name).changed() {
                        hidden.retain(|h| h != name);
                        if !shown {
                            hidden.push(name.to_string());
                        }
                    }
                }
                let mut removed = None;
                for (at, (name, command)) in self.settings.open_in_apps.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).size(14.0));
                        ui.label(RichText::new(command).font(theme::mono(12.0)).weak());
                        if ui.small_button("Remove app").clicked() {
                            removed = Some(at);
                        }
                    });
                }
                if let Some(at) = removed {
                    self.settings.open_in_apps.remove(at);
                }
                // The new app's fields, kept between frames until it is added.
                let id = egui::Id::new("open-in-new-app");
                let (mut name, mut command): (String, String) =
                    ui.data(|d| d.get_temp(id)).unwrap_or_default();
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut name)
                            .hint_text("App name")
                            .desired_width(140.0),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut command)
                            .hint_text("Terminal command")
                            .desired_width(220.0),
                    );
                    let ready = !name.trim().is_empty() && !command.trim().is_empty();
                    if ui
                        .add_enabled(ready, egui::Button::new("Add app"))
                        .clicked()
                    {
                        let app = (name.trim().to_owned(), command.trim().to_owned());
                        self.settings.open_in_apps.push(app);
                        (name, command) = Default::default();
                    }
                });
                ui.label(
                    RichText::new("The command you would type in Terminal to open this app.")
                        .size(12.5)
                        .weak(),
                );
                ui.data_mut(|d| d.insert_temp(id, (name, command)));
                // Orca's Confirmations: what Don't ask again turned off, to turn back on.
                section(ui, "Confirmations");
                if self.settings.skipped_confirmations.is_empty() {
                    ui.label(
                        RichText::new("Every confirmation is asked.")
                            .size(12.5)
                            .weak(),
                    );
                }
                let mut again = None;
                for (index, key) in self.settings.skipped_confirmations.iter().enumerate() {
                    let name = match key.as_str() {
                        crate::automations::DELETE_KEY => "Delete automation",
                        crate::workbench::CLOSE_PINNED_KEY => "Confirm before closing pinned tabs",
                        crate::sidebar::DELETE_GROUP_KEY => "Delete group",
                        other => other,
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).size(13.5));
                        if ui.button("Ask again").clicked() {
                            again = Some(index);
                        }
                    });
                }
                if let Some(index) = again {
                    self.settings.skipped_confirmations.remove(index);
                }
                if Updates::configured() {
                    section(ui, "Updates");
                    if ui.button("Check for updates…").clicked() {
                        self.updates.open(ui.ctx());
                    }
                }
            }
            Pane::Agents => self.agent_settings(ui),
            Pane::Git => {
                // Orca's Branch prefix: the Git username, one typed, or none.
                let username = self.git_username();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Branch prefix").size(14.0));
                    let mode = &mut self.settings.branch_prefix_mode;
                    ui.selectable_value(mode, "git-username".to_owned(), "Git username");
                    ui.selectable_value(mode, "custom".to_owned(), "Custom");
                    ui.selectable_value(mode, "none".to_owned(), "None");
                });
                let note = match self.settings.branch_prefix_mode.as_str() {
                    "git-username" => match &username {
                        Some(_) => format!("New branches start with {}", self.branch_prefix()),
                        None => "No git username configured".to_owned(),
                    },
                    "none" => "No prefix will be applied".to_owned(),
                    _ => {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.branch_prefix)
                                .hint_text("e.g. feature/")
                                .desired_width(200.0),
                        );
                        "New worktrees' branch names start with it.".to_owned()
                    }
                };
                ui.label(RichText::new(note).size(12.5).weak());
                // Orca's Keep local main up to date, without its fetch of the remote first.
                ui.add_space(8.0);
                controls::switch_row(
                    ui,
                    &mut self.settings.refresh_local_base,
                    "Keep local main up to date",
                );
                ui.label(
                    RichText::new(
                        "When you create a workspace, Ruca safely fast-forwards your matching local branch, such as main or master, to the remote base as last fetched. This keeps commands like git diff main...HEAD from comparing against stale history. Ruca skips the update if that branch is checked out or has local-only commits.",
                    )
                    .size(12.5)
                    .weak(),
                );
                // Orca's Source Control AI: the agent that writes commit messages.
                ui.add_space(8.0);
                let able: Vec<&'static str> = self
                    .agents
                    .iter()
                    .map(|a| a.id)
                    .filter(|id| crate::review::headless_args(id, None).is_some())
                    .collect();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Source Control agent").size(14.0));
                    let chosen = &mut self.settings.source_control_agent;
                    let shown = if chosen.is_empty() {
                        "Use default agent".to_owned()
                    } else {
                        chosen.clone()
                    };
                    egui::ComboBox::from_id_salt("source-control-agent")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(chosen, String::new(), "Use default agent");
                            for id in &able {
                                ui.selectable_value(chosen, (*id).to_owned(), *id);
                            }
                        });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.source_control_model)
                            .hint_text("model")
                            .desired_width(140.0),
                    );
                });
                ui.label(
                    RichText::new(
                        "Writes commit messages from the staged diff. Claude and Codex can.",
                    )
                    .size(12.5)
                    .weak(),
                );
                // Orca's action recipes: what each Source Control AI action tells its agent.
                ui.add_space(8.0);
                egui::CollapsingHeader::new(RichText::new("Action recipes").size(14.0))
                    .id_salt("action-recipes")
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(
                                "Command template for each action. Use {basePrompt} where Ruca's own prompt goes; leave empty for the prompt alone.",
                            )
                            .size(12.5)
                            .weak(),
                        );
                        for (key, title) in crate::recipes::ACTIONS {
                            ui.label(RichText::new(title).size(13.5));
                            let template = self.settings.action_recipes.entry(key.to_owned()).or_default();
                            ui.add(
                                egui::TextEdit::multiline(template)
                                    .hint_text("{basePrompt}")
                                    .desired_rows(2)
                                    .desired_width(f32::INFINITY),
                            );
                        }
                        self.settings.action_recipes.retain(|_, t| !t.trim().is_empty());
                    });
                // Orca's Default compare base and Source control group order.
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Default compare base").size(14.0));
                    let bases = [(false, "Repository default"), (true, "Branch upstream")];
                    if let Some(upstream) =
                        controls::segmented(ui, self.settings.compare_upstream, &bases)
                    {
                        self.settings.compare_upstream = upstream;
                    }
                });
                ui.label(
                    RichText::new(
                        "Choose which base Source Control uses for committed-change comparisons. Branch upstream follows the current branch and falls back to the repository default branch when no upstream exists.",
                    )
                    .size(12.5)
                    .weak(),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Source control group order").size(14.0));
                    let orders = [(false, "Changes first"), (true, "Staged first")];
                    if let Some(staged) =
                        controls::segmented(ui, self.settings.staged_first, &orders)
                    {
                        self.settings.staged_first = staged;
                    }
                });
                ui.label(
                    RichText::new(
                        "Choose whether Staged Changes or Changes appear first in Source Control.",
                    )
                    .size(12.5)
                    .weak(),
                );
            }
            Pane::Terminal => {
                #[cfg(target_os = "macos")]
                crate::workbench::terminal_app::picker(ui, &mut self.settings.terminal_application);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Cursor shape").size(14.0));
                    for (shape, label) in [
                        ("bar", "Bar"),
                        ("block", "Block"),
                        ("underline", "Underline"),
                    ] {
                        ui.selectable_value(
                            &mut self.settings.cursor_shape,
                            shape.to_owned(),
                            label,
                        );
                    }
                });
                controls::switch_row(ui, &mut self.settings.copy_on_select, "Copy on select");
                controls::switch_row(ui, &mut self.settings.cursor_blink, "Blinking cursor");
                // Orca's typography: a font of the system by name, its weight and line height.
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Font family").size(14.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.terminal_font_family)
                            .hint_text("JetBrains Mono (built-in)")
                            .desired_width(200.0),
                    );
                    egui::ComboBox::from_id_salt("terminal-font-weight")
                        .selected_text(self.settings.terminal_font_weight.clone())
                        .show_ui(ui, |ui| {
                            for weight in ["Regular", "Medium", "SemiBold", "Bold"] {
                                ui.selectable_value(
                                    &mut self.settings.terminal_font_weight,
                                    weight.to_owned(),
                                    weight,
                                );
                            }
                        });
                });
                let family = self.settings.terminal_font_family.trim();
                if !family.is_empty() && !crate::theme::terminal_family_found(ui.ctx()) {
                    ui.label(
                        RichText::new(format!(
                            "No {family} {} font file was found; the built-in font is used.",
                            self.settings.terminal_font_weight
                        ))
                        .size(12.5)
                        .weak(),
                    );
                }
                ui.horizontal(|ui| {
                    use crate::terminal::Ligatures;
                    ui.label(RichText::new("Font ligatures").size(14.0));
                    let modes = [
                        (Ligatures::Auto, "Auto"),
                        (Ligatures::On, "On"),
                        (Ligatures::Off, "Off"),
                    ];
                    if let Some(mode) =
                        controls::segmented(ui, self.settings.terminal_ligatures, &modes)
                    {
                        self.settings.terminal_ligatures = mode;
                    }
                });
                ui.label(
                    RichText::new("Auto enables ligatures for known coding fonts.")
                        .size(12.5)
                        .weak(),
                );
                crate::terminal::font_preview(ui);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Line height").size(14.0));
                    ui.add(
                        egui::Slider::new(&mut self.settings.terminal_line_height, 0.8..=2.0)
                            .step_by(0.05),
                    );
                });
                scrollback::setting(ui, &mut self.settings.scrollback_rows);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Font size").size(14.0));
                    ui.add(
                        egui::Slider::new(&mut self.settings.terminal_font_size, 9.0..=24.0)
                            .step_by(1.0),
                    );
                });
                // Orca's Terminal shell: the default one, or a program of the user's.
                section(ui, "Terminal shell");
                let mut custom = !self.settings.terminal_shell.is_empty();
                ui.horizontal(|ui| {
                    if ui.selectable_label(!custom, "Default shell").clicked() {
                        self.settings.terminal_shell.clear();
                        custom = false;
                    }
                    if ui.selectable_label(custom, "Custom shell").clicked() && !custom {
                        self.settings.terminal_shell = "/bin/zsh".to_owned();
                        custom = true;
                    }
                });
                if custom {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.terminal_shell)
                            .hint_text("/bin/zsh")
                            .desired_width(320.0),
                    );
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Shell arguments").size(14.0));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.shell_arguments)
                                .hint_text("-l")
                                .desired_width(200.0),
                        );
                    });
                }
                self.terminal_theme_settings(ui);
                // Orca's Window and Terminal panes.
                section(ui, "Window");
                for (label, value) in [
                    ("Horizontal padding", &mut self.settings.terminal_padding_x),
                    ("Vertical padding", &mut self.settings.terminal_padding_y),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(label).size(14.0));
                        ui.add(egui::Slider::new(value, 0.0..=32.0).step_by(1.0));
                    });
                }
                // Orca's terminal interaction.
                section(ui, "Interaction");
                controls::switch_row(
                    ui,
                    &mut self.settings.osc52_clipboard,
                    "Allow TUI clipboard writes (OSC 52)",
                );
                ui.label(
                    RichText::new(
                        "Let programs in the terminal copy to the system clipboard through OSC 52, including over SSH.",
                    )
                    .size(12.5)
                    .weak(),
                );
                controls::switch_row(
                    ui,
                    &mut self.settings.right_click_paste,
                    "Right-click to paste",
                );
                ui.label(
                    RichText::new(
                        "Right-click pastes the clipboard into the terminal. Use Ctrl+right-click to open the context menu.",
                    )
                    .size(12.5)
                    .weak(),
                );
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Word separators").size(14.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.word_separators)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(200.0),
                    );
                });
                ui.label(
                    RichText::new("Characters that end a word when you double-click to select.")
                        .size(12.5)
                        .weak(),
                );
                if cfg!(target_os = "macos") {
                    controls::switch_row(ui, &mut self.settings.option_as_alt, "Option as Alt");
                    ui.label(
                        RichText::new(
                            "Controls whether the macOS Option key sends Alt/Esc sequences or composes characters.",
                        )
                        .size(12.5)
                        .weak(),
                    );
                }
                // Orca's Link routing and Terminal URL clicks.
                section(ui, "Link routing");
                let mut in_ruca = self.settings.links_in_ruca.unwrap_or(true);
                if ui
                    .checkbox(
                        &mut in_ruca,
                        "Open http(s) links in Ruca's built-in browser",
                    )
                    .changed()
                {
                    self.settings.links_in_ruca = Some(in_ruca);
                }
                section(ui, "Terminal URL clicks");
                let choices = [
                    ("actions", "Actions"),
                    ("open", "Open URL"),
                    ("terminal", "Leave to terminal"),
                ];
                for (label, choice) in [
                    ("Plain click", &mut self.settings.plain_click),
                    ("Middle click", &mut self.settings.middle_click),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(label).size(14.0));
                        for (value, name) in choices {
                            ui.selectable_value(choice, value.to_owned(), name);
                        }
                    });
                }
                ui.label(
                    RichText::new(
                        "Choose whether a click shows actions, opens the URL, or leaves it to the terminal. Cmd/Ctrl-click always opens directly.",
                    )
                    .size(12.5)
                    .weak(),
                );
                section(ui, "Terminal panes");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Inactive pane opacity").size(14.0));
                    ui.add(
                        egui::Slider::new(&mut self.settings.inactive_pane_opacity, 0.0..=1.0)
                            .step_by(0.05),
                    );
                });
                ui.label(RichText::new("Dim unfocused panes.").size(12.5).weak());
            }
            Pane::QuickCommands => {
                ui.label(
                    RichText::new("Saved items appear in the tab bar menu for one-click run.")
                        .size(12.5)
                        .weak(),
                );
                if self.settings.quick_commands.is_empty() {
                    ui.label(RichText::new("No quick commands saved.").size(12.5).weak());
                }
                let (mut edit, mut remove) = (None, None);
                for (index, command) in self.settings.quick_commands.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(command.name()).size(13.5));
                        let action = if command.agent { "Agent" } else { "Terminal" };
                        let scope = command
                            .project
                            .as_deref()
                            .map_or("Global", |path| path.rsplit('/').next().unwrap_or(path));
                        ui.label(
                            RichText::new(format!("{action} · {scope}"))
                                .size(12.0)
                                .weak(),
                        );
                        if ui.small_button("Edit").clicked() {
                            edit = Some(index);
                        }
                        if ui.small_button("Delete").clicked() {
                            remove = Some(index);
                        }
                    });
                }
                if let Some(index) = edit {
                    let command = self.settings.quick_commands[index].clone();
                    self.quick_edit = Some((Some(index), command));
                }
                if let Some(index) = remove {
                    self.settings.quick_commands.remove(index);
                }
                if ui.button("Add Quick Command").clicked() {
                    self.quick_edit = Some((None, crate::state::QuickCommand::default()));
                }
            }
            Pane::Appearance => self.appearance_settings(ui),
            Pane::Input => {
                let quiet = |ui: &mut Ui, text: &str| {
                    ui.label(RichText::new(text).size(12.5).weak());
                };
                section(ui, "Tabs");
                controls::switch_row(ui, &mut self.settings.preview_tabs, "Preview tabs");
                quiet(
                    ui,
                    "Single-clicking a file reuses one preview tab until you edit or pin it.",
                );
                // Orca's Saving.
                section(ui, "Saving");
                controls::switch_row(ui, &mut self.settings.autosave, "Autosave");
                if self.settings.autosave {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Autosave delay").size(14.0));
                        ui.add(
                            egui::Slider::new(&mut self.settings.autosave_delay_ms, 200..=10_000)
                                .suffix(" ms"),
                        );
                    });
                    quiet(
                        ui,
                        "How long Ruca waits after your last edit before saving automatically.",
                    );
                }
                controls::switch_row(ui, &mut self.settings.format_on_save, "Format on save");
                quiet(
                    ui,
                    "Format text before manual saves. Configure a formatter command in Settings > Projects.",
                );
                controls::switch_row(ui, &mut self.settings.final_newline, "Insert final newline");
                quiet(
                    ui,
                    "Add a line break when saving a non-empty code file that does not end with one. Off by default.",
                );
                ui.horizontal(|ui| {
                    ui.label(RichText::new("End of line").size(14.0));
                    for (value, name) in [("auto", "Auto"), ("lf", "LF"), ("crlf", "CRLF")] {
                        ui.selectable_value(
                            &mut self.settings.line_endings,
                            value.to_owned(),
                            name,
                        );
                    }
                });
                quiet(
                    ui,
                    "Line ending files are saved with. Auto keeps each file's own.",
                );
                // Orca's Editor.
                section(ui, "Editor");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Editor font family").size(14.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.editor_font_family)
                            .hint_text("Same as terminal font")
                            .desired_width(220.0),
                    );
                });
                quiet(
                    ui,
                    "Font used by file editors and diff views. Leave empty to follow the terminal font.",
                );
                let family = self.settings.editor_font_family.trim();
                if !family.is_empty() && theme::find_font(family, "Regular").is_none() {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!("No {family} font file was found; the terminal font is used."),
                    );
                }
                controls::switch_row(ui, &mut self.settings.word_wrap, "Editor word wrap");
                quiet(
                    ui,
                    "Wrap long lines in file editors instead of requiring horizontal scrolling.",
                );
                controls::switch_row(ui, &mut self.settings.inline_blame, "Inline git blame");
                quiet(
                    ui,
                    "Show who last changed the cursor line, and when, at the end of the line.",
                );
                // Orca's Diffs.
                section(ui, "Diffs");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Default diff view").size(14.0));
                    let views = [(false, "Inline"), (true, "Side-by-side")];
                    if let Some(split) = controls::segmented(ui, self.settings.split_diff, &views) {
                        self.settings.split_diff = split;
                    }
                });
                quiet(
                    ui,
                    "Preferred presentation format for showing git diffs by default.",
                );
                controls::switch_row(ui, &mut self.settings.diff_word_wrap, "Diff word wrap");
                quiet(
                    ui,
                    "Wrap long lines in diff editors instead of requiring horizontal scrolling.",
                );
            }
            Pane::Notifications => {
                let quiet = |ui: &mut Ui, text: &str| {
                    ui.label(RichText::new(text).size(12.5).weak());
                };
                controls::switch_row(ui, &mut self.settings.notifications, "Enable notifications");
                quiet(ui, "Native system notifications for background events.");
                ui.add_enabled_ui(self.settings.notifications, |ui| {
                    let s = &mut self.settings;
                    for (on, title, about) in [
                        (
                            &mut s.notify_complete,
                            "Agent task complete",
                            "A coding agent finishes and becomes idle.",
                        ),
                        (
                            &mut s.notify_bell,
                            "Terminal bell",
                            "A background terminal emits a bell character.",
                        ),
                        (
                            &mut s.notify_hidden,
                            "Notify about hidden workspaces",
                            "Workspaces of projects hidden from the sidebar.",
                        ),
                        (
                            &mut s.notify_suppress_focused,
                            "Suppress while focused",
                            "Skip notifications when the triggering worktree is already visible.",
                        ),
                    ] {
                        controls::switch_row(ui, on, title);
                        quiet(ui, about);
                    }
                    // Orca's Notification sound.
                    section(ui, "Notification sound");
                    quiet(
                        ui,
                        "Choose the alert Ruca plays when a desktop notification is delivered.",
                    );
                    let sound = &mut self.settings.notify_sound;
                    let shown = match sound.as_str() {
                        "system" => "System Default".to_owned(),
                        "none" => "Silent".to_owned(),
                        file => format!(
                            "Custom: {}",
                            std::path::Path::new(file)
                                .file_name()
                                .map_or_else(|| file.into(), |n| n.to_string_lossy())
                        ),
                    };
                    let mut choose_file = false;
                    egui::ComboBox::from_id_salt("notification-sound")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(sound, "system".to_owned(), "System Default");
                            ui.selectable_value(sound, "none".to_owned(), "Silent");
                            choose_file =
                                ui.selectable_label(false, "Choose custom file").clicked();
                        });
                    if let Some(file) = crate::picker::file(
                        ui.ctx(),
                        "notification-sound",
                        choose_file,
                        Some(("Sound", &["aiff", "aif", "wav", "mp3", "m4a", "caf"])),
                    ) {
                        *sound = file.display().to_string();
                    }
                    if !matches!(sound.as_str(), "system" | "none") {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Notification sound volume").size(14.0));
                            ui.add(
                                egui::Slider::new(&mut self.settings.notify_volume, 0..=100)
                                    .suffix("%"),
                            );
                        });
                    }
                });
                ui.add_space(8.0);
                if ui.button("Send test notification").clicked() {
                    let s = &self.settings;
                    crate::notify::send(
                        "Ruca",
                        "Notifications are on.",
                        &s.notify_sound,
                        s.notify_volume,
                    );
                }
                ui.separator();
                controls::switch_row(ui, &mut self.settings.disk_space_notices, "Low disk space");
                quiet(
                    ui,
                    "Show an in-app warning when a local workspace disk has less than 10 GiB or 5% available, whichever is smaller.",
                );
            }
            Pane::Shortcuts => {
                let quiet = |ui: &mut Ui, text: &str| {
                    ui.label(RichText::new(text).size(12.5).weak());
                };
                // Orca's Shortcuts in terminal.
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Shortcuts in terminal").size(14.0));
                    let policies = [(false, "Ruca first"), (true, "Terminal first")];
                    if let Some(first) =
                        controls::segmented(ui, self.settings.terminal_first, &policies)
                    {
                        self.settings.terminal_first = first;
                    }
                });
                quiet(
                    ui,
                    "Choose whether Ruca or the focused terminal wins when shortcuts overlap.",
                );
                // Orca's Find shortcuts and its status filters.
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.shortcut_search)
                            .hint_text("Search command or keys")
                            .desired_width(240.0),
                    );
                    if !self.shortcut_search.is_empty()
                        && controls::small_icon_button(ui, Icon::Close, "Clear shortcut search")
                            .clicked()
                    {
                        self.shortcut_search.clear();
                    }
                    for (filter, name) in [
                        ("all", "All"),
                        ("modified", "Modified"),
                        ("unassigned", "Unassigned"),
                        ("conflicts", "Conflicts"),
                    ] {
                        ui.selectable_value(&mut self.shortcut_filter, filter, name);
                    }
                });
                self.rebind(ui);
                // Orca's Mission Control check, read off the UI thread when the page opens
                // and when the window comes back from System Settings.
                if let Some(read) = self.mission_control_read.as_ref().and_then(|j| j.poll()) {
                    self.mission_control = Some(read.unwrap_or_default());
                    self.mission_control_read = None;
                }
                let back = ui.input(|i| i.events.contains(&egui::Event::WindowFocused(true)));
                if self.mission_control_read.is_none() && (self.mission_control.is_none() || back) {
                    let read = crate::job::Job::start(ui.ctx(), shortcuts::read_mission_control);
                    self.mission_control_read = Some(read);
                }
                let system = self.mission_control.as_deref().unwrap_or_default();
                let chords = &self.settings.shortcuts;
                let wanted = self.shortcut_search.trim().to_lowercase();
                let rows: Vec<_> = shortcuts::listed(chords)
                    .into_iter()
                    .filter(|(command, keys)| {
                        let said = keys
                            .iter()
                            .map(|k| shortcuts::said(ui.ctx(), k).to_lowercase());
                        let found = wanted.is_empty()
                            || command.title().to_lowercase().contains(&wanted)
                            || (*command == Command::ToggleChangesView
                                && ["editor", "diff", "diff viewer", "uncommitted"]
                                    .iter()
                                    .any(|word| word.contains(&wanted)))
                            || said.into_iter().any(|k| k.contains(&wanted));
                        // Orca lists the board's toggle only where there is a board.
                        let offered =
                            *command != Command::ToggleBoard || self.settings.workspace_board;
                        found
                            && offered
                            && match self.shortcut_filter {
                                "modified" => shortcuts::modified(chords, *command),
                                "unassigned" => keys.is_empty(),
                                "conflicts" => {
                                    shortcuts::conflicts(chords, *command)
                                        || shortcuts::blocked(chords, *command, system)
                                }
                                _ => true,
                            }
                    })
                    .collect();
                if rows.is_empty() {
                    quiet(ui, "No shortcuts match those filters.");
                }
                let mut change = None;
                for group in [
                    "Global",
                    "Tabs",
                    "Tab Navigation",
                    "Terminal Panes",
                    "Editors",
                ] {
                    let mine: Vec<_> = rows.iter().filter(|(c, _)| c.group() == group).collect();
                    if mine.is_empty() {
                        continue;
                    }
                    section(ui, group);
                    for (command, keys) in mine {
                        let blocked =
                            shortcuts::blocked(&self.settings.shortcuts, *command, system);
                        if let Some(asked) = self.shortcut_row(ui, *command, keys, blocked) {
                            change = Some(asked);
                        }
                    }
                }
                if let Some(change) = change {
                    self.change_shortcut(change);
                }
                section(ui, "Bound where they apply");
                egui::Grid::new("fixed-shortcuts")
                    .num_columns(2)
                    .spacing([32.0, 6.0])
                    .show(ui, |ui| {
                        // Bound where they apply, so a terminal keeps the same keys.
                        for (title, keys) in [
                            ("Save file", (egui::Modifiers::COMMAND, egui::Key::S)),
                            (
                                "Preview Markdown",
                                (
                                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                                    egui::Key::V,
                                ),
                            ),
                            (
                                "Send chat message",
                                (egui::Modifiers::COMMAND, egui::Key::Enter),
                            ),
                            (
                                "Next change in a diff",
                                (egui::Modifiers::NONE, egui::Key::F7),
                            ),
                            (
                                "Previous change in a diff",
                                (egui::Modifiers::SHIFT, egui::Key::F7),
                            ),
                        ] {
                            ui.label(RichText::new(title).size(13.5));
                            let keys = egui::KeyboardShortcut::new(keys.0, keys.1);
                            ui.label(
                                RichText::new(ui.ctx().format_shortcut(&keys))
                                    .monospace()
                                    .weak(),
                            );
                            ui.end_row();
                        }
                    });
                if !self.settings.shortcuts.is_empty() && ui.button("Reset shortcuts").clicked() {
                    self.settings.shortcuts.clear();
                }
            }
            Pane::Stats => {
                // Read now and then: the page is redrawn far more often than this
                // changes.
                let fresh = |(at, _): &(std::time::Instant, _)| at.elapsed().as_secs() < 5;
                if !self.stats.as_ref().is_some_and(fresh) {
                    let read = ruca_workspace::activity_stats::summary(self.store.profile_dir());
                    self.stats = Some((std::time::Instant::now(), read.unwrap_or_default()));
                }
                if let Some((_, stats)) = &self.stats {
                    let rows = [
                        ("Agents spawned", stats.total_agents_spawned.to_string()),
                        ("Time agents worked", worked_for(stats.total_agent_time_ms)),
                        ("PRs created", stats.total_prs_created.to_string()),
                    ];
                    if let Some(first) = stats.first_event_at.filter(|at| *at > 0)
                        && let Some(since) = calendar_date(first, jiff::tz::TimeZone::system())
                    {
                        ui.label(
                            RichText::new(format!("Tracking since {since}"))
                                .size(12.5)
                                .weak(),
                        );
                    }
                    egui::Grid::new("activity")
                        .num_columns(2)
                        .spacing([32.0, 6.0])
                        .show(ui, |ui| {
                            for (title, value) in rows {
                                ui.label(RichText::new(title).size(13.5));
                                ui.label(RichText::new(value).monospace().weak());
                                ui.end_row();
                            }
                        });
                }
            }
            Pane::Integrations => self.integration_settings(ui),
            Pane::Plugins => self.plugins_settings(ui),
            Pane::Advanced => {
                // Orca's Experimental: Terminal attention.
                section(ui, "Experimental");
                controls::switch_row(
                    ui,
                    &mut self.settings.terminal_attention,
                    "Terminal attention",
                );
                ui.label(
                    RichText::new(
                        "Keeps a pane-level highlight visible after terminal bell or agent-completion events until you interact with that pane. Experimental while we tune the signal.",
                    )
                    .size(12.5)
                    .weak(),
                );
                section(ui, "Diagnostics");
                // The same now-and-then reading, and again for another workspace.
                let read = |(at, path, _): &(std::time::Instant, Option<_>, _)| {
                    at.elapsed().as_secs() < 5 && *path == self.workspace
                };
                if !self.diagnostics.as_ref().is_some_and(read) {
                    let checks = diagnose(self.workspace.as_deref());
                    let now = std::time::Instant::now();
                    self.diagnostics = Some((now, self.workspace.clone(), checks));
                }
                let p = theme::palette(ui.ctx());
                for (status, message) in self.diagnostics.iter().flat_map(|d| &d.2) {
                    let (mark, color) = match status.as_str() {
                        "pass" => ("OK", p.git_added),
                        "fail" => ("Failed", p.destructive),
                        _ => ("Check", p.status_warning),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(mark).size(12.5).color(color));
                        ui.label(RichText::new(message).size(13.5));
                    });
                }
            }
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
        let modified = shortcuts::modified(chords, command);
        let mut change = None;
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).size(13.5));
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
            if modified && controls::ghost_button(ui, true, "Reset to default").clicked() {
                change = Some(ShortcutChange::Reset(command));
            }
            if !keys.is_empty() && controls::ghost_button(ui, true, "Disable shortcut").clicked() {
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
                chords.insert(shortcuts::name(command), shortcuts::Bound::Many(kept));
            }
            ShortcutChange::Reset(command) => drop(chords.remove(&shortcuts::name(command))),
            ShortcutChange::Disable(command) => {
                chords.insert(shortcuts::name(command), shortcuts::Bound::Many(vec![]));
            }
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
        let chord =
            chord.and_then(
                |chord| match shortcuts::taken(chords, modifiers, key, command) {
                    Some(other) => Err(format!("Those keys are for \"{}\".", other.title())),
                    None => Ok(chord),
                },
            );
        match chord {
            Ok(chord) => {
                // Orca's Change replaces those keys; Add puts them after the others.
                let mut all = shortcuts::current(chords, command);
                match at {
                    Some(at) if at < all.len() => all[at] = chord,
                    _ => all.push(chord),
                }
                chords.insert(shortcuts::name(command), shortcuts::Bound::Many(all));
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// Orca's agents catalog: each installed agent with its switch, Default and Set as default,
    /// and its details: binary path, launch arguments and environment. Refresh looks again.
    fn agent_settings(&mut self, ui: &mut Ui) {
        let quiet = |ui: &mut Ui, text: &str| {
            ui.label(RichText::new(text).size(12.5).weak());
        };
        // Orca's Open agents as.
        ui.horizontal(|ui| {
            ui.label(RichText::new("Open agents as").size(14.0));
            let surfaces = [
                ("chat", "Chat"),
                ("terminal", "Terminal"),
                ("per-agent", "Choose per agent"),
            ];
            let current: &'static str = surfaces
                .iter()
                .find(|(s, _)| *s == self.settings.agents_open_as)
                .map_or("terminal", |(s, _)| s);
            if let Some(surface) = controls::segmented(ui, current, &surfaces) {
                self.settings.agents_open_as = surface.to_owned();
            }
        });
        quiet(
            ui,
            match self.settings.agents_open_as.as_str() {
                "chat" => {
                    "New agents will launch in chat mode by default. Chat: rich messages, visuals and images."
                }
                "per-agent" => "Each agent opens as its own choice below.",
                _ => "New agents will launch as CLI by default. Terminal: each agent's own CLI.",
            },
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Installed").size(15.0));
            ui.label(
                RichText::new(format!("{} detected", self.installed_agents.len()))
                    .size(12.0)
                    .weak(),
            );
            if ui
                .button("Refresh")
                .on_hover_text("Re-read your shell PATH and re-detect installed agents")
                .clicked()
            {
                self.installed_agents = ruca_terminal::agents::installed();
                self.agents = crate::offered(&self.installed_agents, &self.agent_preferences);
            }
        });
        if self.installed_agents.is_empty() {
            quiet(
                ui,
                "No agents detected. If one is installed, the probe may have timed out.",
            );
        }
        // The default to set, or an agent to show or hide.
        let mut default = None;
        let mut shown = None;
        let preferences = &self.agent_preferences;
        let settings = &mut self.settings;
        for agent in &self.installed_agents {
            let id = agent.id;
            let offered = !preferences.disabled_tui_agents.contains(id);
            let leads = preferences.default_tui_agent.as_deref() == Some(id);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(id).size(14.0).strong())
                    .on_hover_text(agent.executable.display().to_string());
                if leads {
                    ui.label(RichText::new("Default").size(11.0).weak());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut on = offered;
                    let switch = ui.add(egui::Checkbox::without_text(&mut on));
                    let name = format!("{id} availability");
                    switch.widget_info(|| {
                        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, &name)
                    });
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
            egui::CollapsingHeader::new(RichText::new("Details").size(12.5))
                .id_salt(("agent-details", id))
                .show(ui, |ui| {
                    quiet(
                        ui,
                        "Override the binary path or name, and edit the default launch arguments or environment for this agent.",
                    );
                    let path = settings.agent_paths.entry(id.to_owned()).or_default();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Binary path").size(13.5));
                        ui.add(
                            egui::TextEdit::singleline(path)
                                .font(egui::TextStyle::Monospace)
                                .hint_text(agent.executable.display().to_string())
                                .desired_width(320.0),
                        );
                    });
                    quiet(
                        ui,
                        &format!("If the {id} CLI is installed outside PATH, enter the full path to its executable on this host."),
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
                            ui.add(
                                egui::TextEdit::singleline(&mut extra)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text("arguments")
                                    .desired_width(320.0),
                            )
                            .on_hover_text(format!("Arguments {id} is started with, separated by spaces"))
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
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(name)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text("Environment variable name")
                                    .desired_width(160.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(value)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text("Value")
                                    .desired_width(200.0),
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
                    }
                    if ui.button("Add variable").clicked() {
                        env.push((String::new(), String::new()));
                    }
                });
        }
        // Empty entries are no choice: the settings file keeps only what was set.
        settings
            .agent_paths
            .retain(|_, path| !path.trim().is_empty());
        settings.agent_env.retain(|_, env| !env.is_empty());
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
            section(ui, "Keep computer awake");
            let modes = [("on", "On"), ("auto", "Agent"), ("off", "Off")];
            let current: &'static str = modes
                .iter()
                .find(|(m, _)| *m == self.settings.keep_awake)
                .map_or("off", |(m, _)| m);
            if let Some(mode) = controls::segmented(ui, current, &modes) {
                self.settings.keep_awake = mode.to_owned();
            }
            quiet(
                ui,
                "Choose On, Agent, or Off. Agent mode prevents idle sleep while agents work, so long runs finish with the lid open. Closing the lid still puts this Mac to sleep.",
            );
        }
        // Orca's Prompt cache timer.
        section(ui, "Prompt cache timer");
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
            ui.horizontal(|ui| {
                ui.label(RichText::new("Timer duration").size(14.0));
                let durations = [(300_000, "5 minutes"), (3_600_000, "1 hour")];
                if let Some(ttl) = controls::segmented(ui, self.settings.cache_ttl_ms, &durations) {
                    self.settings.cache_ttl_ms = ttl;
                }
            });
            quiet(
                ui,
                "Match this to your provider's cache TTL. The default is 5 minutes.",
            );
        }
        // Orca's Session Search: the index that searches inside sessions, on this computer.
        section(ui, "Session Search");
        if self.agent_list.search.is_none() {
            let status = self.sessions.chats().and_then(|c| c.vault_search_status());
            self.agent_list.search = status.ok().map(|s| {
                (
                    s["enabled"].as_bool().unwrap_or(false),
                    s["messagesIndexed"].as_u64().unwrap_or(0),
                )
            });
        }
        let (mut on, messages) = self.agent_list.search.unwrap_or((false, 0));
        if controls::switch_row(ui, &mut on, "Search inside sessions").changed() {
            match self
                .sessions
                .chats()
                .and_then(|c| c.configure_vault_search(on))
            {
                Ok(_) => self.agent_list.again(),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        quiet(ui, &format!("This computer · {messages} msgs indexed"));
        if ui.button("Clear search data").clicked() {
            self.clearing_search = true;
        }
        if self.clearing_search {
            let answer =
                egui::Modal::new(egui::Id::new("clear-search-data")).show(ui.ctx(), |ui| {
                    ui.label(RichText::new("Clear search data on this computer?").strong());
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
                match self.sessions.chats().and_then(|c| c.clear_search_index()) {
                    Ok(()) => {
                        self.agent_list.again();
                        crate::toast::info(ui.ctx(), "Search data cleared.");
                    }
                    Err(_) => {
                        self.error = Some("Could not clear search data. Try again.".to_owned())
                    }
                }
            }
        }
    }

    /// Orca's Terminal themes: a palette for a dark and a light app, imports from other
    /// terminals, and colors laid over the palette in use.
    fn terminal_theme_settings(&mut self, ui: &mut Ui) {
        use crate::terminal_themes::{self, BUILT_IN};
        section(ui, "Terminal themes");
        let custom: Vec<String> = self
            .settings
            .custom_terminal_themes
            .iter()
            .map(|t| t.name.clone())
            .collect();
        for (label, chosen) in [
            ("Dark theme", &mut self.settings.terminal_dark_theme),
            ("Light theme", &mut self.settings.terminal_light_theme),
        ] {
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).size(14.0));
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
        ui.horizontal(|ui| {
            ui.label(RichText::new("Import themes").size(14.0));
            for (label, source) in [
                ("Import from Ghostty", "ghostty"),
                ("Import from Kitty", "kitty"),
                ("Import from Warp", "warp"),
            ] {
                if ui.button(label).clicked() {
                    match terminal_themes::import(source) {
                        Ok(themes) => {
                            let count = themes.len();
                            let kept = &mut self.settings.custom_terminal_themes;
                            for theme in themes {
                                kept.retain(|t| t.name != theme.name);
                                kept.push(theme);
                            }
                            crate::toast::info(ui.ctx(), format!("Imported {count} themes"));
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
            }
        });
        egui::CollapsingHeader::new("Color overrides")
            .id_salt("terminal-color-overrides")
            .show(ui, |ui| {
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
        let modal = egui::Modal::new("quick-command".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                let title = if place.is_some() {
                    "Edit Quick Command"
                } else {
                    "Add Quick Command"
                };
                ui.heading(title);
                ui.label("Label");
                ui.add(
                    egui::TextEdit::singleline(&mut command.label)
                        .hint_text("Start dev server")
                        .desired_width(f32::INFINITY),
                );
                ui.label("Action");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut command.agent, false, "Terminal Command");
                    ui.selectable_value(&mut command.agent, true, "Agent Prompt");
                });
                if command.agent {
                    ui.label("Prompt");
                    ui.add(
                        egui::TextEdit::multiline(&mut command.text)
                            .hint_text("Ask the agent to investigate this workspace")
                            .desired_rows(4)
                            .desired_width(f32::INFINITY),
                    );
                    ui.label(
                        RichText::new("Multi-line prompts are fine — keep them focused.")
                            .size(12.0)
                            .weak(),
                    );
                } else {
                    ui.label("Command");
                    ui.add(
                        egui::TextEdit::singleline(&mut command.text)
                            .font(egui::TextStyle::Monospace)
                            .hint_text("npm run dev")
                            .desired_width(f32::INFINITY),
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
                egui::ComboBox::from_id_salt("quick-command-scope")
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut command.project, None, "Global");
                        for (path, name) in &projects {
                            ui.selectable_value(&mut command.project, Some(path.clone()), name);
                        }
                    });
                ui.checkbox(&mut command.append_enter, "Append Enter — run immediately");
                ui.label(
                    RichText::new("Submit immediately instead of only inserting text.")
                        .size(12.0)
                        .weak(),
                );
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
        // Orca's Theme: which mode shows, and the theme of each.
        ui.horizontal(|ui| {
            ui.label(RichText::new("Theme").size(14.0));
            let modes = [("system", "System"), ("dark", "Dark"), ("light", "Light")];
            let current: &'static str = modes
                .iter()
                .find(|(mode, _)| *mode == self.settings.appearance)
                .map_or("system", |(mode, _)| mode);
            if let Some(mode) = controls::segmented(ui, current, &modes) {
                self.settings.appearance = mode.to_owned();
            }
        });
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
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).size(14.0));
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
        controls::switch_row(
            ui,
            &mut self.settings.show_app_name,
            "Show app name in the title bar",
        );
        controls::switch_row(ui, &mut self.settings.app_rail, "App rail").on_hover_text(
            "Icon navigation at the window's left edge for workspaces, Tasks and Automations.",
        );
        // Where Tasks and Automations show, in the rail or the sidebar: Orca's Hide from
        // sidebar and the rail's Customize turn these off.
        controls::switch_row(ui, &mut self.settings.rail_tasks, "Show tasks button");
        controls::switch_row(
            ui,
            &mut self.settings.rail_automations,
            "Show automations button",
        );
        controls::switch_row(ui, &mut self.settings.rail_skills, "Show skills button");
        controls::switch_row(
            ui,
            &mut self.settings.rail_artifacts,
            "Show artifacts button",
        );
        // Orca's View > Status Bar.
        controls::switch_row(ui, &mut self.settings.status_bar, "Status bar");
        section(ui, "Chat appearance");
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
        // Orca's Sidebar: the cards in detail or compact, and the left sidebar's tint.
        section(ui, "Sidebar");
        ui.horizontal(|ui| {
            ui.label(RichText::new("Worktree cards").size(14.0));
            let layouts = [(false, "Detailed"), (true, "Compact")];
            if let Some(compact) = controls::segmented(ui, self.settings.compact_cards, &layouts) {
                self.settings.compact_cards = compact;
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Left sidebar appearance").size(14.0));
            let modes = [(false, "Default"), (true, "Tinted")];
            if let Some(tinted) = controls::segmented(ui, self.settings.sidebar_tinted, &modes) {
                self.settings.sidebar_tinted = tinted;
            }
        });
        ui.label(
            RichText::new(
                "Keep the left sidebar default or tint it. To follow the terminal, pick Match Terminal as the Light or Dark theme.",
            )
            .size(12.5)
            .weak(),
        );
        if self.settings.sidebar_tinted {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Sidebar tint").size(14.0));
                ui.color_edit_button_srgb(&mut self.settings.sidebar_tint);
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Tint strength").size(14.0));
                ui.add(
                    egui::Slider::new(&mut self.settings.sidebar_tint_strength, 0.0..=0.5)
                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                );
            });
        }
        // Orca's File explorer.
        section(ui, "File explorer");
        controls::switch_row(
            ui,
            &mut self.settings.show_git_ignored,
            "Show Git-ignored files",
        );
        ui.label(
            RichText::new("Files matched by .gitignore.")
                .size(12.5)
                .weak(),
        );
        controls::switch_row(
            ui,
            &mut self.settings.follow_symlinks,
            "Follow symlinked directories",
        );
        ui.label(
            RichText::new("Open a linked folder in the tree when it leads inside the workspace.")
                .size(12.5)
                .weak(),
        );
        // Orca's UI zoom, the window's scale, also on Command with plus, minus and zero.
        ui.horizontal(|ui| {
            ui.label(RichText::new("UI zoom").size(14.0));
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
        ui.horizontal(|ui| {
            ui.label(RichText::new("Tab order").size(14.0));
            let orders = [(true, "Most recent"), (false, "Tab strip order")];
            if let Some(recent) = controls::segmented(ui, self.settings.tab_order_recent, &orders) {
                self.settings.tab_order_recent = recent;
            }
        });
        ui.label(RichText::new("Recent or tab strip.").size(12.5).weak());
        ui.add_space(6.0);
        if let Some(dir) =
            crate::picker::folder(&ui.button("Install theme pack…"), "theme-pack", None)
        {
            match self.store.install_theme_pack(&dir) {
                // Cleared so the next frame reads the catalog with the new pack.
                Ok(_) => self.appearance = None,
                Err(e) => self.error = Some(e.to_string()),
            }
        }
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
        let machine = diagnose(None);
        assert_eq!(machine.len(), 2);
        assert!(machine[0].1.starts_with("git "));

        let folder = tempfile::tempdir()?;
        std::fs::write(folder.path().join("Cargo.toml"), "[package]\n")?;
        let checks = diagnose(Some(folder.path()));
        let said = |part: &str| checks.iter().any(|(_, message)| message.contains(part));
        assert!(said("(required by Cargo.toml)"), "{checks:?}");
        assert!(said("available on the workspace volume"), "{checks:?}");
        let known = |status: &str| ["pass", "warn", "fail"].contains(&status);
        assert!(checks.iter().all(|(status, _)| known(status)));

        // A workspace that is gone is reported, not hidden.
        let gone = diagnose(Some(&folder.path().join("gone")));
        assert!(gone[2].1.starts_with("The workspace could not be checked"));
        Ok(())
    }
}
