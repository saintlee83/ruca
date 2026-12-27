//! The file browser is a separate view over section indices. Closing a
//! directory never folds a patch, acknowledges a file or changes selection.
use super::{File, Palette};
use crate::{
    controls,
    egui::{self, Ui},
    icons::{self, Icon},
    theme,
};
use std::collections::{BTreeSet, HashMap};

struct Node {
    file: usize,
    depth: usize,
    // A byte position of '/' in the original path, for a folder row.
    directory: Option<usize>,
    full_name: bool,
}

fn nodes(files: &[File], only: Option<&BTreeSet<usize>>) -> Vec<Node> {
    fn leaf(path: &str) -> &str {
        path.rsplit('/').next().unwrap_or_default()
    }
    let mut order: Vec<_> = (0..files.len()).collect();
    order.retain(|file| only.is_none_or(|only| only.contains(file)));
    let mut counts = HashMap::new();
    for (_, path, ..) in files {
        *counts.entry(leaf(path)).or_insert(0usize) += 1;
    }
    order.sort_by(|&a, &b| files[a].1.split('/').cmp(files[b].1.split('/')));
    let mut previous = "";
    let mut rows = Vec::new();
    for file in order {
        let path = &files[file].1;
        let shared = previous
            .bytes()
            .zip(path.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let mut depth = 0;
        for (at, _) in path.match_indices('/') {
            if at >= shared {
                rows.push(Node {
                    file,
                    depth,
                    directory: Some(at),
                    full_name: false,
                });
            }
            depth += 1;
        }
        rows.push(Node {
            file,
            depth,
            directory: None,
            full_name: counts[leaf(path)] > 1,
        });
        previous = path;
    }
    rows
}

#[derive(Default)]
pub(super) struct Tree {
    nodes: Vec<Node>,
    pub closed: BTreeSet<String>,
    /// The files it lists, unless it is all of them.
    only: Option<BTreeSet<usize>>,
}

impl Tree {
    /// The files are others now. Closed folders stay closed.
    pub fn reset(&mut self) {
        self.nodes.clear();
    }

    pub fn list_only(&mut self, files: Option<BTreeSet<usize>>) {
        self.only = files;
        self.nodes.clear();
    }

    /// Lists the files below what `above` draws.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        above: impl FnOnce(&mut Ui),
        files: &[File],
        viewed: &BTreeSet<usize>,
        at: Option<usize>,
        reveal: bool,
    ) -> Option<usize> {
        let p = &theme::palette(ui.ctx());
        if self.nodes.is_empty() && self.only.as_ref().is_none_or(|only| !only.is_empty()) {
            self.nodes = nodes(files, self.only.as_ref());
        }
        let current = at.and_then(|line| files.iter().rposition(|f| f.0 <= line));
        if reveal && let Some(i) = current {
            let path = &files[i].1;
            for (end, _) in path.match_indices('/') {
                self.closed.remove(&path[..end]);
            }
        }
        let mut hidden = None;
        let mut visible = vec![];
        for node in &self.nodes {
            if hidden.is_some_and(|depth| node.depth > depth) {
                continue;
            }
            hidden = node.directory.and_then(|end| {
                self.closed
                    .contains(&files[node.file].1[..end])
                    .then_some(node.depth)
            });
            visible.push(node);
        }
        let mut go = None;
        let hover = egui::Stroke::new(1., p.ring.gamma_multiply(0.5));
        let press = egui::Stroke::new(1., p.ring);
        let max = (ui.available_width() * 0.55).max(40.);
        controls::panel_edge(ui, hover, press, |ui, own| {
            egui::SidePanel::left(ui.id().with("diff-files"))
                .width_range(100f32.min(max)..=max)
                .default_width(200f32.min(max))
                .resizable(true)
                .frame(egui::Frame::new().fill(p.card).inner_margin(8))
                .show_inside(ui, |ui| {
                    own(ui);
                    above(ui);
                    let mut list = egui::ScrollArea::vertical()
                        .id_salt("diff-file-list")
                        .auto_shrink([false, true]);
                    if reveal
                        && let Some(i) = current
                        && let Some(index) = visible
                            .iter()
                            .position(|node| node.file == i && node.directory.is_none())
                    {
                        let y = index as f32 * (24. + ui.spacing().item_spacing.y);
                        list =
                            list.vertical_scroll_offset((y - ui.available_height() * 0.5).max(0.));
                    }
                    list.show_rows(ui, 24., visible.len(), |ui, range| {
                        for node in &visible[range] {
                            let (header, path, added, deleted) = &files[node.file];
                            let indent =
                                (node.depth as f32 * 12.).min((ui.available_width() - 90.).max(0.));
                            ui.push_id(("diff-tree-row", path, header, node.directory), |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.;
                                    ui.add_space(indent);
                                    if let Some(end) = node.directory {
                                        let folder = &path[..end];
                                        let closed = self.closed.contains(folder);
                                        if directory_button(ui, p, folder, closed)
                                            && !self.closed.remove(folder)
                                        {
                                            self.closed.insert(folder.into());
                                        }
                                    } else {
                                        let name = if node.full_name {
                                            path
                                        } else {
                                            path.rsplit('/').next().unwrap_or(path)
                                        };
                                        let mark =
                                            if viewed.contains(header) { "✔ " } else { "" };
                                        // Not every change has lines to count.
                                        let lines = match (added, deleted) {
                                            (0, 0) => String::new(),
                                            _ => format!("  +{added} −{deleted}"),
                                        };
                                        let item = egui::Button::selectable(
                                            current == Some(node.file),
                                            format!("{mark}{name}{lines}"),
                                        )
                                        .truncate();
                                        if ui
                                            .add_sized([ui.available_width(), 24.], item)
                                            .on_hover_text(path)
                                            .clicked()
                                        {
                                            go = Some(*header);
                                        }
                                    }
                                });
                            });
                        }
                    });
                });
        });
        go
    }
}

fn directory_button(ui: &mut Ui, p: &Palette, path: &str, closed: bool) -> bool {
    let (rect, hit) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.), egui::Sense::click());
    let (icon, verb) = if closed {
        (Icon::ChevronRight, "Expand")
    } else {
        (Icon::ChevronDown, "Collapse")
    };
    hit.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("{verb} folder {path}"),
        )
    });
    ui.ctx()
        .accesskit_node_builder(hit.id, |node| node.set_expanded(!closed));
    if hit.hovered() || hit.has_focus() {
        ui.painter().rect_filled(rect, 4, p.hover(p.card));
    }
    let mark = egui::Rect::from_center_size(
        rect.left_center() + egui::vec2(8., 0.),
        egui::vec2(12., 12.),
    );
    icons::paint(ui.painter(), mark, icon, p.muted_foreground);
    controls::text(
        ui,
        rect.left_center() + egui::vec2(18., 0.),
        rect.width() - 18.,
        path.rsplit('/').next().unwrap_or(path),
        theme::sans(12.),
        p.foreground,
    );
    hit.on_hover_text(path).clicked()
}
