//! Keyboard commands, named and bound as upstream does in `src/shared/keybindings`.

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    /// `tab.newTerminal`
    NewTerminal,
    /// `tab.newBrowser`
    NewBrowser,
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
            Self::CloseTab => "Close pane or tab",
            Self::CloseAllTabs => "Close all tabs",
            Self::ReopenClosedTab => "Reopen closed tab",
            Self::NextTab => "Next tab",
            Self::PreviousTab => "Previous tab",
            Self::RecentTab => "Most recent tab",
            Self::SelectTab(_) => "Go to tab by number",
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

/// Each command once with its keys, for the settings page. The nine tab numbers share a row.
pub fn listed() -> Vec<(Command, KeyboardShortcut)> {
    bindings()
        .into_iter()
        .filter(|(command, ..)| !matches!(command, Command::SelectTab(number) if *number > 1))
        .map(|(command, modifiers, key)| (command, KeyboardShortcut::new(modifiers, key)))
        .collect()
}

/// The binding of each command on this platform. A pattern without Shift or Alt also matches
/// when they are held, so a binding must come before any broader one on the same key.
fn bindings() -> Vec<(Command, Modifiers, Key)> {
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
    // Only macOS has a convention for this key; elsewhere a terminal program may want it.
    if mac {
        bindings.push((Command::Settings, command, Key::Comma));
        // Upstream binds these on macOS alone: the other platforms have no free chord.
        bindings.push((Command::RenameWorkspace, command | alt, Key::R));
        bindings.push((Command::RenameTab, command, Key::R));
        bindings.push((Command::Ports, command | shift, Key::I));
    }
    for (index, key) in digits.into_iter().enumerate() {
        let modifiers = if mac { Modifiers::CTRL } else { alt };
        bindings.push((Command::SelectTab(index + 1), modifiers, key));
    }
    bindings
}

/// The command whose keys were pressed this frame. The key press is consumed, so the widget
/// in focus, a terminal included, does not see it.
pub fn pressed(ctx: &egui::Context) -> Option<Command> {
    ctx.input_mut(|input| {
        bindings()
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

    #[test]
    fn every_binding_reaches_its_own_command() {
        for (command, modifiers, key) in bindings() {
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
            let _ = ctx.run(input, |ctx| found = pressed(ctx));
            assert_eq!(
                found,
                Some(command),
                "a broader binding shadows {command:?}"
            );
        }
    }
}
