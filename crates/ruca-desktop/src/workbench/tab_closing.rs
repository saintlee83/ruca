//! Resolve close targets once, in the order drawn by the initiating strip.
//! Async launches, a save dialog or closing a sibling can change every index.

use super::{CLOSE_BUSY_KEY, CLOSE_PINNED_KEY, Desktop, Tab, controls, egui};
use crate::tabs::Tabs;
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
                Self::Editors => matches!(tabs.list[at], Tab::File(_) | Tab::Image(_)),
            }
    }
}

pub(crate) struct ClosingTabs {
    workspace: PathBuf,
    keys: Vec<String>,
    pin_confirmed: bool,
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
            self.close_tab(workspace, index);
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
        if !keys.is_empty() {
            self.closing = Some(ClosingTabs {
                workspace: workspace.to_owned(),
                keys,
                pin_confirmed: false,
            });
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
                continue;
            };
            let skipped = |id: &str| self.settings.skipped_confirmations.iter().any(|v| v == id);
            let ask = if index < tabs.pinned && !plan.pin_confirmed && !skipped(CLOSE_PINNED_KEY) {
                Some((
                    CLOSE_PINNED_KEY,
                    "Close pinned tab?",
                    "This tab is pinned. Are you sure you want to close it?",
                    "Close",
                ))
            } else if let Tab::Terminal(split) = &tabs.list[index]
                && !skipped(CLOSE_BUSY_KEY)
                && let Some(t) = split.leaves().into_iter().find(|t| t.working && !t.ended)
            {
                Some(if t.agent().is_some() {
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
                })
            } else {
                None
            };
            if let Some((id, title, body, action)) = ask {
                match controls::confirm(ctx, id, title, body, action) {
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
                    Some(controls::Answer::Cancel) => return,
                    None => {
                        self.closing = Some(plan);
                        return;
                    }
                }
            }
            plan.keys.pop();
            plan.pin_confirmed = false;
            self.close_tab(&plan.workspace, index);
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
