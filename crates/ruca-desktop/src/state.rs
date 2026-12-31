//! What the window remembers between runs, kept in the profile as `desktop.json`.

use crate::split::{Ratio, Split};
use eframe::egui;
use ruca_sessions::Uuid;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use std::io;
use std::path::Path;

mod saving;
pub(crate) use saving::reconnect_layout;
pub(crate) mod workspaces;
pub(crate) use saving::{Repair, WindowWrites};

const FILE: &str = "desktop.json";

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub sidebar_hidden: bool,
    pub right_sidebar_hidden: bool,
    /// The bots beside whose chats the user closed the right sidebar.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub bot_panels_closed: BTreeSet<Uuid>,
    /// The browser tab's address, brought back on the next launch.
    #[serde(default)]
    pub browser_url: Option<String>,
    /// The right sidebar shows source control instead of the explorer.
    pub source_control: bool,
    pub sidebar_width: Option<f32>,
    pub right_sidebar_width: Option<f32>,
    /// The whole window's scale, as set with the zoom shortcuts.
    pub zoom: Option<f32>,
    /// Orca's window state: where the window was and how big, and whether it was maximized or
    /// full screen.
    pub window: WindowState,
    /// Orca's active view: the page the window showed, opened again at launch.
    #[serde(deserialize_with = "known_page")]
    pub page: crate::Page,
    /// The last GitHub list chosen in Tasks. Its rows and page stay in memory only.
    pub task_view: crate::issues::View,
    pub task_queries: crate::issues::search::Queries,
    /// The projects whose GitHub lists Tasks combines, by path.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub task_projects: Vec<String>,
    /// The widths and hidden columns in the tables of GitHub projects.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub task_columns: crate::issues::projects::grid::Layouts,
    pub task_source: crate::issues::Source,
    /// Projects folded in the sidebar.
    pub collapsed: Vec<String>,
    pub settings: Settings,
    /// Tab strips by workspace path.
    // shortcut: strips of removed workspaces stay in the file, prune once every project's worktrees are loaded.
    pub workspaces: BTreeMap<String, SavedTabs>,
    /// Resolved ownership of cross-directory panes in older layouts.
    /// A closed pane must not return in a workspace we have not opened yet.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub legacy_pane_owners: BTreeMap<Uuid, String>,
    /// The names the user gave terminal panes, by session.
    pub pane_names: BTreeMap<Uuid, String>,
    /// The last turn the user read in each open chat; none in one marked unread.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub chats_read: BTreeMap<Uuid, Option<u64>>,
    /// The terminals and chats whose question the user was told of, and since when each waits.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub waited_told: BTreeMap<Uuid, u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notification_links: Vec<crate::notify::routes::Route>,
    /// Orca's review notes, kept per worktree until they are cleared.
    pub review_notes: BTreeMap<String, Vec<crate::diff::Note>>,
    /// Local branch comparison choices for each reviewed workspace.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub review_comparisons: BTreeMap<String, crate::review::Selection>,
    /// What a newer Ruca wrote here, kept for it.
    #[serde(flatten)]
    pub newer: serde_json::Map<String, serde_json::Value>,
}

