//! Orca's commands for what else is a button or a menu entry here: when each has something to
//! act on, and what it does then.
use super::{Command, Desktop, Page, Tab, quick};
use crate::{right_sidebar::Activity, shortcuts, split::Split, terminal::Terminal, toast};
use eframe::egui::{Context, TextEdit};

#[cfg(test)]
mod tests;

/// The tabs that Next and Previous terminal tab step through in `run_command`: terminals and
/// chats.
fn is_terminal(tab: &Tab) -> bool {
    matches!(tab, Tab::Terminal(_) | Tab::Starting(_)) || tab.kind() == Tab::Chat.kind()
}

impl Desktop {
    /// The panes of the terminal in front, in the tab group that has the keyboard.
    fn front_panes(&self) -> Option<&Split<Terminal>> {
        match self.front_tab()? {
            Tab::Terminal(split) => Some(split),
            _ => None,
        }
    }

    /// False for a new tab of an agent that is not offered here.
    pub(crate) fn startable(&self, command: Command) -> bool {
        match command {
            Command::NewAgentTab(id) => self.agents.iter().any(|agent| agent.id == id),
            _ => true,
        }
    }

    /// Whether one of [`shortcuts::conditional`] has something to act on now.
    pub(crate) fn acts(&self, command: Command) -> bool {
        self.page == Page::Workbench && self.has_target(command)
    }

    /// [`Self::acts`] once the workspace is in front.
    fn has_target(&self, command: Command) -> bool {
        let pane = |able: fn(&Split<Terminal>) -> bool| self.front_panes().is_some_and(able);
        let tabs = self.workspace.as_ref().and_then(|w| self.benches.get(w));
        let beside = |right| tabs.is_some_and(|t| t.neighbor(t.front, right).is_some());
        match command {
            Command::ClearTerminal => pane(|split| split.focused().can_clear()),
            Command::EqualizePanes => pane(Split::can_equalize),
            Command::SetPaneTitle => pane(|_| true),
            Command::ClearPaneTitle => pane(|split| split.focused().name.is_some()),
            Command::CopySessionId => pane(|split| split.focused().provider_session.is_some()),
            Command::SwitchChat => pane(|split| split.focused().switch_action().is_some()),
            Command::MoveTabLeft => beside(false),
            Command::MoveTabRight => beside(true),
            Command::QuickCommands => {
                self.workspace.is_some()
                    && quick::offered(self, tabs.is_some_and(|t| t.in_group(t.front)))
            }
            Command::Checks => {
                self.workspace.is_some() && (self.is_git() || self.has_folder_tools())
            }
            Command::ToggleChildren => self.child_fold().is_some(),
            Command::DeleteWorkspace => self.list_position().is_some(),
            Command::ToggleDotfiles => self.tree_shown(),
            Command::BotItemBack => self.bot_item_shown(),
            Command::ReplaceInEditor
            | Command::ToggleWordWrap
            | Command::CopyContext
            | Command::GoToDefinition
            | Command::SymbolBack => self.has_editor_target(command),
            Command::NewAgentTab(_) => self.workspace.is_some() && self.startable(command),
            _ => true,
        }
    }

