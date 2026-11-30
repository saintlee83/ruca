//! Keyboard commands, named and bound as upstream does in `src/shared/keybindings`.

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
}

/// The user's keys by command, each named as its variant is.
pub type Chords = BTreeMap<String, Chord>;

impl Chord {
    /// The chord of a key press, or why a command cannot have it.
    pub fn of(modifiers: Modifiers, key: Key) -> Result<Self, &'static str> {
        let function = key.name().len() > 1 && key.name().starts_with('F');
        // A bare key or Shift with one is what typing is made of.
        if !(modifiers.command || modifiers.ctrl || modifiers.alt || function) {
            return Err("Hold Ctrl, Alt or Command with the key, or use a function key.");
        }
        Ok(Self {
            alt: modifiers.alt,
            ctrl: modifiers.ctrl,
            shift: modifiers.shift,
            command: modifiers.command,
            key: key.name().to_owned(),
        })
    }

    fn keys(&self) -> Option<(Modifiers, Key)> {
        let modifiers = Modifiers {
            alt: self.alt,
            ctrl: self.ctrl,
            shift: self.shift,
            mac_cmd: false,
            command: self.command,
        };
        Some((modifiers, Key::from_name(&self.key)?))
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

/// The other command these keys already belong to.
pub fn taken(chords: &Chords, modifiers: Modifiers, key: Key, by: Command) -> Option<Command> {
    bindings(chords)
        .into_iter()
        .find(|(command, bound, at)| {
            *command != by && *at == key && held(*bound) == held(modifiers)
        })
        .map(|(command, ..)| command)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    /// `tab.newTerminal`
    NewTerminal,
    /// `tab.newBrowser`
    NewBrowser,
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
    /// `tab.rename`: a terminal tab goes by the pane in focus
    RenameTab,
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
}

impl Command {
    /// What the command does, as the settings page lists it.
    pub fn title(self) -> &'static str {
        match self {
            Self::NewTerminal => "New terminal",
            Self::NewBrowser => "New browser tab",
            Self::NewAgent => "New agent tab (default agent)",
            Self::NewMarkdown => "New markdown tab",
            Self::OpenMarkdown => "Open markdown tab",
            Self::NextSameType => "Next tab (same type)",
            Self::PreviousSameType => "Previous tab (same type)",
            Self::NextTerminal => "Next terminal tab",
            Self::PreviousTerminal => "Previous terminal tab",
            Self::FocusWorkspaces => "Focus worktree list",
            Self::CloseTab => "Close pane or tab",
            Self::CloseAllTabs => "Close all tabs",
            Self::ReopenClosedTab => "Reopen closed tab",
            Self::NextTab => "Next tab",
            Self::PreviousTab => "Previous tab",
            Self::RecentTab => "Most recent tab",
            Self::SelectTab(_) => "Go to tab by number",
            Self::SelectWorkspace(_) => "Select Workspace 1–9",
            Self::SplitRight => "Split pane right",
            Self::SplitDown => "Split pane down",
            Self::NextPane => "Next pane",
            Self::PreviousPane => "Previous pane",
            Self::ExpandPane => "Expand or restore pane",
            Self::RenameTab => "Rename terminal",
            Self::Find => "Find in terminal or file",
            Self::ToggleSidebar => "Toggle left sidebar",
            Self::ToggleRightSidebar => "Toggle right sidebar",
            Self::Explorer => "Show explorer",
            Self::SourceControl => "Show source control",
            Self::PreviousWorkspace => "Previous workspace",
            Self::NextWorkspace => "Next workspace",
            Self::JumpPalette => "Jump to workspace",
            Self::QuickOpen => "Go to file",
            Self::Search => "Search files",
            Self::Settings => "Open settings",
            Self::HistoryBack => "Back to the workspace before",
            Self::HistoryForward => "Forward to the workspace after",
            Self::NewWorkspace => "New worktree",
            Self::RenameWorkspace => "Rename workspace",
            Self::CollapseProjects => "Collapse or expand all projects",
            Self::Ports => "Show ports",
        }
    }
}

/// The keys of `command` as the platform writes them, such as `⌘B`, for tooltips and menus.
pub fn keys(ctx: &egui::Context, chords: &Chords, command: Command) -> Option<String> {
    bindings(chords)
        .into_iter()
        .find(|(bound, ..)| *bound == command)
        .map(|(_, modifiers, key)| ctx.format_shortcut(&KeyboardShortcut::new(modifiers, key)))
}

/// Where the bindings are handed to code drawn without the settings, such as a pane's menu.
const SHARED: &str = "shortcut-chords";

/// Hands this frame's bindings to [`shared_keys`].
pub fn share(ctx: &egui::Context, chords: &Chords) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(SHARED), chords.clone()));
}

/// The keys of `command` by the bindings [`share`] handed over, or nothing.
pub fn shared_keys(ctx: &egui::Context, command: Command) -> String {
    let chords: Chords = ctx
        .data(|d| d.get_temp(egui::Id::new(SHARED)))
        .unwrap_or_default();
    keys(ctx, &chords, command).unwrap_or_default()
}