/// What the settings tab edits.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub terminal_font_size: f32,
    /// Orca's quick commands, which terminal panes and the tab strip offer to run.
    pub quick_commands: Vec<QuickCommand>,
    #[serde(flatten)]
    pub(crate) view: workspaces::WorkspaceView,
    /// Diffs show the old and the new side in two columns.
    pub split_diff: bool,
    /// Group changed files by folder in Source Control across all workspaces.
    pub source_control_tree: bool,
    /// The setup script a new worktree runs first, by project path: the script as it was
    /// when the user chose to run it, so that a changed one is asked about again.
    pub setup_scripts: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub local_setup: BTreeMap<String, String>,
    /// The archive script trusted for a project's deletions, by its path: the exact text, so
    /// that a changed one is asked about again.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub archive_scripts: BTreeMap<String, String>,
    /// Archive scripts of this computer, by project path, in place of the repository's.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub local_archive: BTreeMap<String, String>,
    /// The issue command trusted for a project's new workspaces, by its path: the exact text
    /// before the issue's address goes into it.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub issue_commands: BTreeMap<String, String>,
    /// What a project does differently from the settings here, by its path.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub project_rules: BTreeMap<String, crate::settings::rules::Rules>,
    /// Variable references only, by project or group ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub project_variables: BTreeMap<String, Vec<crate::settings::project_secrets::Binding>>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub skip_setup: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub parallel_setup: BTreeSet<String>,
    /// Edited files are saved a moment after the last edit.
    pub autosave: bool,
    /// The editor breaks a long line at the pane's edge instead of scrolling sideways. It did
    /// so whatever was set while this was saved as `word_wrap`, so a value of that name, which
    /// is in every older profile, says nothing of what the user wants.
    #[serde(rename = "editor_word_wrap")]
    pub word_wrap: bool,
    /// A terminal that goes quiet out of sight is announced while the window is in the
    /// background.
    pub notifications: bool,
    /// The system tray, or the macOS menu bar.
    pub show_tray: bool,
    /// Check the publisher in this build and stage verified updates. Installation always asks.
    pub background_updates: bool,
    #[cfg(windows)]
    pub minimize_to_tray: bool,
    /// Command-line arguments an agent is started with, by agent, such as a model or a
    /// permission mode.
    pub agent_arguments: BTreeMap<String, String>,
    /// Orca's Open agents as: `terminal`, `chat`, or `per-agent` by the choice of each.
    pub agents_open_as: String,
    pub agent_surfaces: BTreeMap<String, String>,
    /// Orca's per-agent binary path, where PATH does not find the agent, and the environment
    /// variables it is started with, by agent.
    pub agent_paths: BTreeMap<String, String>,
    pub agent_env: BTreeMap<String, Vec<(String, String)>>,
    /// The active shortcuts. Older profiles read these from desktop.json
    /// until they have migrated to keybindings.json.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub shortcuts: crate::shortcuts::Chords,
    /// Workspaces, by path, whose quiet terminals raise no notification.
    pub muted_workspaces: Vec<String>,
    /// The terminal cursor: `bar`, `block` or `underline`, as Orca offers.
    pub cursor_shape: String,
    /// Text selected in a terminal goes to the clipboard at once.
    pub copy_on_select: bool,
    /// Stable view preferences for the local Agents history panel.
    pub agent_history: crate::agent_list::View,
    /// What new branches are named with in front, such as `feature/`.
    pub branch_prefix: String,
    /// Orca's branch prefix: `git-username`, `custom` for the one above, or `none`.
    pub branch_prefix_mode: String,
    /// Orca's editor saving: how long after the last edit autosave waits, whether a save by
    /// hand runs the project's formatter, a final newline, and line endings, `auto` keeping
    /// each file's own, `lf` or `crlf`.
    pub autosave_delay_ms: u32,
    pub format_on_save: bool,
    /// Orca's editor font family for editors and diffs; empty follows the terminal font.
    pub editor_font_family: String,
    /// Orca's editor typography, for diffs as well. No weight is the regular one of the editor's
    /// own font, or that of the terminal's.
    pub editor_font_size: f32,
    pub editor_font_weight: String,
    pub editor_line_height: f32,
    pub editor_ligatures: crate::terminal::Ligatures,
    /// Orca's Default Markdown view: `source` or `preview`.
    pub markdown_view: String,
    /// Orca's Show Whitespace in the editor.
    pub show_whitespace: bool,
    /// Show leading/trailing whitespace changes when comparing Git content.
    pub diff_show_whitespace: bool,
    /// Start a session with the combined diff's file list open.
    pub diff_tree_visible: bool,
    /// Orca's Diff word wrap.
    pub diff_word_wrap: bool,
    /// Orca's Collapse unchanged lines, for the diff of one file.
    pub diff_collapse_unchanged: bool,
    /// Orca's Inline Git blame: who last changed the cursor line, at its end.
    pub inline_blame: bool,
    /// Orca's left sidebar appearance: tinted or not, the tint and how strongly it is mixed in.
    pub sidebar_tinted: bool,
    pub sidebar_tint: [u8; 3],
    pub sidebar_tint_strength: f32,
    /// Orca's Compact worktree cards: the title line alone.
    pub compact_cards: bool,
    pub(crate) cards: crate::sidebar::display::Display,
    /// Orca's note about the cards was shown. A profile saved before there was one, whose
    /// cards look as the user left them, never gets it.
    #[serde(default = "yes")]
    pub cards_introduced: bool,
    /// Project identity on pinned cards and the cross-project board.
    pub card_project_icon: bool,
    pub card_project_name: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub project_marks: BTreeMap<String, crate::sidebar::marks::Mark>,
    /// Orca's chat Width: comfortable, wide or full.
    pub chat_width: String,
    pub chat_appearance: crate::chat::appearance::Preferences,
    pub remember_chat_text: bool,
    /// Orca's Name chats automatically, by an agent. Off, as Orca asks none until one is chosen.
    pub chat_auto_name: bool,
    /// Orca's File changes per turn, under each reply.
    pub chat_changed_files: bool,
    pub chat_behavior: crate::chat::behavior::Behavior,
    /// Names only: the login shell variables chats get besides Orca's baseline.
    pub chat_shell_variables: Vec<String>,
    /// Orca's experimental Terminal attention: a pane stays highlighted after a bell or a
    /// finished agent until it is used.
    pub terminal_attention: bool,
    /// Orca's prompt cache timer: a countdown after a Claude agent goes quiet, and how long.
    pub cache_timer: bool,
    pub cache_ttl_ms: u64,
    /// Orca's status bar, shown or hidden, and the segments its menu hid.
    pub status_bar: bool,
    pub status_hidden: Vec<String>,
    /// Orca's onboarding was finished or put off; its Getting started row was hidden.
    pub onboarded: bool,
    /// The step it was left on, where the next launch takes it up.
    pub onboarding_step: usize,
    pub checklist_hidden: bool,
    /// Steps of the checklist that stay done: a browser tab was open, a task source was connected.
    pub browser_tried: bool,
    pub task_source_found: bool,
    /// Orca's Bots section folded, and the bots hidden from it, by id.
    pub bots_folded: bool,
    pub(crate) bots: crate::bots::Preferences,
    pub hidden_bots: Vec<String>,
    /// Orca's Default search engine for the browser's address bar.
    pub search_engine: String,
    /// Orca's Default home page, which new browser tabs open; empty for an empty tab.
    pub browser_home_page: String,
    /// Orca's Default zoom, in percent, for the embedded macOS pages.
    pub browser_default_zoom: u16,
    /// An opt-in map of host names to percent (if overridden) and Fit to Width.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_site_zoom: Option<BTreeMap<String, (Option<u16>, bool)>>,
    /// Optional idle interval for releasing untouched, hidden macOS pages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_idle_hours: Option<u16>,
    /// Orca's action recipes: a command template per Source Control AI action, by its key,
    /// with `{basePrompt}` where Orca's prompt goes.
    pub action_recipes: BTreeMap<String, String>,
    /// Orca's Source Control agent and its model, which write commit messages; empty for the
    /// default agent and Orca's model for it.
    pub source_control_agent: String,
    pub source_control_model: String,
    /// Orca's Custom command, which writes instead when `source_control_agent` is `custom`.
    pub source_control_command: String,
    /// Orca's defaults for a new pull request: a draft, and its page opened in the browser
    /// once it is there.
    pub pull_as_draft: bool,
    pub open_created_pull: bool,
    /// Orca's Default compare base: the branch's upstream rather than the default branch.
    pub compare_upstream: bool,
    /// Format the initial Jira proposal only. Never rewrite an edited name.
    pub jira_uppercase_key: bool,
    /// Orca's Source control group order: Staged changes first rather than Changes.
    pub staged_first: bool,
    /// Orca's Automatically rename branches and worktrees. Off, as it asks an agent once more.
    pub workspace_auto_name: bool,
    /// Orca's Keep local main up to date, off as in Orca: a workspace made from a remote
    /// branch such as `origin/main` fetches it and moves the local branch of that name up to it.
    pub refresh_local_base: bool,
    /// Orca's suggestion to turn it on was closed for good: it is not asked again.
    pub local_base_suggestion_dismissed: bool,
    /// Orca's right sidebar tabs: the order the user gave them and those hidden, by key.
    pub activity_order: Vec<String>,
    pub activity_hidden: Vec<String>,
    /// Show the activity icons to the right of the panel instead of above it.
    pub activity_bar_side: bool,
    /// Display preferences for the sidebar inbox. Search terms stay in memory.
    pub activity_threads: crate::activity::View,
    /// Orca's Shortcuts in terminal: Terminal first leaves a focused terminal the keys of the
    /// commands that do not run there.
    pub terminal_first: bool,
    /// Commands whose first terminal capture already explained the shortcut policy.
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub terminal_shortcut_notices: std::collections::BTreeSet<String>,
    /// Acknowledged once for this profile, across all Claude panes.
    pub claude_diff_panel_notice_seen: bool,
    /// Orca's file explorer: Git-ignored files listed, and symlinked folders opened.
    pub show_git_ignored: bool,
    /// Orca's Show Dotfiles.
    pub show_dotfiles: bool,
    pub follow_symlinks: bool,
    pub final_newline: bool,
    pub line_endings: String,
    /// Orca's keep computer awake: `on`, `auto` while an agent works, or `off`.
    pub keep_awake: String,
    /// Orca's Keep the screen on, while the computer is kept awake.
    pub keep_screen_on: bool,
    /// Orca's appearance: `system`, `light` or `dark`.
    pub appearance: String,
    /// The rows each terminal pane keeps above its screen, 1,000 to 50,000 as in Orca.
    pub scrollback_rows: usize,
    /// Orca's Agent task complete: a terminal that goes quiet in the background notifies.
    pub notify_complete: bool,
    /// The one notice that lets macOS ask for permission was sent.
    pub notify_introduced: bool,
    /// Orca's Agent needs input: an agent that asks for permission or an answer notifies.
    pub notify_needs_input: bool,
    /// Orca's Agent status hooks: entries in the agents' own config that report what they do.
    pub agent_status_hooks: bool,
    /// Opt in to Codex's session ID hooks. Terminal status works without them.
    #[serde(default)]
    pub follow_codex_threads: bool,
    /// Orca's Automatically trust folders for agents: a workspace is marked as trusted in the
    /// config of the agent started there.
    pub agent_workspace_trust: bool,
    /// Orca's Terminal bell: a bell rung in the background notifies.
    pub notify_bell: bool,
    /// Orca's Suppress while focused: nothing is told of the workspace in front of a focused
    /// window.
    pub notify_suppress_focused: bool,
    /// Orca's Notify about hidden workspaces: those of projects hidden from the sidebar.
    pub notify_hidden: bool,
    /// Orca's Unread count on Dock icon, on macOS.
    pub dock_unread_badge: bool,
    /// Orca's notification sound: `system`, `none`, or a sound file's path, and its volume
    /// out of 100.
    pub notify_sound: String,
    pub notify_volume: u8,
    /// The in-app storage warning is independent of native notifications.
    pub disk_space_notices: bool,
    pub disk_notice_at: u64,
    /// Orca's workspace directory: where new worktrees go when none is given; empty leaves
    /// it to the store.
    pub workspace_directory: String,
    /// New worktrees go in a folder named after their project under that directory.
    pub folder_per_project: bool,
    /// Orca's preview tabs: browsing reuses one tab for the file looked at last.
    pub preview_tabs: bool,
    /// Orca's app rail at the window's left edge, on for new profiles as in Orca.
    pub app_rail: bool,
    /// The pages the rail shows, as its Customize menu sets them.
    pub rail_tasks: bool,
    pub rail_automations: bool,
    /// Orca's Skills entry, hidden by default.
    pub rail_skills: bool,
    /// Orca's Artifacts entry, hidden by default.
    pub rail_artifacts: bool,
    /// Orca's Auto-hide rail: the rail waits off the window's left edge, as the macOS Dock
    /// can, and takes no width.
    pub rail_auto_hide: bool,
    /// Orca's Display folder and branch details under the chat composer: on for new profiles
    /// and for those that never chose, as in Orca.
    pub composer_details: bool,
    /// Confirmations the user asked not to see again, by name.
    pub skipped_confirmations: Vec<String>,
    /// The app's name beside the window buttons; Orca's Hide App Name turns it off.
    pub show_app_name: bool,
    /// Projects, by path, that Orca's Hide from Sidebar keeps out of the list.
    pub hidden_projects: Vec<String>,
    /// Orca's Workspace board, decided once per profile: one saved before keeps it, a new one
    /// never sees it.
    #[serde(default = "yes")]
    pub workspace_board: bool,
    /// The projects, by path, Orca's Projects filter shows; empty shows all of them.
    pub project_filter: Vec<String>,
    /// Orca's sleeping sweep hides inactive Git workspaces. It never stops sessions.
    pub hide_sleeping_workspaces: bool,
    pub hide_primary_workspaces: bool,
    pub hide_detached_workspaces: bool,
    pub hide_cli_workspaces: bool,
    pub hide_paired_workspaces: bool,
    pub hide_automation_workspaces: bool,
    /// A listed project hides worktrees with no creation record, except
    /// for the explicit paths in its set.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub external_worktrees: BTreeMap<String, BTreeSet<String>>,
    pub keep_primary_workspaces: bool,
    /// Found editors left out of Orca's Open in menu, by name.
    pub open_in_hidden: Vec<String>,
    /// Orca's custom Open in apps: the menu label and the Terminal command that opens one.
    pub open_in_apps: Vec<(String, String)>,
    /// Orca's Tab order for Switch Tab: the most recent first, or else the strip's order.
    pub tab_order_recent: bool,
    /// The board's statuses in order, as Board settings rename, color and add them.
    pub board_statuses: Vec<BoardStatus>,
    /// The + menu's row of items in the order Customize gave them, empty for Orca's own,
    /// and the ones it hides.
    pub plus_order: Vec<String>,
    pub plus_hidden: Vec<String>,
    /// Orca's Project order: by the latest workspace visited, or as dragged.
    pub project_order_recent: bool,
    /// Orca's terminal panes: the opacity of those not in focus, and the room around a
    /// terminal's text.
    pub inactive_pane_opacity: f32,
    pub terminal_padding_x: f32,
    pub terminal_padding_y: f32,
    /// Orca's Link routing: http(s) links open in Ruca's browser, or the system's; none is
    /// not yet asked.
    pub links_in_ruca: Option<bool>,
    /// Orca's Terminal URL clicks: `actions`, `open` or `terminal`.
    pub plain_click: String,
    pub middle_click: String,
    /// A supported macOS bundle identifier. Empty keeps new shells inside Ruca.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub terminal_application: String,
    /// Orca's Terminal shell: a program in place of the default shell, and its arguments.
    pub terminal_shell: String,
    /// The program typed before Default shell was chosen, for a change back.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub unused_shell: String,
    pub shell_arguments: String,
    /// Orca's terminal interaction: OSC 52 clipboard writes, Right-click to paste, and the
    /// characters that end a word.
    pub osc52_clipboard: bool,
    pub right_click_paste: bool,
    pub word_separators: String,
    /// Orca's Option as Alt: the macOS Option key sends Alt/Esc sequences.
    pub option_as_alt: bool,
    /// Orca's terminal typography: a font family of the system, empty for the built-in one,
    /// its weight, the line height and whether the cursor blinks.
    pub terminal_font_family: String,
    pub terminal_font_weight: String,
    pub terminal_ligatures: crate::terminal::Ligatures,
    pub terminal_line_height: f32,
    pub cursor_blink: bool,
    /// How terminals scroll, show their colors and take the pointer. A profile saved before there
    /// were these settings keeps its terminals' colors.
    #[serde(default = "crate::terminal::Feel::before")]
    pub(crate) terminal_feel: crate::terminal::Feel,
    /// Orca's Terminal themes: the palette for a dark and a light app, empty for the app's
    /// own colors; the themes imported; and the colors laid over whichever is in use.
    /// Orca's app theme of each mode: empty for the built-in one, `terminal` to match the
    /// terminal's colors, or a theme pack's `pack/id`.
    pub dark_theme: String,
    pub light_theme: String,
    pub terminal_dark_theme: String,
    pub terminal_light_theme: String,
    pub custom_terminal_themes: Vec<crate::terminal_themes::CustomTheme>,
    pub terminal_overrides: Vec<(String, String)>,
    /// What a newer Ruca wrote here, kept for it.
    #[serde(flatten)]
    pub newer: serde_json::Map<String, serde_json::Value>,
}

