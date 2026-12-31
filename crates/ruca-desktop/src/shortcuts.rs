//! Keyboard commands, named and bound as upstream does in `src/shared/keybindings`.

mod file;
mod fixed;
#[cfg(all(target_os = "macos", not(test)))]
mod input_source;
mod mission;
use eframe::egui::{self, Event, Key, KeyboardShortcut, ModifierNames, Modifiers};
pub(crate) use file::Keybindings;
pub(crate) use fixed::{FIXED, LINES, STEPS, fixed};
pub(crate) use mission::Probe;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::LazyLock};

/// Keys the user chose for a command, as the settings file keeps them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chord {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub command: bool,
    /// The key by the name egui gives it.
    pub key: String,
    /// Orca's double-tap: the one modifier above pressed twice, with no key.
    pub double_tap: bool,
}

/// A command's keys as the settings keep them: a list, since Orca allows several, and empty
/// for a command turned off. A single chord, as earlier builds kept one, still reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Bound {
    Many(Vec<Chord>),
    One(Chord),
}

impl Bound {
    pub fn chords(&self) -> &[Chord] {
        match self {
            Self::Many(chords) => chords,
            Self::One(chord) => std::slice::from_ref(chord),
        }
    }
}

impl From<Chord> for Bound {
    fn from(chord: Chord) -> Self {
        Self::One(chord)
    }
}

/// The user's keys by command, each named as its variant is.
pub type Chords = BTreeMap<String, Bound>;

impl Chord {
    /// The chord of a key press for `command`, or why it cannot have it.
    pub fn of(command: Command, modifiers: Modifiers, key: Key) -> Result<Self, &'static str> {
        let function = key.name().len() > 1 && key.name().starts_with('F');
        // Orca's Switch input source alone may have Shift with a key, as macOS's Shift+Space.
        let shift_only = command == Command::SwitchInputSource && modifiers.shift;
        // A bare key or Shift with one is what typing is made of.
        if !(modifiers.command || modifiers.ctrl || modifiers.alt || function || shift_only) {
            return Err("Hold Ctrl, Alt or Command with the key, or use a function key.");
        }
        Ok(Self::of_binding(modifiers, Some(key)))
    }

    /// The chord of a binding as it is, a usual one included; no key is a double-tap.
    pub fn of_binding(m: Modifiers, key: Option<Key>) -> Self {
        Self {
            alt: m.alt,
            ctrl: m.ctrl,
            shift: m.shift,
            command: m.command || m.mac_cmd,
            key: key
                .map(|key| unshifted(key, m).name().to_owned())
                .unwrap_or_default(),
            double_tap: key.is_none(),
        }
    }

    /// Its modifiers and key, no key for a double-tap; nothing for one this build cannot read.
    pub fn keys(&self) -> Option<(Modifiers, Option<Key>)> {
        let modifiers = Modifiers {
            alt: self.alt,
            ctrl: self.ctrl,
            shift: self.shift,
            mac_cmd: false,
            command: self.command,
        };
        if self.double_tap {
            let one = held(modifiers).iter().filter(|on| **on).count() == 1;
            return one.then_some((modifiers, None));
        }
        let key = unshifted(Key::from_name(&self.key)?, modifiers);
        Some((modifiers, Some(key)))
    }
}

/// The name a command's keys are kept under.
pub fn name(command: Command) -> String {
    format!("{command:?}")
}

/// The modifier keys a binding or a key press stands for here: Alt, Shift, Ctrl and Command.
/// egui's own comparison lets Ctrl+Command pass for Command, which two bindings must not.
fn held(modifiers: Modifiers) -> [bool; 4] {
    let Modifiers {
        alt,
        ctrl,
        shift,
        mac_cmd,
        command,
    } = modifiers;
    if cfg!(target_os = "macos") {
        [alt, shift, ctrl, command || mac_cmd]
    } else {
        [alt, shift, ctrl || command, false]
    }
}

/// egui names a bracket typed with Shift after its brace; bindings use the key's own name.
fn unshifted(key: Key, modifiers: Modifiers) -> Key {
    match key {
        Key::OpenCurlyBracket if modifiers.shift => Key::OpenBracket,
        Key::CloseCurlyBracket if modifiers.shift => Key::CloseBracket,
        key => key,
    }
}

/// Whether a key press is exactly these keys: one more modifier makes other keys.
fn is_press(actual: Key, with: Modifiers, modifiers: Modifiers, key: Key) -> bool {
    unshifted(actual, with) == key && held(with) == held(modifiers)
}

/// The commands these keys, or this double-tap with no key, belong to.
pub fn holders(
    chords: &Chords,
    modifiers: Modifiers,
    key: Option<Key>,
) -> impl Iterator<Item = Command> {
    let key = key.map(|key| unshifted(key, modifiers));
    bindings(chords)
        .into_iter()
        .filter(move |(_, bound, at)| *at == key && held(*bound) == held(modifiers))
        .map(|(command, ..)| command)
}

/// The other command these keys already belong to.
pub fn taken(
    chords: &Chords,
    modifiers: Modifiers,
    key: Option<Key>,
    by: Command,
) -> Option<Command> {
    holders(chords, modifiers, key).find(|command| *command != by)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    /// `tab.newTerminal`
    NewTerminal,
    /// `tab.newBrowser`
    NewBrowser,
    /// `tab.newBrowserSplitRight`
    NewBrowserSplitRight,
    /// `tab.newAgent`: the first agent offered, in a new tab
    NewAgent,
    /// `tab.newMarkdown` and `tab.openMarkdown`
    NewMarkdown,
    OpenMarkdown,
    /// `tab.nextSameType` and `tab.previousSameType`
    NextSameType,
    PreviousSameType,
    /// `tab.nextTerminal` and `tab.previousTerminal`
    NextTerminal,
    PreviousTerminal,
    /// `sidebar.focusWorktreeList`: the keyboard to the workspace list
    FocusWorkspaces,
    /// The keyboard to the next part of the window, as VS Code's Focus Next Part; Orca has none
    NextRegion,
    PreviousRegion,
    /// `tab.close`, which closes the pane in focus first
    CloseTab,
    /// `tab.closeAll`
    CloseAllTabs,
    /// `tab.reopenClosed`
    ReopenClosedTab,
    /// `tab.nextAllTypes`
    NextTab,
    /// `tab.previousAllTypes`
    PreviousTab,
    /// `tab.previousRecent`
    RecentTab,
    /// `tab.selectByIndex`, counted from one
    SelectTab(usize),
    /// `workspace.selectByIndex`: the sidebar's workspace at that place, counted from one
    SelectWorkspace(usize),
    /// `terminal.splitRight`
    SplitRight,
    /// `terminal.splitDown`
    SplitDown,
    /// `terminal.focusNextPane`
    NextPane,
    /// `terminal.focusPreviousPane`
    PreviousPane,
    /// `terminal.expandPane`
    ExpandPane,
    /// `tab.rename`: edit the active tab title or filename
    RenameTab,
    /// `editor.toggleChangesView`
    ToggleChangesView,
    /// `editor.replace`: Find with the field for the replacement
    ReplaceInEditor,
    /// `editor.toggleWordWrap`
    ToggleWordWrap,
    /// `editor.copyContext`: the selected code with its file and lines
    CopyContext,
    /// Follow the name at the caret in a source file.
    GoToDefinition,
    /// Return to the last position before a definition or symbol jump.
    SymbolBack,
    /// Monaco's `editor.action.gotoLine`, which Orca's editor has
    GoToLine,
    /// `terminal.search`
    Find,
    /// `sidebar.left.toggle`
    ToggleSidebar,
    /// `sidebar.right.toggle`
    ToggleRightSidebar,
    /// `sidebar.explorer.toggle`
    Explorer,
    /// `sidebar.sourceControl.toggle`
    SourceControl,
    /// `worktree.navigateUp`
    PreviousWorkspace,
    /// `worktree.navigateDown`
    NextWorkspace,
    /// `worktree.palette`
    JumpPalette,
    /// `worktree.quickOpen`
    QuickOpen,
    /// `sidebar.search.toggle`
    Search,
    /// `app.settings`
    Settings,
    /// `worktree.history.back`
    HistoryBack,
    /// `worktree.history.forward`
    HistoryForward,
    /// `workspace.create`
    NewWorkspace,
    /// `workspace.rename`
    RenameWorkspace,
    /// `sidebar.projects.toggleCollapse`
    CollapseProjects,
    /// `sidebar.ports.toggle`
    Ports,
    /// `workspace.openBoard`
    ToggleBoard,
    /// `sidebar.sleepingWorkspaces.toggle`
    ToggleSleeping,
    /// `view.tasks`
    OpenTasks,
    /// `sourceControl.sendReviewNotes`
    SendReviewNotes,
    /// `terminal.switchInputSource`: keys macOS switches the input source on, kept from a
    /// terminal
    SwitchInputSource,
    /// `terminal.clear`
    ClearTerminal,
    /// `terminal.equalizePaneSizes`
    EqualizePanes,
    /// `terminal.setTitle` and `terminal.clearPaneTitle`
    SetPaneTitle,
    ClearPaneTitle,
    /// `terminal.copySessionId`
    CopySessionId,
    /// `terminal.toggleNativeChat`
    SwitchChat,
    /// `tab.openQuickCommandsMenu`
    QuickCommands,
    /// `tab.moveLeft` and `tab.moveRight`
    MoveTabLeft,
    MoveTabRight,
    /// `sidebar.checks.toggle`
    Checks,
    /// `sidebar.childWorkspaces.toggle`
    ToggleChildren,
    /// `workspace.delete`: the workspace the list's keyboard is on
    DeleteWorkspace,
    /// `view.plugins`
    OpenPlugins,
    /// `fileExplorer.toggleDotfiles`
    ToggleDotfiles,
    /// `botItem.back`: from an item on a bot's Home to the list
    BotItemBack,
    /// `tab.newAgent.<id>`: this agent of the catalog in a new tab
    NewAgentTab(&'static str),
}

/// Orca's commands with no keys until the user gives them some.
const UNBOUND: &[Command] = &[
    Command::ToggleBoard,
    Command::ToggleSleeping,
    Command::OpenTasks,
    Command::SendReviewNotes,
    Command::SwitchInputSource,
    Command::ToggleChangesView,
    // Ctrl+Alt+letter can be AltGr text input on Windows and Linux.
    #[cfg(not(target_os = "macos"))]
    Command::NewBrowserSplitRight,
    // Leave Ctrl+R to the shell. Users can assign another chord in Settings.
    #[cfg(not(target_os = "macos"))]
    Command::RenameTab,
    Command::ClearTerminal,
    Command::EqualizePanes,
    Command::SetPaneTitle,
    Command::ClearPaneTitle,
    Command::CopySessionId,
    Command::QuickCommands,
    Command::MoveTabLeft,
    Command::MoveTabRight,
    Command::Checks,
    Command::ToggleChildren,
    // Orca's Command+[ is Previous pane's here, and its Alt+Left a shell's word to the left.
    Command::BotItemBack,
    // Orca's Option+Command+X arrives here as Cut.
    #[cfg(target_os = "macos")]
    Command::OpenPlugins,
];

/// The ID and the title of each agent's [`Command::NewAgentTab`].
static AGENT_TABS: LazyLock<BTreeMap<&'static str, (String, String)>> = LazyLock::new(|| {
    ruca_terminal::agents::ids()
        .map(|id| (id, (format!("tab.newAgent.{id}"), format!("New {id} tab"))))
        .collect()
});

