//! A unified diff in one galley: colored ink per line and a full-width tint behind changes.

use crate::theme::{self, Palette};
use eframe::egui::{self, Color32, Galley, Rect, Shape, Stroke, TextFormat, Ui, text::LayoutJob};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    Context,
    Added,
    Removed,
    Hunk,
    Meta,
}

/// `@@ -start,old +start,new @@`: the line counts the hunk body still owes.
fn hunk_counts(header: &str) -> Option<(u32, u32)> {
    let mut ranges = header.strip_prefix("@@ ")?.split(' ');
    let mut count = |sign: char| {
        let range = ranges.next()?.strip_prefix(sign)?;
        match range.split_once(',') {
            Some((_, count)) => count.parse().ok(),
            None => Some(1),
        }
    };
    Some((count('-')?, count('+')?))
}

/// A remark on one line of a diff, for whoever made the change.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Note {
    pub path: String,
    /// File-tab notes stay in their originating comparison. Older, unscoped
    /// notes continue to appear in the workspace-wide Changes tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ruca_workspace::comparison::file::Source>,
    /// The line in the file as it is now.
    pub line: u32,
    pub text: String,
    /// Orca's mark of a note already sent to an agent.
    #[serde(default)]
    pub sent: bool,
}

/// The file a diff line belongs to and its line there, on the new side: a removed line is
/// where it used to stand. File headers and hunk headers are no line of a file.
fn locate(
    text: &str,
    lines: &[Line],
    index: usize,
    literal_path: Option<&str>,
) -> Option<(String, u32)> {
    let mut path = literal_path;
    let mut next = 0u32;
    let mut deleted = false;
    for (at, (line, kind)) in text.lines().zip(lines).enumerate() {
        match kind {
            Line::Meta => {
                // The raw single-file record is authoritative. Git may quote
                // its patch headers, and a deletion has no new-side name.
                if literal_path.is_none() {
                    if line.starts_with("diff --git ") {
                        path = None;
                    } else if let Some(name) = line
                        .strip_prefix("+++ b/")
                        .or_else(|| line.strip_prefix("--- a/"))
                    {
                        path = Some(name);
                    }
                }
            }
            Line::Hunk => {
                let start = |range: &str, sign| {
                    range
                        .strip_prefix(sign)?
                        .split(',')
                        .next()?
                        .parse::<u32>()
                        .ok()
                };
                let mut ranges = line.split(' ').skip(1);
                let old = ranges.next()?;
                next = start(ranges.next()?, '+')?;
                // A deletion-only section starts at +0,0. Use the old side
                // for its lines and reserve line zero for whole-file notes.
                deleted = next == 0;
                if deleted {
                    next = start(old, '-')?.max(1);
                }
            }
            _ if at == index => return Some((path?.to_owned(), next)),
            Line::Removed if !deleted => {}
            _ => next = next.saturating_add(1),
        }
        if at == index {
            return None;
        }
    }
    None
}

/// Classifies by hunk position, not prefix alone: a removed `-- comment` line also starts `---`.
fn classify(text: &str) -> Vec<Line> {
    let (mut old, mut new) = (0u32, 0u32);
    // The marker columns of a combined diff, as a conflicted file has: one per parent.
    let mut parents = 0;
    text.split_inclusive('\n')
        .map(|line| {
            if parents > 0 {
                // Every line of a combined hunk leads with a marker, so the first line that
                // does not is past it.
                let markers = line.get(..parents).unwrap_or(line);
                if line.starts_with([' ', '+', '-']) {
                    return if markers.contains('+') {
                        Line::Added
                    } else if markers.contains('-') {
                        Line::Removed
                    } else {
                        Line::Context
                    };
                }
                parents = 0;
            }
            if old == 0 && new == 0 {
                return match hunk_counts(line) {
                    Some(counts) => {
                        (old, new) = counts;
                        Line::Hunk
                    }
                    None if line.starts_with("@@@") => {
                        parents = line.bytes().take_while(|b| *b == b'@').count() - 1;
                        Line::Hunk
                    }
                    None => Line::Meta,
                };
            }
            match line.as_bytes().first() {
                Some(b'+') => {
                    new = new.saturating_sub(1);
                    Line::Added
                }
                Some(b'-') => {
                    old = old.saturating_sub(1);
                    Line::Removed
                }
                // "\ No newline at end of file" belongs to the line before it.
                Some(b'\\') => Line::Meta,
                _ => {
                    old = old.saturating_sub(1);
                    new = new.saturating_sub(1);
                    Line::Context
                }
            }
        })
        .collect()
}

/// Where each run of added and removed lines starts.
fn changes(lines: &[Line]) -> Vec<usize> {
    let changed = |at: usize| matches!(lines[at], Line::Added | Line::Removed);
    (0..lines.len())
        .filter(|&at| changed(at) && (at == 0 || !changed(at - 1)))
        .collect()
}