/// Orca's quick command: what it is called, the text it types, whether that is a prompt for
/// an agent rather than a shell command, the project it is for, none being every one, and
/// whether Enter follows the text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedQuickCommand")]
pub struct QuickCommand {
    pub label: String,
    pub text: String,
    pub agent: bool,
    pub project: Option<String>,
    pub append_enter: bool,
}

impl Default for QuickCommand {
    fn default() -> Self {
        Self {
            label: String::new(),
            text: String::new(),
            agent: false,
            project: None,
            append_enter: true,
        }
    }
}

impl QuickCommand {
    /// What lists call it: its label, or its text when it has none.
    pub fn name(&self) -> &str {
        if self.label.trim().is_empty() {
            self.text.lines().next().unwrap_or_default()
        } else {
            &self.label
        }
    }

    /// Where a search finds it, the best place first: in the name before the text, and there the
    /// whole, its start, the start of a word, then anywhere. None where it does not.
    pub fn rank(&self, query: &str) -> Option<(usize, u8, usize)> {
        let plain = |text: &str| {
            let words: Vec<_> = text.split_whitespace().collect();
            words.join(" ").to_lowercase()
        };
        let query = plain(query);
        if query.is_empty() {
            return Some((0, 0, 0));
        }
        let mut texts = [self.name(), self.text.as_str()].into_iter().enumerate();
        texts.find_map(|(field, text)| {
            let text = plain(text);
            let (kind, at) = if text == query {
                (0, 0)
            } else if text.starts_with(&query) {
                (1, 0)
            } else if let Some(at) = text.find(&format!(" {query}")) {
                (2, at)
            } else {
                (3, text.find(&query)?)
            };
            Some((field, kind, at))
        })
    }
}

