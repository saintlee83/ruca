//! Chat and terminal are two views of the same leaf. Keep the tab's key,
//! group, split geometry, expanded state and live attachment intact.
use super::{Desktop, Path, PathBuf, Tab, Uuid, egui};
use ruca_sessions::TerminalChat;

impl Desktop {
    pub(crate) fn continue_in_cli(
        &mut self,
        ctx: &egui::Context,
        workspace: PathBuf,
        index: usize,
        source: TerminalChat,
    ) {
        // A terminal that is still read may be the one of this chat.
        let tab = self.benches.get(&workspace);
        let key = tab.and_then(|tabs| Some(tabs.list.get(index)?.key()));
        let key = self.fill_tabs(&workspace, Vec::from_iter(key)).pop();
        let Some(tabs) = self.benches.get_mut(&workspace) else {
            return;
        };
        let Some(index) = key.and_then(|key| tabs.index_of(&key)) else {
            return;
        };
        if let Some(pending) = self.session_starts.iter().find_map(|launch| {
            (launch.workspace == workspace && launch.source == Some(source))
                .then(|| launch.target.index(tabs))
                .flatten()
        }) {
            tabs.focus(pending);
            return;
        }
        for (at, tab) in tabs.list.iter().enumerate() {
            if let Tab::Terminal(split) = tab
                && let Some(terminal) = split
                    .leaves()
                    .into_iter()
                    .find(|t| !t.ended && t.chat_source() == Some(source))
            {
                if let Err(error) = terminal.verify_live_chat(&workspace) {
                    self.error = Some(error.to_string());
                    return;
                }
                let pane = terminal.id();
                self.set_terminal_view(ctx, &workspace, at, pane, false);
                return;
            }
        }
        let second = tabs.in_group(index);
        self.start_terminal_in_group(ctx, workspace, vec![], None, second, Some(source));
    }

    pub(super) fn switch_terminal_view(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        index: usize,
        pane: Uuid,
    ) {
        let Some(Tab::Terminal(split)) = self
            .benches
            .get(workspace)
            .and_then(|tabs| tabs.list.get(index))
        else {
            return;
        };
        if let Some(terminal) = split.leaves().into_iter().find(|t| t.id() == pane) {
            self.set_terminal_view(ctx, workspace, index, pane, !terminal.chat_visible());
        }
    }

    fn set_terminal_view(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        index: usize,
        pane: Uuid,
        chat: bool,
    ) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let Some(Tab::Terminal(split)) = tabs.list.get_mut(index) else {
            return;
        };
        let Some(terminal) = split.leaves_mut().into_iter().find(|t| t.id() == pane) else {
            return;
        };
        let previous = terminal.input_id();
        if chat {
            if let Err(error) = terminal.show_chat(workspace) {
                self.error = Some(error.to_string());
                return;
            }
        } else {
            terminal.hide_chat();
        }
        ctx.memory_mut(|m| m.surrender_focus(previous));
        for leaf in split.leaves_mut() {
            leaf.focused = false;
            leaf.last_active = leaf.id() == pane;
            leaf.defer_focus();
            if !leaf.last_active {
                ctx.memory_mut(|m| m.surrender_focus(leaf.input_id()));
                leaf.expanded = false;
                if chat {
                    // Like Orca, a split tab displays one chat at a time.
                    leaf.hide_chat();
                }
            }
        }
        tabs.focus(index);
        ctx.request_repaint();
    }
}
