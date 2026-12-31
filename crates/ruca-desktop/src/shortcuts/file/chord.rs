//! The on-disk spelling is independent of the keyboard layout and the glyphs
//! egui uses on keycaps. Use the recorder's admission rules for both inputs.
use super::super::{AGENT_TABS, Chord, Command, Key, Modifiers, held};
use serde_json::Value;

impl Command {
    pub(crate) fn action(self) -> &'static str {
        match self {
            Self::NewTerminal => "tab.newTerminal",
            Self::NewBrowser => "tab.newBrowser",
            Self::NewBrowserSplitRight => "tab.newBrowserSplitRight",
            Self::NewAgent => "tab.newAgent",
            Self::NewMarkdown => "tab.newMarkdown",
            Self::OpenMarkdown => "tab.openMarkdown",
            Self::NextSameType => "tab.nextSameType",
            Self::PreviousSameType => "tab.previousSameType",
            Self::NextTerminal => "tab.nextTerminal",
            Self::PreviousTerminal => "tab.previousTerminal",
            Self::FocusWorkspaces => "sidebar.focusWorktreeList",
            Self::NextRegion => "view.focusNextRegion",
            Self::PreviousRegion => "view.focusPreviousRegion",
            Self::CloseTab => "tab.close",
            Self::CloseAllTabs => "tab.closeAll",
            Self::ReopenClosedTab => "tab.reopenClosed",
            Self::NextTab => "tab.nextAllTypes",
            Self::PreviousTab => "tab.previousAllTypes",
            Self::RecentTab => "tab.previousRecent",
            Self::SelectTab(_) => "tab.selectByIndex",
            Self::SelectWorkspace(_) => "workspace.selectByIndex",
            Self::SplitRight => "terminal.splitRight",
            Self::SplitDown => "terminal.splitDown",
            Self::NextPane => "terminal.focusNextPane",
            Self::PreviousPane => "terminal.focusPreviousPane",
            Self::ExpandPane => "terminal.expandPane",
            Self::RenameTab => "tab.rename",
            Self::ToggleChangesView => "editor.toggleChangesView",
            Self::ReplaceInEditor => "editor.replace",
            Self::ToggleWordWrap => "editor.toggleWordWrap",
            Self::CopyContext => "editor.copyContext",
            Self::GoToLine => "editor.action.gotoLine",
            Self::GoToDefinition => "editor.action.revealDefinition",
            Self::SymbolBack => "editor.navigateBack",
            Self::Find => "terminal.search",
            Self::ToggleSidebar => "sidebar.left.toggle",
            Self::ToggleRightSidebar => "sidebar.right.toggle",
            Self::Explorer => "sidebar.explorer.toggle",
            Self::SourceControl => "sidebar.sourceControl.toggle",
            Self::PreviousWorkspace => "worktree.navigateUp",
            Self::NextWorkspace => "worktree.navigateDown",
            Self::JumpPalette => "worktree.palette",
            Self::QuickOpen => "worktree.quickOpen",
            Self::Search => "sidebar.search.toggle",
            Self::Settings => "app.settings",
            Self::HistoryBack => "worktree.history.back",
            Self::HistoryForward => "worktree.history.forward",
            Self::NewWorkspace => "workspace.create",
            Self::RenameWorkspace => "workspace.rename",
            Self::CollapseProjects => "sidebar.projects.toggleCollapse",
            Self::Ports => "sidebar.ports.toggle",
            Self::ToggleBoard => "workspace.openBoard",
            Self::ToggleSleeping => "sidebar.sleepingWorkspaces.toggle",
            Self::OpenTasks => "view.tasks",
            Self::SendReviewNotes => "sourceControl.sendReviewNotes",
            Self::SwitchInputSource => "terminal.switchInputSource",
            Self::ClearTerminal => "terminal.clear",
            Self::EqualizePanes => "terminal.equalizePaneSizes",
            Self::SetPaneTitle => "terminal.setTitle",
            Self::ClearPaneTitle => "terminal.clearPaneTitle",
            Self::CopySessionId => "terminal.copySessionId",
            Self::SwitchChat => "terminal.toggleNativeChat",
            Self::QuickCommands => "tab.openQuickCommandsMenu",
            Self::MoveTabLeft => "tab.moveLeft",
            Self::MoveTabRight => "tab.moveRight",
            Self::Checks => "sidebar.checks.toggle",
            Self::ToggleChildren => "sidebar.childWorkspaces.toggle",
            Self::DeleteWorkspace => "workspace.delete",
            Self::OpenPlugins => "view.plugins",
            Self::ToggleDotfiles => "fileExplorer.toggleDotfiles",
            Self::BotItemBack => "botItem.back",
            Self::NewAgentTab(id) => &AGENT_TABS[id].0,
        }
    }
}