fn unbound() -> impl Iterator<Item = Command> {
    let agents = AGENT_TABS.keys().map(|id| Command::NewAgentTab(id));
    UNBOUND.iter().copied().chain(agents)
}

/// The commands that act on something that is not always there: a pane's title, a neighbouring
/// tab, an installed agent. [`crate::Desktop::acts`] tells for each.
pub(crate) fn conditional() -> impl Iterator<Item = Command> {
    let agents = AGENT_TABS.keys().map(|id| Command::NewAgentTab(id));
    [
        Command::ClearTerminal,
        Command::EqualizePanes,
        Command::SetPaneTitle,
        Command::ClearPaneTitle,
        Command::CopySessionId,
        Command::SwitchChat,
        Command::QuickCommands,
        Command::MoveTabLeft,
        Command::MoveTabRight,
        Command::Checks,
        Command::ToggleChildren,
        Command::DeleteWorkspace,
        Command::ToggleDotfiles,
        Command::BotItemBack,
        Command::ReplaceInEditor,
        Command::ToggleWordWrap,
        Command::CopyContext,
        Command::GoToDefinition,
        Command::SymbolBack,
    ]
    .into_iter()
    .chain(agents)
}

/// The commands that came after users had chosen their keys. As Orca's `implicitDefaultYields`,
/// their usual keys give way to the same ones on another command in the user's file. So do keys
/// the file has for them: until they came, nothing in it was read for them.
fn later(command: Command) -> bool {
    use Command::{NextRegion, OpenPlugins, PreviousRegion};
    matches!(command, OpenPlugins | NextRegion | PreviousRegion)
        || conditional().any(|c| c == command)
}

impl Command {
    /// What the command does, as the settings page lists it.
    /// Orca's group of the command on the shortcuts page.
    pub fn group(self) -> &'static str {
        match self {
            Self::NewTerminal
            | Self::NewBrowser
            | Self::NewBrowserSplitRight
            | Self::NewAgent
            | Self::NewMarkdown
            | Self::OpenMarkdown
            | Self::CloseTab
            | Self::CloseAllTabs
            | Self::ReopenClosedTab
            | Self::RenameTab
            | Self::MoveTabLeft
            | Self::MoveTabRight => "Tabs",
            Self::NextSameType
            | Self::PreviousSameType
            | Self::NextTerminal
            | Self::PreviousTerminal
            | Self::NextTab
            | Self::PreviousTab
            | Self::RecentTab
            | Self::SelectTab(_) => "Tab Navigation",
            Self::SplitRight
            | Self::SplitDown
            | Self::NextPane
            | Self::PreviousPane
            | Self::ExpandPane
            | Self::Find
            | Self::SwitchInputSource
            | Self::ClearTerminal
            | Self::EqualizePanes
            | Self::SetPaneTitle
            | Self::ClearPaneTitle
            | Self::CopySessionId => "Terminal Panes",
            Self::SwitchChat => "Chat",
            Self::QuickCommands => "Quick Commands",
            Self::ToggleChangesView
            | Self::GoToLine
            | Self::ReplaceInEditor
            | Self::ToggleWordWrap
            | Self::GoToDefinition
            | Self::SymbolBack
            | Self::CopyContext => "Editors",
            Self::ToggleDotfiles => "File Explorer",
            Self::BotItemBack => "Bots",
            Self::NewAgentTab(_) => "Agents",
            _ => "Global",
        }
    }

    /// Whether the command still runs while a terminal has the keyboard, as Orca keeps pane
    /// and terminal-tab navigation, what acts on a pane and the board's toggle there; the
    /// others yield to the terminal under Terminal first.
    pub fn in_terminal(self) -> bool {
        matches!(
            self,
            Self::NextTerminal
                | Self::PreviousTerminal
                | Self::RecentTab
                | Self::NextPane
                | Self::PreviousPane
                | Self::NextRegion
                | Self::PreviousRegion
                | Self::ExpandPane
                | Self::ToggleBoard
                | Self::EqualizePanes
                | Self::SetPaneTitle
                | Self::ClearPaneTitle
                | Self::CopySessionId
                | Self::SwitchChat
        )
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::NewTerminal => "New terminal tab",
            Self::NewBrowser => "New browser tab",
            Self::NewBrowserSplitRight => "New browser tab in right split",
            Self::NewAgent => "New agent tab (default agent)",
            Self::NewMarkdown => "New markdown tab",
            Self::OpenMarkdown => "Open markdown tab",
            Self::NextSameType => "Next tab (same type)",
            Self::PreviousSameType => "Previous tab (same type)",
            Self::NextTerminal => "Next terminal tab",
            Self::PreviousTerminal => "Previous terminal tab",
            Self::FocusWorkspaces => "Focus worktree list",
            Self::NextRegion => "Focus next part of the window",
            Self::PreviousRegion => "Focus previous part of the window",
            Self::CloseTab => "Close pane or tab",
            Self::CloseAllTabs => "Close all editor tabs",
            Self::ReopenClosedTab => "Reopen closed tab",
            Self::NextTab => "Next tab",
            Self::PreviousTab => "Previous tab",
            Self::RecentTab => "Most recent tab",
            Self::SelectTab(_) => "Go to tab by number",
            Self::SelectWorkspace(_) => "Select workspace 1–9",
            Self::SplitRight => "Split pane right",
            Self::SplitDown => "Split pane down",
            Self::NextPane => "Next pane",
            Self::PreviousPane => "Previous pane",
            Self::ExpandPane => "Expand or restore pane",
            Self::RenameTab => "Rename active tab",
            Self::ToggleChangesView => "Toggle changes view",
            Self::ReplaceInEditor => "Replace in editor",
            Self::ToggleWordWrap => "Toggle word wrap",
            Self::CopyContext => "Copy context",
            Self::GoToLine => "Go to line/column",
            Self::GoToDefinition => "Go to Definition",
            Self::SymbolBack => "Go back to previous location",
            Self::Find => "Find in terminal, file, diff, chat or Explorer",
            Self::ToggleSidebar => "Toggle left sidebar",
            Self::ToggleRightSidebar => "Toggle right sidebar",
            Self::Explorer => "Show Explorer",
            Self::SourceControl => "Show source control",
            Self::PreviousWorkspace => "Previous workspace",
            Self::NextWorkspace => "Next workspace",
            Self::JumpPalette => "Jump to workspace",
            Self::QuickOpen => "Go to file",
            Self::Search => "Search files",
            Self::Settings => "Open settings",
            Self::HistoryBack => "Back to the workspace before",
            Self::HistoryForward => "Forward to the workspace after",
            Self::NewWorkspace => "Create worktree",
            Self::RenameWorkspace => "Rename worktree",
            Self::CollapseProjects => "Collapse or expand all projects",
            Self::Ports => "Show ports",
            Self::ToggleBoard => "Toggle workspace board",
            Self::ToggleSleeping => "Toggle sleeping workspaces",
            Self::OpenTasks => "Open tasks",
            Self::SendReviewNotes => "Send review notes to agent",
            Self::SwitchInputSource => "Switch input source / language (native)",
            Self::ClearTerminal => "Clear active pane",
            Self::EqualizePanes => "Equalize pane sizes",
            Self::SetPaneTitle => "Set title…",
            Self::ClearPaneTitle => "Clear pane title",
            Self::CopySessionId => "Copy Session ID",
            Self::SwitchChat => "Switch between Chat UI and terminal",
            Self::QuickCommands => "Toggle Quick Commands menu",
            Self::MoveTabLeft => "Move active tab left",
            Self::MoveTabRight => "Move active tab right",
            Self::Checks => "Show checks",
            Self::ToggleChildren => "Toggle child workspaces",
            Self::DeleteWorkspace => "Delete workspace",
            Self::OpenPlugins => "Open plugins",
            Self::ToggleDotfiles => "Toggle dotfiles",
            Self::BotItemBack => "Back to items",
            Self::NewAgentTab(id) => &AGENT_TABS[id].1,
        }
    }
}