/// The patch as two columns of equal height: what was there, and what is there now.
#[derive(Default)]
struct Sides {
    left: String,
    right: String,
    left_kinds: Vec<Line>,
    right_kinds: Vec<Line>,
    /// The row each line of the patch landed on.
    rows: Vec<usize>,
}

/// Sets removed lines beside the added lines that follow them; the shorter run is padded
/// with empty rows. Every other line stands on both sides.
fn sides(text: &str, lines: &[Line]) -> Sides {
    fn push(text: &mut String, kinds: &mut Vec<Line>, line: Option<&str>, kind: Line) {
        text.push_str(line.unwrap_or_default().trim_end_matches('\n'));
        text.push('\n');
        kinds.push(if line.is_some() { kind } else { Line::Meta });
    }
    let mut out = Sides {
        rows: vec![0; lines.len()],
        ..Default::default()
    };
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    let flush =
        |out: &mut Sides, removed: &mut Vec<(usize, &str)>, added: &mut Vec<(usize, &str)>| {
            for row in 0..removed.len().max(added.len()) {
                for (at, _) in removed.get(row).into_iter().chain(added.get(row)) {
                    out.rows[*at] = out.left_kinds.len();
                }
                let old = removed.get(row).map(|(_, line)| *line);
                push(&mut out.left, &mut out.left_kinds, old, Line::Removed);
                let new = added.get(row).map(|(_, line)| *line);
                push(&mut out.right, &mut out.right_kinds, new, Line::Added);
            }
            removed.clear();
            added.clear();
        };
    for (at, (line, kind)) in text.split_inclusive('\n').zip(lines).enumerate() {
        match kind {
            Line::Removed => removed.push((at, line)),
            Line::Added => added.push((at, line)),
            _ => {
                flush(&mut out, &mut removed, &mut added);
                out.rows[at] = out.left_kinds.len();
                push(&mut out.left, &mut out.left_kinds, Some(line), *kind);
                push(&mut out.right, &mut out.right_kinds, Some(line), *kind);
            }
        }
    }
    flush(&mut out, &mut removed, &mut added);
    out
}

/// A laid-out text, kept for the palette, the scale and the width it was laid out with.
type Laid = (Palette, u32, u32, Arc<Galley>);

/// Orca's Diff word wrap, as the settings have it.
pub fn set_wrap(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("diff-word-wrap"), on));
}

fn wraps(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp(egui::Id::new("diff-word-wrap")))
        .unwrap_or(false)
}

fn laid(
    cache: &mut Option<Laid>,
    ui: &Ui,
    p: Palette,
    text: &str,
    kinds: &[Line],
    width: f32,
) -> Arc<Galley> {
    let scale = ui.ctx().pixels_per_point().to_bits();
    // Rounded so a pane that settles by a fraction of a point keeps its layout.
    let wide = width.round().to_bits();
    if let Some((palette, at, w, galley)) = cache
        && *palette == p
        && *at == scale
        && *w == wide
    {
        return galley.clone();
    }
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    let font = theme::editor_font(ui.ctx(), 12.5);
    for (line, kind) in text.split_inclusive('\n').zip(kinds) {
        let color = match kind {
            // Placeholder ink takes the label's text color at paint time.
            Line::Context => Color32::PLACEHOLDER,
            Line::Added => p.git_added,
            Line::Removed => p.git_deleted,
            Line::Hunk => p.link,
            Line::Meta => p.muted_foreground,
        };
        job.append(
            line,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
    }
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    *cache = Some((p, scale, wide, galley.clone()));
    galley
}

/// The tint behind a changed line.
fn tint(kind: Option<&Line>, p: &Palette) -> Option<Color32> {
    match kind {
        Some(Line::Added) => Some(p.git_added.gamma_multiply(if p.dark { 0.16 } else { 0.13 })),
        Some(Line::Removed) => Some(
            p.git_deleted
                .gamma_multiply(if p.dark { 0.18 } else { 0.11 }),
        ),
        _ => None,
    }
}

/// How Orca opens a changed file to read it: a page in the browser, or Markdown rendered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Preview {
    Page,
    Markdown,
}

/// The preview a changed file has: an HTML page, or Markdown as far as the editor renders it.
pub(crate) fn preview_of(path: &std::path::Path) -> Option<Preview> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => Some(Preview::Page),
        "md" | "markdown" => Some(Preview::Markdown),
        _ => None,
    }
}