/// `label` with the keys of `command` after it, as Orca's tooltips show them.
pub fn tip(ctx: &egui::Context, chords: &Chords, label: &str, command: Command) -> String {
    match keys(ctx, chords, command) {
        Some(keys) => format!("{label}  {keys}"),
        None => label.to_owned(),
    }
}

/// Each command once with its keys, for the settings page. The nine tab numbers share a row.
pub fn listed(chords: &Chords) -> Vec<(Command, KeyboardShortcut)> {
    bindings(chords)
        .into_iter()
        .filter(|(command, ..)| {
            !matches!(
                command,
                Command::SelectTab(number) | Command::SelectWorkspace(number) if *number > 1
            )
        })
        .map(|(command, modifiers, key)| (command, KeyboardShortcut::new(modifiers, key)))
        .collect()
}

/// The binding of each command on this platform, with the user's keys in place of the usual
/// ones. A pattern also matches when more modifiers are held, so the ones that ask for the
/// most come first.
fn bindings(chords: &Chords) -> Vec<(Command, Modifiers, Key)> {
    let mut bindings = defaults();
    // A name this build does not know, or a key it cannot read, changes nothing.
    for (command, modifiers, key) in bindings.iter_mut().filter(|_| !chords.is_empty()) {
        if let Some(chosen) = chords.get(&name(*command)).and_then(Chord::keys) {
            (*modifiers, *key) = chosen;
        }
    }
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
    ]);
    // Only macOS has a convention for this key; elsewhere a terminal program may want it.
    if mac {
        // Orca binds a new agent tab on macOS alone.
        bindings.push((Command::NewAgent, command | alt, Key::T));
        bindings.push((Command::Settings, command, Key::Comma));
        // Upstream binds these on macOS alone: the other platforms have no free chord.
        bindings.push((Command::RenameWorkspace, command | alt, Key::R));
        bindings.push((Command::RenameTab, command, Key::R));
        bindings.push((Command::Ports, command | shift, Key::I));
    }
    for (index, key) in digits.into_iter().enumerate() {
        let modifiers = if mac { Modifiers::CTRL } else { alt };
        bindings.push((Command::SelectTab(index + 1), modifiers, key));
        // Orca's Mod+1–9: Command on macOS, Ctrl elsewhere.
        bindings.push((Command::SelectWorkspace(index + 1), command, key));
    }
    bindings
}

/// The command whose keys were pressed this frame. The key press is consumed, so the widget
/// in focus, a terminal included, does not see it.
pub fn pressed(ctx: &egui::Context, chords: &Chords) -> Option<Command> {
    ctx.input_mut(|input| {
        bindings(chords)
            .into_iter()
            .find_map(|(command, modifiers, key)| {
                input
                    .consume_shortcut(&KeyboardShortcut::new(modifiers, key))
                    .then_some(command)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each binding pressed in turn: none may land on another's command.
    fn each_reaches_its_own(chords: &Chords) {
        for (command, modifiers, key) in bindings(chords) {
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            };
            let mut found = None;
            let _ = ctx.run(input, |ctx| found = pressed(ctx, chords));
            assert_eq!(
                found,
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
    fn chosen_keys_replace_a_command_s_own_and_are_not_given_twice() {
        let (command, shift, alt) = (Modifiers::COMMAND, Modifiers::SHIFT, Modifiers::ALT);
        // Typing is not a command.
        assert!(Chord::of(Modifiers::NONE, Key::A).is_err());
        assert!(Chord::of(shift, Key::A).is_err());
        assert!(Chord::of(Modifiers::NONE, Key::F5).is_ok());

        // The right sidebar moves to the left sidebar's key with Alt added: a narrower
        // binding than the one it now shares a key with, and still its own.
        let chord = Chord::of(command | alt, Key::B).unwrap();
        let chords = Chords::from([(name(Command::ToggleRightSidebar), chord)]);
        each_reaches_its_own(&chords);
        let keys = |wanted| {
            let found = listed(&chords).into_iter().find(|(c, _)| *c == wanted);
            found.map(|(_, keys)| (keys.modifiers, keys.logical_key))
        };
        assert_eq!(
            keys(Command::ToggleRightSidebar),
            Some((command | alt, Key::B))
        );

        let other = Command::Find;
        assert_eq!(
            taken(&chords, command | alt, Key::B, other),
            Some(Command::ToggleRightSidebar)
        );
        // Its own keys are not taken from it, and the keys it left are free.
        assert_eq!(
            taken(&chords, command | alt, Key::B, Command::ToggleRightSidebar),
            None
        );
        assert_eq!(taken(&chords, command, Key::L, other), None);
        assert_eq!(
            taken(&chords, command, Key::B, other),
            Some(Command::ToggleSidebar)
        );
        // One more modifier makes other keys.
        assert_eq!(taken(&chords, command | alt | shift, Key::B, other), None);

        // What cannot be read leaves the usual keys.
        let odd = Chord {
            key: "no such key".into(),
            ..Default::default()
        };
        let chords = Chords::from([
            (name(Command::Find), odd),
            ("Gone".into(), Chord::default()),
        ]);
        assert_eq!(listed(&chords), listed(&Chords::new()));
    }
}