/// A quick command as settings keep it: a bare command, as earlier versions saved them, or
/// the whole of one.
#[derive(Deserialize)]
#[serde(untagged)]
enum SavedQuickCommand {
    Text(String),
    Full {
        #[serde(default)]
        label: String,
        #[serde(default)]
        text: String,
        #[serde(default)]
        agent: bool,
        #[serde(default)]
        project: Option<String>,
        #[serde(default = "yes")]
        append_enter: bool,
    },
}

fn yes() -> bool {
    true
}

impl From<SavedQuickCommand> for QuickCommand {
    fn from(saved: SavedQuickCommand) -> Self {
        match saved {
            SavedQuickCommand::Text(text) => Self {
                text,
                ..Default::default()
            },
            SavedQuickCommand::Full {
                label,
                text,
                agent,
                project,
                append_enter,
            } => Self {
                label,
                text,
                agent,
                project,
                append_enter,
            },
        }
    }
}

/// A status of Orca's workspace board: the id workspaces store, its name and its color.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardStatus {
    pub id: String,
    pub label: String,
    /// `#rrggbb`; none is the muted text color.
    pub color: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            terminal_font_size: 14.0,
            quick_commands: vec![],
            view: Default::default(),
            split_diff: false,
            source_control_tree: false,
            setup_scripts: BTreeMap::new(),
            local_setup: BTreeMap::new(),
            archive_scripts: BTreeMap::new(),
            local_archive: BTreeMap::new(),
            issue_commands: BTreeMap::new(),
            project_rules: BTreeMap::new(),
            project_variables: BTreeMap::new(),
            skip_setup: BTreeSet::new(),
            parallel_setup: BTreeSet::new(),
            autosave: false,
            word_wrap: true,
            notifications: true,
            show_tray: true,
            background_updates: false,
            #[cfg(windows)]
            minimize_to_tray: false,
            agent_arguments: BTreeMap::new(),
            agent_paths: BTreeMap::new(),
            agents_open_as: "terminal".to_owned(),
            agent_surfaces: BTreeMap::new(),
            agent_env: BTreeMap::new(),
            shortcuts: BTreeMap::new(),
            muted_workspaces: vec![],
            cursor_shape: "block".to_owned(),
            copy_on_select: false,
            agent_history: Default::default(),
            branch_prefix: String::new(),
            branch_prefix_mode: "custom".to_owned(),
            autosave_delay_ms: 1000,
            format_on_save: true,
            editor_font_family: String::new(),
            editor_font_size: crate::editor_text::SIZE,
            editor_font_weight: String::new(),
            editor_line_height: 1.0,
            editor_ligatures: crate::terminal::Ligatures::Off,
            diff_show_whitespace: false,
            diff_tree_visible: false,
            diff_word_wrap: false,
            diff_collapse_unchanged: false,
            show_whitespace: false,
            markdown_view: "source".to_owned(),
            inline_blame: false,
            sidebar_tinted: false,
            sidebar_tint: [0x18, 0x18, 0x1b],
            sidebar_tint_strength: 0.08,
            compact_cards: false,
            cards: Default::default(),
            cards_introduced: false,
            card_project_icon: true,
            card_project_name: true,
            project_marks: Default::default(),
            chat_width: "comfortable".to_owned(),
            chat_appearance: Default::default(),
            remember_chat_text: true,
            chat_auto_name: false,
            chat_changed_files: true,
            chat_behavior: Default::default(),
            chat_shell_variables: Vec::new(),
            terminal_attention: false,
            cache_timer: false,
            cache_ttl_ms: 300_000,
            status_bar: true,
            status_hidden: Vec::new(),
            onboarded: false,
            onboarding_step: 0,
            checklist_hidden: false,
            browser_tried: false,
            task_source_found: false,
            search_engine: "google".to_owned(),
            browser_home_page: String::new(),
            browser_default_zoom: 100,
            browser_site_zoom: None,
            browser_idle_hours: None,
            bots_folded: false,
            bots: Default::default(),
            hidden_bots: Vec::new(),
            terminal_first: false,
            terminal_shortcut_notices: Default::default(),
            claude_diff_panel_notice_seen: false,
            activity_order: vec![],
            activity_hidden: vec![],
            activity_bar_side: false,
            activity_threads: Default::default(),
            compare_upstream: false,
            jira_uppercase_key: false,
            action_recipes: BTreeMap::new(),
            source_control_agent: String::new(),
            source_control_model: String::new(),
            source_control_command: String::new(),
            pull_as_draft: false,
            open_created_pull: false,
            staged_first: false,
            workspace_auto_name: false,
            refresh_local_base: false,
            local_base_suggestion_dismissed: false,
            show_git_ignored: true,
            show_dotfiles: true,
            follow_symlinks: false,
            final_newline: false,
            line_endings: "auto".to_owned(),
            keep_awake: "off".to_owned(),
            keep_screen_on: false,
            appearance: "system".to_owned(),
            scrollback_rows: crate::terminal_session::DEFAULT_SCROLLBACK,
            notify_complete: true,
            notify_introduced: false,
            notify_needs_input: true,
            agent_status_hooks: true,
            follow_codex_threads: false,
            agent_workspace_trust: true,
            notify_bell: false,
            notify_suppress_focused: true,
            notify_hidden: false,
            dock_unread_badge: false,
            notify_sound: "system".to_owned(),
            notify_volume: 100,
            disk_space_notices: true,
            disk_notice_at: 0,
            workspace_directory: String::new(),
            folder_per_project: true,
            preview_tabs: true,
            app_rail: true,
            rail_tasks: true,
            rail_automations: true,
            rail_skills: false,
            rail_artifacts: false,
            rail_auto_hide: false,
            composer_details: true,
            skipped_confirmations: vec![],
            show_app_name: true,
            hidden_projects: vec![],
            workspace_board: false,
            project_filter: vec![],
            hide_sleeping_workspaces: false,
            hide_primary_workspaces: false,
            hide_detached_workspaces: false,
            hide_cli_workspaces: false,
            hide_paired_workspaces: false,
            hide_automation_workspaces: false,
            external_worktrees: BTreeMap::new(),
            keep_primary_workspaces: true,
            open_in_hidden: vec![],
            open_in_apps: vec![],
            tab_order_recent: true,
            board_statuses: crate::board::STATUSES
                .iter()
                .map(|(id, label)| BoardStatus {
                    id: (*id).to_owned(),
                    label: (*label).to_owned(),
                    color: None,
                })
                .collect(),
            plus_order: vec![],
            plus_hidden: vec![],
            project_order_recent: false,
            inactive_pane_opacity: 0.9,
            terminal_padding_x: 0.0,
            terminal_padding_y: 0.0,
            links_in_ruca: None,
            plain_click: "actions".to_owned(),
            middle_click: "open".to_owned(),
            terminal_application: String::new(),
            terminal_shell: String::new(),
            unused_shell: String::new(),
            shell_arguments: String::new(),
            osc52_clipboard: true,
            right_click_paste: false,
            word_separators: " ()[]{}<>'\"`,;:|".to_owned(),
            option_as_alt: false,
            terminal_font_family: String::new(),
            terminal_font_weight: "Regular".to_owned(),
            terminal_ligatures: Default::default(),
            terminal_line_height: 1.0,
            cursor_blink: true,
            terminal_feel: Default::default(),
            dark_theme: String::new(),
            light_theme: String::new(),
            terminal_dark_theme: String::new(),
            terminal_light_theme: String::new(),
            custom_terminal_themes: vec![],
            terminal_overrides: vec![],
            newer: Default::default(),
        }
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedTabs {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asleep: bool,
    /// Unix milliseconds, preserving the order of unopened workspaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<u64>,
    #[serde(default)]
    pub tabs: Vec<SavedTab>,
    #[serde(default)]
    pub front: usize,
    /// One session per split terminal tab, mapped to whether its pane was expanded.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub active_panes: BTreeMap<Uuid, bool>,
    /// Pane identities only. Resume credentials and unsent text never enter window state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal_chats: Vec<Uuid>,
    /// The tab shown beside the front one.
    #[serde(default)]
    pub side: Option<usize>,
    #[serde(default, skip_serializing_if = "Ratio::is_auto")]
    pub side_ratio: Ratio,
    /// How many tabs at the strip's start are pinned.
    #[serde(default)]
    pub pinned: usize,
    /// Orca's Tab Color, by who each tab is.
    #[serde(default)]
    pub colors: BTreeMap<String, String>,
    /// User-entered tab names, independent of the active terminal pane.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub titles: BTreeMap<String, String>,
    /// Open Markdown tabs whose metadata is hidden in the rendered view.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden_front_matter: BTreeSet<String>,
    /// The second tab group of a split workbench: its tabs by who they are, and its side.
    #[serde(default)]
    pub group: Vec<String>,
    /// The visible tab of whichever group does not have the keyboard.
    #[serde(default)]
    pub group_shown: Option<String>,
    #[serde(default)]
    pub group_down: bool,
    #[serde(default)]
    pub group_before: bool,
    /// Share of the workspace occupied by its second tab group.
    #[serde(default, skip_serializing_if = "Ratio::is_auto")]
    pub group_ratio: Ratio,
    /// What a newer Ruca wrote here, kept for it.
    #[serde(flatten)]
    pub newer: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub enum SavedTab {
    /// The split shape, with each pane's session.
    Terminal(Split<Uuid>),
    NewSession,
    Chat,
    Draft(Uuid),
    Conversation(Uuid, String),
    Room(Uuid, Uuid, String),
    Browser,
    BrowserPage(Uuid, Option<String>),
    Changes,
    Diff(ruca_workspace::comparison::file::Target),
    CommitDiff(String),
    Graph,
    Conflicts,
    Issues,
    Board,
    Automations,
    Settings,
    File(String),
    Image(String),
    /// A tab of a newer Ruca, as it wrote it. It is not shown.
    #[serde(skip)]
    Unknown(serde_json::Value),
}

impl Serialize for SavedTab {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Unknown(tab) => tab.serialize(out),
            known => Self::serialize(known, out),
        }
    }
}

