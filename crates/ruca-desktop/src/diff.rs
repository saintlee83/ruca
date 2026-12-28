//! A unified diff in one galley: colored ink per line and a full-width tint behind changes.

pub(crate) mod alignment;
pub(crate) mod edit;
mod find;
#[cfg(test)]
pub(crate) use find::note_open as note_open_find;
pub(crate) use find::open_field as open_find;
pub(crate) use find::takes_escape as find_takes_escape;
mod header;
mod hunks;
pub(crate) mod ink;
pub(crate) use hunks::Hunks;
mod pick;
mod pictures;
#[cfg(test)]
mod preference_tests;
mod preferences;
mod projection;
pub(crate) use pick::{Lines, Position};
pub(crate) use preferences::{
    begin_frame, finish_frame, options_menu, set_split_view, show_whitespace, split_view,
    whitespace_button,
};
use projection::{Marks, Projection, Shown};
mod ranges;
mod rooms;
pub(crate) use ranges::{Draft as NoteDraft, Edit, Editor as NoteEditor};
pub(crate) use rooms::Card;
mod sections;
mod stack;
pub(crate) use stack::{Around, Stack};
mod tree;
pub(crate) mod unchanged;
use crate::editor_text;
use crate::job::Job;
use crate::theme::{self, Palette};
use eframe::egui::{self, Color32, Galley, Rect, Shape, Ui, text::LayoutJob};
use sections::{File, files_of};
use std::{ops::Range, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    Context,
    Added,
    Removed,
    Hunk,
    Meta,
    /// No line of the patch, but room for what the page draws below one.
    Room,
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

/// A whole-file note, one line or an inclusive range in a diff.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Note {
    pub path: String,
    /// File-tab notes stay in their originating comparison. Older, unscoped
    /// notes continue to appear in the workspace-wide Changes tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ruca_workspace::comparison::file::Source>,
    /// The inclusive last line. Zero identifies a whole-file note.
    pub line: u32,
    /// Omitted in older profiles and for single-line and whole-file notes.
    #[serde(default, alias = "startLine", skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    /// Rendered Markdown excerpt at the time of review. Never re-read it
    /// from disk: the file can have unsaved edits or have moved since.
    #[serde(
        default,
        alias = "selectedText",
        skip_serializing_if = "Option::is_none"
    )]
    pub selected_text: Option<String>,
    pub text: String,
    /// Orca's mark of a note already sent to an agent.
    #[serde(default)]
    pub sent: bool,
}

impl Note {
    pub(crate) fn location(&self) -> String {
        if self.line == 0 {
            format!("{} (whole file)", self.path)
        } else if let Some(start) = self
            .start_line
            .filter(|start| *start > 0 && *start < self.line)
        {
            format!("{}:{start}-{}", self.path, self.line)
        } else {
            format!("{}:{}", self.path, self.line)
        }
    }

    /// Bound the card only. The saved and copied quotation stays complete.
    pub(crate) fn quote(&self) -> Option<String> {
        let mut chars = self
            .selected_text
            .as_ref()?
            .split_whitespace()
            .flat_map(|word| word.chars().chain([' ']));
        let preview = chars.by_ref().take(61).collect::<String>();
        if chars.next().is_some() {
            Some(format!(
                "{}...",
                preview.chars().take(57).collect::<String>().trim_end()
            ))
        } else {
            Some(preview.trim_end().to_owned())
        }
    }

