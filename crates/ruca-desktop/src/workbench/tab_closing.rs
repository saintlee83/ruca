//! Resolve close targets once, in the order drawn by the initiating strip.
//! Async launches, a save dialog or closing a sibling can change every index.

use super::{CLOSE_BUSY_KEY, CLOSE_PINNED_KEY, Desktop, Page, Tab, controls, egui};
use crate::tabs::Tabs;
use ruca_sessions::Uuid;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub(super) enum Scope {
    Group,
    Others(usize),
    Right(usize),
    Left(usize),
    Editors,
}

impl Scope {
    pub(super) fn includes(self, tabs: &Tabs, at: usize) -> bool {
        if matches!(self, Self::Group) {
            // An explicit close of the entire pane also asks about its pinned tabs.
            return true;
        }
        at >= tabs.pinned
            && match self {
                Self::Group => unreachable!(),
                Self::Others(i) => at != i,
                Self::Right(i) => at > i,
                Self::Left(i) => at < i,
                Self::Editors => {
                    matches!(
                        tabs.list[at],
                        Tab::File(_) | Tab::Image(_) | Tab::Diff(_) | Tab::CommitDiff(_)
                    )
                }
            }
    }
}

pub(crate) struct ClosingTabs {
    workspace: PathBuf,
    keys: Vec<String>,
    pin_confirmed: bool,
    // A single-pane request never escalates to closing the containing tab.
    pane: Option<Uuid>,
    // A command can go quiet or finish while the user reads the dialog.
    stop: Option<StopPrompt>,
}

/// A menu or close can select a pane after that group has drawn. Authorize
/// one handoff to the selected tab, only from the displaced input.
pub(crate) struct ReturnInput {
    workspace: PathBuf,
    key: String,
    previous: Option<egui::Id>,
    confirmed: bool,
    retried: bool,
    composing: bool,
    palette: Option<egui::Id>,
}

impl ReturnInput {
    // A commit can arrive several passes after its owner disappeared.
    fn hold_ime(&mut self, ctx: &egui::Context, departing: bool) -> bool {
        if !self.composing && !departing {
            return false;
        }
        let (marked, commit) = super::tab_input::composition(ctx);
        if let Some(marked) = marked {
            self.composing = marked;
        }
        if commit {
            ctx.request_repaint();
        }
        self.composing || commit
    }
}

#[derive(Clone, Copy)]
struct StopPrompt {
    session: Uuid,
    agent: bool,
    focused: Option<Uuid>,
}

impl StopPrompt {
    fn for_tab(tab: &Tab, target: Option<Uuid>) -> Option<Self> {
        Self::find(tab, target, |pane| pane.working || pane.runs_command())
    }

    fn find(
        tab: &Tab,
        target: Option<Uuid>,
        busy: impl Fn(&crate::terminal::Terminal) -> bool,
    ) -> Option<Self> {
        let Tab::Terminal(split) = tab else {
            return None;
        };
        let panes = split.leaves();
        let busy = panes
            .iter()
            .find(|pane| target.is_none_or(|id| id == pane.id()) && !pane.ended && busy(pane))?;
        Some(Self {
            session: busy.id(),
            agent: busy.running_agent().is_some(),
            focused: panes.iter().find(|t| t.focused).map(|pane| pane.id()),
        })
    }
    fn text(self) -> (&'static str, &'static str, &'static str, &'static str) {
        if self.agent {
            (
                CLOSE_BUSY_KEY,
                "Stop this agent?",
                "Its current work stops and won’t resume.",
                "Stop agent",
            )
        } else {
            (
                CLOSE_BUSY_KEY,
                "Stop the running command?",
                "",
                "Stop and close",
            )
        }
    }
}

impl ClosingTabs {
    pub(super) fn remap(&mut self, workspace: &Path, old: &str, new: &str) {
        if self.workspace == workspace
            && let Some(key) = self.keys.iter_mut().find(|k| *k == old)
        {
            *key = new.to_owned();
        }
    }
}

impl Desktop {
    pub(crate) fn palette_handoff(&mut self, id: egui::Id) {
        if let Some(target) = &mut self.return_input {
            target.palette = Some(id);
        }
    }

    /// The close button, pane menu and shortcut all identify the exact session.
    pub(super) fn close_pane(&mut self, workspace: &Path, pane: Uuid) {
        if self.closing.is_some() || self.next.is_some() {
            return;
        }
        // Whether it is at work is known only once its session was read.
        self.fill_all_now();
        let Some(tabs) = self.benches.get(workspace) else {
            return;
        };
        let Some(index) = tabs.list.iter().position(|tab| tab.has_session(pane)) else {
            return;
        };
        if super::single(tabs.list.get(index)) {
            self.close_or_ask(workspace, index);
            return;
        }
        if !self
            .settings
            .skipped_confirmations
            .iter()
            .any(|id| id == CLOSE_BUSY_KEY)
            && let Some(stop) = StopPrompt::for_tab(&tabs.list[index], Some(pane))
        {
            self.closing = Some(ClosingTabs {
                workspace: workspace.to_owned(),
                keys: vec![tabs.list[index].key()],
                pin_confirmed: false,
                pane: Some(pane),
                stop: Some(stop),
            });
            return;
        }
        self.remove_split_pane(workspace, index, pane, None);
    }