/// The keys of `command` as the platform writes them, such as `⌘B`, for tooltips and menus.
pub fn keys(ctx: &egui::Context, chords: &Chords, command: Command) -> Option<String> {
    current(chords, command)
        .first()
        .map(|chord| said(ctx, chord))
}

/// How a chord reads on this platform, such as `⌘B`; Orca writes a double-tap as the
/// modifier twice, `⇧ ⇧`.
pub fn said(ctx: &egui::Context, chord: &Chord) -> String {
    match chord.keys() {
        Some((modifiers, Some(key))) => ctx.format_shortcut(&KeyboardShortcut::new(modifiers, key)),
        Some((modifiers, None)) => {
            let once = ctx.format_modifiers(modifiers);
            format!("{once} {once}")
        }
        None => String::new(),
    }
}

/// Where the bindings are handed to code drawn without the settings, such as a pane's menu.
const SHARED: &str = "shortcut-chords";
pub const OPEN_POLICY: &str = "show-terminal-shortcut-policy";

/// Hands this frame's bindings to [`shared_keys`].
pub fn share(ctx: &egui::Context, chords: &Chords) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(SHARED), chords.clone()));
}

/// The keys of `command` by the bindings [`share`] handed over, or nothing.
pub fn shared_keys(ctx: &egui::Context, command: Command) -> String {
    keys(ctx, &shared(ctx), command).unwrap_or_default()
}

fn shared(ctx: &egui::Context) -> Chords {
    ctx.data(|d| d.get_temp(egui::Id::new(SHARED)))
        .unwrap_or_default()
}

/// The keys of `command` in words, such as `Cmd+F6`, for a screen reader.
pub fn spoken(ctx: &egui::Context, command: Command) -> Option<String> {
    let (modifiers, key) = current(&shared(ctx), command).first()?.keys()?;
    let (names, mac) = (ModifierNames::NAMES, cfg!(target_os = "macos"));
    Some(match key {
        Some(key) => KeyboardShortcut::new(modifiers, key).format(&names, mac),
        None => format!("{} twice", names.format(&modifiers, mac)),
    })
}

pub fn shared_tip(ctx: &egui::Context, label: &str, command: Command) -> String {
    let keys = shared_keys(ctx, command);
    if keys.is_empty() {
        label.to_owned()
    } else {
        format!("{label}  {keys}")
    }
}

/// Adds a menu row with the keys of its command, which are no part of its name.
pub fn menu_row(
    ui: &mut egui::Ui,
    row: egui::Button<'_>,
    label: &str,
    command: Command,
    enabled: bool,
) -> egui::Response {
    let keys = shared_keys(ui.ctx(), command);
    if keys.is_empty() {
        return ui.add_enabled(enabled, row);
    }
    let row = ui.add_enabled(enabled, row.shortcut_text(keys.clone()));
    ui.ctx().accesskit_node_builder(row.id, |node| {
        node.set_label(label);
        node.set_keyboard_shortcut(keys);
    });
    row
}

/// `label` with the keys of `command` after it, as Orca's tooltips show them.
pub fn tip(ctx: &egui::Context, chords: &Chords, label: &str, command: Command) -> String {
    match keys(ctx, chords, command) {
        Some(keys) => format!("{label}  {keys}"),
        None => label.to_owned(),
    }
}

/// Each command once with all its keys, none for one turned off, for the settings page. The
/// nine tab numbers share a row.
pub fn listed(chords: &Chords) -> Vec<(Command, Vec<Chord>)> {
    let all = bindings(chords);
    let mut listed: Vec<(Command, Vec<Chord>)> = vec![];
    for command in defaults().into_iter().map(|(c, ..)| c).chain(unbound()) {
        let shared = matches!(
            command,
            Command::SelectTab(number) | Command::SelectWorkspace(number) if number > 1
        );
        if shared || listed.iter().any(|(c, _)| *c == command) {
            continue;
        }
        let keys = all
            .iter()
            .filter(|(c, ..)| *c == command)
            .map(|(_, modifiers, key)| Chord::of_binding(*modifiers, *key))
            .collect();
        listed.push((command, keys));
    }
    listed
}

/// The keys a command has now, as chords to change: the user's, or else its usual ones.
pub fn current(chords: &Chords, command: Command) -> Vec<Chord> {
    // Only the Settings table groups numbered commands under the first row.
    // A shortcut notice needs the exact key of the command that was taken.
    bindings(chords)
        .into_iter()
        .filter(|(c, ..)| *c == command)
        .map(|(_, modifiers, key)| Chord::of_binding(modifiers, key))
        .collect()
}

/// Whether the user changed a command's keys: Orca's Modified.
pub fn modified(chords: &Chords, command: Command) -> bool {
    chords.contains_key(&name(command))
}

/// Whether a command shares keys with another, or has keys that always do something else:
/// Orca's Conflicts.
pub fn conflicts(chords: &Chords, command: Command) -> bool {
    bindings(chords)
        .into_iter()
        .filter(|(c, ..)| *c == command)
        .any(|(_, modifiers, key)| {
            taken(chords, modifiers, key, command).is_some() || fixed(modifiers, key).is_some()
        })
}

/// Orca's warning on a row whose keys macOS takes first.
pub const MISSION_CONTROL: &str =
    "Blocked by Mission Control. Remap here or change it in System Settings.";

/// Whether Mission Control has any of the keys of `command`'s row, as resolved for the live layout.
/// The nine tab or workspace numbers count for their one row.
pub fn blocked(chords: &Chords, command: Command, system: &[(Modifiers, Key)]) -> bool {
    bindings(chords).into_iter().any(|(c, modifiers, key)| {
        let numbered = !matches!(command, Command::NewAgentTab(_))
            && std::mem::discriminant(&c) == std::mem::discriminant(&command);
        (c == command || numbered)
            && system
                .iter()
                .any(|(m, k)| Some(*k) == key && held(*m) == held(modifiers))
    })
}

/// The binding of each command on this platform, with the user's keys in place of the usual
/// ones; no key is a double-tap of the modifier. Some also run with Shift added, so the ones
/// that ask for the most modifiers come first.
fn bindings(chords: &Chords) -> Vec<(Command, Modifiers, Option<Key>)> {
    let mut bindings: Vec<(Command, Modifiers, Option<Key>)> = vec![];
    // The commands with keys of the user's, and those keys.
    let (mut changed, mut given) = (vec![], vec![]);
    let usual = defaults().into_iter().map(|(c, m, k)| (c, Some((m, k))));
    // A name this build does not know, or a key it cannot read, changes nothing.
    for (command, usual) in usual.chain(unbound().map(|c| (c, None))) {
        let usual = usual.map(|(modifiers, key)| (command, modifiers, Some(key)));
        // The user's keys stand for every usual key of a command with several.
        if changed.contains(&command) {
            continue;
        }
        let bound = (!chords.is_empty()).then(|| chords.get(&name(command)));
        let Some(bound) = bound.flatten() else {
            bindings.extend(usual);
            continue;
        };
        let chosen: Vec<_> = bound.chords().iter().filter_map(Chord::keys).collect();
        if chosen.is_empty() && matches!(bound, Bound::One(_)) {
            bindings.extend(usual);
            continue;
        }
        changed.push(command);
        given.extend(chosen.iter().map(|(m, k)| (held(*m), *k)));
        bindings.extend(chosen.into_iter().map(|(m, k)| (command, m, k)));
    }
    bindings.retain(|(command, modifiers, key)| {
        !given.contains(&(held(*modifiers), *key)) || changed.contains(command) || !later(*command)
    });
    bindings.sort_by_key(|(_, modifiers, _)| {
        std::cmp::Reverse(held(*modifiers).iter().filter(|on| **on).count())
    });
    bindings
}