impl<'de> Deserialize<'de> for SavedTab {
    fn deserialize<D: serde::Deserializer<'de>>(tab: D) -> Result<Self, D::Error> {
        // As text, which `untagged` would not keep: a divider reads a number JSON cannot hold.
        let raw = Box::<serde_json::value::RawValue>::deserialize(tab)?;
        Self::deserialize(&mut serde_json::Deserializer::from_str(raw.get()))
            .or_else(|_| serde_json::from_str(raw.get()).map(Self::Unknown))
            .map_err(serde::de::Error::custom)
    }
}

impl SavedTabs {
    /// Puts a tab this version does not show back in its place among the ones it does, or as near
    /// to it as leaves it pinned or not.
    pub(crate) fn keep_unknown(&mut self, at: usize, pinned: bool, tab: SavedTab) {
        let at = if pinned {
            at.min(self.pinned)
        } else {
            at.max(self.pinned).min(self.tabs.len())
        };
        if self.front >= at && self.front < self.tabs.len() {
            self.front += 1;
        }
        self.side = self.side.map(|side| side + usize::from(side >= at));
        self.pinned += usize::from(pinned);
        self.tabs.insert(at, tab);
    }
}

impl Saved {
    pub(crate) fn workspace_tabs(&self, workspace: &Path) -> Option<&SavedTabs> {
        self.workspaces.get(self.workspace_key(workspace)?)
    }

