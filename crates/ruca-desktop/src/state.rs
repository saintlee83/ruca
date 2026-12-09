//! What the window remembers between runs, kept in the profile as `desktop.json`.

use crate::split::Split;
use ruca_sessions::Uuid;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

const FILE: &str = "desktop.json";

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub sidebar_hidden: bool,
    pub right_sidebar_hidden: bool,
    /// The browser tab's address, brought back on the next launch.
    #[serde(default)]
    pub browser_url: Option<String>,
    /// The right sidebar shows source control instead of the explorer.
    pub source_control: bool,
    pub sidebar_width: Option<f32>,
    pub right_sidebar_width: Option<f32>,
    /// The whole window's scale, as set with the zoom shortcuts.
    pub zoom: Option<f32>,
    /// Projects folded in the sidebar.
    pub collapsed: Vec<String>,
    pub settings: Settings,
    /// Tab strips by workspace path.
    // shortcut: strips of removed workspaces stay in the file, prune once every project's worktrees are loaded.
    pub workspaces: BTreeMap<String, SavedTabs>,
    /// The names the user gave terminal panes, by session.
    // shortcut: the name of a session long gone stays in the file, prune with the strips above.
    pub pane_names: BTreeMap<Uuid, String>,
    /// Orca's review notes, kept per worktree until they are cleared.
    pub review_notes: BTreeMap<String, Vec<crate::diff::Note>>,
}