fn defaults() -> Vec<(Command, Modifiers, Key)> {
    let mac = cfg!(target_os = "macos");
    let (command, shift, alt) = (Modifiers::COMMAND, Modifiers::SHIFT, Modifiers::ALT);
    let mut bindings = vec![
        // Ctrl+D is end-of-input in a shell, so the other platforms add Shift.
        (
            Command::SplitDown,
            if mac { command | shift } else { alt | shift },
            Key::D,
        ),
        (
            Command::SplitRight,
            if mac { command } else { command | shift },
            Key::D,
        ),
        (Command::ExpandPane, command | shift, Key::Enter),
        (Command::ReopenClosedTab, command | shift, Key::T),
        (Command::NewTerminal, command, Key::T),
        (Command::CloseAllTabs, command | alt, Key::W),
        (Command::CloseTab, command, Key::W),
        (Command::NextTab, command | shift, Key::CloseBracket),
        (Command::PreviousTab, command | shift, Key::OpenBracket),
        (Command::NextPane, command, Key::CloseBracket),
        (Command::PreviousPane, command, Key::OpenBracket),
        (Command::RecentTab, Modifiers::CTRL, Key::Tab),
        (Command::Search, command | shift, Key::F),
        (Command::Find, command, Key::F),
        (
            Command::CollapseProjects,
            if mac { command | alt } else { command | shift },
            if mac { Key::P } else { Key::H },
        ),
        (Command::QuickOpen, command, Key::P),
        (Command::NewBrowser, command | shift, Key::B),
        (Command::ToggleSidebar, command, Key::B),
        (Command::ToggleRightSidebar, command, Key::L),
        (Command::Explorer, command | shift, Key::E),
        (Command::SourceControl, command | shift, Key::G),
        (Command::PreviousWorkspace, command | shift, Key::ArrowUp),
        (Command::NextWorkspace, command | shift, Key::ArrowDown),
        (Command::JumpPalette, command, Key::K),
        (Command::HistoryBack, command | alt, Key::ArrowLeft),
        (Command::HistoryForward, command | alt, Key::ArrowRight),
        (Command::NewWorkspace, command, Key::N),
    ];
    let digits = [
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ];
    bindings.extend([
        (Command::NextSameType, command | alt, Key::CloseBracket),
        (Command::PreviousSameType, command | alt, Key::OpenBracket),
        (Command::NextTerminal, Modifiers::CTRL, Key::PageDown),
        (Command::PreviousTerminal, Modifiers::CTRL, Key::PageUp),
        (Command::NewMarkdown, command | shift, Key::M),
        (Command::OpenMarkdown, command | shift, Key::O),
        (Command::FocusWorkspaces, command | shift, Key::Num0),
        // VS Code has F6 without Command. Midnight Commander, htop and byobu need that one.
        (Command::NextRegion, command, Key::F6),
        (Command::PreviousRegion, command | shift, Key::F6),
        (Command::DeleteWorkspace, command | shift, Key::Backspace),
        (Command::ToggleDotfiles, command | shift, Key::Period),
        (Command::SwitchChat, command | shift, Key::J),
        (
            Command::ReplaceInEditor,
            if mac { command | alt } else { command },
            if mac { Key::F } else { Key::H },
        ),
        (Command::ToggleWordWrap, alt, Key::Z),
        (Command::CopyContext, command | alt, Key::C),
    ]);
    // Only macOS has a convention for this key; elsewhere a terminal program may want it.
    if mac {
        // Orca binds a new agent tab on macOS alone.
        bindings.push((Command::NewAgent, command | alt, Key::T));
        bindings.push((Command::NewBrowserSplitRight, command | alt, Key::B));
        bindings.push((Command::Settings, command, Key::Comma));
        // Upstream binds these on macOS alone: the other platforms have no free chord.
        bindings.push((Command::RenameWorkspace, command | alt, Key::R));
        bindings.push((Command::RenameTab, command, Key::R));
        bindings.push((Command::Ports, command | shift, Key::I));
    } else {
        // Orca's first keys for it there; J is what it has besides.
        bindings.push((Command::SwitchChat, command | shift, Key::F11));
        bindings.push((Command::OpenPlugins, command | shift, Key::Y));
    }
    for (index, key) in digits.into_iter().enumerate() {
        let modifiers = if mac { Modifiers::CTRL } else { alt };
        bindings.push((Command::SelectTab(index + 1), modifiers, key));
        // Orca's Mod+1–9: Command on macOS, Ctrl elsewhere.
        bindings.push((Command::SelectWorkspace(index + 1), command, key));
    }
    // Control on macOS, too. Last, so that it takes no keys the user gave another command.
    bindings.push((Command::GoToLine, Modifiers::CTRL, Key::G));
    bindings.push((Command::GoToDefinition, Modifiers::NONE, Key::F12));
    bindings.push((Command::SymbolBack, Modifiers::SHIFT, Key::F12));
    bindings
}

#[cfg(test)]
pub fn pressed(
    ctx: &egui::Context,
    chords: &Chords,
    terminal_first: bool,
    tapped: Option<Modifiers>,
) -> Option<Command> {
    pressed_at(ctx, chords, terminal_first, tapped, &[], false).map(|(command, _)| command)
}

/// The command whose keys were pressed this frame, or whose modifier was `tapped` twice. The
/// key press is consumed, so the widget in focus, a terminal included, does not see it.
/// With Orca's Terminal first and a terminal in focus, only the commands that still run
/// there are taken; the terminal gets the other keys. The keys of a command in `away`, one
/// for an editor while none has the keyboard, stay where they are. `composing` says the chat
/// composer has the keyboard.
pub fn pressed_at(
    ctx: &egui::Context,
    chords: &Chords,
    terminal_first: bool,
    tapped: Option<Modifiers>,
    away: &[Command],
    composing: bool,
) -> Option<(Command, usize)> {
    // Terminal Find and other editable fields keep their keys while typing.
    let editing = ctx
        .memory(|m| m.focused())
        .is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some());
    // Orca's Switch input source runs nothing: its keys are the system's.
    let mut bindings = bindings(chords)
        .into_iter()
        .filter(|(command, ..)| *command != Command::SwitchInputSource)
        // A shortcut assigned to an editor must not steal input from another surface.
        .filter(|(command, ..)| !away.contains(command))
        .filter(|(command, ..)| {
            !editing || !matches!(command, Command::NextPane | Command::PreviousPane)
        })
        // In a field the usual keys select to its start or end. As in Orca, the composer
        // gives them up, and other keys chosen for these commands run everywhere.
        .filter(|(command, modifiers, key)| {
            !editing
                || composing
                || !matches!(command, Command::NextWorkspace | Command::PreviousWorkspace)
                || !matches!(key, Some(Key::ArrowUp | Key::ArrowDown))
                || held(*modifiers) != held(Modifiers::COMMAND | Modifiers::SHIFT)
        });
    // A modifier alone types nothing, so a double-tap runs whatever has the keyboard.
    if let Some(tapped) = tapped {
        return bindings
            .find(|(_, modifiers, key)| key.is_none() && held(*modifiers) == held(tapped))
            .map(|(command, ..)| (command, 0));
    }
    ctx.input_mut(|input| {
        bindings
            .filter(|(command, ..)| !terminal_first || command.in_terminal())
            .find_map(|(command, modifiers, key)| {
                consume_press(&mut input.events, chords, command, modifiers, key?)
            })
            .flatten()
    })
}

/// Takes every press of exactly these keys from the input, and tells how many there were.
pub fn take(ctx: &egui::Context, modifiers: Modifiers, key: Key) -> usize {
    ctx.input_mut(|input| {
        let before = input.events.len();
        input.events.retain(|event| {
            !matches!(event, Event::Key { key: actual, pressed: true, modifiers: with, .. }
                if is_press(*actual, *with, modifiers, key))
        });
        before - input.events.len()
    })
}

/// A held shortcut must not keep starting shells, closing tabs or moving one.
fn runs_once(command: Command) -> bool {
    matches!(
        command,
        Command::NewTerminal
            | Command::NewAgent
            | Command::NewBrowser
            | Command::NewBrowserSplitRight
            | Command::NewMarkdown
            | Command::OpenMarkdown
            | Command::CloseTab
            | Command::CloseAllTabs
            | Command::ReopenClosedTab
            | Command::ToggleChangesView
    ) || later(command)
}

/// Keep the position of the first matching press. The caller uses it to
/// separate input for the two tabs when a frame spans a switch.
fn consume_press(
    events: &mut Vec<Event>,
    chords: &Chords,
    command: Command,
    modifiers: Modifiers,
    key: Key,
) -> Option<Option<(Command, usize)>> {
    // Shift reverses the recent tabs, and Orca's Create worktree also has it.
    let shifts = matches!(command, Command::RecentTab | Command::NewWorkspace);
    let matches_key = |actual: Key, physical: Option<Key>, m: Modifiers| {
        // With Shift the period key types a colon on a German keyboard and many others.
        let period = (actual, physical) == (Key::Colon, Some(Key::Period)) && key == Key::Period;
        let actual = if period { key } else { actual };
        is_press(actual, m, modifiers, key)
            || shifts && is_press(actual, m, modifiers | Modifiers::SHIFT, key)
    };
    // On a Mac, Option and a letter write a character, and egui tells the key by its place only.
    // Option+Z writes Ω on most keyboards, wherever Z is, and only a z on a Korean one. Where these
    // keys write something else, such as a Polish ż, they are needed for that. Keys the user chose
    // are taken by their place.
    let writes = cfg!(target_os = "macos")
        && command == Command::ToggleWordWrap
        && !modified(chords, command);
    let of_another = |m, key| holders(chords, m, Some(key)).any(|other| other != command);
    let is_hit = |at: &usize| match &events[*at] {
        Event::Key {
            key: actual,
            physical_key: physical,
            pressed: true,
            modifiers: m,
            ..
        } => match events.get(at + 1) {
            Some(Event::Text(text)) if writes => {
                held(*m) == held(modifiers)
                    && matches!(text.as_str(), "Ω" | "z")
                    && !of_another(*m, *actual)
            }
            _ => matches_key(*actual, *physical, *m),
        },
        _ => false,
    };
    let hits: Vec<usize> = (0..events.len()).filter(is_hit).collect();
    let first_at = *hits.first()?;
    let mut first = !runs_once(command);
    let mut at = 0..;
    let mut paired = false;
    events.retain(|event| {
        // With Alt, and neither Ctrl nor Command, egui-winit sends the character a key types
        // right after its press.
        let typed = std::mem::take(&mut paired) && matches!(event, Event::Text(_));
        if at.next().is_some_and(|at| hits.contains(&at))
            && let Event::Key {
                repeat,
                modifiers: m,
                ..
            } = event
        {
            let [alt, _, ctrl, command] = held(*m);
            paired = alt && !ctrl && !command;
            first |= !*repeat;
            return false;
        }
        !typed
    });
    Some(first.then_some((command, first_at)))
}

/// The front document gets the same configurable Find and Close keys as a tab.
pub(crate) fn document_key(ctx: &egui::Context, chords: &Chords, command: Command) -> bool {
    if !ctx.input(|i| {
        i.events
            .iter()
            .any(|event| matches!(event, Event::Key { pressed: true, .. }))
    }) {
        return false;
    }
    let bindings = current(chords, command);
    ctx.input_mut(|i| {
        bindings
            .into_iter()
            .find_map(|chord| {
                let (modifiers, key) = chord.keys()?;
                consume_press(&mut i.events, chords, command, modifiers, key?)
            })
            .flatten()
            .is_some()
    })
}