    pub(crate) fn workspace_key(&self, workspace: &Path) -> Option<&str> {
        let key = workspace.to_str()?;
        if let Some((exact, _)) = self.workspaces.get_key_value(key) {
            return Some(exact);
        }
        #[cfg(windows)]
        {
            // A folder opened from Agents can retain its verbatim prefix.
            // Probe at most one alternative in the existing BTreeMap. Do
            // not scan the catalog for every unopened sidebar row.
            use ruca_workspace::simplified_path;
            let plain = simplified_path(workspace);
            let counterpart;
            let alternate = if plain != workspace {
                plain.to_str()?
            } else {
                counterpart = format!(r"\\?\{key}");
                if simplified_path(Path::new(&counterpart)) != workspace {
                    return None;
                }
                &counterpart
            };
            self.workspaces
                .get_key_value(alternate)
                .map(|(key, _)| key.as_str())
        }
        #[cfg(not(windows))]
        None
    }

    /// The remembered state, or the defaults when there is none, and whether a file was there
    /// that could not be read, which must then not be written over.
    pub fn load(profile: &Path) -> (Self, bool) {
        let (saved, locked, _) = WindowWrites::load(profile);
        (saved, locked)
    }

    #[cfg(test)]
    pub fn store(&self, profile: &Path) -> io::Result<()> {
        saving::replace(profile, &serde_json::to_vec_pretty(self)?)
    }
}

/// Orca's window state, in points at zoom 1 as the window is made: the corner and inner size
/// it last had while neither maximized nor full screen, and the size of the display it was on
/// then. Window managers keep those apart from the two states, so that leaving one returns to
/// them, and so does this.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowState {
    #[serde(deserialize_with = "window_pair")]
    pub position: Option<[f32; 2]>,
    #[serde(deserialize_with = "window_pair")]
    pub size: Option<[f32; 2]>,
    #[serde(deserialize_with = "window_pair")]
    pub display: Option<[f32; 2]>,
    /// Windows and X11 report a physical desktop origin. Restore its
    /// absolute pixel coordinates even when monitors have different DPI.
    #[serde(
        deserialize_with = "window_scale",
        skip_serializing_if = "Option::is_none"
    )]
    pub native_scale: Option<f32>,
    pub maximized: bool,
    pub fullscreen: bool,
}

// Read the full JSON number first. Deserializing directly to f32 can
// turn one out-of-range coordinate into a profile-wide restore failure.
fn window_pair<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<[f32; 2]>, D::Error> {
    Ok(Option::<[f64; 2]>::deserialize(d)?.map(|pair| pair.map(|n| n as f32)))
}

fn window_scale<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.map(|n| n as f32))
}

impl WindowState {
    /// A valid JSON number can overflow when decoded to f32. Do not
    /// pass it to the OS or write it back as a null array element.
    pub(crate) fn sanitized(mut self) -> Self {
        let valid = |v: &[f32; 2]| v.iter().all(|n| n.is_finite() && n.abs() < i32::MAX as f32);
        let size = |v: &[f32; 2]| valid(v) && v[0] > 0. && v[1] > 0.;
        self.size = self.size.filter(size);
        self.display = self.display.filter(size);
        self.position = self.position.filter(|p| self.size.is_some() && valid(p));
        if let Some(scale) = self.native_scale
            && (!scale.is_finite()
                || scale <= 0.
                || self.size.is_none_or(|s| {
                    s.iter()
                        .any(|v| !(1.0..i32::MAX as f32).contains(&(v * scale)))
                }))
        {
            self.position = None;
            self.native_scale = None;
        }
        self
    }

    /// The window as egui sees it now, `zoom` being the scale its points are in. A maximized or
    /// full-screen window keeps the bounds it had before, and a minimized one all it had.
    pub fn seen(
        self,
        viewport: &egui::ViewportInfo,
        zoom: f32,
        wayland_size: Option<egui::Vec2>,
    ) -> Self {
        if viewport.minimized == Some(true) {
            return self;
        }
        let mut seen = Self {
            maximized: viewport.maximized.unwrap_or(self.maximized),
            fullscreen: viewport.fullscreen.unwrap_or(self.fullscreen),
            ..self
        };
        if seen.maximized || seen.fullscreen || !zoom.is_finite() || zoom <= 0.0 {
            return seen;
        }
        // Wayland does not provide global window coordinates. egui still
        // knows the surface size, even though both rectangles are absent.
        let (position, size) = if let Some(size) = wayland_size {
            (None, size * zoom)
        } else {
            let corner = if cfg!(target_os = "macos") {
                viewport.inner_rect
            } else {
                viewport.outer_rect
            };
            let (Some(corner), Some(inner)) = (corner, viewport.inner_rect) else {
                return seen;
            };
            let origin = corner.min.to_vec2() * zoom;
            if !origin.is_finite() {
                return seen;
            }
            (Some(origin.into()), inner.size() * zoom)
        };
        if size.is_finite() && size.x > 0. && size.y > 0. {
            seen.position = position;
            seen.size = Some(size.into());
            seen.native_scale = viewport
                .native_pixels_per_point
                .filter(|s| s.is_finite() && *s > 0.);
            seen.display = viewport
                .monitor_size
                .map(|s| s * zoom)
                .filter(|s| s.is_finite() && s.x > 0. && s.y > 0.)
                .map(Into::into);
        }
        seen
    }
}

