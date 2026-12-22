//! A foldable path tree next to one file's patch. Viewed marks are local to this
//! pull request pane and are never sent to GitHub.

use super::{detail::Pages, line_comment};
use crate::{controls, diff::DiffView, icons::Icon, theme, toast};
use eframe::egui::{self, RichText, Ui};
use ruca_workspace::github::pull_details::{Collection, Header, Revision};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Default)]
pub(super) struct Viewed(BTreeMap<Revision, BTreeSet<String>>);
impl Viewed {
    fn marks(&mut self, rev: &Revision) -> &mut BTreeSet<String> {
        self.0
            .retain(|key, _| key.number != rev.number || key.repo != rev.repo || key == rev);
        self.0.entry(rev.clone()).or_default()
    }
}

#[derive(Default)]
pub(super) struct Files {
    data: Pages,
    folded: BTreeSet<String>,
    hidden: bool,
    tree: Vec<Node>,
    selected: usize,
    focus: Option<String>,
    patch: Option<(usize, DiffView)>,
    split: bool,
}

struct Node {
    path: String,
    index: Option<usize>,
    depth: usize,
}

/// Order by path components so all descendants are contiguous even when
/// a sibling has the same prefix (for example src.rs and src/file.rs).
fn tree(rows: &[Value]) -> Vec<Node> {
    let mut paths = rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| Some((row["filename"].as_str()?, i)))
        .collect::<Vec<_>>();
    paths.sort_by(|(a, _), (b, _)| a.split('/').cmp(b.split('/')));
    let mut seen = BTreeSet::new();
    let mut nodes = Vec::new();
    for (path, index) in paths {
        for (depth, (end, _)) in path.match_indices('/').enumerate() {
            let parent = &path[..end];
            if seen.insert(parent) {
                nodes.push(Node {
                    path: parent.to_owned(),
                    index: None,
                    depth,
                });
            }
        }
        nodes.push(Node {
            path: path.to_owned(),
            index: Some(index),
            depth: path.matches('/').count(),
        });
    }
    nodes
}

impl Files {
    pub(super) fn collect(&mut self, ctx: &egui::Context) {
        let old = self.data.rows.len();
        self.data.collect(ctx, Collection::Files);
        if self.data.rows.len() != old {
            // Rebuild lazily when this tab is next displayed.
            self.tree.clear();
        }
    }

    pub(super) fn for_new_revision(self) -> Self {
        let focus = self.focus.or_else(|| {
            self.data
                .rows
                .get(self.selected)?
                .get("filename")?
                .as_str()
                .map(str::to_owned)
        });
        Self {
            focus,
            hidden: self.hidden,
            folded: self.folded,
            split: self.split,
            ..Default::default()
        }
    }

    pub(super) fn settled(&self) -> bool {
        self.data.settled()
    }