/// A system shortcut can be consumed before the event reaches Ruca. For a
/// binding that does arrive, ask the operating system for the next enabled keyboard.
/// Keep the entire key lifecycle out of the shell, including a key-up after
/// Shift is released or the selected keyboard has changed.
pub fn leave_to_system(ctx: &egui::Context, chords: &Chords) {
    if !cfg!(any(target_os = "macos", windows)) {
        // A keybinding imported from another platform must still reach this terminal.
        return;
    }
    let switch = take_input_chord(ctx, chords);
    #[cfg(all(target_os = "macos", not(test)))]
    if switch && !input_source::next() {
        crate::toast::info(
            ctx,
            "No other input source could be selected. Check System Settings → Keyboard → Input Sources.",
        );
    }
    #[cfg(all(windows, not(test)))]
    if switch && !next_windows_keyboard() {
        crate::toast::info(
            ctx,
            "No other keyboard layout could be selected. Check Settings → Time & language.",
        );
    }
    #[cfg(any(not(any(target_os = "macos", windows)), test))]
    let _ = switch;
}

#[cfg(all(windows, not(test)))]
fn next_windows_keyboard() -> bool {
    use windows_sys::Win32::UI::{
        Input::KeyboardAndMouse::{ActivateKeyboardLayout, GetKeyboardLayout},
        WindowsAndMessaging::HKL_NEXT,
    };
    // SAFETY: called on the focused window's UI thread. HKL_NEXT is a documented
    // pseudo handle. Flags zero limits the change to this thread.
    unsafe {
        let previous = ActivateKeyboardLayout(HKL_NEXT as usize as *mut _, 0);
        !previous.is_null() && GetKeyboardLayout(0) != previous
    }
}

fn take_input_chord(ctx: &egui::Context, chords: &Chords) -> bool {
    let ours: Vec<_> = bindings(chords)
        .into_iter()
        .filter(|(command, _, key)| *command == Command::SwitchInputSource && key.is_some())
        .collect();
    if ours.is_empty() {
        return false;
    }
    let id = egui::Id::new("held-input-source-chord");
    let mut held = ctx.data(|d| d.get_temp::<Vec<Key>>(id)).unwrap_or_default();
    let mut switch = false;
    ctx.input_mut(|input| {
        let mut typed_by_ours = false;
        input.events.retain(|event| {
            let drop = match event {
                Event::Key {
                    key,
                    physical_key,
                    pressed,
                    repeat,
                    modifiers,
                } => {
                    let actual = physical_key.unwrap_or(*key);
                    let prior = held.contains(&actual);
                    let bound = ours
                        .iter()
                        .any(|(_, m, k)| k.is_some_and(|k| is_press(*key, *modifiers, *m, k)));
                    if !pressed {
                        held.retain(|k| *k != actual);
                    } else if !repeat {
                        held.retain(|k| *k != actual);
                        if bound {
                            held.push(actual);
                            switch = true;
                        }
                    }
                    bound || prior && (!pressed || *repeat)
                }
                Event::Text(_) => typed_by_ours,
                Event::WindowFocused(false) => {
                    held.clear();
                    false
                }
                _ => false,
            };
            typed_by_ours = drop && matches!(event, Event::Key { pressed: true, .. });
            !drop
        });
        if !input.focused {
            held.clear();
            switch = false;
        }
    });
    ctx.data_mut(|d| d.insert_temp(id, held));
    switch
}

/// Orca's double-tap of a modifier: pressed alone, let go, and pressed alone again within
/// 300 ms of letting go. egui has no key event for a modifier, so this follows the modifiers
/// held from one frame to the next.
#[derive(Default)]
pub struct Taps {
    held: [bool; 4],
    /// The modifier pressed alone, and when it was let go.
    alone: Option<([bool; 4], Option<f64>)>,
    /// The modifier double-tapped this frame.
    pub tapped: Option<Modifiers>,
}