    /// Keep each note on one line in copies and agent prompts.
    pub(crate) fn formatted(&self) -> String {
        let body = self
            .text
            .replace('\\', "\\\\")
            .replace('\n', "\\n")
            .replace('\r', "\\r");
        use ruca_workspace::comparison::{file::Source, history::valid_id};
        let place = self.location().replace('\n', "\\n").replace('\r', "\\r");
        if let Some(quote) = &self.selected_text {
            return format!("[Markdown] {place} {quote:?}: {body}");
        }
        match &self.source {
            Some(Source::Commit(id)) if valid_id(id) => format!("[commit {id}] {place}: {body}"),
            Some(Source::Committed(rev)) if valid_id(&rev.merge_base) && valid_id(&rev.head) => {
                format!("[{}..{}] {place}: {body}", rev.merge_base, rev.head)
            }
            _ => format!("{place}: {body}"),
        }
    }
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
                    if line.starts_with("diff --") {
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
                next = start(ranges.find(|range| range.starts_with('+'))?, '+')?;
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
    /// The reverse mapping for the modified column. Old-only changes
    /// introduce blank padding that cannot be a review note target.
    modified: Vec<Option<usize>>,
    /// The same for the removed lines in the original column.
    removed: Vec<Option<usize>>,
}

/// Sets removed lines beside the added lines that follow them; the shorter run is padded
/// with empty rows. Every other line stands on both sides.
fn sides(
    text: &str,
    lines: &[Line],
    originals: &std::collections::HashMap<usize, String>,
) -> Sides {
    fn push(text: &mut String, kinds: &mut Vec<Line>, line: Option<&str>, kind: Line) {
        text.push_str(line.unwrap_or_default().trim_end_matches('\n'));
        text.push('\n');
        kinds.push(if line.is_some() { kind } else { Line::Meta });
    }
    let mut out = Sides {
        rows: vec![0; lines.len()],
        ..Default::default()
    };
    fn room(out: &mut Sides, at: usize) {
        out.rows[at] = out.left_kinds.len();
        out.modified.push(Some(at));
        out.removed.push(None);
        push(&mut out.left, &mut out.left_kinds, Some(" "), Line::Room);
        push(&mut out.right, &mut out.right_kinds, Some(" "), Line::Room);
    }
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    // Room below a line of a run goes below the row that line shares, by that row.
    let mut rooms: Vec<(usize, usize)> = vec![];
    let flush = |out: &mut Sides,
                 removed: &mut Vec<(usize, &str)>,
                 added: &mut Vec<(usize, &str)>,
                 rooms: &mut Vec<(usize, usize)>| {
        for row in 0..removed.len().max(added.len()) {
            for (at, _) in removed.get(row).into_iter().chain(added.get(row)) {
                out.rows[*at] = out.left_kinds.len();
            }
            let old = removed.get(row).map(|(_, line)| *line);
            push(&mut out.left, &mut out.left_kinds, old, Line::Removed);
            out.removed.push(removed.get(row).map(|(at, _)| *at));
            out.modified.push(added.get(row).map(|(at, _)| *at));
            let new = added.get(row).map(|(_, line)| *line);
            push(&mut out.right, &mut out.right_kinds, new, Line::Added);
            for (_, at) in rooms.iter().filter(|(below, _)| *below == row) {
                room(out, *at);
            }
        }
        removed.clear();
        added.clear();
        rooms.clear();
    };
    for (at, (line, kind)) in text.split_inclusive('\n').zip(lines).enumerate() {
        match kind {
            Line::Removed => removed.push((at, line)),
            Line::Added => added.push((at, line)),
            Line::Room if removed.is_empty() && added.is_empty() => room(&mut out, at),
            Line::Room => {
                let run = if added.is_empty() { &removed } else { &added };
                rooms.push((run.len() - 1, at));
            }
            _ => {
                flush(&mut out, &mut removed, &mut added, &mut rooms);
                out.rows[at] = out.left_kinds.len();
                out.modified.push(Some(at));
                out.removed.push(None);
                let old = originals.get(&at).map(String::as_str).unwrap_or(line);
                push(&mut out.left, &mut out.left_kinds, Some(old), *kind);
                push(&mut out.right, &mut out.right_kinds, Some(line), *kind);
            }
        }
    }
    flush(&mut out, &mut removed, &mut added, &mut rooms);
    out
}

/// A laid-out text, kept for the palette it was laid out with, one character in its font, its
/// width and the height of its lines.
type Laid = (Palette, Arc<Galley>, [u32; 2], Arc<Galley>);

/// Orca's Diff word wrap, as the settings have it.
pub fn set_wrap(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("diff-word-wrap"), on));
}

fn wraps(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp(egui::Id::new("diff-word-wrap")))
        .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
fn laid<'a>(
    cache: &mut Option<Laid>,
    ui: &Ui,
    p: Palette,
    text: &str,
    kinds: &[Line],
    width: f32,
    marks: impl Fn(usize) -> &'a [Range<usize>],
    picture: impl Fn(usize) -> Option<f32>,
) -> Arc<Galley> {
    laid_as(cache, ui, p, width, |font| {
        let mut job = LayoutJob::default();
        for (at, (line, kind)) in text.split_inclusive('\n').zip(kinds).enumerate() {
            if let Some(height) = picture(at) {
                pictures::space(&mut job, &font, line, height);
                continue;
            }
            ink::append(&mut job, &p, &font, (line, *kind), &[], marks(at));
        }
        job
    })
}

fn marks_of<'a>(marks: &'a Option<Marks>, raw: Option<&usize>) -> &'a [Range<usize>] {
    let words = marks
        .as_ref()
        .zip(raw)
        .and_then(|(marks, raw)| marks.get(raw));
    words.map_or(&[], Vec::as_slice)
}

fn line_ink(kind: Line, p: &Palette) -> Color32 {
    match kind {
        // Placeholder ink takes the label's text color at paint time.
        Line::Context => Color32::PLACEHOLDER,
        Line::Added => p.git_added,
        Line::Removed => p.git_deleted,
        Line::Hunk => p.link,
        Line::Meta | Line::Room => p.muted_foreground,
    }
}