    /// `ruca terminal close`: one pane, or whole tabs by their keys. Nobody may be there to
    /// answer, so what the window would ask about is refused, and then nothing closes.
    pub(crate) fn close_from_cli(
        &mut self,
        workspace: &Path,
        keys: &[String],
        pane: Option<Uuid>,
    ) -> Result<(), String> {
        let tabs = self.benches.get(workspace).ok_or("It is already closed.")?;
        let skipped = |id: &str| self.settings.skipped_confirmations.iter().any(|v| v == id);
        for index in keys.iter().filter_map(|key| tabs.index_of(key)) {
            // The last pane of a tab takes the tab with it.
            let pane = pane.filter(|_| !super::single(tabs.list.get(index)));
            if pane.is_none() && index < tabs.pinned && !skipped(CLOSE_PINNED_KEY) {
                return Err(format!(
                    "The tab {} is pinned. Unpin it in Ruca first.",
                    tabs.title(index)
                ));
            }
            if !skipped(CLOSE_BUSY_KEY)
                // As in Orca, a script may close a quiet command without being asked.
                && let Some(stop) = StopPrompt::find(&tabs.list[index], pane, |pane| pane.working)
            {
                return Err(format!(
                    "Terminal {0} is still working. Stop it first, for example with \
                     `ruca terminal send --terminal {0} --interrupt`, and try again once it \
                     is quiet, or close it in Ruca.",
                    stop.session
                ));
            }
        }
        let shown = self.error.take();
        for key in keys {
            let Some(index) = self.benches[workspace].index_of(key) else {
                continue;
            };
            match pane.filter(|_| !super::single(self.benches[workspace].list.get(index))) {
                Some(pane) => self.remove_split_pane(workspace, index, pane, None),
                None => self.commit_tab_close(workspace, index, false),
            }
        }
        let failed = std::mem::replace(&mut self.error, shown);
        failed.map_or(Ok(()), |e| {
            Err(format!("The program was not told to stop: {e}"))
        })
    }