impl Taps {
    /// Follows this frame's input. Another key, text, a second modifier or the window losing
    /// focus starts over, so typing with a modifier held never makes a double-tap; nothing is
    /// held back meanwhile, so a single press is not slowed.
    pub fn step(&mut self, input: &egui::InputState) {
        let now = held(input.modifiers);
        let before = std::mem::replace(&mut self.held, now);
        self.tapped = None;
        let typed = input.events.iter().any(|event| {
            matches!(
                event,
                Event::Key { .. }
                    | Event::Text(_)
                    | Event::Ime(_)
                    | Event::Copy
                    | Event::Cut
                    | Event::Paste(_)
            )
        });
        if typed || !input.focused {
            self.alone = None;
            return;
        }
        if now == before {
            return;
        }
        let alone = before == [false; 4] && now.iter().filter(|on| **on).count() == 1;
        self.alone = match self.alone {
            Some((one, None)) if before == one && now == [false; 4] => {
                Some((one, Some(input.time)))
            }
            Some((one, Some(up))) if alone && now == one && input.time - up <= 0.3 => {
                let [alt, shift, ctrl, command] = one;
                self.tapped = Some(Modifiers {
                    alt,
                    ctrl,
                    shift,
                    mac_cmd: false,
                    command,
                });
                None
            }
            _ => alone.then_some((now, None)),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame's input: `modifiers` held, and `key` pressed with them when there is one.
    fn frame(modifiers: Modifiers, key: Option<Key>) -> egui::RawInput {
        let press = key.map(|key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
        egui::RawInput {
            modifiers,
            events: press.into_iter().collect(),
            ..Default::default()
        }
    }

    /// The command run by one frame of keys, or by a double-tap of `tapped`.
    fn press(
        chords: &Chords,
        input: egui::RawInput,
        terminal_first: bool,
        tapped: Option<Modifiers>,
    ) -> Option<Command> {
        let mut found = None;
        let _ = egui::Context::default().run(input, |ctx| {
            found = pressed(ctx, chords, terminal_first, tapped)
        });
        found
    }

    /// Each binding pressed in turn: none may land on another's command.
    fn each_reaches_its_own(chords: &Chords) {
        for (command, modifiers, key) in bindings(chords) {
            // Its keys are the system's: nothing runs on them.
            if command == Command::SwitchInputSource {
                continue;
            }
            let tapped = key.is_none().then_some(modifiers);
            assert_eq!(
                press(chords, frame(modifiers, key), false, tapped),
                Some(command),
                "a broader binding shadows {command:?}"
            );
        }
    }

    #[test]
    fn every_binding_reaches_its_own_command() {
        each_reaches_its_own(&Chords::new());
    }

    #[test]
    fn shift_with_a_bracket_arrives_as_a_brace_and_is_still_that_bracket() {
        let (none, both) = (Chords::new(), Modifiers::COMMAND | Modifiers::SHIFT);
        for (brace, bracket, command) in [
            (Key::CloseCurlyBracket, Key::CloseBracket, Command::NextTab),
            (
                Key::OpenCurlyBracket,
                Key::OpenBracket,
                Command::PreviousTab,
            ),
        ] {
            let ran = press(&none, frame(both, Some(brace)), false, None);
            assert_eq!(ran, Some(command));
            // Recorded, it is the usual shortcut, and it is taken.
            let recorded = Chord::of(command, both, brace).unwrap();
            assert_eq!(current(&none, command), [recorded]);
            let other = taken(&none, both, Some(brace), Command::Find);
            assert_eq!(other, Some(command));
            // An earlier build saved the brace.
            let saved = Chord {
                key: brace.name().into(),
                ..Chord::of_binding(both, Some(bracket))
            };
            assert_eq!(saved.keys(), Some((both, Some(bracket))));
        }
    }

    #[test]
    fn a_period_that_shift_makes_a_colon_is_still_that_key() {
        let both = Modifiers::COMMAND | Modifiers::SHIFT;
        // A colon is on the period key of a German keyboard, and beside L on an American one.
        for (at, ran) in [
            (Key::Period, Some(Command::ToggleDotfiles)),
            (Key::Semicolon, None),
        ] {
            let mut input = frame(both, Some(Key::Colon));
            if let Event::Key { physical_key, .. } = &mut input.events[0] {
                *physical_key = Some(at);
            }
            assert_eq!(press(&Chords::new(), input, false, None), ran);
        }
    }

    #[test]
    fn one_more_modifier_makes_other_keys() {
        let (command, shift, alt) = (Modifiers::COMMAND, Modifiers::SHIFT, Modifiers::ALT);
        let off = Chords::from([(name(Command::ReopenClosedTab), Bound::Many(vec![]))]);
        for (modifiers, key) in [
            (command | shift, Key::T),
            (command | shift, Key::W),
            (command | shift, Key::L),
            (command | alt, Key::G),
        ] {
            let _ = egui::Context::default().run(frame(modifiers, Some(key)), |ctx| {
                assert_eq!(pressed(ctx, &off, false, None), None, "{key:?}");
                assert!(ctx.input(|i| i.key_pressed(key)));
            });
        }
        // Shift reverses the recent tabs, and Orca's Create worktree has it too.
        let ran = |modifiers, key| press(&off, frame(modifiers, Some(key)), false, None);
        assert_eq!(
            ran(Modifiers::CTRL | shift, Key::Tab),
            Some(Command::RecentTab)
        );
        assert_eq!(ran(command | shift, Key::N), Some(Command::NewWorkspace));
    }

    #[test]
    fn a_field_keeps_select_to_the_end_but_the_composer_gives_it_up() {
        let next = Command::NextWorkspace;
        let usual = Modifiers::COMMAND | Modifiers::SHIFT;
        let chosen = Modifiers::COMMAND | Modifiers::ALT;
        let other = Chord::of(next, chosen, Key::ArrowDown).unwrap();
        let changed = Chords::from([(name(next), other.into())]);
        for (chords, modifiers, composing, expected) in [
            (&Chords::new(), usual, false, None),
            (&Chords::new(), usual, true, Some(next)),
            (&changed, chosen, false, Some(next)),
        ] {
            let ctx = egui::Context::default();
            let mut text = String::from("one\ntwo");
            let mut draw = |ctx: &egui::Context| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| ui.text_edit_multiline(&mut text).request_focus());
            };
            let _ = ctx.run(frame(Modifiers::NONE, None), &mut draw);
            let _ = ctx.run(frame(modifiers, Some(Key::ArrowDown)), |ctx| {
                let found = pressed_at(ctx, chords, false, None, &[], composing);
                assert_eq!(found.map(|(command, _)| command), expected);
                draw(ctx);
            });
        }
    }

    #[test]
    fn an_editor_s_command_takes_only_its_exact_binding_and_only_there() {
        let action = Command::ToggleChangesView;
        let chord = Chord::of(action, Modifiers::COMMAND, Key::Z).unwrap();
        let keys = Chords::from([(name(action), chord.into())]);
        let line = Command::GoToLine;
        let none: &[Command] = &[];
        for (away, modifiers, key) in [
            (&[action][..], Modifiers::COMMAND, Key::Z),
            (none, Modifiers::COMMAND | Modifiers::SHIFT, Key::Z),
            (none, Modifiers::COMMAND | Modifiers::ALT, Key::Z),
            // A shell rings its bell or aborts on these.
            (&[line][..], Modifiers::CTRL, Key::G),
        ] {
            let _ = egui::Context::default().run(frame(modifiers, Some(key)), |ctx| {
                assert_eq!(pressed_at(ctx, &keys, false, None, away, false), None);
                assert!(ctx.input(|i| i.key_pressed(key)));
            });
        }
        let ran = press(&keys, frame(Modifiers::CTRL, Some(Key::G)), false, None);
        assert_eq!(ran, Some(line));
    }

    #[test]
    fn numbered_shortcuts_have_individual_bindings_but_share_settings_rows() {
        let mut chords = Chords::new();
        let rows = listed(&chords);
        for number in 1..=9 {
            for action in [Command::SelectTab(number), Command::SelectWorkspace(number)] {
                assert_eq!(rows.iter().any(|(c, _)| *c == action), number == 1);
                let keys = current(&chords, action);
                assert_eq!(keys.len(), 1);
                let (mods, key) = keys[0].keys().unwrap();
                assert_eq!(press(&chords, frame(mods, key), false, None), Some(action));
            }
        }
        let action = Command::SelectWorkspace(9);
        let changed = Chord::of(action, Modifiers::NONE, Key::F9).unwrap();
        chords.insert(name(action), changed.clone().into());
        assert_eq!(current(&chords, action), [changed]);
        assert_ne!(
            current(&chords, action),
            current(&chords, Command::SelectWorkspace(1))
        );
    }

    #[test]
    fn browser_split_is_a_non_repeating_mac_shortcut_and_an_unbound_action_elsewhere() {
        let action = Command::NewBrowserSplitRight;
        let modifiers = Modifiers::COMMAND | Modifiers::ALT;
        let chords = Chords::new();
        assert_eq!(action.group(), "Tabs");
        assert_eq!(
            current(&chords, action).len(),
            usize::from(cfg!(target_os = "macos"))
        );
        let key = || frame(modifiers, Some(Key::B));
        let ctx = egui::Context::default();
        for expected in [cfg!(target_os = "macos").then_some(action), None] {
            let _ = ctx.run(key(), |ctx| {
                assert_eq!(pressed(ctx, &chords, false, None), expected)
            });
        }
        let disabled = Chords::from([(name(action), Bound::Many(vec![]))]);
        assert_eq!(press(&disabled, key(), false, None), None);
    }

    #[test]
    fn chosen_keys_replace_a_command_s_own_and_are_not_given_twice() {
        let (command, shift, alt) = (Modifiers::COMMAND, Modifiers::SHIFT, Modifiers::ALT);
        let right = Command::ToggleRightSidebar;
        // Typing is not a command.
        assert!(Chord::of(right, Modifiers::NONE, Key::A).is_err());
        assert!(Chord::of(right, shift, Key::A).is_err());
        assert!(Chord::of(right, Modifiers::NONE, Key::F5).is_ok());

        // The right sidebar moves to the left sidebar's key with Alt added: a narrower
        // binding than the one it now shares a key with, and still its own.
        let chord = Chord::of(right, command | alt, Key::B).unwrap();
        let chords = Chords::from([
            (name(right), chord.into()),
            // On macOS this exact chord belongs to the browser split until unbound.
            (name(Command::NewBrowserSplitRight), Bound::Many(vec![])),
        ]);
        each_reaches_its_own(&chords);
        let keys = |wanted| {
            let found = listed(&chords).into_iter().find(|(c, _)| *c == wanted);
            found.and_then(|(_, keys)| keys[0].keys())
        };
        assert_eq!(keys(right), Some((command | alt, Some(Key::B))));

        let other = Command::Find;
        let b = Some(Key::B);
        assert_eq!(taken(&chords, command | alt, b, other), Some(right));
        // Its own keys are not taken from it, and the keys it left are free.
        assert_eq!(taken(&chords, command | alt, b, right), None);
        assert_eq!(taken(&chords, command, Some(Key::L), other), None);
        assert_eq!(
            taken(&chords, command, b, other),
            Some(Command::ToggleSidebar)
        );
        // One more modifier makes other keys.
        assert_eq!(taken(&chords, command | alt | shift, b, other), None);

        // What cannot be read leaves the usual keys.
        let odd = Chord {
            key: "no such key".into(),
            ..Default::default()
        };
        let chords = Chords::from([
            (name(Command::Find), odd.into()),
            ("Gone".into(), Chord::default().into()),
        ]);
        assert_eq!(listed(&chords), listed(&Chords::new()));
    }

    #[test]
    fn a_command_has_several_keys_none_or_yields_to_a_terminal() {
        let (command, alt) = (Modifiers::COMMAND, Modifiers::ALT);
        let sidebar = Command::ToggleSidebar;
        let two = Bound::Many(vec![
            Chord::of(sidebar, command, Key::B).unwrap(),
            Chord::of(sidebar, command | alt, Key::Y).unwrap(),
        ]);
        let chords = Chords::from([
            (name(Command::ToggleSidebar), two),
            (name(Command::Find), Bound::Many(vec![])),
        ]);
        each_reaches_its_own(&chords);
        let keys = |wanted| {
            listed(&chords)
                .into_iter()
                .find(|(c, _)| *c == wanted)
                .map(|(_, keys)| keys.len())
        };
        assert_eq!(keys(Command::ToggleSidebar), Some(2));
        // Turned off: listed with no keys, and its keys are free.
        assert_eq!(keys(Command::Find), Some(0));
        assert!(modified(&chords, Command::Find));
        assert!(!modified(&chords, Command::NextPane));
        // Earlier builds' single chord still reads.
        let one: Bound = serde_json::from_str(r#"{"command":true,"key":"B"}"#).unwrap();
        assert_eq!(one.chords().len(), 1);
        let none: Bound = serde_json::from_str("[]").unwrap();
        assert!(none.chords().is_empty());
        // Terminal first: pane navigation still runs, the rest goes to the terminal.
        let press = |modifiers, key, terminal_first| {
            press(
                &Chords::new(),
                frame(modifiers, Some(key)),
                terminal_first,
                None,
            )
        };
        assert_eq!(press(command, Key::B, false), Some(Command::ToggleSidebar));
        assert_eq!(press(command, Key::B, true), None);
        assert_eq!(
            press(command, Key::CloseBracket, true),
            Some(Command::NextPane)
        );
    }

    #[test]
    fn rename_tab_defaults_to_cmd_r_on_macos_and_leaves_ctrl_r_for_the_shell() {
        let action = Command::RenameTab;
        let chords = Chords::new();
        let mac = cfg!(target_os = "macos");
        assert_eq!(
            press(
                &chords,
                frame(Modifiers::COMMAND, Some(Key::R)),
                false,
                None
            ),
            mac.then_some(action)
        );

        let ctrl = Modifiers {
            ctrl: true,
            command: !mac,
            ..Default::default()
        };
        let _ = egui::Context::default().run(frame(ctrl, Some(Key::R)), |ctx| {
            assert_eq!(pressed(ctx, &chords, false, None), None);
            assert!(ctx.input(|input| input.key_pressed(Key::R)));
        });

        let custom = Chord::of(action, Modifiers::NONE, Key::F9).unwrap();
        let rebound = Chords::from([(name(action), custom.into())]);
        assert_eq!(
            press(&rebound, frame(Modifiers::NONE, Some(Key::F9)), false, None),
            Some(action)
        );
    }

    #[test]
    fn the_commands_orca_leaves_unbound_are_listed_with_no_keys_and_run_on_given_ones() {
        let unbound: Vec<_> = listed(&Chords::new())
            .into_iter()
            .filter(|(_, keys)| keys.is_empty())
            .map(|(command, _)| command)
            .collect();
        assert_eq!(unbound, super::unbound().collect::<Vec<_>>());
        let titles: Vec<_> = UNBOUND.iter().map(|c| c.title()).collect();
        assert_eq!(
            titles,
            [
                "Toggle workspace board",
                "Toggle sleeping workspaces",
                "Open tasks",
                "Send review notes to agent",
                "Switch input source / language (native)",
                "Toggle changes view",
                #[cfg(not(target_os = "macos"))]
                "New browser tab in right split",
                #[cfg(not(target_os = "macos"))]
                "Rename active tab",
                "Clear active pane",
                "Equalize pane sizes",
                "Set title…",
                "Clear pane title",
                "Copy Session ID",
                "Toggle Quick Commands menu",
                "Move active tab left",
                "Move active tab right",
                "Show checks",
                "Toggle child workspaces",
                "Back to items",
                #[cfg(target_os = "macos")]
                "Open plugins",
            ]
        );
        assert_eq!(Command::ToggleChangesView.group(), "Editors");
        assert_eq!(Command::SwitchInputSource.group(), "Terminal Panes");
        assert_eq!(Command::OpenTasks.group(), "Global");

        // Given keys, each runs; the board's still run with a terminal first, as Orca's do.
        let keys = |command| {
            let chord = Chord::of(command, Modifiers::COMMAND | Modifiers::ALT, Key::Y);
            (name(command), Bound::Many(vec![chord.unwrap()]))
        };
        for command in [Command::ToggleBoard, Command::OpenTasks] {
            let chords = Chords::from([keys(command)]);
            each_reaches_its_own(&chords);
            let input = frame(Modifiers::COMMAND | Modifiers::ALT, Some(Key::Y));
            let ran = press(&chords, input, true, None);
            assert_eq!(ran.is_some(), command == Command::ToggleBoard);
        }
        let chords = Chords::from([keys(Command::SendReviewNotes)]);
        each_reaches_its_own(&chords);

        // Earlier builds' settings read as they were, a single chord and a list alike.
        let saved = r#"{
            "ToggleSidebar": {"alt": false, "ctrl": false, "shift": false, "command": true, "key": "Y"},
            "Find": [{"alt": true, "ctrl": false, "shift": false, "command": true, "key": "G"}]
        }"#;
        let old: Chords = serde_json::from_str(saved).unwrap();
        let sidebar = current(&old, Command::ToggleSidebar);
        let y = Chord::of(Command::ToggleSidebar, Modifiers::COMMAND, Key::Y);
        assert_eq!(sidebar, [y.unwrap()]);
        let find = current(&old, Command::Find);
        assert_eq!(
            find[0].keys(),
            Some((Modifiers::COMMAND | Modifiers::ALT, Some(Key::G)))
        );
        each_reaches_its_own(&old);
    }

    #[test]
    fn what_acts_on_a_pane_runs_with_a_terminal_first_but_clear_yields_to_it() {
        let modifiers = Modifiers::COMMAND | Modifiers::ALT;
        // One agent's stands for them all.
        let commands = conditional().take_while(|c| !matches!(c, Command::NewAgentTab(_)));
        for command in commands.chain([Command::NewAgentTab("claude")]) {
            let chord = Chord::of(command, modifiers, Key::Y).unwrap();
            let tap = Chord::of_binding(Modifiers::SHIFT, None);
            let chords = Chords::from([(name(command), Bound::Many(vec![chord, tap]))]);
            let input = frame(modifiers, Some(Key::Y));
            assert_eq!(press(&chords, input.clone(), false, None), Some(command));
            let none = frame(Modifiers::NONE, None);
            let tapped = press(&chords, none, true, Some(Modifiers::SHIFT));
            assert_eq!(tapped, Some(command));
            let kept = matches!(
                command,
                Command::EqualizePanes
                    | Command::SetPaneTitle
                    | Command::ClearPaneTitle
                    | Command::CopySessionId
                    | Command::SwitchChat
            );
            assert_eq!(press(&chords, input, true, None).is_some(), kept);
        }
        assert_eq!(Command::NewAgentTab("claude").group(), "Agents");
        assert_eq!(Command::NewAgentTab("claude").title(), "New claude tab");
        assert_eq!(Command::SwitchChat.group(), "Chat");
        assert_eq!(Command::QuickCommands.group(), "Quick Commands");
        assert_eq!(Command::ToggleDotfiles.group(), "File Explorer");
        assert_eq!(Command::CopyContext.group(), "Editors");
    }

    #[test]
    fn keys_with_alt_alone_do_not_type_what_they_ran_a_command_with() {
        let (mac, wrap) = (cfg!(target_os = "macos"), Command::ToggleWordWrap);
        let press = |key, modifiers| Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        };
        // What runs, and what is left for the field with the keyboard.
        let run = |chords: &Chords, events: &[Event]| {
            let input = egui::RawInput {
                events: events.to_vec(),
                ..Default::default()
            };
            let mut ran = None;
            let _ = egui::Context::default().run(input, |ctx| {
                let command = pressed(ctx, chords, false, None);
                ran = Some((command, ctx.input(|i| i.events.clone())));
            });
            ran.unwrap()
        };
        let usual = Chords::new();
        let text = |text: &str| Event::Text(text.into());
        let writes = text(if mac { "Ω" } else { "z" });
        let alt_z = press(Key::Z, Modifiers::ALT);
        let after = [press(Key::X, Modifiers::NONE), text("x")];
        let events = [&[alt_z.clone(), writes][..], &after].concat();
        assert_eq!(run(&usual, &events), (Some(wrap), after.to_vec()));
        assert_eq!(
            run(&usual, std::slice::from_ref(&alt_z)),
            (Some(wrap), vec![])
        );
        // Right Alt of a Windows keyboard, where it arrives as Ctrl+Alt.
        let both = Modifiers::CTRL | Modifiers::ALT | Modifiers::COMMAND;
        let right = [press(Key::Z, both)];
        assert_eq!(run(&usual, &right), (None, right.to_vec()));

        let chosen = Chord::of(wrap, Modifiers::ALT, Key::Z).unwrap();
        let chosen = Chords::from([(name(wrap), chosen.into())]);
        let polish = [alt_z.clone(), text("ż")];
        assert_eq!(run(&chosen, &polish), (Some(wrap), vec![]));
        // Shift beside Alt types a character, too.
        for modifiers in [Modifiers::ALT, Modifiers::ALT | Modifiers::SHIFT] {
            let digit = [press(Key::Num1, modifiers), text("&")];
            let tab = Command::SelectTab(1);
            let chord = Chord::of(tab, modifiers, Key::Num1).unwrap();
            let tabs = Chords::from([(name(tab), chord.into())]);
            assert_eq!(run(&tabs, &digit), (Some(tab), vec![]));
        }
        if !mac {
            return;
        }
        // Where Option+Z writes a letter that is needed, it goes on writing it.
        assert_eq!(run(&usual, &polish), (None, polish.to_vec()));
        // A German keyboard has Z where others have Y, whose Option writes ¥ there.
        let german = [press(Key::Y, Modifiers::ALT), text("Ω")];
        assert_eq!(run(&usual, &german), (Some(wrap), vec![]));
        // On a Korean one Option writes the letters of a Latin keyboard.
        let korean = [alt_z.clone(), text("z")];
        assert_eq!(run(&usual, &korean), (Some(wrap), vec![]));
        let yen = [alt_z, text("¥")];
        assert_eq!(run(&usual, &yen), (None, yen.to_vec()));
        // The user has these for something else.
        let tasks = Command::OpenTasks;
        let chord = Chord::of(tasks, Modifiers::ALT, Key::Y).unwrap();
        let other = Chords::from([(name(tasks), chord.into())]);
        assert_eq!(run(&other, &german), (Some(tasks), vec![]));
    }