pub struct DiffView {
    text: String,
    lines: Vec<Line>,
    /// Laid out once per palette and scale; a 256 KiB patch is too large to lay out per frame.
    galley: Option<Laid>,
    /// Old and new side by side instead of one column.
    pub split: bool,
    /// The two columns, built the first time they are shown.
    sides: Option<(Sides, Option<Laid>, Option<Laid>)>,
    /// The line to bring to the top the next time the diff is drawn.
    reveal: Option<usize>,
    /// Where the last step between changes went, or the file last gone to.
    at: Option<usize>,
    /// Whether a line's menu offers to note something about it.
    pub notes: bool,
    /// The line whose menu is open and the note being written for it.
    noting: Option<(usize, String)>,
    /// Each file of the patch: the line its header is on, its path, and its lines added and
    /// deleted.
    files: Vec<(usize, String, u32, u32)>,
    /// Orca's folded files, by header line, and those marked Viewed, by path.
    folded: std::collections::BTreeSet<usize>,
    viewed: std::collections::BTreeSet<String>,
    /// What is shown with the folded files left out: the patch line of each line shown, the
    /// text and its kinds.
    shown: Option<(Vec<usize>, String, Vec<Line>)>,
    /// Orca's preview beside the diff, for a diff of the working tree in this folder: offered
    /// for the changed pages and Markdown it still has. The file asked for, as the patch names
    /// it.
    pub previews: Option<std::path::PathBuf>,
    pub previewed: Option<String>,
}

/// The files of a patch: each header's line, its path, and its lines added and deleted.
fn files_of(text: &str, lines: &[Line]) -> Vec<(usize, String, u32, u32)> {
    let mut files: Vec<(usize, String, u32, u32)> = vec![];
    for (at, (line, kind)) in text.lines().zip(lines).enumerate() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest.rsplit_once(" b/").map_or(rest, |(_, b)| b);
            files.push((at, path.to_owned(), 0, 0));
        } else if let Some(file) = files.last_mut() {
            match kind {
                Line::Added => file.2 += 1,
                Line::Removed => file.3 += 1,
                _ => {}
            }
        }
    }
    files
}

/// The patch with the folded files' bodies left out, their headers kept: the patch line of
/// each line kept, the text, and the kinds.
fn without_folded(
    text: &str,
    lines: &[Line],
    files: &[(usize, String, u32, u32)],
    folded: &std::collections::BTreeSet<usize>,
) -> (Vec<usize>, String, Vec<Line>) {
    let (mut kept, mut shown, mut kinds) = (vec![], String::new(), vec![]);
    let mut skipping = false;
    for (at, (line, kind)) in text.split_inclusive('\n').zip(lines).enumerate() {
        if files.iter().any(|(start, ..)| *start == at) {
            skipping = folded.contains(&at);
        } else if skipping {
            continue;
        }
        kept.push(at);
        shown.push_str(line);
        kinds.push(*kind);
    }
    (kept, shown, kinds)
}

impl DiffView {
    pub fn new(text: String) -> Self {
        Self {
            lines: classify(&text),
            text,
            galley: None,
            split: false,
            sides: None,
            reveal: None,
            at: None,
            notes: false,
            noting: None,
            files: vec![],
            folded: Default::default(),
            viewed: Default::default(),
            shown: None,
            previews: None,
            previewed: None,
        }
        .indexed()
    }

    fn indexed(mut self) -> Self {
        self.files = files_of(&self.text, &self.lines);
        self
    }

    /// Folds or unfolds a file; the shown text is built again.
    fn fold(&mut self, header: usize, folded: bool) {
        let changed = if folded {
            self.folded.insert(header)
        } else {
            self.folded.remove(&header)
        };
        if changed {
            self.shown = None;
            self.galley = None;
        }
    }

    /// Scrolls to the diff of `path` the next time this is drawn. Reports whether it has one.
    pub fn reveal(&mut self, path: &str) -> bool {
        self.reveal = self
            .files
            .iter()
            .find(|(_, name, ..)| name == path)
            .map(|(header, ..)| *header);
        // A file gone to is shown whole.
        if let Some(header) = self.reveal {
            self.fold(header, false);
        }
        self.at = self.reveal;
        self.reveal.is_some()
    }

    /// `editor.nextChange` and `editor.previousChange`: brings the run of changed lines after
    /// the one last gone to, or the one before it, into view. Past either end it starts over.
    pub fn step(&mut self, forward: bool) {
        let starts = changes(&self.lines);
        let next = match (self.at, forward) {
            (Some(at), true) => starts.iter().find(|start| **start > at),
            (Some(at), false) => starts.iter().rev().find(|start| **start < at),
            (None, _) => None,
        };
        let ends = if forward {
            starts.first()
        } else {
            starts.last()
        };
        self.at = next.or(ends).copied();
        // A change in a folded file opens it.
        if let Some(at) = self.at
            && let Some(header) = self.files.iter().rev().map(|f| f.0).find(|h| *h <= at)
        {
            self.fold(header, false);
        }
        // Two lines above stay in view: a change is read with what leads up to it.
        self.reveal = self.at.map(|at| at.saturating_sub(2));
    }

