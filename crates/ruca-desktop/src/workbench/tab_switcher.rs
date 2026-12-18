//! The held Ctrl+Tab interaction belongs to the group where it began.

use super::{Desktop, Page, PathBuf, RichText, Tab, controls, egui, theme};
use crate::tabs::Tabs;

pub(crate) struct TabSwitcher {
    workspace: PathBuf,
    origin: String,
    selected: String,
    owns_input: bool,
}

fn order(tabs: &Tabs, recent: bool) -> Vec<usize> {
    if recent {
        tabs.by_recency()
    } else {
        tabs.active_indices()
    }
}

impl Desktop {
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
        // Tab traversal is scheduled by egui before shortcut dispatch. Keep
        // the initiating owner's permission across repeats, then displace
        // only the control that actually has focus when the switch commits.
        let owns_input = current.map_or_else(
            || {
                ctx.memory(|m| {
                    m.focused()
                        .is_none_or(|id| Some(id) == self.tab_content_input())
                })
            },
            |s| s.owns_input,
        );
        let Some(at) = rows.iter().position(|i| *i == from) else {
            self.switcher = None;
            return;
        };
        let delta = if backward { rows.len() - 1 } else { 1 };
        let picked = rows[(at + delta) % rows.len()];
        self.switcher = Some(TabSwitcher {
            workspace: path.clone(),
            origin,
            owns_input,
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
            switcher.owns_input = false;
        }
        if !ctx.input(|i| i.modifiers.ctrl) {
            tabs.focus(marked);
            if switcher.owns_input {
                self.selected_chat_input(ctx, ctx.memory(|m| m.focused()));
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
