//! Orca's Conflict Review tab: the files a merge, rebase or cherry-pick left conflicted, each
//! conflict with its two sides, settled one at a time.

use crate::controls;
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use std::path::{Path, PathBuf};
mod navigation;
pub(crate) use navigation::editor_navigation;

use crate::document::Document;
use cap_std::fs::Dir;

/// One conflict of a file: the lines it spans, and its current and incoming sides.
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    pub start: usize,
    pub end: usize,
    pub current: String,
    pub incoming: String,
}

/// The conflicts marked in a file's text, by its lines.
pub fn regions(text: &str) -> Vec<Region> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut found = vec![];
    let mut at = 0;
    while at < lines.len() {
        if !lines[at].starts_with("<<<<<<<") {
            at += 1;
            continue;
        }
        let start = at;
        let (mut current, mut incoming, mut side) = (String::new(), String::new(), 0);
        at += 1;
        let width = lines[start].bytes().take_while(|b| *b == b'<').count();
        // Git uses wider markers when file contents can contain shorter
        // marker-like lines. Only a marker of this block's width is syntax.
        let marker = |line: &str, byte| line.bytes().take_while(|b| *b == byte).count() == width;
        while at < lines.len() && !marker(lines[at], b'>') && !marker(lines[at], b'<') {
            let line = lines[at];
            if side == 0 && marker(line, b'|') {
                side = 2;
            } else if side != 1
                && marker(line, b'=')
                && line.trim_end_matches(['\r', '\n']).len() == width
            {
                side = 1;
            } else if side == 0 {
                current.push_str(line);
            } else if side == 1 {
                incoming.push_str(line);
            }
            at += 1;
        }
        if at < lines.len() && marker(lines[at], b'<') {
            continue;
        }
        if at < lines.len() && side == 1 {
            found.push(Region {
                start,
                end: at,
                current,
                incoming,
            });
        }
        at += 1;
    }
    found
}

/// What a conflict is settled with.
#[derive(Clone, Copy)]
pub enum Take {
    Current,
    Incoming,
    Both,
}

/// The text with one conflict settled.
pub fn settle(text: &str, region: &Region, take: Take) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let kept = match take {
        Take::Current => region.current.clone(),
        Take::Incoming => region.incoming.clone(),
        Take::Both => format!("{}{}", region.current, region.incoming),
    };
    let mut out: String = lines[..region.start].concat();
    out.push_str(&kept);
    out.push_str(&lines[region.end + 1..].concat());
    out
}

/// The unmerged paths of a worktree with the two letters Git gives each.
fn unmerged(worktree: &Path) -> Vec<(String, String)> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args([
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "--no-renames",
            "--untracked-files=no",
            "-z",
        ])
        .stderr(std::process::Stdio::null())
        .output();
    let Ok(out) = out else { return vec![] };
    out.stdout
        .split(|b| *b == 0)
        .filter_map(|field| {
            let field = std::str::from_utf8(field).ok()?;
            let (code, path) = (field.get(..2)?, field.get(3..)?);
            let conflicted = matches!(code, "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU");
            conflicted.then(|| (path.to_owned(), code.to_owned()))
        })
        .collect()
}

/// The review of one worktree: the files conflicted when it was read, and which is open.
pub struct ConflictReview {
    worktree: PathBuf,
    files: Vec<(String, String)>,
    now: Vec<String>,
    read_at: String,
    selected: Option<String>,
    error: Option<String>,
}

impl ConflictReview {
    pub fn open(worktree: &Path) -> Self {
        let mut review = Self {
            worktree: worktree.to_owned(),
            files: vec![],
            now: vec![],
            read_at: String::new(),
            selected: None,
            error: None,
        };
        review.refresh();
        review
    }