/// Lays out what `job` makes with the diff's font, once for each palette, font and width.
fn laid_as(
    cache: &mut Option<Laid>,
    ui: &Ui,
    p: Palette,
    width: f32,
    job: impl FnOnce(egui::FontId) -> LayoutJob,
) -> Arc<Galley> {
    let font = editor_text::diff_font(ui.ctx());
    // egui lays it out anew when the glyphs have moved: on another scale, or in another font.
    let probe =
        ui.fonts(|fonts| fonts.layout_no_wrap("0".into(), font.clone(), Color32::PLACEHOLDER));
    let line = editor_text::Line::of(ui.ctx(), &font);
    // Rounded so a pane that settles by a fraction of a point keeps its layout.
    let size = [width.round(), line.height].map(f32::to_bits);
    if let Some((palette, kept, at, galley)) = cache
        && *palette == p
        && Arc::ptr_eq(kept, &probe)
        && *at == size
    {
        return galley.clone();
    }
    let mut job = job(font.clone());
    job.wrap.max_width = width;
    let galley = editor_text::laid(ui.ctx(), job, &font);
    *cache = Some((p, probe, size, galley.clone()));
    galley
}

fn row_height(ui: &Ui) -> f32 {
    let font = editor_text::diff_font(ui.ctx());
    editor_text::Line::of(ui.ctx(), &font).height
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
    /// The same text has the same one.
    id: egui::Id,
    lines: Vec<Line>,
    /// Laid out once per palette and scale; a 256 KiB patch is too large to lay out per frame.
    galley: Option<Laid>,
    /// Old and new side by side instead of one column.
    pub split: bool,
    /// A dedicated file tab has a persistent toolbar of its own.
    file_tab: bool,
    /// One file of several, which the scroll area around them moves.
    section: bool,
    /// The two columns, built the first time they are shown.
    sides: Option<(Sides, Option<Laid>, Option<Laid>)>,
    /// The line to bring to the top the next time the diff is drawn.
    reveal: Option<usize>,
    /// The height of a row and how far this was scrolled, when it was last drawn.
    place: Option<(f32, f32)>,
    /// The line to have at the top the next time, and how far it is scrolled past.
    kept: Option<(usize, f32)>,
    /// Where the last step between changes went, or the file last gone to.
    at: Option<usize>,
    /// Whether a line's menu offers to note something about it.
    pub notes: bool,
    comments: ranges::State,
    /// Each file of the patch: the line its header is on, its path, and its lines added and
    /// deleted.
    files: Vec<File>,
    /// Both flags belong to one logical section in this patch.
    folded: std::collections::BTreeSet<usize>,
    viewed: std::collections::BTreeSet<usize>,
    /// What is shown with the folded files left out: the patch line of each line shown, the
    /// text and its kinds.
    shown: Option<Shown>,
    projection: Projection,
    pictures: pictures::Pictures,
    /// The changed words, once they are found, and the search for them.
    marks: Option<Marks>,
    marking: Option<Job<Marks>>,
    /// How many patches were shown in this place before. Text selected in one is not selected
    /// in the next, whose lines may be others.
    refreshes: usize,
    /// Whether unchanged lines away from a change are folded, and those shown again.
    collapse: bool,
    opened: Vec<std::ops::Range<usize>>,
    /// Orca's preview beside the diff, for a diff of the working tree in this folder: offered
    /// for the changed pages and Markdown it still has. The file asked for, as the patch names
    /// it.
    pub previews: Option<std::path::PathBuf>,
    pub previewed: Option<String>,
    /// Review comments on the lines of a pull request file, and the lines asked for.
    picker: Option<pick::Picker>,
    picked: Option<Lines>,
    /// The file's path was asked for.
    copied: bool,
    pub edits: edit::Edits,
    /// The line of the patch to go on with in the editor, or a header.
    editing: Option<usize>,
    rooms: Vec<rooms::Room>,
    /// The search of a tab with one file, whether that shows only a part of the diff, and the
    /// match gone to in this frame.
    search: find::Search,
    pub truncated: bool,
    gone: Option<find::Hit>,
    matches: find::Matches,
}

