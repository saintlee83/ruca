//! Orca persists whitespace and the initial tree preference. The combined
//! viewer remembers its own tree and bulk-fold choices only for this window.
use super::{DiffView, projection::Projection};
use crate::{
    controls,
    egui::{self, Context, Id, Ui},
    icons::Icon,
    state::Settings,
};

const WHITESPACE: &str = "git-diff-whitespace";
const TOGGLE: &str = "git-diff-whitespace-change";
const TREE_DEFAULT: &str = "combined-diff-tree-default";
const TREE: &str = "combined-diff-tree";
const COLLAPSED: &str = "combined-diff-collapse";

pub(crate) fn begin_frame(ctx: &Context, settings: &Settings) {
    super::set_wrap(ctx, settings.diff_word_wrap);
    super::unchanged::set(ctx, settings.diff_collapse_unchanged);
    ctx.data_mut(|data| {
        data.insert_temp(Id::new(WHITESPACE), settings.diff_show_whitespace);
        data.insert_temp(Id::new(TREE_DEFAULT), settings.diff_tree_visible);
    });
}

pub(crate) fn finish_frame(ctx: &Context, settings: &mut Settings) {
    if let Some(show) = ctx.data_mut(|data| data.remove_temp::<bool>(Id::new(TOGGLE))) {
        settings.diff_show_whitespace = show;
    }
}

pub(crate) fn show_whitespace(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp(Id::new(WHITESPACE)))
        .unwrap_or(false)
}

pub(crate) fn whitespace_button(ui: &mut Ui) {
    let on = show_whitespace(ui.ctx());
    let label = if on {
        "Whitespace On"
    } else {
        "Whitespace Off"
    };
    let button = ui
        .add(egui::Button::selectable(on, label))
        .on_hover_text("Show leading and trailing whitespace differences in diffs.");
    if button.clicked() {
        ui.data_mut(|data| {
            data.insert_temp(Id::new(WHITESPACE), !on);
            data.insert_temp(Id::new(TOGGLE), !on);
        });
        ui.ctx().request_repaint();
    }
}

impl DiffView {
    pub(super) fn invalidate_layout(&mut self) {
        self.shown = None;
        self.galley = None;
        self.sides = None;
    }

    pub(super) fn sync_whitespace(&mut self, ctx: &Context) {
        let show = show_whitespace(ctx);
        if self.projection.show_whitespace != show {
            self.projection = Projection::new(&self.text, &self.lines, show);
            self.invalidate_layout();
        }
    }

    fn fold_all(&mut self, collapsed: bool) {
        self.folded.clear();
        if collapsed {
            self.folded.extend(self.files.iter().map(|file| file.0));
        }
        self.comments.reset();
        self.invalidate_layout();
    }

    pub(super) fn combined_controls(&mut self, ui: &mut Ui) -> bool {
        if self.file_tab {
            return false;
        }
        if self.files.is_empty() {
            if !self.lines.is_empty() {
                ui.horizontal(|ui| {
                    whitespace_button(ui);
                });
            }
            return false;
        }
        if !self.initialized {
            self.initialized = true;
            if ui
                .data(|data| data.get_temp(Id::new(COLLAPSED)))
                .unwrap_or(false)
            {
                self.fold_all(true);
                if let Some(at) = self.at
                    && let Some(file) = self.files.iter().rev().find(|f| f.0 <= at)
                {
                    self.fold(file.0, false);
                }
            }
        }
        let mut tree = ui
            .data(|data| {
                data.get_temp(Id::new(TREE))
                    .or_else(|| data.get_temp(Id::new(TREE_DEFAULT)))
            })
            .unwrap_or(false);
        ui.horizontal_wrapped(|ui| {
            let label = if tree {
                "Hide file tree"
            } else {
                "Show file tree"
            };
            if controls::small_icon_button(ui, Icon::PanelLeft, label).clicked() {
                tree = !tree;
                ui.data_mut(|data| data.insert_temp(Id::new(TREE), tree));
            }
            let count = self.files.len();
            ui.weak(if count == 1 {
                "1 changed file".to_owned()
            } else {
                format!("{count} changed files")
            });
            let collapsed = self.folded.len() == count;
            if ui
                .button(if collapsed {
                    "Expand All"
                } else {
                    "Collapse All"
                })
                .clicked()
            {
                self.fold_all(!collapsed);
                ui.data_mut(|data| data.insert_temp(Id::new(COLLAPSED), !collapsed));
            }
            whitespace_button(ui);
        });
        tree
    }
}