    #[cfg(test)]
    pub(super) fn fixture(rows: Vec<Value>) -> Self {
        Self {
            data: Pages {
                loaded: true,
                rows,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub fn reveal(&mut self, file: String) {
        self.focus = Some(file);
        self.hidden = false;
    }

    fn resolve_selection(&mut self) {
        if let Some(file) = &self.focus
            && let Some(index) = self
                .data
                .rows
                .iter()
                .position(|row| row["filename"] == file.as_str())
        {
            self.select(index);
        }
    }

    fn select(&mut self, index: usize) {
        self.selected = index;
        self.focus = None;
        let Some(path) = self
            .data
            .rows
            .get(index)
            .and_then(|v| v["filename"].as_str())
        else {
            return;
        };
        for (end, _) in path.match_indices('/') {
            self.folded.remove(&path[..end]);
        }
    }

    fn file_tree(&mut self, ui: &mut Ui, marks: &BTreeSet<String>) {
        let mut choice = None;
        let p = theme::palette(ui.ctx());
        egui::SidePanel::left(ui.id().with("pr-file-tree"))
            .default_width(230.0)
            .min_width(120.0)
            .max_width((ui.available_width() * 0.55).max(120.0))
            .frame(
                egui::Frame::new()
                    .fill(p.card)
                    .inner_margin(egui::Margin::same(6)),
            )
            .show_inside(ui, |ui| {
                let collapse = self.folded.is_empty();
                if controls::ghost_button(
                    ui,
                    self.tree.iter().any(|node| node.index.is_none()),
                    if collapse {
                        "Collapse all"
                    } else {
                        "Expand all"
                    },
                )
                .clicked()
                {
                    if collapse {
                        self.folded.extend(
                            self.tree
                                .iter()
                                .filter(|node| node.index.is_none())
                                .map(|node| node.path.clone()),
                        );
                    } else {
                        self.folded.clear();
                    }
                }
                egui::ScrollArea::vertical().id_salt("tree").show(ui, |ui| {
                    let mut hidden = None;
                    for node in &self.tree {
                        if hidden.is_some_and(|depth| node.depth > depth) {
                            continue;
                        }
                        hidden = None;
                        let name = node.path.rsplit('/').next().unwrap_or_default();
                        let selected = node.index == Some(self.selected);
                        let label = match node.index {
                            Some(_) if marks.contains(&node.path) => format!("✓ {name}"),
                            Some(_) => name.to_owned(),
                            None if self.folded.contains(&node.path) => format!("▸ {name}"),
                            None => format!("▾ {name}"),
                        };
                        ui.horizontal(|ui| {
                            ui.add_space(node.depth.min(8) as f32 * 10.0);
                            let button =
                                egui::Button::selectable(selected, RichText::new(label).size(12.0))
                                    .truncate();
                            if ui.add(button).on_hover_text(&node.path).clicked() {
                                if let Some(index) = node.index {
                                    choice = Some(index);
                                } else if !self.folded.remove(&node.path) {
                                    self.folded.insert(node.path.clone());
                                }
                            }
                        });
                        if node.index.is_none() && self.folded.contains(&node.path) {
                            hidden = Some(node.depth);
                        }
                    }
                });
            });
        if let Some(index) = choice {
            self.select(index);
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        header: &Header,
        split: Option<bool>,
        viewed: &mut Viewed,
    ) -> Option<String> {
        let rev = &header.revision;
        let old = self.data.rows.len();
        self.data.poll(ui.ctx(), path, rev, Collection::Files);
        if self.data.rows.len() != old || self.tree.is_empty() {
            self.tree = tree(&self.data.rows);
        }
        self.resolve_selection();
        let mut url = None;
        let marks = viewed.marks(rev);
        let total = header.item["changed_files"]
            .as_u64()
            .unwrap_or(self.data.rows.len() as u64);
        let p = theme::palette(ui.ctx());
        controls::toolbar(ui, p.card, |ui| {
            if controls::ghost_button(
                ui,
                true,
                if self.hidden {
                    "Show file tree"
                } else {
                    "Hide file tree"
                },
            )
            .clicked()
            {
                self.hidden = !self.hidden;
            }
            ui.weak(format!("{} / {total} files viewed", marks.len()));
            if split.is_none() {
                ui.checkbox(&mut self.split, "Side by side");
            }
            if controls::icon_button(ui, Icon::ExternalLink, "Open files on GitHub").clicked() {
                url = Some(format!("{}/files", rev.url()));
            }
        });
        line_comment::show(ui, path, rev);
        self.data.controls(ui, path, rev, Collection::Files);
        if self.data.loaded && self.data.next.is_none() && total > self.data.rows.len() as u64 {
            ui.weak(format!(
                "GitHub returned {} of {total} files. Open the full list on GitHub.",
                self.data.rows.len()
            ));
        }
        if self.data.rows.is_empty() {
            if self.data.loaded {
                controls::empty_state(ui, "No changed files.");
            }
            return url;
        }
        if let Some(file) = &self.focus {
            ui.weak(format!("{file} is outside the loaded file list."));
        }
        if !self.hidden {
            self.file_tree(ui, marks);
        }
        ui.horizontal_wrapped(|ui| {
            if controls::ghost_button(ui, self.selected > 0, "Previous file").clicked() {
                self.select(self.selected - 1);
            }
            if controls::ghost_button(ui, self.selected + 1 < self.data.rows.len(), "Next file")
                .clicked()
            {
                self.select(self.selected + 1);
            }
            let current = &self.data.rows[self.selected];
            let filename = current["filename"].as_str().unwrap_or_default();
            let mut checked = marks.contains(filename);
            if ui.checkbox(&mut checked, "Viewed").changed() {
                if checked {
                    marks.insert(filename.to_owned());
                } else {
                    marks.remove(filename);
                }
            }
            if controls::icon_button(ui, Icon::Copy, "Copy file path").clicked() {
                toast::copy(ui.ctx(), filename, "file path");
            }
            ui.monospace(filename);
            ui.weak(current["status"].as_str().unwrap_or_default());
            if let Some(from) = current["previous_filename"].as_str() {
                ui.weak(format!("from {from}"));
            }
            if let Some(n) = current["additions"].as_u64() {
                ui.colored_label(p.git_added, format!("+{n}"));
            }
            if let Some(n) = current["deletions"].as_u64() {
                ui.colored_label(p.git_deleted, format!("−{n}"));
            }
        });
        let Some(text) = self.data.rows[self.selected]["patch"]
            .as_str()
            .filter(|patch| !patch.is_empty())
        else {
            controls::empty_state(
                ui,
                "GitHub omitted the text patch for this file. Open files on GitHub for details.",
            );
            return url;
        };
        if self
            .patch
            .as_ref()
            .is_none_or(|(index, _)| *index != self.selected)
        {
            let file = self.data.rows[self.selected]["filename"]
                .as_str()
                .unwrap_or_default();
            let view = DiffView::new(text.to_owned()).commentable(file);
            self.patch = Some((self.selected, view));
        }
        let (_, patch) = self.patch.as_mut().unwrap();
        patch.split = split.unwrap_or(self.split);
        ui.push_id(("pr-file", self.selected), |ui| {
            patch.show(ui);
        });
        if let Some(at) = patch.picked.take()
            && let Some(file) = self.data.rows[self.selected]["filename"].as_str()
        {
            line_comment::start(ui.ctx(), rev, file, at);
        }
        url
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_new_revision_discards_stale_patch_data_and_restores_by_path_after_paging() {
        let mut files = Files::fixture(vec![
            json!({"filename":"one"}),
            json!({"filename":"src/two"}),
        ]);
        files.select(1);
        files.hidden = true;
        files.split = true;
        files.folded.insert("other".into());
        files.patch = Some((1, DiffView::new("stale".into())));
        let mut next = files.for_new_revision();
        assert!(next.patch.is_none() && next.data.rows.is_empty() && !next.data.loaded);
        assert!(next.hidden && next.split && next.folded.contains("other"));
        next.data.rows = vec![json!({"filename":"new"}), json!({"filename":"one"})];
        next.resolve_selection();
        assert_eq!(next.focus.as_deref(), Some("src/two"));
        next.data.rows.push(json!({"filename":"src/two"}));
        next.resolve_selection();
        assert_eq!(next.selected, 2);
        assert!(next.focus.is_none());
    }
}