impl DiffView {
    pub fn new(text: String) -> Self {
        let lines = classify(&text);
        let projection = Projection::new(&text, &lines, false);
        Self {
            id: egui::Id::new(&text),
            lines,
            text,
            projection,
            pictures: Default::default(),
            marks: None,
            marking: None,
            refreshes: 0,
            collapse: false,
            opened: vec![],
            galley: None,
            split: false,
            file_tab: false,
            section: false,
            sides: None,
            reveal: None,
            place: None,
            kept: None,
            at: None,
            notes: false,
            comments: ranges::State::default(),
            files: vec![],
            folded: Default::default(),
            viewed: Default::default(),
            shown: None,
            previews: None,
            previewed: None,
            picker: None,
            picked: None,
            copied: false,
            edits: Default::default(),
            editing: None,
            rooms: vec![],
            search: Default::default(),
            truncated: false,
            gone: None,
            matches: Default::default(),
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
            self.comments.reset();
            self.invalidate_layout();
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
        let Some((target, context)) = self.projection.step(self.at, forward) else {
            return;
        };
        self.at = Some(target);
        // A change in a folded file opens it.
        if let Some(at) = self.at
            && let Some(header) = self.files.iter().rev().map(|f| f.0).find(|h| *h <= at)
        {
            self.fold(header, false);
        }
        // Two lines above stay in view: a change is read with what leads up to it.
        self.reveal = Some(context);
    }

    /// File tabs already have a literal path, including when Git had to
    /// quote it in the patch header.
    pub(crate) fn for_file(text: String, path: &str) -> Self {
        let mut view = Self::new(text);
        view.file_tab = true;
        view.name(path);
        if view.reveal(path)
            // Orca opens a file's diff at its first change.
            && let Some((_, context)) = view.projection.step(view.at, true)
        {
            view.reveal = Some(context);
        }
        view
    }

    /// Takes the whole patch as the one of `path`.
    fn name(&mut self, path: &str) {
        // Git can emit a deletion and an addition for a single type
        // change. The raw record already identified one path. Index only
        // the first header so folding covers every section and stepping
        // can still visit all hunks in the original patch.
        if let Some((header, ..)) = self.files.first() {
            let added = self.files.iter().map(|(_, _, added, _)| added).sum();
            let removed = self.files.iter().map(|(_, _, _, removed)| removed).sum();
            self.files = vec![(*header, path.to_owned(), added, removed)];
        }
    }

    pub(crate) fn waiting_for_patch(&mut self, ui: &mut Ui, active: bool) {
        // Its bar stays, with the keyboard.
        self.find(ui, active, false);
        self.comments.waiting(ui, active);
        // An expanded picture stays open over the read.
        self.pictures.enlarge(ui.ctx());
    }

    pub(crate) fn matches_patch(&self, text: &str) -> bool {
        self.text == text
    }

    pub(crate) fn file_viewed(&self) -> bool {
        self.files
            .first()
            .is_some_and(|(header, ..)| self.viewed.contains(header))
    }

    fn set_viewed(&mut self, header: usize, viewed: bool) {
        if viewed {
            self.viewed.insert(header);
        } else {
            self.viewed.remove(&header);
        }
        self.fold(header, viewed);
    }

    /// The same file controls remain available in two-column mode.
    pub(crate) fn file_controls(&mut self, ui: &mut Ui) {
        let Some(&(header, _, added, removed)) = self.files.first() else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            let mut viewed = self.viewed.contains(&header);
            if ui.checkbox(&mut viewed, "Viewed").changed() {
                self.set_viewed(header, viewed);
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
            let path = &self.files[0].1;
            if let Some((icon, label)) = header::preview(ui.ctx(), self.previews.as_deref(), path)
                && crate::controls::small_icon_button(ui, icon, label).clicked()
            {
                self.previewed = Some(self.files[0].1.clone());
            }
            let label = self.edits.label(&self.files[0].1);
            let pencil = ui.add_enabled_ui(self.edits.refused.is_none(), |ui| {
                crate::controls::small_icon_button(ui, crate::icons::Icon::Pencil, &label)
            });
            if pencil.inner.on_disabled_hover_text(&label).clicked() {
                self.editing = Some(header);
            }
            if self.edits.unsaved {
                ui.weak("Unsaved edits in the editor");
            }
            whitespace_button(ui);
            self.sync_whitespace(ui.ctx());
            for (forward, icon, title) in [
                (false, crate::icons::Icon::ArrowUp, "Previous change"),
                (true, crate::icons::Icon::ArrowDown, "Next change"),
            ] {
                if ui
                    .add_enabled_ui(self.projection.has_changes(), |ui| {
                        crate::controls::small_icon_button(ui, icon, title)
                    })
                    .inner
                    .clicked()
                {
                    self.step(forward);
                }
            }
        });
    }

    #[cfg(test)]
    pub fn show(&mut self, ui: &mut Ui) -> Option<Note> {
        self.show_active(ui, true)
    }

