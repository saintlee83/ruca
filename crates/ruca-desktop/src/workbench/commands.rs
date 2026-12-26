//! Orca's commands for what else is a button or a menu entry here: when each has something to
//! act on, and what it does then.
use super::{Command, Desktop, Page, Tab, quick};
use crate::{right_sidebar::Activity, shortcuts, split::Split, terminal::Terminal, toast};
use eframe::egui::{Context, TextEdit};

#[cfg(test)]
mod tests;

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

    /// Whether one of [`shortcuts::conditional`] has something to act on now. The palette
    /// lists it only then.
    pub(crate) fn acts(&self, command: Command) -> bool {
        if self.page != Page::Workbench {
            return false;
        }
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
            Command::NewAgentTab(_) => self.workspace.is_some() && self.startable(command),
            _ => true,
        }
    }

    /// The commands whose keys stay with what has the keyboard: there is nothing to act on, or
    /// the user types somewhere else.
    pub(super) fn away(&self, ctx: &Context) -> Vec<Command> {
        let focused = ctx.memory(|m| m.focused());
        let field = focused.filter(|id| TextEdit::load_state(ctx, *id).is_some());
        let pane = self.front_panes().map(Split::focused);
        // A pane's chat and its find bar are fields of its own.
        let elsewhere = field.is_some_and(|id| pane.is_none_or(|pane| !pane.owns_field(id)));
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
            Command::Checks => return self.toggle_activity(Activity::Checks),
            Command::ToggleChildren => return self.toggle_children(),
            Command::DeleteWorkspace => return self.delete_listed(ctx),
            Command::BotItemBack => return self.leave_bot_item(),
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