    /// Whether the palette lists a command, as Orca's does: only if it does something when it
    /// is chosen. What opens something in the workspace does from every page. What acts on the
    /// tab or the pane in front does only where that is seen.
    pub(crate) fn palette_lists(&self, ctx: &Context, command: Command) -> bool {
        use ruca_workspace::ProjectKind::Git;
        let tabs = self.workspace.as_ref().and_then(|w| self.benches.get(w));
        let front = tabs.filter(|_| self.page == Page::Workbench);
        // Another tab of the strip in front that a step can go to.
        let step = |wanted: &dyn Fn(&Tab) -> bool| {
            front.is_some_and(|tabs| {
                let strip = tabs.active_indices();
                let mut others = strip.into_iter().filter(|at| *at != tabs.front);
                others.any(|at| wanted(&tabs.list[at]))
            })
        };
        let tab = front.and_then(|tabs| tabs.front());
        let pane = match tab {
            Some(Tab::Terminal(split)) => Some(split),
            _ => None,
        };
        let several = pane.is_some_and(|split| split.leaves().len() > 1);
        match command {
            // The palette is open, and has taken the keyboard from where the next two would go on.
            // The system acts on the keys of the fourth. The last two want a number, which no row
            // gives.
            Command::JumpPalette
            | Command::NextRegion
            | Command::PreviousRegion
            | Command::SwitchInputSource
            | Command::SelectTab(_)
            | Command::SelectWorkspace(_) => false,
            Command::Settings
            | Command::OpenPlugins
            | Command::ToggleSidebar
            | Command::ToggleSleeping
            | Command::FocusWorkspaces
            | Command::CollapseProjects => true,
            Command::NewWorkspace => {
                let project = self.project.as_ref();
                let able = |p| self.is_git() || self.folder_group(p).is_some();
                project.is_some_and(able)
            }
            Command::HistoryBack => self.visited_at > 0,
            Command::HistoryForward => self.visited_at + 1 < self.visited.len(),
            Command::PreviousWorkspace | Command::NextWorkspace => {
                let away = self.page != Page::Workbench;
                let listed = self.listed_order();
                let mut paths = listed.iter().map(|(_, path)| path);
                paths.any(|path| away || self.workspace.as_ref() != Some(path))
            }
            Command::ToggleBoard => self.settings.workspace_board,
            Command::OpenTasks => {
                self.page != Page::Tasks && self.projects.iter().any(|p| p.kind == Git)
            }
            Command::NewTerminal
            | Command::NewBrowser
            | Command::NewBrowserSplitRight
            | Command::NewMarkdown
            | Command::OpenMarkdown
            | Command::QuickOpen
            | Command::Search
            | Command::Explorer
            | Command::Ports => self.workspace.is_some(),
            Command::NewAgent => self.workspace.is_some() && !self.agents.is_empty(),
            Command::SourceControl => {
                self.workspace.is_some() && (self.is_git() || self.has_folder_tools())
            }
            Command::RenameWorkspace => {
                let open = self.workspace.as_ref();
                open.is_some_and(|open| self.workspaces.iter().any(|w| w.path == *open))
            }
            Command::ReopenClosedTab => tabs.is_some_and(|tabs| !tabs.closed.is_empty()),
            Command::SendReviewNotes => {
                let open = self.workspace.as_ref();
                open.is_some_and(|open| self.review.unsent_notes(open))
            }
            Command::Checks | Command::QuickCommands | Command::NewAgentTab(_) => {
                self.has_target(command)
            }
            Command::ToggleRightSidebar => self.page == Page::Workbench,
            Command::CloseTab | Command::RenameTab => tab.is_some(),
            Command::CloseAllTabs => front.is_some_and(|tabs| {
                (0..tabs.list.len()).any(|at| super::tab_closing::Scope::Editors.includes(tabs, at))
            }),
            Command::NextTab | Command::PreviousTab | Command::RecentTab => step(&|_| true),
            Command::NextSameType | Command::PreviousSameType => {
                tab.is_some_and(|tab| step(&|other| other.kind() == tab.kind()))
            }
            Command::NextTerminal | Command::PreviousTerminal => step(&is_terminal),
            Command::SplitRight | Command::SplitDown => pane.is_some(),
            Command::NextPane | Command::PreviousPane | Command::ExpandPane => several,
            Command::ToggleChangesView => self.changes_file(ctx).is_some(),
            Command::GoToLine => tab.is_some() && self.front_editor().is_some(),
            Command::Find => match tab {
                Some(
                    Tab::Terminal(_)
                    | Tab::File(_)
                    | Tab::Draft(_)
                    | Tab::Chat
                    | Tab::Conversation(..)
                    | Tab::Room(..)
                    | Tab::Diff(_)
                    | Tab::CommitDiff(_)
                    | Tab::Graph,
                ) => true,
                Some(Tab::Changes) => self.review.finds(),
                Some(Tab::Conflicts) => self.front_editor().is_some(),
                _ => false,
            },
            Command::ClearTerminal
            | Command::EqualizePanes
            | Command::SetPaneTitle
            | Command::ClearPaneTitle
            | Command::CopySessionId
            | Command::SwitchChat
            | Command::MoveTabLeft
            | Command::MoveTabRight
            | Command::ToggleChildren
            | Command::DeleteWorkspace
            | Command::ToggleDotfiles
            | Command::BotItemBack
            | Command::ReplaceInEditor
            | Command::ToggleWordWrap
            | Command::GoToDefinition
            | Command::SymbolBack
            | Command::CopyContext => self.acts(command),
        }
    }

    /// Runs a command the palette lists. The keys of a command stay with the page in front,
    /// but a row was asked for by its name: what belongs to the workspace goes there first.
    pub(crate) fn run_listed(&mut self, ctx: &Context, command: Command) {
        let stays = match command {
            Command::Settings
            | Command::OpenPlugins
            | Command::OpenTasks
            | Command::NewWorkspace
            | Command::ToggleSidebar => true,
            Command::ToggleSleeping => self.project_sidebar_visible(),
            _ => false,
        };
        if self.page != Page::Workbench && !stays {
            self.page = Page::Workbench;
            if matches!(
                command,
                Command::Explorer | Command::SourceControl | Command::Ports | Command::Checks
            ) {
                // It was out of sight: the command shows it, and does not hide it.
                self.right_sidebar_open = false;
            }
        }
        if command == Command::Find {
            // A field with the keyboard keeps it from a search, but that of the palette is gone.
            super::ui_focus_release(ctx);
        }
        self.run_command(ctx, command);
    }