    fn remove_split_pane(
        &mut self,
        workspace: &Path,
        index: usize,
        pane: Uuid,
        focus: Option<Uuid>,
    ) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let Some(Tab::Terminal(split)) = tabs.list.get_mut(index) else {
            return;
        };
        if !matches!(split, crate::split::Split::Branch { .. }) {
            return;
        }
        let Some(target) = split.leaves().into_iter().find(|t| t.id() == pane) else {
            return;
        };
        if !target.ended
            && let Err(error) = target.stop()
        {
            // Preserve the pane if the owner could not receive the request.
            self.error = Some(error.to_string());
            return;
        }
        if index == tabs.front
            && let Some(was) = focus
        {
            let restore = if pane == was {
                split.close_successor(&|t| t.id() == pane)
            } else {
                split.leaves_mut().into_iter().find(|t| t.id() == was)
            };
            if let Some(next) = restore {
                next.grab_focus();
            }
        }
        tabs.remove_pane(index, pane);
        self.history.refresh();
    }

    pub(crate) fn close_or_ask(&mut self, workspace: &Path, index: usize) {
        if self.closing.is_some() || self.next.is_some() {
            return;
        }
        // A single close that cannot require a pin or stop prompt takes effect
        // immediately, even when snapshotting the window before another frame.
        if let Some(tabs) = self.benches.get(workspace)
            && index >= tabs.pinned
            && !matches!(tabs.list.get(index), Some(Tab::Terminal(_)))
        {
            self.commit_tab_close(workspace, index, false);
        } else {
            self.close_scope(workspace, Scope::Group, [index]);
        }
    }

    pub(super) fn close_scope(
        &mut self,
        workspace: &Path,
        scope: Scope,
        order: impl IntoIterator<Item = usize>,
    ) {
        let Some(tabs) = self.benches.get(workspace) else {
            return;
        };
        if self.closing.is_some() || self.next.is_some() {
            return;
        }
        let keys = order
            .into_iter()
            .filter(|&i| i < tabs.list.len() && scope.includes(tabs, i))
            .map(|i| tabs.list[i].key())
            .collect::<Vec<_>>();
        let terminals = tabs.list.iter().filter(|tab| tab.terminal_opens());
        let keys = if { terminals }.any(|tab| keys.contains(&tab.key())) {
            self.fill_tabs(workspace, keys)
        } else {
            keys
        };
        let Some(tabs) = self.benches.get(workspace) else {
            return;
        };
        if !keys.is_empty() {
            self.closing = Some(ClosingTabs {
                workspace: workspace.to_owned(),
                stop: keys
                    .last()
                    .and_then(|key| tabs.index_of(key))
                    .and_then(|index| StopPrompt::for_tab(&tabs.list[index], None)),
                keys,
                pin_confirmed: false,
                pane: None,
            });
        }
    }

    pub(crate) fn commit_tab_close(&mut self, workspace: &Path, index: usize, confirmed: bool) {
        let Some(tabs) = self.benches.get(workspace) else {
            return;
        };
        if self.workspace.as_deref() != Some(workspace) || tabs.front != index {
            return self.close_tab(workspace, index);
        }
        let return_to_editor = matches!(
            tabs.front(),
            Some(
                Tab::Terminal(_)
                    | Tab::Starting(_)
                    | Tab::Diff(_)
                    | Tab::CommitDiff(_)
                    | Tab::Draft(_)
                    | Tab::Conversation(..)
                    | Tab::Room(..)
                    | Tab::Chat
            )
        );
        let previous = self.departing_input();
        self.close_tab(workspace, index);
        // A dirty document may still be waiting for a close decision.
        if self.next.is_none() {
            self.schedule_input(previous, confirmed, confirmed || return_to_editor);
        }
    }

    fn schedule_input(&mut self, previous: Option<egui::Id>, confirmed: bool, allow_editor: bool) {
        let (Some(workspace), Some(next)) = (&self.workspace, self.front_tab()) else {
            return;
        };
        if next.kind() != Tab::Chat.kind() && !(allow_editor && matches!(next, Tab::File(_))) {
            return;
        }
        self.return_input = Some(ReturnInput {
            workspace: workspace.clone(),
            key: next.key(),
            previous,
            confirmed,
            retried: false,
            composing: previous.is_some() && self.tab_ime_owner.take() == previous,
            palette: None,
        });
    }

    /// Only explicit tab selections may return to an existing composer.
    /// Opening a menu, hovering a candidate or redrawing a sibling cannot.
    pub(super) fn selected_chat_input(&mut self, ctx: &egui::Context, previous: Option<egui::Id>) {
        self.schedule_input(previous, false, false);
        if self.return_input.is_some() {
            ctx.request_repaint();
        }
    }

    pub(super) fn restore_tab_input(&mut self, ctx: &egui::Context) {
        // A dirty active editor can close before the remaining background
        // editors. Keep its destination until the plan ends, then revalidate.
        if self.closing.is_some() || matches!(self.next, Some(crate::Navigation::CloseFile { .. }))
        {
            return;
        }
        let Some(mut target) = self.return_input.take() else {
            return;
        };
        if self.workspace.as_ref() != Some(&target.workspace)
            || self.page != Page::Workbench
            || self.next.is_some()
            || self.form.is_some()
            || self.onboarding.is_some()
            || self.agent_fork.is_some()
            || self.prompt.is_some()
            || self.disk_change.comparing()
            || self.markdown_dialog.is_some()
            || self.palette.is_some()
            || self.quick_open.is_some()
            || self.switcher.is_some()
            || self.plus_target.is_some()
            || egui::Popup::is_any_open(ctx)
            || ctx.input(|i| !i.focused || i.pointer.any_pressed() || i.pointer.any_down())
        {
            return;
        }
        let Some(tabs) = self.benches.get(&target.workspace) else {
            return;
        };
        if tabs.renaming.is_some() || tabs.front().is_none_or(|tab| tab.key() != target.key) {
            return;
        }
        // egui retains the stop dialog's modal layer for one more frame.
        // Defer once for that dismissal, never past another modal.
        if let Some(layer) = ctx.memory(|m| m.top_modal_layer()) {
            if target.confirmed || target.palette == Some(layer.id) {
                target.confirmed = false;
                target.palette = None;
                self.return_input = Some(target);
                ctx.request_repaint();
            }
            return;
        }
        let defer = |mut target: ReturnInput| {
            if target.retried {
                return None;
            }
            target.retried = true;
            ctx.request_repaint();
            Some(target)
        };
        let owner = ctx.memory(|m| m.focused());
        if owner.is_some() && owner == self.tab_content_input() {
            return;
        }
        let hold_ime = target.hold_ime(ctx, owner.is_some());
        if owner.is_some() && owner != target.previous {
            // A closing browser address or chat Find may still hold focus.
            // Wait for its unmount, but never displace a surviving field.
            self.return_input = defer(target);
            return;
        }
        if let Some(previous) = owner {
            // Either split can draw first. Never let the other composer
            // consume a paste before the selected one claims this frame.
            ctx.memory_mut(|m| m.surrender_focus(previous));
        }
        if hold_ime {
            self.return_input = Some(target);
            return;
        }
        let chat = match tabs.front() {
            Some(Tab::File(file)) => {
                self.focus_opened_file(ctx, &target.workspace, file);
                return;
            }
            Some(Tab::Draft(id)) => {
                let id = *id;
                self.benches
                    .get_mut(&target.workspace)
                    .and_then(|tabs| tabs.chat_drafts.get_mut(&id))
            }
            Some(Tab::Conversation(id, _)) => self.conversations.get_mut(id),
            Some(Tab::Chat) => self.chat_panes.get_mut(&target.workspace),
            _ => None,
        };
        match chat {
            Some(chat) => chat.focus_on_activation(ctx),
            // A restored tab may be selected by a shortcut before its first
            // paint. Wait for it to supply its own editable input identity.
            None => self.return_input = defer(target),
        }
    }

    /// Show one dialog for the whole window, even when two strips are drawn.
    /// Stop on cancellation and never silently drop a dirty editor or a running command.
    pub(super) fn advance_tab_closes(&mut self, ctx: &egui::Context) {
        if self.next.is_some() {
            return;
        }
        let Some(mut plan) = self.closing.take() else {
            return;
        };
        if self.workspace.as_ref() != Some(&plan.workspace) {
            return;
        }
        while let Some(key) = plan.keys.last() {
            let Some(tabs) = self.benches.get(&plan.workspace) else {
                return;
            };
            let Some(index) = tabs.index_of(key) else {
                plan.keys.pop();
                plan.pin_confirmed = false;
                plan.stop = None;
                continue;
            };
            let skipped = |id: &str| self.settings.skipped_confirmations.iter().any(|v| v == id);
            let tab = &tabs.list[index];
            if plan.pane.is_some() && super::single(Some(tab)) {
                // A sibling may have disappeared since the request. A new
                // whole-tab close must pass the pin and session checks.
                return;
            }
            if plan.stop.is_none() {
                plan.stop = StopPrompt::for_tab(tab, plan.pane);
            }
            if plan.stop.is_some_and(|busy| !tab.has_session(busy.session)) {
                return;
            }
            let ask = if plan.pane.is_none()
                && index < tabs.pinned
                && !plan.pin_confirmed
                && !skipped(CLOSE_PINNED_KEY)
            {
                Some((
                    CLOSE_PINNED_KEY,
                    "Close pinned tab?",
                    "This tab is pinned. Are you sure you want to close it?",
                    "Close",
                ))
            } else {
                plan.stop
                    .filter(|_| !skipped(CLOSE_BUSY_KEY))
                    .map(StopPrompt::text)
            };
            if let Some((id, title, body, action)) = ask {
                // Do not carry an unchecked decision or a draft "Don't ask again"
                // checkbox from a vanishing session to a different process.
                let prompt_id = match (id, plan.stop) {
                    (CLOSE_BUSY_KEY, Some(stop)) => format!("{id}-{}", stop.session),
                    _ => id.to_owned(),
                };
                match controls::confirm(ctx, &prompt_id, title, body, action) {
                    Some(controls::Answer::Confirm { remember }) => {
                        if remember {
                            self.settings.skipped_confirmations.push(id.to_owned());
                        }
                        if id == CLOSE_PINNED_KEY {
                            plan.pin_confirmed = true;
                            self.closing = Some(plan);
                            ctx.request_repaint();
                            return;
                        }
                    }
                    Some(controls::Answer::Cancel) => {
                        if let Some(focused) = plan.stop.and_then(|busy| busy.focused)
                            && let Some(tabs) = self.benches.get_mut(&plan.workspace)
                            && tabs.front == index
                            && let Tab::Terminal(split) = &mut tabs.list[index]
                            && let Some(prior) =
                                split.leaves_mut().into_iter().find(|t| t.id() == focused)
                        {
                            prior.grab_focus();
                            ctx.request_repaint();
                        }
                        return;
                    }
                    None => {
                        self.closing = Some(plan);
                        return;
                    }
                }
            }
            if let Some(pane) = plan.pane {
                self.remove_split_pane(
                    &plan.workspace,
                    index,
                    pane,
                    plan.stop.and_then(|stop| stop.focused),
                );
                ctx.request_repaint();
                return;
            }
            plan.keys.pop();
            plan.pin_confirmed = false;
            plan.stop = None;
            if plan.keys.is_empty() {
                self.commit_tab_close(&plan.workspace, index, ask.is_some());
            } else {
                self.close_tab(&plan.workspace, index);
            }
            ctx.request_repaint();
            if self.next.is_some() || ask.is_some() {
                if !plan.keys.is_empty() {
                    self.closing = Some(plan);
                }
                return;
            }
        }
    }
}