fn key_name(key: Key) -> &'static str {
    match key {
        Key::OpenBracket => "BracketLeft",
        Key::CloseBracket => "BracketRight",
        Key::Equals => "Equal",
        Key::Backtick => "Backquote",
        Key::ArrowUp => "ArrowUp",
        Key::ArrowDown => "ArrowDown",
        Key::ArrowLeft => "ArrowLeft",
        Key::ArrowRight => "ArrowRight",
        _ => key.name(),
    }
}

pub(super) fn format_binding(chord: &Chord) -> Result<String, String> {
    let (mods, key) = chord.keys().ok_or("The shortcut has an unknown key.")?;
    let mut parts = Vec::new();
    if key.is_none() {
        parts.push("DoubleTap");
    }
    // On Windows and Linux egui sets command and ctrl together for one key.
    if mods.command && (!mods.ctrl || cfg!(target_os = "macos")) {
        parts.push(if mods.ctrl { "Cmd" } else { "Mod" });
    }
    if mods.ctrl {
        parts.push("Ctrl");
    }
    if mods.alt {
        parts.push("Alt");
    }
    if mods.shift {
        parts.push("Shift");
    }
    if let Some(key) = key {
        parts.push(key_name(key));
    }
    Ok(parts.join("+"))
}

fn parse(command: Command, input: &str) -> Result<Chord, String> {
    let mut mods = Modifiers::NONE;
    let mut key = None;
    let mut double = false;
    let mut platform = false;
    let input = input.trim();
    let head = input
        .strip_suffix('+')
        .and_then(|s| s.trim_end().strip_suffix('+'));
    let plus = head.is_some();
    let sequence = head.unwrap_or(input);
    for piece in sequence.split('+').map(str::trim) {
        let flag = match piece.to_ascii_lowercase().as_str() {
            "mod" | "cmdorctrl" | "commandorcontrol" => {
                platform = true;
                &mut mods.command
            }
            "cmd" | "command" | "meta" | "⌘" if cfg!(target_os = "macos") => &mut mods.command,
            "cmd" | "command" | "meta" | "⌘" => return Err("Use Mod for this platform.".into()),
            "ctrl" | "control" | "⌃" => &mut mods.ctrl,
            "alt" | "option" | "opt" | "⌥" => &mut mods.alt,
            "shift" | "⇧" => &mut mods.shift,
            "doubletap" => &mut double,
            "" => return Err("A key is missing between separators.".into()),
            _ => {
                if key.is_some() || plus {
                    return Err("Use one key per shortcut.".into());
                }
                key = Key::from_name(piece).or_else(|| {
                    Key::ALL.iter().copied().find(|key| {
                        key_name(*key).eq_ignore_ascii_case(piece)
                            || key.name().eq_ignore_ascii_case(piece)
                    })
                });
                if key.is_none() {
                    return Err(format!("Unknown key {piece:?}."));
                }
                continue;
            }
        };
        if *flag {
            return Err(format!("Repeated modifier {piece:?}."));
        }
        *flag = true;
    }
    if plus {
        key = Some(Key::Plus);
    }
    if platform && mods.ctrl {
        return Err("Use either Mod or Ctrl. On macOS use Cmd+Ctrl for both keys.".into());
    }
    if double {
        if key.is_some() || held(mods).into_iter().filter(|m| *m).count() != 1 {
            return Err("DoubleTap requires exactly one modifier and no other key.".into());
        }
        return Ok(Chord::of_binding(mods, None));
    }
    Chord::of(command, mods, key.ok_or("A key is required.")?).map_err(str::to_owned)
}

pub(super) fn bindings_for(command: Command, value: &Value) -> Result<Vec<Chord>, String> {
    let inputs = match value {
        Value::Bool(false) | Value::Null => return Ok(Vec::new()),
        Value::String(_) => std::slice::from_ref(value),
        Value::Array(inputs) => inputs,
        _ => return Err("Use a shortcut string, an array of strings, false or null.".into()),
    };
    let mut result: Vec<Chord> = Vec::new();
    for input in inputs {
        let text = input.as_str().ok_or("Each shortcut must be a string.")?;
        if text.trim().is_empty() {
            continue;
        }
        // A comma following a separator can denote the comma key itself.
        let mut start = 0;
        for (at, _) in text
            .match_indices(',')
            .chain(std::iter::once((text.len(), "")))
        {
            let part = text[start..at].trim();
            if at != text.len() && part.ends_with('+') && !part.ends_with("++") {
                continue;
            }
            let chord = parse(command, part)?;
            if !result.iter().any(|other| other.same_as(&chord)) {
                if result.len() >= 64 {
                    return Err("Choose at most 64 shortcuts per command.".into());
                }
                result.push(chord);
            }
            start = at + 1;
        }
    }
    Ok(result)
}

impl Chord {
    pub(crate) fn same_as(&self, other: &Self) -> bool {
        let signature = |c: &Self| c.keys().map(|(mods, key)| (held(mods), key));
        signature(self) == signature(other)
    }
}