    /// File tabs already have a literal path, including when Git had to
    /// quote it in the patch header.
    pub(crate) fn for_file(text: String, path: &str) -> Self {
        let mut view = Self::new(text);
        // Git can emit a deletion and an addition for a single type
        // change. The raw record already identified one path. Index only
        // the first header so folding covers every section and stepping
        // can still visit all hunks in the original patch.
        if let Some((header, ..)) = view.files.first() {
            let added = view.files.iter().map(|(_, _, added, _)| added).sum();
            let removed = view.files.iter().map(|(_, _, _, removed)| removed).sum();
            view.files = vec![(*header, path.to_owned(), added, removed)];
            view.reveal(path);
        }
        view
    }

    pub(crate) fn matches_patch(&self, text: &str) -> bool {
        self.text == text
    }

    pub(crate) fn file_viewed(&self) -> bool {
        self.files
            .first()
            .is_some_and(|(_, path, ..)| self.viewed.contains(path))
    }

    /// The same file controls remain available in two-column mode.
    pub(crate) fn file_controls(&mut self, ui: &mut Ui) {
        let Some((header, path, added, removed)) = self.files.first().cloned() else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            let mut viewed = self.viewed.contains(&path);
            if ui.checkbox(&mut viewed, "Viewed").changed() {
                if viewed {
                    self.viewed.insert(path);
                } else {
                    self.viewed.remove(&path);
                }
                self.fold(header, viewed);
            }
            let folded = self.folded.contains(&header);
            let (icon, tip) = if folded {
                (crate::icons::Icon::ChevronRight, "Expand file")
            } else {
                (crate::icons::Icon::ChevronDown, "Collapse file")
            };
            if crate::controls::small_icon_button(ui, icon, tip).clicked() {
                self.fold(header, !folded);
            }
            ui.weak(format!("+{added} −{removed}"));
            for (forward, icon, title) in [
                (false, crate::icons::Icon::ArrowUp, "Previous change"),
                (true, crate::icons::Icon::ArrowDown, "Next change"),
            ] {
                if crate::controls::small_icon_button(ui, icon, title).clicked() {
                    self.fold(header, false);
                    self.step(forward);
                }
            }
        });
    }

    /// Draws the diff. Reports a note the user wrote for one of its lines.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Note> {
        self.show_active(ui, true)
    }

    pub(crate) fn show_active(&mut self, ui: &mut Ui, active: bool) -> Option<Note> {
        let p = theme::palette(ui.ctx());
        // Read here, where a diff is in view, and only while nothing else has the keyboard:
        // a program in a terminal beside the diff has its own use for the key.
        let step = active
            && ui.memory(|memory| memory.focused().is_none())
            && ui.input(|i| i.key_pressed(egui::Key::F7));
        if step {
            self.step(!ui.input(|i| i.modifiers.shift));
        }
        if self.split {
            if !matches!(self.files.as_slice(), [(header, ..)] if self.folded.contains(header)) {
                self.show_sides(ui, p);
            }
            return None;
        }
        // Measured here: inside an area that scrolls sideways there is no edge to wrap at.
        let width = if wraps(ui.ctx()) {
            (ui.available_width() - 24.0).max(80.0)
        } else {
            f32::INFINITY
        };
        // Orca's list of the patch's files, each going to its diff, Viewed ones checked.
        if self.files.len() > 1 {
            let mut go = None;
            // Orca's file tree edge: its line turns `ring` at half under the pointer, whole
            // while dragged.
            let (hover, press) = (
                Stroke::new(1.0_f32, p.ring.gamma_multiply(0.5)),
                Stroke::new(1.0_f32, p.ring),
            );
            crate::controls::panel_edge(ui, hover, press, |ui, own| {
                egui::SidePanel::left(ui.id().with("diff-files"))
                    .default_width(200.0)
                    .resizable(true)
                    .frame(
                        egui::Frame::new()
                            .fill(p.card)
                            .inner_margin(egui::Margin::same(8)),
                    )
                    .show_inside(ui, |ui| {
                        own(ui);
                        egui::ScrollArea::vertical()
                            .id_salt("diff-file-list")
                            .show(ui, |ui| {
                                for (header, path, added, deleted) in &self.files {
                                    let name = path.rsplit('/').next().unwrap_or(path);
                                    let viewed = self.viewed.contains(path);
                                    let mark = if viewed { "✔ " } else { "" };
                                    let row = ui
                                        .selectable_label(
                                            false,
                                            format!("{mark}{name}  +{added} −{deleted}"),
                                        )
                                        .on_hover_text(path);
                                    if row.clicked() {
                                        go = Some(*header);
                                    }
                                }
                            });
                    });
            });
            if let Some(header) = go {
                self.fold(header, false);
                self.reveal = Some(header);
                self.at = Some(header);
            }
        }
        if self.shown.is_none() {
            self.shown = Some(without_folded(
                &self.text,
                &self.lines,
                &self.files,
                &self.folded,
            ));
        }
        let (kept, shown, kinds) = self.shown.clone().expect("built above");
        let galley = laid(&mut self.galley, ui, p, &shown, &kinds, width);
        let mut note = None;
        let mut toggles: Vec<(usize, Option<bool>, Option<bool>)> = vec![];
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    // Reserved before the text so the tints paint behind it.
                    let tints = ui.painter().add(Shape::Noop);
                    let response = ui.add(egui::Label::new(galley.clone()).selectable(true));
                    let origin = response.rect.min;
                    let clip = ui.clip_rect();
                    // The line a secondary click lands on is the one its menu is about.
                    let asked = response
                        .secondary_clicked()
                        .then(|| response.interact_pointer_pos())
                        .flatten()
                        .filter(|_| self.notes);
                    let mut shapes = Vec::new();
                    let mut index = 0;
                    let mut reveal = self.reveal.take();
                    let mut first_row = true;
                    for placed in &galley.rows {
                        let top = origin.y + placed.pos.y;
                        let bottom = top + placed.row.size.y;
                        // The patch's own line, past the folded files.
                        let line = kept.get(index).copied().unwrap_or(index);
                        if asked.is_some_and(|pos| (top..bottom).contains(&pos.y)) {
                            self.noting = Some((line, String::new()));
                        }
                        // Orca's file header: fold and Viewed at its end.
                        if first_row
                            && let Some((header, path, ..)) =
                                self.files.iter().find(|(h, ..)| *h == line)
                            && bottom >= clip.top()
                            && top <= clip.bottom()
                        {
                            let band = Rect::from_x_y_ranges(clip.x_range(), top..=bottom);
                            shapes.push(Shape::rect_filled(band, 0, p.hover(p.background)));
                            let folded = self.folded.contains(header);
                            let fold = Rect::from_min_size(
                                egui::pos2(clip.right() - 28.0, top),
                                egui::vec2(24.0, bottom - top),
                            );
                            let fold_hit = ui.interact(
                                fold,
                                ui.id().with(("fold", header)),
                                egui::Sense::click(),
                            );
                            crate::icons::paint(
                                ui.painter(),
                                Rect::from_center_size(fold.center(), egui::vec2(12.0, 12.0)),
                                if folded {
                                    crate::icons::Icon::ChevronRight
                                } else {
                                    crate::icons::Icon::ChevronDown
                                },
                                p.muted_foreground,
                            );
                            let viewed = self.viewed.contains(path);
                            let check = Rect::from_min_size(
                                egui::pos2(clip.right() - 100.0, top),
                                egui::vec2(70.0, bottom - top),
                            );
                            let check_hit = ui.interact(
                                check,
                                ui.id().with(("viewed", header)),
                                egui::Sense::click(),
                            );
                            // A box, checked once viewed, then the word.
                            let ink = if viewed {
                                p.foreground
                            } else {
                                p.muted_foreground
                            };
                            let tick = Rect::from_center_size(
                                egui::pos2(check.left() + 8.0, check.center().y),
                                egui::vec2(11.0, 11.0),
                            );
                            ui.painter().rect_stroke(
                                tick,
                                2.0,
                                (1.0, ink),
                                egui::StrokeKind::Inside,
                            );
                            if viewed {
                                crate::icons::paint(
                                    ui.painter(),
                                    tick.shrink(1.0),
                                    crate::icons::Icon::Check,
                                    ink,
                                );
                            }
                            ui.painter().text(
                                egui::pos2(tick.right() + 5.0, check.center().y),
                                egui::Align2::LEFT_CENTER,
                                "Viewed",
                                theme::sans(12.0),
                                ink,
                            );
                            let fold_now = fold_hit
                                .on_hover_text(if folded {
                                    "Expand file"
                                } else {
                                    "Collapse file"
                                })
                                .clicked();
                            // Orca's preview of a changed page or Markdown file, to the side.
                            let file = self.previews.as_ref().map(|root| root.join(path));
                            let preview = file
                                .filter(|file| file.is_file())
                                .and_then(|file| preview_of(&file));
                            if let Some(preview) = preview {
                                let (icon, label) = match preview {
                                    Preview::Page => (
                                        crate::icons::Icon::Globe,
                                        "Open in Ruca Browser to the Side",
                                    ),
                                    Preview::Markdown => (
                                        crate::icons::Icon::named("Eye"),
                                        "Open Markdown Preview to the Side",
                                    ),
                                };
                                let spot = Rect::from_min_size(
                                    egui::pos2(clip.right() - 126.0, top),
                                    egui::vec2(22.0, bottom - top),
                                );
                                let hit = ui.interact(
                                    spot,
                                    ui.id().with(("preview", header)),
                                    egui::Sense::click(),
                                );
                                hit.widget_info(|| {
                                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
                                });
                                let ink = if hit.hovered() {
                                    p.foreground
                                } else {
                                    p.muted_foreground
                                };
                                let mark =
                                    Rect::from_center_size(spot.center(), egui::vec2(13.0, 13.0));
                                crate::icons::paint(ui.painter(), mark, icon, ink);
                                if hit.on_hover_text(label).clicked() {
                                    self.previewed = Some(path.clone());
                                }
                            }
                            let view_now = check_hit.on_hover_text("Viewed").clicked();
                            if fold_now || view_now {
                                toggles.push((
                                    *header,
                                    fold_now.then_some(!folded),
                                    view_now.then_some(!viewed),
                                ));
                            }
                        }
                        first_row = placed.row.ends_with_newline;
                        if reveal.is_some_and(|r| kept.get(index) == Some(&r)) {
                            reveal = None;
                            ui.scroll_to_rect(
                                Rect::from_x_y_ranges(clip.x_range(), top..=bottom),
                                Some(egui::Align::TOP),
                            );
                        }
                        if let Some(tint) = tint(self.lines.get(line), &p)
                            && bottom >= clip.top()
                            && top <= clip.bottom()
                        {
                            shapes.push(Shape::rect_filled(
                                Rect::from_x_y_ranges(clip.x_range(), top..=bottom),
                                0,
                                tint,
                            ));
                        }
                        if placed.row.ends_with_newline {
                            index += 1;
                        }
                    }
                    ui.painter().set(tints, Shape::Vec(shapes));
                    if self.notes {
                        // The menu holds a text field, so a click inside must not close it.
                        egui::Popup::context_menu(&response)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            .show(|ui| note = self.note_menu(ui));
                    }
                    ui.add_space(12.0);
                });
                ui.add_space(8.0);
            });
        // Orca's Viewed folds the file; taking it back unfolds it.
        for (header, fold, viewed) in toggles {
            let path = self
                .files
                .iter()
                .find(|(h, ..)| *h == header)
                .map(|f| f.1.clone());
            if let (Some(viewed), Some(path)) = (viewed, path) {
                if viewed {
                    self.viewed.insert(path);
                } else {
                    self.viewed.remove(&path);
                }
                self.fold(header, viewed);
            }
            if let Some(folded) = fold {
                self.fold(header, folded);
            }
        }
        note
    }

    /// Draws the old side and the new side in two columns that scroll down together. A
    /// line longer than its column is reached by scrolling that column sideways.
    fn show_sides(&mut self, ui: &mut Ui, p: Palette) {
        let (sides, left, right) = self
            .sides
            .get_or_insert_with(|| (sides(&self.text, &self.lines), None, None));
        let columns = [
            (
                laid(left, ui, p, &sides.left, &sides.left_kinds, f32::INFINITY),
                &sides.left_kinds,
            ),
            (
                laid(
                    right,
                    ui,
                    p,
                    &sides.right,
                    &sides.right_kinds,
                    f32::INFINITY,
                ),
                &sides.right_kinds,
            ),
        ];
        let reveal = self.reveal.take().map(|line| sides.rows[line]);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(8.0);
                let width = (ui.available_width() / 2.0).floor();
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (side, (galley, kinds)) in columns.into_iter().enumerate() {
                        let size = egui::vec2(width, galley.size().y);
                        ui.allocate_ui_with_layout(
                            size,
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_min_size(size);
                                egui::ScrollArea::horizontal()
                                    .id_salt(("side", side))
                                    .auto_shrink([false, true])
                                    .scroll_bar_visibility(
                                        egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                    )
                                    .show(ui, |ui| {
                                        let clip = ui.clip_rect();
                                        let tints = ui.painter().add(Shape::Noop);
                                        ui.horizontal(|ui| {
                                            ui.add_space(12.0);
                                            let label = egui::Label::new(galley.clone());
                                            let origin = ui.add(label.selectable(true)).rect.min;
                                            let mut shapes = Vec::new();
                                            for (row, placed) in galley.rows.iter().enumerate() {
                                                let top = origin.y + placed.pos.y;
                                                let span = top..=top + placed.row.size.y;
                                                let band =
                                                    Rect::from_x_y_ranges(clip.x_range(), span);
                                                if reveal == Some(row) && side == 0 {
                                                    ui.scroll_to_rect(band, Some(egui::Align::TOP));
                                                }
                                                if let Some(tint) = tint(kinds.get(row), &p)
                                                    && band.intersects(clip)
                                                {
                                                    shapes.push(Shape::rect_filled(band, 0, tint));
                                                }
                                            }
                                            ui.painter().set(tints, Shape::Vec(shapes));
                                            ui.add_space(12.0);
                                        });
                                    });
                            },
                        );
                    }
                    // Drawn last, over the tints that reach it from both sides.
                    let drawn = ui.min_rect();
                    ui.painter()
                        .vline(drawn.left() + width, drawn.y_range(), (1.0, p.border));
                });
                ui.add_space(8.0);
            });
    }

    fn note_menu(&mut self, ui: &mut Ui) -> Option<Note> {
        let (index, text) = self.noting.as_mut()?;
        let literal = match self.files.as_slice() {
            [(_, name, ..)] => Some(name.as_str()),
            _ => None,
        };
        // Both sections of a type change have a header, but they refer
        // to the same whole-file note target.
        let header = || {
            let rest = self.text.lines().nth(*index)?.strip_prefix("diff --git ")?;
            let name = literal.unwrap_or_else(|| rest.rsplit_once(" b/").map_or(rest, |(_, b)| b));
            Some((name.to_owned(), 0))
        };
        let Some((path, line)) = locate(&self.text, &self.lines, *index, literal).or_else(header)
        else {
            ui.label("Notes go on a line of a file, or on its header for the whole file.");
            return None;
        };
        ui.set_width(300.0);
        let place = if line == 0 {
            format!("{path} (whole file)")
        } else {
            format!("{path}:{line}")
        };
        ui.label(egui::RichText::new(place).font(theme::mono(12.0)));
        let field = ui.add(
            egui::TextEdit::singleline(text)
                .hint_text("Note for the agent")
                .desired_width(f32::INFINITY),
        );
        if ui.memory(|memory| memory.focused().is_none()) {
            field.request_focus();
        }
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let ready = !text.trim().is_empty();
        if (crate::controls::ghost_button(ui, ready, "Add note").clicked() || entered) && ready {
            let text = text.trim().to_owned();
            self.noting = None;
            ui.close();
            return Some(Note {
                path,
                source: None,
                line,
                text,
                sent: false,
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_tabs_treat_quoted_delete_and_create_sections_as_one_note_target() {
        let path = "a\\b";
        let patch = concat!(
            "diff --git \"a/a\\\\b\" \"b/a\\\\b\"\n",
            "deleted file mode 120000\n--- \"a/a\\\\b\"\n+++ /dev/null\n",
            "@@ -1 +0,0 @@\n-link\n",
            "diff --git \"a/a\\\\b\" \"b/a\\\\b\"\n",
            "new file mode 100644\n--- /dev/null\n+++ \"b/a\\\\b\"\n",
            "@@ -0,0 +1,3 @@\n+one\n+two\n+three\n",
        );
        let mut view = DiffView::for_file(patch.into(), path);
        assert_eq!(view.files, [(0, path.to_owned(), 3, 1)]);
        let at = |line| locate(patch, &view.lines, line, Some(path));
        assert_eq!(at(4), None);
        assert_eq!(at(5), Some((path.to_owned(), 1)));
        assert_eq!(at(11), Some((path.to_owned(), 1)));
        assert_eq!(at(13), Some((path.to_owned(), 3)));
        view.fold(0, true);
        let (kept, _, _) = without_folded(patch, &view.lines, &view.files, &view.folded);
        assert_eq!(kept, [0]);
        for at in [5, 11, 5] {
            view.step(true);
            assert_eq!(view.at, Some(at));
            assert!(view.folded.is_empty());
        }
    }

    #[test]
    fn a_folded_file_keeps_its_header_and_counts_its_lines() {
        let patch = "diff --git a/one b/one\n--- a/one\n+++ b/one\n@@ -1 +1,2 @@\n-a\n+b\n+c\ndiff --git a/two b/two\n--- a/two\n+++ b/two\n@@ -1 +1 @@\n-x\n+y\n";
        let lines = classify(patch);
        let files = files_of(patch, &lines);
        assert_eq!(
            files,
            [(0, "one".to_owned(), 2, 1), (7, "two".to_owned(), 1, 1)]
        );
        let folded = std::collections::BTreeSet::from([0]);
        let (kept, shown, _) = without_folded(patch, &lines, &files, &folded);
        assert_eq!(kept[..2], [0, 7]);
        assert!(shown.starts_with("diff --git a/one b/one\ndiff --git a/two b/two\n"));
    }

    #[test]
    fn steps_go_from_change_to_change_and_start_over_at_the_ends() {
        let patch = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,5 +1,5 @@\n one\n-two\n+TWO\n three\n-four\n+FOUR\n five\n";
        let mut view = DiffView::new(patch.into());
        assert_eq!(changes(&view.lines), [5, 8]);
        let mut went = vec![];
        for forward in [true, true, true, false, false] {
            view.step(forward);
            went.push((view.at, view.reveal));
        }
        let at = |line: usize| (Some(line), Some(line - 2));
        assert_eq!(went, [at(5), at(8), at(5), at(8), at(5)]);
        // Backward from nowhere is the last change; a file gone to is where steps go on from.
        let mut view = DiffView::new(patch.into());
        view.step(false);
        assert_eq!(view.at, Some(8));
        assert!(view.reveal("f"));
        view.step(true);
        assert_eq!(view.at, Some(5));
        // The keys reach a diff in view, unless something else has the keyboard.
        let press = |view: &mut DiffView, shift: bool, typing: bool| {
            let ctx = egui::Context::default();
            let modifiers = egui::Modifiers {
                shift,
                ..Default::default()
            };
            let key = egui::Event::Key {
                key: egui::Key::F7,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            let draw = |ctx: &egui::Context, view: &mut DiffView| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut text = String::new();
                    let field = ui.text_edit_singleline(&mut text);
                    if typing {
                        field.request_focus();
                    }
                    view.show(ui);
                });
            };
            let _ = ctx.run(Default::default(), |ctx| draw(ctx, view));
            let input = egui::RawInput {
                modifiers,
                events: vec![key],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| draw(ctx, view));
            view.at
        };
        let mut view = DiffView::new(patch.into());
        assert_eq!(press(&mut view, false, true), None);
        assert_eq!(press(&mut view, false, false), Some(5));
        assert_eq!(press(&mut view, false, false), Some(8));
        assert_eq!(press(&mut view, true, false), Some(5));
        // A patch without a changed line has nowhere to go.
        let mut none =
            DiffView::new("diff --git a/f b/f\nold mode 100644\nnew mode 100755\n".into());
        none.step(true);
        assert_eq!((none.at, none.reveal), (None, None));
    }

    #[test]
    fn hunk_position_decides_the_line_kind() {
        // Joined line by line: a `\` continuation would eat the space that marks context.
        let patch = [
            "diff --git a/q.sql b/q.sql",
            "--- a/q.sql",
            "+++ b/q.sql",
            "@@ -1,3 +1,3 @@ select",
            " select 1;",
            "--- old comment",
            "+++ new comment",
            " select 2;",
            "\\ No newline at end of file",
            "@@ -9 +9,2 @@",
            "-gone",
            "+kept",
            "+added",
            "diff --git a/next b/next",
            "",
        ]
        .join("\n");
        use Line::{Added, Context, Hunk, Meta, Removed};
        assert_eq!(
            classify(&patch),
            [
                Meta, Meta, Meta, Hunk, Context, Removed, Added, Context, Meta, Hunk, Removed,
                Added, Added, Meta
            ]
        );
        let mut view = DiffView::new(patch);
        assert!(view.reveal("next"));
        assert_eq!(view.reveal, Some(13));
        assert!(!view.reveal("q"));
        // Notes name the file and the line on its new side.
        let at = |index| locate(&view.text, &view.lines, index, None);
        assert_eq!(at(0), None);
        assert_eq!(at(3), None);
        assert_eq!(at(4), Some(("q.sql".into(), 1)));
        assert_eq!(at(5), Some(("q.sql".into(), 2)));
        assert_eq!(at(6), Some(("q.sql".into(), 2)));
        assert_eq!(at(7), Some(("q.sql".into(), 3)));
        assert_eq!(at(10), Some(("q.sql".into(), 9)));
        assert_eq!(at(12), Some(("q.sql".into(), 10)));
        assert_eq!(at(99), None);
        // Side by side, a removed line faces the added one, and the longer run faces blanks.
        let columns = sides(&view.text, &view.lines);
        let left: Vec<_> = columns.left.lines().collect();
        let right: Vec<_> = columns.right.lines().collect();
        assert_eq!(left.len(), right.len());
        assert_eq!((left[5], right[5]), ("--- old comment", "+++ new comment"));
        assert_eq!((left[9], right[9]), ("-gone", "+kept"));
        assert_eq!((left[10], right[10]), ("", "+added"));
        assert_eq!(columns.left_kinds[10], Meta);
        assert_eq!(columns.right_kinds[10], Added);
        // The file after it starts on the row both of its columns share.
        assert_eq!(columns.rows[13], 11);
        assert_eq!(
            (left[11], right[11]),
            ("diff --git a/next b/next", "diff --git a/next b/next")
        );
        assert_eq!(hunk_counts("@@ -0,0 +1 @@\n"), Some((0, 1)));
        assert_eq!(hunk_counts("@@@ -1,2 -1,2 +1,3 @@@\n"), None);

        // A conflicted file's diff has a marker column per side.
        let combined = [
            "diff --cc file",
            "--- a/file",
            "+++ b/file",
            "@@@ -1,3 -1,3 +1,7 @@@",
            "  kept",
            "++<<<<<<< HEAD",
            " +ours",
            "+ theirs",
            "--gone",
            "diff --cc next",
            "",
        ]
        .join("\n");
        assert_eq!(
            classify(&combined),
            [
                Meta, Meta, Meta, Hunk, Context, Added, Added, Added, Removed, Meta
            ]
        );
    }
}