    /// Draws the diff. Reports a note the user wrote for one of its lines.
    pub(crate) fn show_active(&mut self, ui: &mut Ui, active: bool) -> Option<Note> {
        let p = theme::palette(ui.ctx());
        let width = ui.available_width();
        // A section is laid out, and its keys are read, before it is known where it stands.
        if !self.section {
            if !self.file_tab && !self.lines.is_empty() {
                ui.horizontal(whitespace_button);
            }
            self.sync_whitespace(ui.ctx());
            self.find(ui, active, true);
            if step_pressed(ui, active) {
                self.step(!ui.input(|i| i.modifiers.shift));
            }
            if edit::pressed(ui, active) {
                self.editing = self.files.first().map(|file| file.0);
            }
            self.prepare(ui, width);
            self.show_match(ui, width);
        }
        self.comments.edits = self.edits_lines();
        self.pictures.enlarge(ui.ctx());
        for room in &mut self.rooms {
            room.band = None;
        }
        if self.split {
            return if !self.file_tab || self.folded.is_empty() {
                self.show_sides(ui, p, active)
            } else {
                None
            };
        }
        let looked = self.looked_at(ui);
        let galley = self.inline(ui, p, width);
        let (marked, gutter) = (self.marked(), self.gutter());
        let view = self.shown.as_ref().expect("prepared");
        let Shown {
            raw: kept, kinds, ..
        } = view;
        let mut note = None;
        let mut action = None;
        let content = self.room(ui);
        let margin = if self.section { 0.0 } else { 8.0 };
        let mut asked = None;
        let row = row_height(ui);
        let area = egui::ScrollArea::new([true, !self.section]);
        let area = self.at_match(ui, area, galley.size().y);
        let scrolled = self
            .kept_place(area, looked, row)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(content));
                ui.add_space(margin);
                ui.horizontal_top(|ui| {
                    ui.add_space(gutter);
                    // Reserved before the text so the tints paint behind it.
                    let tints = ui.painter().add(Shape::Noop);
                    ui.skip_ahead_auto_ids(self.refreshes);
                    let response = ui.add(egui::Label::new(galley.clone()).selectable(true));
                    let origin = response.rect.min;
                    let clip = ui.clip_rect();
                    let mut surface = marked.then(|| ranges::Surface::new(clip, origin.x));
                    let mut shapes = Vec::new();
                    let mut index = 0;
                    let mut reveal = self.reveal.take();
                    let mut first_row = true;
                    let mut pictures = vec![];
                    let mut rooms = vec![];
                    // The characters of the line in the rows above, and the match gone to.
                    let (mut before, mut found) = (0, None);
                    for placed in &galley.rows {
                        let top = origin.y + placed.pos.y;
                        let bottom = top + placed.row.size.y;
                        // The patch's own line, past the folded files.
                        let line = kept.get(index).copied().unwrap_or(index);
                        let room = view.room(index);
                        if let Some(surface) = &mut surface {
                            let raw = kept.get(index).filter(|_| view.fold(index).is_none());
                            let raw = raw.filter(|_| room.is_none());
                            surface.row(raw.copied(), first_row, top, bottom);
                        }
                        if let Some(room) = room {
                            let band = Rect::from_x_y_ranges(clip.x_range(), top..=bottom);
                            rooms.push((room, band));
                            (index, first_row) = (index + 1, true);
                            continue;
                        }
                        if first_row
                            && let Some(fold) = view.fold(index)
                            && bottom >= clip.top()
                            && top <= clip.bottom()
                        {
                            let band = Rect::from_x_y_ranges(clip.x_range(), top..=bottom);
                            shapes.push(Shape::rect_filled(band, 0, p.hover(p.background)));
                            action = unchanged::draw(ui, band, fold)
                                .map(header::Action::Lines)
                                .or(action.take());
                        }
                        if first_row && self.pictures.height(kept.get(index)).is_some() {
                            let band = Rect::from_x_y_ranges(clip.x_range(), top..=bottom);
                            pictures.push((line, band));
                        }
                        // Orca's file header: fold and Viewed at its end.
                        if first_row
                            && !self.file_tab
                            && bottom >= clip.top()
                            && top <= clip.bottom()
                            && let Some(file) = header::at(&self.files, line)
                        {
                            let band = Rect::from_x_y_ranges(clip.x_range(), top..=bottom);
                            shapes.push(Shape::rect_filled(band, 0, p.hover(p.background)));
                            action = header::draw(
                                ui,
                                band,
                                file,
                                (self.folded.contains(&file.0), self.viewed.contains(&file.0)),
                                self.previews.as_deref(),
                                self.picker.is_some(),
                                self.edits,
                                false,
                            )
                            .or(action.take());
                        }
                        first_row = placed.row.ends_with_newline;
                        if reveal.is_some_and(|r| kept.get(index) == Some(&r)) {
                            reveal = None;
                            ui.scroll_to_rect(
                                Rect::from_x_y_ranges(clip.x_range(), top..=bottom),
                                Some(egui::Align::TOP),
                            );
                        }
                        if let Some(tint) = tint(kinds.get(index), &p)
                            && bottom >= clip.top()
                            && top <= clip.bottom()
                        {
                            shapes.push(Shape::rect_filled(
                                Rect::from_x_y_ranges(clip.x_range(), top..=bottom),
                                0,
                                tint,
                            ));
                        }
                        let own = kept.get(index).filter(|_| view.fold(index).is_none());
                        let own = (own.copied(), None);
                        let row = (placed, before);
                        let now = self.matches.paint(&mut shapes, row, origin, clip, own);
                        found = found.or(now);
                        before += placed.row.glyphs.len();
                        if placed.row.ends_with_newline {
                            (index, before) = (index + 1, 0);
                        }
                    }
                    ui.painter().set(tints, Shape::Vec(shapes));
                    self.matches.follow(ui, found);
                    for (line, band) in pictures {
                        self.pictures.show(ui, line, band, false);
                    }
                    for (room, band) in rooms {
                        self.rooms[room].band = Some(band);
                    }
                    if let (Some(picker), Some(surface)) = (&mut self.picker, &surface) {
                        let picked = picker.show(ui, surface, None, &self.lines);
                        self.picked = picked.or(self.picked);
                    }
                    if let Some(surface) = surface.filter(|_| self.notes) {
                        note = self.comments.interact(
                            ui,
                            surface,
                            active,
                            &self.text,
                            &self.lines,
                            &self.files,
                        );
                    }
                    ui.add_space(12.0);
                });
                ui.add_space(margin);
                if self.section {
                    asked = ui.ctx().viewport(|viewport| {
                        let pass = &viewport.this_pass;
                        Some((pass.scroll_target[1].clone(), pass.scroll_delta.0.y))
                    });
                }
            });
        if let Some((target, delta)) = asked {
            // That area took what is for the one around the sections, so it is asked again.
            ui.scroll_with_delta(egui::vec2(0.0, delta));
            if let Some(target) = target {
                let rect = Rect::from_x_y_ranges(content.x_range(), target.range);
                ui.scroll_to_rect_animation(rect, target.align, target.animation);
            }
        }
        self.place = Some((row, scrolled.state.offset.y));
        self.apply(action);
        note
    }

    /// The line at the top, and how far it is scrolled past, if the rows are about to have
    /// another height. The page around the sections keeps its own place.
    fn looked_at(&mut self, ui: &Ui) -> Option<(usize, f32)> {
        if let Some(kept) = self.kept.take() {
            return Some(kept);
        }
        let (_, offset) = (self.place).filter(|at| !self.section && at.0 != row_height(ui))?;
        let (line, top) = self.line_at(offset - 8.0)?;
        Some((line, offset - top))
    }

    /// Keeps that line at the top.
    fn kept_place(
        &self,
        area: egui::ScrollArea,
        looked: Option<(usize, f32)>,
        row: f32,
    ) -> egui::ScrollArea {
        match looked.and_then(|(line, below)| Some(self.place(line)? + below.min(8.0 + row))) {
            Some(offset) => area.vertical_scroll_offset(offset),
            None => area,
        }
    }

    /// Settles what is shown, before it is laid out `width` wide.
    fn prepare(&mut self, ui: &Ui, width: f32) {
        self.sync_whitespace(ui.ctx());
        self.sync_marks(ui.ctx());
        self.sync_unchanged(ui.ctx());
        if self.shown.is_none() {
            let cards: Vec<_> = self.rooms.iter().map(|room| room.line).collect();
            let mut shown = self.projection.visible(
                &self.text,
                &self.lines,
                &self.files,
                &self.folded,
                self.collapse.then_some(&self.opened),
                &cards,
            );
            if self.section && shown.text.ends_with('\n') {
                // The next section follows at once.
                shown.text.pop();
            }
            self.shown = Some(shown);
        }
        self.fit_pictures(width);
    }

    /// What the text may be drawn over. A section can reach past the view, never over the tree.
    fn room(&self, ui: &Ui) -> Rect {
        if self.section {
            ui.clip_rect()
        } else {
            ui.available_rect_before_wrap()
        }
    }

    fn marked(&self) -> bool {
        self.notes || self.picker.is_some()
    }

    fn gutter(&self) -> f32 {
        let pencils = if self.notes && self.edits.on_disk {
            ranges::PENCIL
        } else {
            0.0
        };
        pencils + if self.marked() { ranges::GUTTER } else { 12.0 }
    }

    fn inline(&mut self, ui: &Ui, p: Palette, width: f32) -> Arc<Galley> {
        // Measured here: inside an area that scrolls sideways there is no edge to wrap at.
        let width = if wraps(ui.ctx()) {
            (width - self.gutter() - 12.0).max(80.0)
        } else {
            f32::INFINITY
        };
        let view = self.shown.as_ref().expect("prepared");
        let Shown {
            raw: kept,
            text: shown,
            kinds,
            ..
        } = view;
        let marks = |at: usize| marks_of(&self.marks, kept.get(at));
        laid(&mut self.galley, ui, p, shown, kinds, width, marks, |at| {
            rooms::space(view, &self.rooms, &self.pictures, at)
        })
    }

    /// The old side and the new side, as many rows high.
    fn columns(&mut self, ui: &Ui, p: Palette) -> [Arc<Galley>; 2] {
        let view = self.shown.as_ref().expect("prepared");
        let Shown {
            raw: kept,
            text: shown,
            kinds,
            originals,
            ..
        } = view;
        let section = self.section;
        let (sides, left, right) = self.sides.get_or_insert_with(|| {
            let mut sides = sides(shown, kinds, originals);
            if section {
                sides.left.pop();
                sides.right.pop();
            }
            (sides, None, None)
        });
        let marks = |lines: &[Option<usize>], row: usize| {
            let at = lines.get(row).copied().flatten();
            marks_of(&self.marks, at.and_then(|at| kept.get(at)))
        };
        // A picture's line stands on both sides, and so does room for something else.
        let picture = |row: usize| {
            let at = sides.modified.get(row).copied().flatten()?;
            rooms::space(view, &self.rooms, &self.pictures, at)
        };
        [
            laid(
                left,
                ui,
                p,
                &sides.left,
                &sides.left_kinds,
                f32::INFINITY,
                |row| marks(&sides.removed, row),
                picture,
            ),
            laid(
                right,
                ui,
                p,
                &sides.right,
                &sides.right_kinds,
                f32::INFINITY,
                |row| marks(&sides.modified, row),
                picture,
            ),
        ]
    }

    /// Draws the old side and the new side in two columns that scroll down together. A
    /// line longer than its column is reached by scrolling that column sideways.
    fn show_sides(&mut self, ui: &mut Ui, p: Palette, active: bool) -> Option<Note> {
        let looked = self.looked_at(ui);
        let columns = self.columns(ui, p);
        let old = if self.picker.is_some() {
            ranges::GUTTER
        } else {
            12.0
        };
        let gutters = [old, self.gutter()];
        let view = self.shown.as_ref().expect("prepared");
        let Shown {
            raw: kept, folds, ..
        } = view;
        let sides = &self.sides.as_ref().expect("laid out").0;
        // Reveal targets are patch line numbers. Translate through the folds
        // and then through the alignment of old and new lines.
        // Whitespace alignment can reorder old-side rows within one file,
        // never across a file boundary. Seek an exact row for an F7 target.
        let reveal = self.reveal.take().and_then(|raw| {
            let index = kept.iter().position(|at| *at == raw)?;
            sides.rows.get(index).copied()
        });
        let row = |header| {
            let index = kept.partition_point(|at| *at < header);
            sides.rows.get(index).copied()
        };
        let headers = self
            .files
            .iter()
            .filter(|_| !self.file_tab)
            .filter_map(|file| Some((file, row(file.0)?)));
        let first = columns[0].clone();
        let mut origin_y = 0.0;
        let mut modified = None;
        let mut note = None;
        let mut action = None;
        // The parent clip still includes the tree panel. A file header
        // must never intercept a click on a tree row at the same height.
        let content = self.room(ui);
        let margin = if self.section { 0.0 } else { 8.0 };
        let line = row_height(ui);
        let vertical = egui::ScrollArea::vertical().auto_shrink([false, false]);
        let high = columns[0].size().y.max(columns[1].size().y);
        let vertical = self.at_match(ui, vertical, high);
        let mut vertical = self.kept_place(vertical, looked, line);
        // Move the shared viewport directly. Neither horizontal scroll area
        // should consume a tree or F7 request before the other column is drawn.
        if let Some(target) = reveal.and_then(|row| first.rows.get(row)) {
            // Past the end it would show for one frame and then jump back.
            let height = columns[0].size().y.max(columns[1].size().y);
            let content = 8.0 + height + ui.spacing().item_spacing.y + 8.0;
            let end = (content - ui.available_height()).max(0.0);
            vertical = vertical.vertical_scroll_offset(target.pos.y.min(end));
        }
        let section = self.section;
        let body = |ui: &mut Ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(content));
            ui.add_space(margin);
            let width = (ui.available_width() / 2.0).floor();
            // The areas of the columns take what a file above asked of the page.
            let asked = section.then(|| ui.ctx().viewport(|v| v.this_pass.scroll_delta.0.y));
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (side, galley) in columns.into_iter().enumerate() {
                    let kinds = [&sides.left_kinds, &sides.right_kinds][side];
                    let size = egui::vec2(width, galley.size().y);
                    ui.allocate_ui_with_layout(
                        size,
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_min_size(size);
                            let column = Rect::from_min_size(ui.max_rect().min, size);
                            egui::ScrollArea::horizontal()
                                .id_salt(("side", side))
                                .auto_shrink([false, true])
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                )
                                .show(ui, |ui| {
                                    let clip = ui.clip_rect();
                                    let tints = ui.painter().add(Shape::Noop);
                                    ui.horizontal_top(|ui| {
                                        let marked =
                                            self.picker.is_some() || side == 1 && self.notes;
                                        ui.add_space(gutters[side]);
                                        let label = egui::Label::new(galley.clone());
                                        ui.skip_ahead_auto_ids(self.refreshes);
                                        let origin = ui.add(label.selectable(true)).rect.min;
                                        if side == 0 {
                                            origin_y = origin.y;
                                        }
                                        let mut surface = marked.then(|| {
                                            // Its height is the page's, whose edges scroll.
                                            let width =
                                                clip.x_range().intersection(column.x_range());
                                            let clip = Rect::from_x_y_ranges(width, clip.y_range());
                                            ranges::Surface::new(clip, origin.x)
                                        });
                                        let lines = [&sides.removed, &sides.modified][side];
                                        let mut shapes = Vec::new();
                                        let mut found = None;
                                        for (row, placed) in galley.rows.iter().enumerate() {
                                            let top = origin.y + placed.pos.y;
                                            let span = top..=top + placed.row.size.y;
                                            if let Some(surface) = &mut surface {
                                                let raw = lines
                                                    .get(row)
                                                    .copied()
                                                    .flatten()
                                                    .filter(|at| view.fold(*at).is_none())
                                                    .filter(|at| view.room(*at).is_none())
                                                    .and_then(|at| kept.get(at).copied());
                                                surface.row(raw, true, top, *span.end());
                                            }
                                            let band = Rect::from_x_y_ranges(clip.x_range(), span);
                                            if let Some(tint) = tint(kinds.get(row), &p)
                                                && band.intersects(clip)
                                            {
                                                shapes.push(Shape::rect_filled(band, 0, tint));
                                            }
                                            // An unchanged line is one of both sides.
                                            let mut own = [lines, &sides.modified].into_iter();
                                            let own = own
                                                .find_map(|lines| lines.get(row).copied()?)
                                                .filter(|at| view.fold(*at).is_none())
                                                .filter(|at| view.room(*at).is_none())
                                                .and_then(|at| kept.get(at).copied());
                                            let now = self.matches.paint(
                                                &mut shapes,
                                                (placed, 0),
                                                origin,
                                                clip,
                                                (own, Some(side)),
                                            );
                                            found = found.or(now);
                                        }
                                        ui.painter().set(tints, Shape::Vec(shapes));
                                        self.matches.follow(ui, found);
                                        if let (Some(picker), Some(surface)) =
                                            (&mut self.picker, &surface)
                                        {
                                            let old = Some(side == 0);
                                            let picked = picker.show(ui, surface, old, &self.lines);
                                            self.picked = picked.or(self.picked);
                                        }
                                        if side == 1 {
                                            modified = surface;
                                        }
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
            ui.scroll_with_delta(egui::vec2(0.0, asked.unwrap_or(0.0)));
            let clip = ui.clip_rect();
            let band_for = |row: usize| {
                let placed = first.rows.get(row)?;
                let top = origin_y + placed.pos.y;
                Some(Rect::from_x_y_ranges(
                    clip.x_range(),
                    top..=top + placed.row.size.y,
                ))
            };
            for (file, row) in headers {
                let Some(band) = band_for(row) else { continue };
                if band.intersects(clip) {
                    action = header::draw(
                        ui,
                        band,
                        file,
                        (self.folded.contains(&file.0), self.viewed.contains(&file.0)),
                        self.previews.as_deref(),
                        self.picker.is_some(),
                        self.edits,
                        true,
                    )
                    .or(action.take());
                }
            }
            let mut pictures = vec![];
            for &line in self.pictures.lines() {
                let index = kept.partition_point(|at| *at < line);
                if kept.get(index) == Some(&line)
                    && let Some(band) = sides.rows.get(index).and_then(|row| band_for(*row))
                {
                    pictures.push((line, band));
                }
            }
            for (line, band) in pictures {
                self.pictures.show(ui, line, band, true);
            }
            for &(at, room) in &view.rooms {
                self.rooms[room].band = sides.rows.get(at).and_then(|row| band_for(*row));
            }
            for fold in folds {
                if let Some(band) = sides.rows.get(fold.at).and_then(|row| band_for(*row))
                    && band.intersects(clip)
                {
                    action = unchanged::draw(ui, band, fold)
                        .map(header::Action::Lines)
                        .or(action.take());
                }
            }
            if let Some(surface) = modified.filter(|_| self.notes) {
                note = self.comments.interact(
                    ui,
                    surface,
                    active,
                    &self.text,
                    &self.lines,
                    &self.files,
                );
            }
            ui.add_space(margin);
        };
        if section {
            body(ui);
        } else {
            let scrolled = vertical.show(ui, body);
            self.place = Some((line, scrolled.state.offset.y));
        }
        self.apply(action);
        note
    }
}

/// Whether the pointer may be dragging over a patch, up to the frame that takes its release.
/// What waits for the end is drawn in the frame after it.
pub(crate) fn pointer_held(ctx: &egui::Context) -> bool {
    let (down, released) = ctx.input(|i| (i.pointer.any_down(), i.pointer.any_released()));
    if released {
        ctx.request_repaint();
    }
    down || released
}

/// `editor.nextChange` or its reverse, read where a diff is in view and only while nothing else
/// but the diff's own search has the keyboard: a program in a terminal beside the diff has its
/// own use for the key.
fn step_pressed(ui: &Ui, active: bool) -> bool {
    let free = |id| id == find::field(ui);
    active
        && ui.memory(|memory| memory.focused().is_none_or(free))
        && ui.input(|i| i.key_pressed(egui::Key::F7))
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
        let kept = view
            .projection
            .visible(patch, &view.lines, &view.files, &view.folded, None, &[])
            .raw;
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
        let Shown {
            raw: kept,
            text: shown,
            ..
        } = Projection::new(patch, &lines, false).visible(
            patch,
            &lines,
            &files,
            &folded,
            None,
            &[],
        );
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
        let columns = sides(&view.text, &view.lines, &Default::default());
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

#[cfg(test)]
mod fold_tests;

#[cfg(test)]
mod range_tests;

#[cfg(test)]
mod mark_tests;