/// What the settings tab edits.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub terminal_font_size: f32,
    /// Orca's quick commands, which terminal panes and the tab strip offer to run.
    pub quick_commands: Vec<QuickCommand>,
    /// The sidebar lists each project's workspaces by name instead of in Git's order.
    pub sort_by_name: bool,
    /// The sidebar lists first the workspaces whose agents want attention, then those at work,
    /// as Orca's Agent Activity order does.
    pub sort_by_activity: bool,
    /// Diffs show the old and the new side in two columns.
    pub split_diff: bool,
    /// The setup script a new worktree runs first, by project path: the script as it was
    /// when the user chose to run it, so that a changed one is asked about again.
    pub setup_scripts: BTreeMap<String, String>,
    /// Edited files are saved a moment after the last edit.
    pub autosave: bool,
    /// The editor breaks a long line at the pane's edge instead of scrolling sideways.
    pub word_wrap: bool,
    /// A terminal that goes quiet out of sight is announced while the window is in the
    /// background.
    pub notifications: bool,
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
    /// The keys the user chose for commands, in place of the usual ones.
    pub shortcuts: crate::shortcuts::Chords,
    /// Workspaces, by path, whose quiet terminals raise no notification.
    pub muted_workspaces: Vec<String>,
    /// The terminal cursor: `bar`, `block` or `underline`, as Orca offers.
    pub cursor_shape: String,
    /// Text selected in a terminal goes to the clipboard at once.
    pub copy_on_select: bool,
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
    /// Orca's Default Markdown view: `source` or `preview`.
    pub markdown_view: String,
    /// Orca's Show Whitespace in the editor.
    pub show_whitespace: bool,
    /// Orca's Diff word wrap.
    pub diff_word_wrap: bool,
    /// Orca's Inline git blame: who last changed the cursor line, at its end.
    pub inline_blame: bool,
    /// Orca's left sidebar appearance: tinted or not, the tint and how strongly it is mixed in.
    pub sidebar_tinted: bool,
    pub sidebar_tint: [u8; 3],
    pub sidebar_tint_strength: f32,
    /// Orca's Compact worktree cards: the title line alone.
    pub compact_cards: bool,
    /// Orca's chat Width: comfortable, wide or full.
    pub chat_width: String,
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
    pub checklist_hidden: bool,
    /// Orca's Bots section folded, and the bots hidden from it, by id.
    pub bots_folded: bool,
    pub hidden_bots: Vec<String>,
    /// Orca's Default search engine for the browser's address bar.
    pub search_engine: String,
    /// Orca's action recipes: a command template per Source Control AI action, by its key,
    /// with `{basePrompt}` where Orca's prompt goes.
    pub action_recipes: BTreeMap<String, String>,
    /// Orca's Source Control agent and its model, which write commit messages; empty for the
    /// default agent and Orca's model for it.
    pub source_control_agent: String,
    pub source_control_model: String,
    /// Orca's Default compare base: the branch's upstream rather than the default branch.
    pub compare_upstream: bool,
    /// Orca's Source control group order: Staged changes first rather than Changes.
    pub staged_first: bool,
    /// Orca's Keep local main up to date, off as in Orca: a workspace made from a remote
    /// branch such as `origin/main` moves the local branch of that name up to it.
    pub refresh_local_base: bool,
    /// Orca's suggestion to turn it on was closed for good: it is not asked again.
    pub local_base_suggestion_dismissed: bool,
    /// Orca's right sidebar tabs: the order the user gave them and those hidden, by key.
    pub activity_order: Vec<String>,
    pub activity_hidden: Vec<String>,
    /// Orca's Shortcuts in terminal: Terminal first leaves a focused terminal the keys of the
    /// commands that do not run there.
    pub terminal_first: bool,
    /// Orca's file explorer: Git-ignored files listed, and symlinked folders opened.
    pub show_git_ignored: bool,
    /// Orca's Show Dotfiles.
    pub show_dotfiles: bool,
    pub follow_symlinks: bool,
    pub final_newline: bool,
    pub line_endings: String,
    /// Orca's keep computer awake: `on`, `auto` while an agent works, or `off`.
    pub keep_awake: String,
    /// Orca's appearance: `system`, `light` or `dark`.
    pub appearance: String,
    /// The rows a new terminal pane keeps above its screen, 1,000 to 50,000 as in Orca.
    pub scrollback_rows: usize,
    /// Orca's Agent task complete: a terminal that goes quiet in the background notifies.
    pub notify_complete: bool,
    /// Orca's Terminal bell: a bell rung in the background notifies.
    pub notify_bell: bool,
    /// Orca's Suppress while focused: nothing is told of the workspace in front of a focused
    /// window.
    pub notify_suppress_focused: bool,
    /// Orca's Notify about hidden workspaces: those of projects hidden from the sidebar.
    pub notify_hidden: bool,
    /// Orca's notification sound: `system`, `none`, or a sound file's path, and its volume
    /// out of 100.
    pub notify_sound: String,
    pub notify_volume: u8,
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
    /// Orca's Terminal shell: a program in place of the default shell, and its arguments.
    pub terminal_shell: String,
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
    pub terminal_line_height: f32,
    pub cursor_blink: bool,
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
            sort_by_name: false,
            sort_by_activity: false,
            split_diff: false,
            setup_scripts: BTreeMap::new(),
            autosave: false,
            word_wrap: false,
            notifications: true,
            agent_arguments: BTreeMap::new(),
            agent_paths: BTreeMap::new(),
            agents_open_as: "terminal".to_owned(),
            agent_surfaces: BTreeMap::new(),
            agent_env: BTreeMap::new(),
            shortcuts: BTreeMap::new(),
            muted_workspaces: vec![],
            cursor_shape: "block".to_owned(),
            copy_on_select: false,
            branch_prefix: String::new(),
            branch_prefix_mode: "custom".to_owned(),
            autosave_delay_ms: 1000,
            format_on_save: true,
            editor_font_family: String::new(),
            diff_word_wrap: false,
            show_whitespace: false,
            markdown_view: "source".to_owned(),
            inline_blame: false,
            sidebar_tinted: false,
            sidebar_tint: [0x18, 0x18, 0x1b],
            sidebar_tint_strength: 0.08,
            compact_cards: false,
            chat_width: "comfortable".to_owned(),
            terminal_attention: false,
            cache_timer: false,
            cache_ttl_ms: 300_000,
            status_bar: true,
            status_hidden: Vec::new(),
            onboarded: false,
            checklist_hidden: false,
            search_engine: "google".to_owned(),
            bots_folded: false,
            hidden_bots: Vec::new(),
            terminal_first: false,
            activity_order: vec![],
            activity_hidden: vec![],
            compare_upstream: false,
            action_recipes: BTreeMap::new(),
            source_control_agent: String::new(),
            source_control_model: String::new(),
            staged_first: false,
            refresh_local_base: false,
            local_base_suggestion_dismissed: false,
            show_git_ignored: true,
            show_dotfiles: true,
            follow_symlinks: false,
            final_newline: false,
            line_endings: "auto".to_owned(),
            keep_awake: "off".to_owned(),
            appearance: "system".to_owned(),
            scrollback_rows: 5_000,
            notify_complete: true,
            notify_bell: false,
            notify_suppress_focused: true,
            notify_hidden: false,
            notify_sound: "system".to_owned(),
            notify_volume: 100,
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
            terminal_shell: String::new(),
            shell_arguments: String::new(),
            osc52_clipboard: true,
            right_click_paste: false,
            word_separators: " ()[]{}<>'\"`,;:|".to_owned(),
            option_as_alt: false,
            terminal_font_family: String::new(),
            terminal_font_weight: "Regular".to_owned(),
            terminal_line_height: 1.0,
            cursor_blink: true,
            dark_theme: String::new(),
            light_theme: String::new(),
            terminal_dark_theme: String::new(),
            terminal_light_theme: String::new(),
            custom_terminal_themes: vec![],
            terminal_overrides: vec![],
        }
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedTabs {
    pub tabs: Vec<SavedTab>,
    pub front: usize,
    /// The tab shown beside the front one.
    #[serde(default)]
    pub side: Option<usize>,
    /// How many tabs at the strip's start are pinned.
    #[serde(default)]
    pub pinned: usize,
    /// Orca's Tab Color, by who each tab is.
    #[serde(default)]
    pub colors: BTreeMap<String, String>,
    /// The second tab group of a split workbench: its tabs by who they are, and its side.
    #[serde(default)]
    pub group: Vec<String>,
    #[serde(default)]
    pub group_down: bool,
    #[serde(default)]
    pub group_before: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum SavedTab {
    /// The split shape, with each pane's session.
    Terminal(Split<Uuid>),
    NewSession,
    Chat,
    Conversation(Uuid, String),
    Browser,
    Changes,
    Graph,
    Conflicts,
    Issues,
    Board,
    Automations,
    Settings,
    File(String),
    Image(String),
}

impl Saved {
    /// The remembered state, or the defaults when there is none, and whether a file was there
    /// that could not be read, which must then not be written over.
    pub fn load(profile: &Path) -> (Self, bool) {
        match std::fs::read(profile.join(FILE)) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(saved) => (saved, false),
                Err(_) => (Self::default(), true),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Self::default(), false),
            Err(_) => (Self::default(), true),
        }
    }

    pub fn store(&self, profile: &Path) -> io::Result<()> {
        // Written beside the target and renamed, so a crash never leaves half a file.
        let partial = profile.join(format!("{FILE}.partial"));
        std::fs::write(&partial, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(partial, profile.join(FILE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                    tabs: vec![
                        SavedTab::Terminal(Split::Branch {
                            down: true,
                            first: Box::new(Split::Leaf(pane)),
                            second: Box::new(Split::Leaf(Uuid::new_v4())),
                        }),
                        SavedTab::File("src/한글.rs".into()),
                    ],
                    front: 1,
                    side: Some(0),
                    pinned: 1,
                    colors: BTreeMap::from([(pane.to_string(), "#3b82f6".to_owned())]),
                    group: vec!["file:src/한글.rs".to_owned()],
                    group_down: true,
                    group_before: false,
                },
            )]),
            pane_names: BTreeMap::from([(pane, "server".to_owned())]),
            ..Default::default()
        };
        saved.store(profile.path())?;
        assert!(Saved::load(profile.path()) == (saved, false));

        // A file from a newer or older build still loads what it can.
        std::fs::write(
            profile.path().join(FILE),
            r#"{"sidebar_hidden":true,"later":1}"#,
        )?;
        assert!(Saved::load(profile.path()).0.sidebar_hidden);
        // One that cannot be read is said to be so, so it is kept rather than written over.
        std::fs::write(profile.path().join(FILE), "not json")?;
        assert!(Saved::load(profile.path()) == (Saved::default(), true));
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