    #[test]
    fn a_later_usual_key_gives_way_to_the_user_s_and_only_that_one() {
        let (switch, tasks) = (Command::SwitchChat, Command::OpenTasks);
        let both = Modifiers::COMMAND | Modifiers::SHIFT;
        let usual = current(&Chords::new(), switch);
        let others = if cfg!(target_os = "macos") { 0 } else { 1 };
        assert_eq!(usual.len(), 1 + others);
        let taken = Chord::of(tasks, both, Key::J).unwrap();
        let chords = Chords::from([(name(tasks), taken.clone().into())]);
        each_reaches_its_own(&chords);
        assert_eq!(current(&chords, tasks), std::slice::from_ref(&taken));
        assert_eq!(current(&chords, switch).len(), others);
        assert!(!conflicts(&chords, tasks) && !conflicts(&chords, switch));
        // Keys the user gave it stand for all its usual ones, and give way to none.
        let chosen = Chord::of(switch, Modifiers::NONE, Key::F9).unwrap();
        let chords = Chords::from([(name(switch), chosen.clone().into())]);
        assert_eq!(current(&chords, switch), [chosen]);
        let same = Chords::from([
            (name(switch), taken.clone().into()),
            (name(tasks), taken.into()),
        ]);
        assert!(conflicts(&same, tasks) && conflicts(&same, switch));
        // Older usual keys do not give way.
        let find = Chord::of(tasks, Modifiers::COMMAND, Key::F).unwrap();
        let chords = Chords::from([(name(tasks), find.into())]);
        assert!(conflicts(&chords, Command::Find));
    }

