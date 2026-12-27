//! The held Ctrl+Tab interaction belongs to the group where it began.

use super::{Desktop, Page, PathBuf, RichText, Tab, controls, egui, theme};
use crate::tabs::Tabs;

pub(crate) struct TabSwitcher {
    workspace: PathBuf,
    origin: String,
    selected: String,
    input: Option<SwitchInput>,
}

#[derive(Clone, Copy)]
struct SwitchInput {
    owner: Option<egui::Id>,
    traversal: Option<egui::Id>,
    pass: u64,
}

fn order(tabs: &Tabs, recent: bool) -> Vec<usize> {
    if recent {
        tabs.by_recency()
    } else {
        tabs.active_indices()
    }
}

impl Desktop {
    /// Forward Tab traversal runs as widgets draw. Shift+Tab schedules
    /// focus at the beginning of the very next pass, before any sidebar
    /// or other control can independently request it.
    pub(crate) fn observe_tab_traversal(&mut self, ctx: &egui::Context) {
        if let Some(input) = self.switcher.as_mut().and_then(|s| s.input.as_mut())
            && input.pass.checked_add(1) == Some(ctx.cumulative_pass_nr())
            && input.traversal == input.owner
            && input
                .owner
                .is_some_and(|old| ctx.memory(|m| m.had_focus_last_frame(old)))
        {
            input.traversal = ctx.memory(|m| m.focused());
        }
    }

    pub(super) fn mark_switch_tab(&mut self, ctx: &egui::Context, backward: bool) {
        let Some(path) = &self.workspace else { return };
        let Some(tabs) = self.benches.get(path) else {
            return;
        };
        let Some(origin) = tabs.front().map(Tab::key) else {
            return;
        };
        let rows = order(tabs, self.settings.tab_order_recent);
        if rows.len() < 2 {
            self.switcher = None;
            return;
        }
        let current = self
            .switcher
            .as_ref()
            .filter(|s| s.workspace == *path && s.origin == origin);
        let from = current
            .and_then(|s| tabs.index_of(&s.selected))
            .unwrap_or(tabs.front);
        let owner = ctx.memory(|m| m.focused());
        let pass = ctx.cumulative_pass_nr();
        // Each accepted press establishes its own pre-traversal widget.
        // Never adopt a new owner from outside this switch transaction.
        let authorized = match current {
            Some(s) => s
                .input
                .is_some_and(|old| owner.is_none() || owner == old.owner || owner == old.traversal),
            None => owner.is_none_or(|id| self.owns_tab_input(id)),
        };
        let input = authorized.then_some(SwitchInput {
            owner,
            traversal: None,
            pass,
        });
        let Some(at) = rows.iter().position(|i| *i == from) else {
            self.switcher = None;
            return;
        };
        let delta = if backward { rows.len() - 1 } else { 1 };
        let picked = rows[(at + delta) % rows.len()];
        self.switcher = Some(TabSwitcher {
            workspace: path.clone(),
            origin,
            input,
            selected: tabs.list[picked].key(),
        });
    }

    pub(crate) fn tab_switcher(&mut self, ctx: &egui::Context) {
        if self.page != Page::Workbench {
            self.switcher = None;
            return;
        }
        let Some(tabs) = self
            .workspace
            .as_ref()
            .and_then(|w| self.benches.get_mut(w))
        else {
            self.switcher = None;
            return;
        };
        tabs.settle_groups();
        tabs.seen();
        let Some(mut switcher) = self.switcher.take() else {
            return;
        };
        if Some(&switcher.workspace) != self.workspace.as_ref()
            || tabs.front().is_none_or(|t| t.key() != switcher.origin)
            || ctx.input(|i| i.key_pressed(egui::Key::Escape))
            || ctx.memory(|m| m.top_modal_layer().is_some())
        {
            return;
        }
        let rows = order(tabs, self.settings.tab_order_recent);
        let Some(marked) = tabs
            .index_of(&switcher.selected)
            .filter(|i| rows.contains(i))
        else {
            return;
        };
        if ctx.input(|i| i.pointer.any_pressed()) {
            switcher.input = None;
        } else if let Some(input) = &mut switcher.input
            && input.pass == ctx.cumulative_pass_nr()
        {
            // Only the consumed Tab press can authorize egui's automatic
            // traversal. A later search shortcut has its own focus owner.
            input.traversal = ctx.memory(|m| m.focused());
        }
        if !ctx.input(|i| i.modifiers.ctrl) {
            tabs.focus(marked);
            if let Some(input) = switcher.input {
                let owner = ctx.memory(|m| m.focused());
                if owner == input.owner || owner == input.traversal || owner.is_none() {
                    self.selected_chat_input(ctx, owner);
                }
            }
            return;
        }
        let p = theme::palette(ctx);
        let mut picked = None;
        egui::Area::new(egui::Id::new("switch-tab"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 96.0))
            .show(ctx, |ui| {
                controls::dialog_frame(ctx).inner_margin(8).show(ui, |ui| {
                    ui.set_width(360.0);
                    ui.label(
                        RichText::new("Switch Tab")
                            .size(11.0)
                            .color(p.muted_foreground),
                    );
                    let list = egui::Id::new("switch-tab-list");
                    let at = rows.iter().position(|index| *index == marked);
                    let title = tabs.title(marked);
                    controls::say_row(ui, list, &title, at.unwrap_or(0), rows.len());
                    for index in rows {
                        if ui
                            .selectable_label(index == marked, tabs.title(index))
                            .clicked()
                        {
                            picked = Some(index);
                        }
                    }
                });
            });
        if let Some(index) = picked {
            tabs.focus(index);
            self.selected_chat_input(ctx, ctx.memory(|m| m.focused()));
        } else {
            self.switcher = Some(switcher);
        }
    }
}
