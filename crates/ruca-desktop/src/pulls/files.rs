//! A foldable path tree next to one file's patch. Viewed marks are local to this
//! pull request pane and are never sent to GitHub.

mod filter;

use super::{detail::Pages, line_comment};
use crate::{
    controls,
    diff::{self, DiffView},
    icons::Icon,
    theme, toast,
};
use eframe::egui::{self, RichText, Ui};
use filter::Filter;
use ruca_workspace::{
    comparison::picture::Side,
    github::pull_details::{Collection, Header, Revision},
};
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
    filter: Filter,
    tree: Vec<Node>,
    selected: usize,
    focus: Option<String>,
    patch: Option<(usize, DiffView)>,
}

struct Node {
    path: String,
    index: Option<usize>,
    depth: usize,
}

/// Order by path components so all descendants are contiguous even when
/// a sibling has the same prefix (for example src.rs and src/file.rs).
fn tree(mut paths: Vec<(&str, usize)>) -> Vec<Node> {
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

/// Both versions of a changed picture, as far as the row says there was one.
fn sides(row: &serde_json::Value, header: &Header) -> [Option<Side>; 2] {
    let file = row["filename"].as_str().unwrap_or_default();
    let before = row["previous_filename"].as_str().unwrap_or(file);
    let side = |base: Option<&str>, path: &str| Side::Pull {
        base: base.map(str::to_owned),
        head: header.revision.head.clone(),
        path: path.to_owned(),
    };
    let base = header.item["base"]["sha"].as_str().unwrap_or_default();
    [
        (row["status"] != "added").then(|| side(Some(base), before)),
        (row["status"] != "removed").then(|| side(None, file)),
    ]
}

impl Files {
    /// Pictures that were missing can have been fetched since.
    pub(super) fn reread_pictures(&mut self) {
        if let Some((_, view)) = &mut self.patch {
            view.reread_pictures();
        }
    }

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
            filter: self.filter,
            ..Default::default()
        }
    }

    pub(super) fn settled(&self) -> bool {
        self.data.settled()
    }

    #[cfg(test)]
    pub(super) fn fixture(rows: Vec<serde_json::Value>) -> Self {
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
                if self.filter.show(ui, &self.data.rows) {
                    self.tree = tree(self.filter.kept(&self.data.rows, marks));
                }
                if self.filter.active() {
                    let kept = self.tree.iter().filter(|node| node.index.is_some()).count();
                    if kept == 0 {
                        ui.weak("No files match the current filters.");
                    } else {
                        ui.weak(format!("{kept} of {} files", self.data.rows.len()));
                    }
                }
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
        let marks = viewed.marks(rev);
        let old = self.data.rows.len();
        self.data.poll(ui.ctx(), path, rev, Collection::Files);
        if self.data.rows.len() != old || self.tree.is_empty() {
            self.tree = tree(self.filter.kept(&self.data.rows, marks));
        }
        self.resolve_selection();
        let mut url = None;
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
                let mut side = diff::split_view(ui.ctx());
                if ui.checkbox(&mut side, "Side by side").changed() {
                    diff::set_split_view(ui.ctx(), side);
                }
            }
            let options = controls::icon_button(ui, Icon::Ellipsis, "Diff options");
            egui::Popup::menu(&options)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(diff::options_menu);
            if controls::icon_button(ui, Icon::ExternalLink, "Open files on GitHub").clicked() {
                url = Some(format!("{}/files", rev.url()));
            }
        });
        line_comment::show(ui, path, header);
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
                if self.filter.hides_viewed() {
                    // Built again the next time this is shown.
                    self.tree.clear();
                    ui.ctx().request_repaint();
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
        let row = &self.data.rows[self.selected];
        let file = row["filename"].as_str().unwrap_or_default();
        let text = row["patch"].as_str().filter(|patch| !patch.is_empty());
        if text.is_none() && !crate::workbench::is_picture(Path::new(file)) {
            controls::empty_state(
                ui,
                "GitHub omitted the text patch for this file. Open files on GitHub for details.",
            );
            return url;
        }
        if self
            .patch
            .as_ref()
            .is_none_or(|(index, _)| *index != self.selected)
        {
            let view = match text {
                Some(text) => DiffView::new(text.to_owned()).commentable(file),
                None => DiffView::of_picture(path, file, sides(row, header)),
            };
            self.patch = Some((self.selected, view));
        }
        let (_, patch) = self.patch.as_mut().unwrap();
        patch.split = split.unwrap_or_else(|| diff::split_view(ui.ctx()));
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
    use crate::state::Settings;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use serde_json::{Value, json};

    #[derive(Default)]
    struct Pane {
        files: Files,
        viewed: Viewed,
        settings: Settings,
    }

    fn window(rows: Vec<Value>) -> Harness<'static, Pane> {
        window_at(
            Path::new("offline"),
            ["b", "a"].map(|id| id.repeat(40)),
            rows,
        )
    }

    fn window_at(
        path: &Path,
        [base, head]: [String; 2],
        rows: Vec<Value>,
    ) -> Harness<'static, Pane> {
        let path = path.to_owned();
        let item = json!({"number":7,"id":1,"base":{"repo":{"full_name":"owner/repo"},"sha":base},
            "head":{"sha":head}});
        let header = Header {
            revision: Revision::from_item("owner/repo", 7, &item).unwrap(),
            item,
            access: None,
        };
        let pane = Pane {
            files: Files::fixture(rows),
            ..Default::default()
        };
        let mut h = Harness::builder()
            .with_size(egui::vec2(960., 680.))
            .build_state(
                move |ctx, pane: &mut Pane| {
                    diff::begin_frame(ctx, &pane.settings);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        pane.files.show(ui, &path, &header, None, &mut pane.viewed);
                    });
                    diff::finish_frame(ctx, &mut pane.settings);
                },
                pane,
            );
        h.run_steps(3);
        h
    }

    fn click(h: &mut Harness<'static, Pane>, label: &str) {
        h.get_by_label(label).click();
        h.run_steps(3);
    }

    fn wait(h: &mut Harness<'static, Pane>, text: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while h.query_by_label_contains(text).is_none() {
            assert!(std::time::Instant::now() < deadline, "waiting for {text}");
            std::thread::sleep(std::time::Duration::from_millis(10));
            h.step();
        }
    }

    #[test]
    fn pictures_come_from_local_commits_and_say_when_those_are_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = ruca_workspace::canonical_path(tmp.path()).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(&path)
                .args(["-c", "user.name=Test"])
                .args(["-c", "user.email=test@example.invalid"])
                .args(["-c", "commit.gpgSign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let write = |name: &str, side| {
            let png = crate::image_decode::fixtures::raster(image::ImageFormat::Png, side, side);
            std::fs::write(path.join(name), png).unwrap();
        };
        let commit = || {
            git(&["add", "-A"]);
            git(&["commit", "-qm", "Pictures"]);
            git(&["rev-parse", "HEAD"])
        };
        git(&["init", "-q", "-b", "main"]);
        write("a.png", 2);
        write("gone.png", 3);
        commit();
        git(&["switch", "-qc", "topic"]);
        write("a.png", 4);
        write("new.png", 5);
        std::fs::remove_file(path.join("gone.png")).unwrap();
        let head = commit();
        git(&["switch", "-q", "main"]);
        write("a.png", 6);
        let base = commit();
        let rows = || {
            vec![
                json!({"filename":"a.png","status":"modified"}),
                json!({"filename":"gone.png","status":"removed"}),
                json!({"filename":"new.png","status":"added"}),
                json!({"filename":"data.bin","status":"added"}),
            ]
        };
        let mut h = window_at(&path, [base.clone(), head], rows());
        crate::image_decode::install(&h.ctx);
        // The pull request left main before main's own change to the picture.
        wait(&mut h, "Original a.png: 2 × 2");
        wait(&mut h, "Modified a.png: 4 × 4");
        click(&mut h, "Next file");
        wait(&mut h, "Original gone.png: 3 × 3");
        h.get_by_label("Modified gone.png: No preview");
        click(&mut h, "Next file");
        wait(&mut h, "Modified new.png: 5 × 5");
        h.get_by_label("Original new.png: No preview");
        click(&mut h, "Next file");
        h.get_by_label_contains("GitHub omitted the text patch");

        let mut h = window_at(&path, [base, "a".repeat(40)], rows());
        for side in ["Original", "Modified"] {
            let failed = format!("{side} a.png: Failed to load file preview");
            wait(&mut h, &failed);
            let node = h.get_by_label_contains(&failed);
            let label = node.accesskit_node().label().unwrap();
            assert!(label.contains("not on this computer"), "{label}");
        }
    }

    #[test]
    fn display_options_are_the_saved_diff_settings() {
        let long = format!("@@ -1 +1 @@\n-a\n+{}\n", "word ".repeat(300));
        let mut h = window(vec![json!({"filename":"a.rs","patch":long})]);
        click(&mut h, "Side by side");
        assert!(h.state().settings.split_diff);
        assert!(h.state().files.patch.as_ref().unwrap().1.split);
        click(&mut h, "Diff options");
        click(&mut h, "Hide whitespace");
        click(&mut h, "Wrap lines");
        let settings = &h.state().settings;
        assert!(settings.diff_show_whitespace && settings.diff_word_wrap);
        h.get_by_label("Whitespace On");
        // A change made in Settings is what this shows.
        h.state_mut().settings.split_diff = false;
        h.run_steps(3);
        assert!(!h.state().files.patch.as_ref().unwrap().1.split);
    }

    #[test]
    fn the_tree_hides_viewed_files_and_leaves_the_open_one_in_view() {
        let mut h = window(vec![
            json!({"filename":"src/a.rs","patch":"@@ -1 +1 @@\n-a\n+b\n"}),
            json!({"filename":"src/b.md"}),
        ]);
        click(&mut h, "Filter diff files");
        click(&mut h, "Viewed files");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        h.get_by_label("a.rs");
        click(&mut h, "Viewed");
        assert!(h.query_by_label("✓ a.rs").is_none());
        h.get_by_label("b.md");
        h.get_by_label("1 of 2 files");
        h.get_by_label("src/a.rs");
        click(&mut h, "Viewed");
        h.get_by_label("a.rs");
        click(&mut h, "Viewed");
        click(&mut h, "Filter diff files");
        click(&mut h, ".md");
        h.get_by_label("No files match the current filters.");
        click(&mut h, "Reset filters");
        h.get_by_label("✓ a.rs");
        h.get_by_label("b.md");
    }

    #[test]
    fn a_new_revision_discards_stale_patch_data_and_restores_by_path_after_paging() {
        let mut files = Files::fixture(vec![
            json!({"filename":"one"}),
            json!({"filename":"src/two"}),
        ]);
        files.select(1);
        files.hidden = true;
        files.folded.insert("other".into());
        files.filter = Filter::hiding_viewed();
        files.patch = Some((1, DiffView::new("stale".into())));
        let mut next = files.for_new_revision();
        assert!(next.patch.is_none() && next.data.rows.is_empty() && !next.data.loaded);
        assert!(next.hidden && next.filter.hides_viewed() && next.folded.contains("other"));
        next.data.rows = vec![json!({"filename":"new"}), json!({"filename":"one"})];
        next.resolve_selection();
        assert_eq!(next.focus.as_deref(), Some("src/two"));
        next.data.rows.push(json!({"filename":"src/two"}));
        next.resolve_selection();
        assert_eq!(next.selected, 2);
        assert!(next.focus.is_none());
    }
}