    #[test]
    fn only_switch_input_source_takes_shift_alone_and_its_keys_are_left_to_the_system() {
        let switch = Command::SwitchInputSource;
        let (shift, ctrl) = (Modifiers::SHIFT, Modifiers::CTRL);
        assert!(Chord::of(switch, shift, Key::Space).is_ok());
        assert!(Chord::of(switch, ctrl, Key::Space).is_ok());
        // Shift is still needed, and every other command still refuses it alone.
        assert!(Chord::of(switch, Modifiers::NONE, Key::Space).is_err());
        assert!(Chord::of(Command::OpenTasks, shift, Key::Space).is_err());
        assert!(Chord::of(Command::Find, shift, Key::Space).is_err());

        let chord = Chord::of(switch, shift, Key::Space).unwrap();
        let chords = Chords::from([(name(switch), Bound::Many(vec![chord]))]);
        assert_eq!(
            taken(&chords, shift, Some(Key::Space), Command::Find),
            Some(switch)
        );
        let key = |key, pressed, repeat| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat,
            modifiers: shift,
        };
        let events = vec![
            key(Key::Space, true, false),
            Event::Text(" ".into()),
            key(Key::Space, true, true),
            Event::Text(" ".into()),
            key(Key::Space, false, false),
            key(Key::A, true, false),
            Event::Text("A".into()),
        ];
        let input = |events| egui::RawInput {
            modifiers: shift,
            events,
            ..Default::default()
        };
        // Ruca runs nothing on them, and nothing after sees the press, its repeat or its space.
        let mut left = vec![];
        let _ = egui::Context::default().run(input(events.clone()), |ctx| {
            assert_eq!(pressed(ctx, &chords, false, None), None);
            leave_to_system(ctx, &chords);
            left = ctx.input(|i| i.events.clone());
        });
        if cfg!(any(target_os = "macos", windows)) {
            assert_eq!(left, events[5..]);
        } else {
            assert_eq!(left, events, "the destination OS cannot act on the binding");
        }
        // Unbound, Shift+Space types its space.
        let _ = egui::Context::default().run(input(events.clone()), |ctx| {
            leave_to_system(ctx, &Chords::new());
            left = ctx.input(|i| i.events.clone());
        });
        assert_eq!(left, events);
    }

    #[test]
    fn changing_input_source_keeps_repeats_and_a_late_release_out_of_the_terminal() {
        let command = Command::SwitchInputSource;
        let binding = Chord::of(command, Modifiers::SHIFT, Key::Space).unwrap();
        let chords = Chords::from([(name(command), Bound::Many(vec![binding]))]);
        let ctx = egui::Context::default();
        for (pressed, repeat, modifiers, wanted) in [
            (true, false, Modifiers::SHIFT, true),
            (true, true, Modifiers::SHIFT, false),
            (false, false, Modifiers::NONE, false),
        ] {
            let mut events = vec![Event::Key {
                key: Key::Space,
                physical_key: Some(Key::Space),
                pressed,
                repeat,
                modifiers,
            }];
            if pressed {
                events.push(Event::Text(" ".into()));
            }
            let mut switch = false;
            let input = egui::RawInput {
                events,
                focused: true,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                switch |= take_input_chord(ctx, &chords);
                assert!(ctx.input(|i| i.events.is_empty()));
            });
            assert_eq!(switch, wanted);
        }
    }

    #[test]
    fn a_double_tap_is_recorded_shown_and_run_and_holding_or_typing_never_makes_one() {
        let (none, shift, ctrl) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::CTRL);
        // Each frame's time, modifiers held and key pressed: what the detector made of it.
        let taps = |frames: &[(f64, Modifiers, Option<Key>)]| -> Vec<Option<Modifiers>> {
            let ctx = egui::Context::default();
            let mut taps = Taps::default();
            frames
                .iter()
                .map(|&(time, modifiers, key)| {
                    let input = egui::RawInput {
                        time: Some(time),
                        ..frame(modifiers, key)
                    };
                    let _ = ctx.run(input, |ctx| ctx.input(|i| taps.step(i)));
                    taps.tapped
                })
                .collect()
        };
        // Down, up and down again within 300 ms of letting go: at once, on the second press.
        let twice = [(0.0, shift, None), (0.1, none, None), (0.3, shift, None)];
        assert_eq!(taps(&twice), [None, None, Some(shift)]);
        let twice = [(0.0, ctrl, None), (0.1, none, None), (0.2, ctrl, None)];
        assert_eq!(taps(&twice), [None, None, Some(ctrl)]);
        // Too slow, held however long, or typed with: never.
        let slow = [(0.0, shift, None), (0.1, none, None), (0.5, shift, None)];
        assert_eq!(taps(&slow), [None; 3]);
        let held = [(0.0, shift, None), (0.2, shift, None), (5.0, shift, None)];
        assert_eq!(taps(&[&held[..], &[(5.1, none, None)]].concat()), [None; 4]);
        let typing = [
            (0.0, shift, None),
            (0.05, shift, Some(Key::A)),
            (0.1, none, None),
            (0.2, shift, None),
            (0.25, shift, Some(Key::B)),
            (0.3, none, None),
        ];
        assert_eq!(taps(&typing), [None; 6]);
        // With another modifier it is a chord; two different modifiers are no double-tap.
        let chord = [
            (0.0, shift, None),
            (0.05, shift | ctrl, None),
            (0.08, shift, None),
        ];
        let chord = [&chord[..], &[(0.1, none, None), (0.2, shift, None)]].concat();
        assert_eq!(taps(&chord), [None; 5]);
        let mixed = [(0.0, shift, None), (0.1, none, None), (0.2, ctrl, None)];
        assert_eq!(taps(&mixed), [None; 3]);

        // Recorded as the modifier with no key, kept as such, and shown as Orca writes it.
        let tap = Chord::of_binding(shift, None);
        assert!(tap.double_tap && tap.key.is_empty() && tap.shift);
        let saved: Chord = serde_json::from_str(&serde_json::to_string(&tap).unwrap()).unwrap();
        assert_eq!(saved, tap);
        let _ = egui::Context::default().run(egui::RawInput::default(), |ctx| {
            let once = ctx.format_modifiers(shift);
            assert_eq!(said(ctx, &tap), format!("{once} {once}"));
        });
        // One of two modifiers, as only a hand could write it, is not read.
        let two = Chord {
            ctrl: true,
            ..tap.clone()
        };
        assert_eq!(two.keys(), None);

        // Bound, it runs its command whatever has the keyboard, and only on its modifier.
        let tasks = Command::OpenTasks;
        let chords = Chords::from([(name(tasks), Bound::Many(vec![tap.clone()]))]);
        each_reaches_its_own(&chords);
        assert_eq!(current(&chords, tasks), [tap]);
        assert_eq!(
            press(&chords, frame(none, None), true, Some(shift)),
            Some(tasks)
        );
        assert_eq!(press(&chords, frame(none, None), false, Some(ctrl)), None);
        assert_eq!(
            press(&chords, frame(shift, Some(Key::A)), false, None),
            None
        );
        assert_eq!(taken(&chords, shift, None, Command::Find), Some(tasks));
        assert_eq!(taken(&chords, ctrl, None, Command::Find), None);
        // A single press is not held back for it: Command+B still runs at once with a
        // Command double-tap bound.
        let command = Modifiers::COMMAND;
        let tap = Chord::of_binding(command, None);
        let chords = Chords::from([(name(tasks), Bound::Many(vec![tap]))]);
        let sidebar = press(&chords, frame(command, Some(Key::B)), false, None);
        assert_eq!(sidebar, Some(Command::ToggleSidebar));
    }

    #[test]
    fn mission_control_s_desktop_keys_are_read_from_the_symbolic_hotkeys() {
        let entry = |enabled, parameters: [u64; 3], kind| serde_json::json!({"enabled": enabled, "value": {"parameters": parameters, "type": kind}});
        // As `plutil -convert json` writes `com.apple.symbolichotkeys`.
        let json = serde_json::json!({"AppleSymbolicHotKeys": {
            // Switch to Desktop 1 on Control+1, as macOS sets it.
            "118": entry(true, [65535, 18, 0x4_0000], "standard"),
            // Turned off.
            "119": entry(false, [65535, 19, 0x4_0000], "standard"),
            // Moved to Option+Command+3.
            "120": entry(true, [65535, 20, 0x18_0000], "standard"),
            // With Fn, which Orca does not read.
            "121": entry(true, [65535, 21, 0x84_0000], "standard"),
            // A key off the digit row.
            "122": entry(true, [97, 0, 0x4_0000], "standard"),
            // Not a standard entry.
            "123": entry(true, [65535, 23, 0x4_0000], "modifier"),
            // Desktop 9, the row's last key, which is not the code after 8's.
            "126": entry(true, [65535, 25, 0x4_0000], "standard"),
            // Select the previous input source: not a desktop.
            "60": entry(true, [32, 49, 0x4_0000], "standard"),
        }});
        let ctrl = Modifiers::CTRL;
        let mission_control = |input: &serde_json::Value| {
            mission::resolve(
                &mission::captured(input),
                b"123456789".map(|b| Some(b as char)),
            )
        };
        let system = mission_control(&json);
        let three = (Modifiers::ALT | Modifiers::COMMAND, Key::Num3);
        assert_eq!(system, [(ctrl, Key::Num1), three, (ctrl, Key::Num9)]);
        assert!(mission_control(&serde_json::json!({})).is_empty());
        assert!(mission_control(&serde_json::json!([118])).is_empty());

        // Go to tab by number is Control with a digit on macOS: its row is the one blocked.
        let usual = Chords::new();
        if cfg!(target_os = "macos") {
            assert!(blocked(&usual, Command::SelectTab(1), &system));
            assert!(!blocked(&usual, Command::SelectWorkspace(1), &system));
        }
        assert!(!blocked(&usual, Command::ToggleSidebar, &system));
        // Keys moved onto a desktop's are blocked too.
        let tasks = Command::OpenTasks;
        let nine = Chord::of(tasks, ctrl, Key::Num9).unwrap();
        let chords = Chords::from([(name(tasks), Bound::Many(vec![nine]))]);
        assert!(blocked(&chords, tasks, &system));
        assert!(!blocked(&chords, tasks, &[]));
    }
}