    /// Reads the conflicted files again; the snapshot keeps the files already listed, those
    /// settled since shown as resolved.
    fn refresh(&mut self) {
        let fresh = unmerged(&self.worktree);
        for (path, code) in &fresh {
            if !self.files.iter().any(|(p, _)| p == path) {
                self.files.push((path.clone(), code.clone()));
            }
        }
        self.now = fresh.into_iter().map(|(p, _)| p).collect();
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.read_at = format!("{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60);
        if self.selected.is_none() {
            self.selected = self.now.first().cloned();
        }
    }

    /// Draws the tab; gives a file to open in the editor when one is asked for.
    pub fn show(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        let p = theme::palette(ui.ctx());
        let unresolved = self.now.len();
        let mut open = None;
        let refresh = controls::toolbar(ui, p.card, |ui| {
            ui.label(RichText::new(format!("{unresolved} unresolved conflicts")).strong());
            ui.label(RichText::new(format!("Snapshot captured at {} UTC.", self.read_at)).weak());
            ui.button("Refresh").clicked()
        });
        if refresh {
            self.error = None;
            self.refresh();
        }
        if let Some(error) = &self.error {
            ui.colored_label(p.destructive, error);
        }
        if unresolved == 0 {
            controls::empty_state(ui, "All conflicts resolved");
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(
                        "This review snapshot no longer has any live unresolved conflicts.",
                    )
                    .weak(),
                );
            });
        }
        egui::SidePanel::left(ui.id().with("conflict-files"))
            .default_width(220.0)
            .show_inside(ui, |ui| {
                ui.label(RichText::new("Files").strong());
                for (title, live) in [("Unresolved", true), ("Resolved", false)] {
                    let shown: Vec<_> = self
                        .files
                        .iter()
                        .filter(|(path, _)| self.now.contains(path) == live)
                        .collect();
                    if shown.is_empty() {
                        continue;
                    }
                    ui.label(RichText::new(title).size(11.0).weak());
                    for (path, code) in shown {
                        let picked = self.selected.as_deref() == Some(path.as_str());
                        let label = format!("{path}  ·  {}", crate::recipes::conflict_kind(code));
                        if ui.selectable_label(picked, label).clicked() {
                            self.selected = Some(path.clone());
                        }
                    }
                }
            });
        let path = self.selected.clone()?;
        // Use the editor's regular-file, encoding and disk identity checks.
        let root = match Dir::open_ambient_dir(&self.worktree, cap_std::ambient_authority()) {
            Ok(root) => root,
            Err(e) => {
                controls::empty_state(ui, &e.to_string());
                return None;
            }
        };
        let mut document = match Document::open(&root, PathBuf::from(&path)) {
            Ok(doc) => doc,
            Err(error) => {
                controls::empty_state(ui, &error.to_string());
                if root
                    .symlink_metadata(&path)
                    .is_ok_and(|meta| meta.is_file())
                    && ui.button("Open file").clicked()
                {
                    return Some(path.into());
                }
                return None;
            }
        };
        let found = regions(&document.text);
        let mut settle_with = None;
        let mut stage = false;
        let navigation = egui::Id::new(("conflict-review", &self.worktree, &path));
        let mut jump = None;
        let mut selected = None;
        ui.horizontal_wrapped(|ui| {
            (selected, jump) = navigation::buttons(ui, navigation, found.len());
            if ui.button("Open file").clicked() {
                open = Some(PathBuf::from(&path));
            }
            ui.add(egui::Label::new(RichText::new(&path).monospace()).truncate())
                .on_hover_text(&path);
        });
        if found.is_empty() {
            let live = self.now.contains(&path);
            if live && navigation::incomplete(&document.text) {
                ui.colored_label(
                    p.destructive,
                    "Incomplete conflict markers. Open the file to finish resolving it.",
                );
                return open;
            }
            if live && ui.button("Mark resolved").clicked() {
                stage = true;
            }
        }
        egui::ScrollArea::vertical()
            .id_salt(("conflicts", &path))
            .show(ui, |ui| {
                if found.is_empty() {
                    ui.label(RichText::new("No conflict markers are left in this file.").weak());
                }
                for (index, region) in found.iter().enumerate() {
                    let frame = egui::Frame::new()
                        .stroke(if Some(index) == selected {
                            egui::Stroke::new(1.5, p.primary)
                        } else {
                            p.hairline()
                        })
                        .corner_radius(6)
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "Conflict {} of {}",
                                        index + 1,
                                        found.len()
                                    ))
                                    .strong(),
                                );
                                for (label, take) in [
                                    ("Accept Current", Take::Current),
                                    ("Accept Incoming", Take::Incoming),
                                    ("Accept Both", Take::Both),
                                ] {
                                    if ui.button(label).clicked() {
                                        settle_with = Some((region.clone(), take));
                                    }
                                }
                            });
                            ui.label(RichText::new("Current").size(11.0).color(p.git_added));
                            ui.label(RichText::new(region.current.trim_end()).monospace());
                            ui.label(RichText::new("Incoming").size(11.0).color(p.link));
                            ui.label(RichText::new(region.incoming.trim_end()).monospace());
                        });
                    if Some(index) == jump {
                        let mut header = frame.response.rect;
                        header.set_height(28.);
                        ui.scroll_to_rect(header, Some(egui::Align::Min));
                    }
                    ui.add_space(6.0);
                }
            });
        if let Some((region, take)) = settle_with {
            if !unmerged(&self.worktree)
                .iter()
                .any(|(name, _)| name == &path)
            {
                self.error =
                    Some("The conflict changed. Refresh the review before continuing.".into());
                return open;
            }
            document.text = settle(&document.text, &region, take);
            if let Err(e) = document.save(&root) {
                self.error = Some(e.to_string());
            } else {
                self.error = None;
                ui.data_mut(|d| d.remove::<usize>(navigation));
            }
        }
        if stage {
            if !unmerged(&self.worktree)
                .iter()
                .any(|(name, _)| name == &path)
                || document.changed_on_disk(&root)
            {
                self.error =
                    Some("The file changed. Refresh the review before marking it resolved.".into());
                return open;
            }
            let staged = std::process::Command::new("git")
                .arg("-C")
                .arg(&self.worktree)
                .args(["--literal-pathspecs", "add", "--"])
                .arg(&path)
                .status();
            match staged {
                Ok(s) if s.success() => self.refresh(),
                _ => self.error = Some(format!("Could not stage {path}.")),
            }
        }
        open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conflict_is_read_and_settled_with_either_side_or_both() {
        let text = "a\n<<<<<<< HEAD\nmine\n=======\ntheirs\n>>>>>>> feature\nz\n";
        let found = regions(text);
        assert_eq!(
            found,
            [Region {
                start: 1,
                end: 5,
                current: "mine\n".into(),
                incoming: "theirs\n".into()
            }]
        );
        assert_eq!(settle(text, &found[0], Take::Current), "a\nmine\nz\n");
        assert_eq!(settle(text, &found[0], Take::Incoming), "a\ntheirs\nz\n");
        assert_eq!(settle(text, &found[0], Take::Both), "a\nmine\ntheirs\nz\n");
        // A diff3 base is left out of both sides.
        let base = "<<<<<<< HEAD\nmine\n||||||| base\nold\n=======\ntheirs\n>>>>>>> x\n";
        assert_eq!(regions(base)[0].current, "mine\n");
    }
}