    /// The commands whose keys stay with what has the keyboard: there is nothing to act on, or
    /// the user types somewhere else.
    pub(super) fn away(&self, ctx: &Context) -> Vec<Command> {
        let focused = ctx.memory(|m| m.focused());
        let field = focused.filter(|id| TextEdit::load_state(ctx, *id).is_some());
        let pane = self.front_panes().map(Split::focused);
        // A pane's chat and its find bar are fields of its own.
        let elsewhere = field.is_some_and(|id| pane.is_none_or(|pane| !pane.owns_field(id)));
        let editor = self.editor_has_keyboard(ctx);
        let mut away: Vec<Command> = shortcuts::conditional()
            .filter(|command| {
                let has_keyboard = match command {
                    Command::ClearTerminal
                    | Command::EqualizePanes
                    | Command::SetPaneTitle
                    | Command::ClearPaneTitle
                    | Command::CopySessionId
                    | Command::SwitchChat => !elsewhere,
                    Command::DeleteWorkspace => focused.is_none(),
                    Command::ToggleDotfiles => self.tree_has_keys(ctx),
                    Command::ReplaceInEditor
                    | Command::ToggleWordWrap
                    | Command::CopyContext
                    | Command::GoToDefinition
                    | Command::SymbolBack => editor,
                    _ => true,
                };
                !has_keyboard || !self.acts(*command)
            })
            .collect();
        // As in Orca, a text field other than the message of a chat keeps these keys.
        let message = field.is_some_and(|id| pane.is_some_and(|pane| pane.input_id() == id))
            || self.composer_has_keyboard(ctx);
        if field.is_some() && !message {
            away.push(Command::OpenPlugins);
        }
        away
    }

    /// Carries out one of [`shortcuts::conditional`].
    pub(super) fn act(&mut self, ctx: &Context, command: Command) {
        if !self.acts(command) {
            return;
        }
        ctx.request_repaint();
        match command {
            Command::Checks => return self.toggle_activity(ctx, Activity::Checks),
            Command::ToggleChildren => return self.toggle_children(),
            Command::DeleteWorkspace => return self.delete_listed(ctx),
            Command::BotItemBack => return self.leave_bot_item(),
            Command::ReplaceInEditor
            | Command::ToggleWordWrap
            | Command::CopyContext
            | Command::GoToDefinition
            | Command::SymbolBack => {
                return self.run_in_editor(ctx, command);
            }
            Command::ToggleDotfiles => {
                self.settings.show_dotfiles = !self.settings.show_dotfiles;
                return;
            }
            _ => {}
        }
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        if let Command::NewAgentTab(id) = command {
            let agent = self.agents.iter().find(|agent| agent.id == id);
            match agent.map(|agent| crate::agent_argv(agent, &self.settings, None)) {
                Some(Ok(argv)) => self.start_session(ctx, workspace, argv, None),
                Some(Err(e)) => self.error = Some(e.to_string()),
                None => {}
            }
            return;
        }
        let tabs = self.benches.entry(workspace.clone()).or_default();
        let front = tabs.front;
        match command {
            Command::QuickCommands => {
                return quick::toggle(ctx, &workspace, tabs.in_group(front));
            }
            Command::MoveTabLeft | Command::MoveTabRight => {
                if let Some(to) = tabs.neighbor(front, command == Command::MoveTabRight) {
                    tabs.move_tab(front, to);
                }
                return;
            }
            _ => {}
        }
        let Some(Tab::Terminal(split)) = tabs.list.get_mut(front) else {
            return;
        };
        if command == Command::EqualizePanes {
            return split.equalize();
        }
        let pane = split.focused_mut();
        match command {
            Command::ClearTerminal => pane.clear(),
            Command::SetPaneTitle => pane.edit_title(),
            Command::ClearPaneTitle => (pane.name, pane.naming) = (None, None),
            Command::CopySessionId => {
                if let Some(id) = pane.provider_session {
                    ctx.copy_text(id.to_string());
                    toast::info(ctx, "Session ID copied");
                }
            }
            Command::SwitchChat => {
                let pane = pane.id();
                self.switch_terminal_view(ctx, &workspace, front, pane);
            }
            _ => {}
        }
    }
}