/// A page this build does not know, saved by another, opens the workspaces, as Orca opens the
/// terminal for a view it does not know.
fn known_page<'de, D: serde::Deserializer<'de>>(page: D) -> Result<crate::Page, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(page)?).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_ranks_a_command_s_name_before_its_text_and_its_start_before_the_middle() {
        let rank = |label: &str, text: &str, query: &str| {
            let command = QuickCommand {
                label: label.into(),
                text: text.into(),
                ..Default::default()
            };
            command.rank(query)
        };
        let order = [
            rank("Test", "x", "test"),
            rank("Test all", "x", "test"),
            rank("Run  Tests", "x", "test"),
            rank("Attest", "x", "test"),
            rank("Check", "test", "TEST "),
            rank("", "npm test", "npm  test"),
            rank("Check", "npm test", "test"),
        ];
        assert!(order.iter().all(Option::is_some), "{order:?}");
        // Without a name its text is one.
        assert_eq!(order[5], order[0]);
        assert!(order[..5].is_sorted_by(|a, b| a < b), "{order:?}");
        assert!(order[4] < order[6]);
        assert_eq!(rank("Check", "npm test", "lint"), None);
        assert_eq!(rank("", "", " "), rank("Check", "npm test", ""));
    }

    #[test]
    fn quick_commands_saved_bare_come_back_as_commands_that_run() {
        let read: Vec<QuickCommand> = serde_json::from_str(
            r#"["npm test", {"label": "Ask", "text": "explain", "agent": true, "append_enter": false}]"#,
        )
        .unwrap();
        assert_eq!(read[0].text, "npm test");
        assert!(read[0].append_enter && !read[0].agent);
        assert_eq!(read[0].name(), "npm test");
        assert_eq!(read[1].name(), "Ask");
        assert!(read[1].agent && !read[1].append_enter);
        let again: Vec<QuickCommand> =
            serde_json::from_str(&serde_json::to_string(&read).unwrap()).unwrap();
        assert_eq!(again, read);
    }

    #[test]
    fn the_github_projects_mode_round_trips() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let saved = Saved {
            task_view: crate::issues::View::Projects,
            ..Default::default()
        };
        saved.store(profile.path())?;
        assert!(Saved::load(profile.path()) == (saved, false));
        Ok(())
    }

    #[test]
    fn saved_state_survives_a_round_trip_and_bad_files_fall_back() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        assert!(Saved::load(profile.path()) == (Saved::default(), false));
        let pane = Uuid::new_v4();
        let saved = Saved {
            right_sidebar_hidden: true,
            browser_url: None,
            sidebar_width: Some(312.0),
            workspaces: BTreeMap::from([(
                "/w".to_owned(),
                SavedTabs {
                    last_activity_at: Some(100),
                    asleep: true,
                    tabs: vec![
                        SavedTab::Terminal(Split::Branch {
                            ratio: Default::default(),
                            down: true,
                            first: Box::new(Split::Leaf(pane)),
                            second: Box::new(Split::Leaf(Uuid::new_v4())),
                        }),
                        SavedTab::File("src/한글.rs".into()),
                    ],
                    front: 1,
                    active_panes: BTreeMap::from([(pane, true)]),
                    terminal_chats: vec![pane],
                    side: Some(0),
                    pinned: 1,
                    colors: BTreeMap::from([(pane.to_string(), "#3b82f6".to_owned())]),
                    titles: BTreeMap::from([(pane.to_string(), "작업".to_owned())]),
                    hidden_front_matter: BTreeSet::from(["notes/한글.md".to_owned()]),
                    group: vec!["file:src/한글.rs".to_owned()],
                    group_shown: Some(pane.to_string()),
                    group_down: true,
                    group_before: false,
                    group_ratio: Ratio::default(),
                    side_ratio: Ratio::default(),
                    newer: Default::default(),
                },
            )]),
            pane_names: BTreeMap::from([(pane, "server".to_owned())]),
            chats_read: BTreeMap::from([(pane, Some(7)), (Uuid::new_v4(), None)]),
            window: WindowState {
                position: Some([-1200.0, 40.0]),
                size: Some([1100.0, 700.0]),
                display: Some([1512.0, 982.0]),
                native_scale: Some(2.0),
                maximized: true,
                fullscreen: false,
            },
            page: crate::Page::Skills,
            task_view: crate::issues::View::Issues,
            task_source: crate::issues::Source::GitLab,
            ..Default::default()
        };
        saved.store(profile.path())?;
        assert!(Saved::load(profile.path()) == (saved, false));

        // A file from a newer or older build still loads what it can: one from before the
        // window and the page were kept opens a default window on the workspaces.
        std::fs::write(
            profile.path().join(FILE),
            r#"{"sidebar_hidden":true,"later":1}"#,
        )?;
        let old = Saved::load(profile.path()).0;
        assert!(old.sidebar_hidden);
        assert_eq!(old.window, WindowState::default());
        assert_eq!(old.page, crate::Page::Workbench);
        assert_eq!(old.task_view, crate::issues::View::PRs);
        assert_eq!(old.task_source, crate::issues::Source::GitHub);
        // A page of a later build opens the workspaces too, rather than nothing loading.
        std::fs::write(
            profile.path().join(FILE),
            r#"{"sidebar_hidden":true,"page":{"Mobile":1},"task_view":"FutureView","task_source":"Future"}"#,
        )?;
        let (later, unreadable) = Saved::load(profile.path());
        assert!(later.sidebar_hidden && !unreadable);
        assert_eq!(later.page, crate::Page::Workbench);
        assert_eq!(later.task_view, crate::issues::View::PRs);
        assert_eq!(later.task_source, crate::issues::Source::GitHub);
        // One that cannot be read is said to be so, so it is kept rather than written over.
        std::fs::write(profile.path().join(FILE), "not json")?;
        assert!(Saved::load(profile.path()) == (Saved::default(), true));
        Ok(())
    }

    #[test]
    fn the_window_keeps_its_normal_bounds_while_maximized_full_screen_or_minimized() {
        let rect = |x, y, w, h| {
            Some(egui::Rect::from_min_size(
                egui::pos2(x, y),
                egui::vec2(w, h),
            ))
        };
        // At zoom 2 a point is two of those the window is made with.
        let mut viewport = egui::ViewportInfo {
            inner_rect: rect(60.0, 34.0, 550.0, 350.0),
            outer_rect: rect(60.0, 20.0, 550.0, 364.0),
            monitor_size: Some(egui::vec2(756.0, 491.0)),
            maximized: Some(false),
            fullscreen: Some(false),
            ..Default::default()
        };
        let normal = WindowState::default().seen(&viewport, 2.0, None);
        // macOS places a window by its content's corner, the others by their frame's.
        let corner = if cfg!(target_os = "macos") {
            68.0
        } else {
            40.0
        };
        assert_eq!(
            normal,
            WindowState {
                position: Some([120.0, corner]),
                size: Some([1100.0, 700.0]),
                display: Some([1512.0, 982.0]),
                native_scale: None,
                maximized: false,
                fullscreen: false,
            }
        );
        // Maximized, the window fills the display; what it was before is what it returns to.
        viewport.inner_rect = rect(0.0, 0.0, 756.0, 491.0);
        viewport.outer_rect = viewport.inner_rect;
        viewport.maximized = Some(true);
        let maximized = normal.seen(&viewport, 2.0, None);
        assert_eq!(
            maximized,
            WindowState {
                maximized: true,
                ..normal
            }
        );
        viewport.maximized = Some(false);
        viewport.fullscreen = Some(true);
        let full = maximized.seen(&viewport, 2.0, None);
        assert_eq!(
            full,
            WindowState {
                fullscreen: true,
                ..normal
            }
        );
        // Minimized, Windows reports it no longer maximized: nothing it says then is kept.
        viewport.minimized = Some(true);
        viewport.fullscreen = Some(false);
        (viewport.inner_rect, viewport.outer_rect) = (None, None);
        assert_eq!(maximized.seen(&viewport, 2.0, None), maximized);
        // Without either window rectangles or a known surface size, keep the last normal bounds.
        viewport.minimized = Some(false);
        assert_eq!(maximized.seen(&viewport, 2.0, None), normal);
    }

    #[test]
    fn new_and_older_profiles_list_source_control_files_by_default() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        assert!(!Saved::load(profile.path()).0.settings.source_control_tree);
        // Older profiles could remember which sidebar tab was active and the diff
        // layout. Neither setting determines how Source Control groups files.
        std::fs::write(
            profile.path().join(FILE),
            r#"{"source_control":true,"settings":{"split_diff":true}}"#,
        )?;
        let (old, unreadable) = Saved::load(profile.path());
        assert!(!unreadable && old.source_control && old.settings.split_diff);
        assert!(!old.settings.source_control_tree);
        Ok(())
    }

    #[test]
    fn card_identity_defaults_and_independent_choices_survive_profile_loads() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let fresh = Saved::load(profile.path()).0.settings;
        assert!(fresh.card_project_icon && fresh.card_project_name);
        std::fs::write(
            profile.path().join(FILE),
            r#"{"settings":{"compact_cards":true}}"#,
        )?;
        let (mut old, unreadable) = Saved::load(profile.path());
        assert!(!unreadable && old.settings.compact_cards);
        assert!(old.settings.card_project_icon && old.settings.card_project_name);
        for (icon, name) in [(false, true), (true, false), (false, false)] {
            old.settings.card_project_icon = icon;
            old.settings.card_project_name = name;
            old.store(profile.path())?;
            let (saved, unreadable) = Saved::load(profile.path());
            assert!(!unreadable);
            assert_eq!(
                (
                    saved.settings.card_project_icon,
                    saved.settings.card_project_name
                ),
                (icon, name)
            );
        }
        Ok(())
    }

    #[test]
    fn the_composer_details_start_on_and_the_rail_docked_until_a_profile_chooses() -> io::Result<()>
    {
        let profile = tempfile::tempdir()?;
        let settings = |profile: &Path| Saved::load(profile).0.settings;
        // A new profile, as Orca's.
        let fresh = settings(profile.path());
        assert!(fresh.composer_details && !fresh.rail_auto_hide);
        // A profile saved before either setting shows the details too, as Orca's do.
        std::fs::write(
            profile.path().join(FILE),
            r#"{"settings":{"app_rail":true}}"#,
        )?;
        let old = settings(profile.path());
        assert!(old.composer_details && !old.rail_auto_hide);
        // A saved choice is kept.
        std::fs::write(
            profile.path().join(FILE),
            r#"{"settings":{"composer_details":false,"rail_auto_hide":true}}"#,
        )?;
        let chosen = settings(profile.path());
        assert!(!chosen.composer_details && chosen.rail_auto_hide);
        Ok(())
    }

    #[test]
    fn a_profile_whose_switch_had_no_effect_keeps_its_lines_wrapped() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let load = || Saved::load(profile.path()).0;
        // Orca's default for a new profile.
        assert!(load().settings.word_wrap);
        for old in ["true", "false"] {
            let old = format!(r#"{{"settings":{{"word_wrap":{old}}}}}"#);
            std::fs::write(profile.path().join(FILE), old)?;
            assert!(load().settings.word_wrap);
        }
        // From now on it is as it was set, and an older Ruca still finds its own value.
        let mut saved = load();
        saved.settings.word_wrap = false;
        saved.store(profile.path())?;
        assert!(!load().settings.word_wrap);
        assert_eq!(load().settings.newer["word_wrap"], false);
        Ok(())
    }

    #[test]
    fn only_profiles_saved_before_keep_the_workspace_board() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        // A new profile has none, and still none once saved.
        assert!(!Saved::load(profile.path()).0.settings.workspace_board);
        Saved::default().store(profile.path())?;
        assert!(!Saved::load(profile.path()).0.settings.workspace_board);
        // One saved before the board was retired for new profiles keeps it.
        std::fs::write(
            profile.path().join(FILE),
            r#"{"settings":{"app_rail":false}}"#,
        )?;
        assert!(Saved::load(profile.path()).0.settings.workspace_board);
        Ok(())
    }
}
