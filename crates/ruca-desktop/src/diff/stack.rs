//! The changed files of a comparison under each other, as one page. Every file is a view of its
//! own, read when it comes near.
use super::{
    Card, DiffView, File, Lines, Note,
    edit::{self, Edit},
    find::{Search, Spot},
    pointer_held, preferences, ranges, step_pressed,
    tree::Tree,
};
use crate::{chat::hidden, controls, find::drawn::InCard, job::Job, theme, toast};
use eframe::egui::{
    self, Align, Context, Id, Layout, Rect, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType,
    scroll_area::{ScrollArea, State},
    text_selection::LabelSelectionState,
    vec2,
};
use ruca_workspace::{
    Changes,
    comparison::{
        numstat,
        whole::{self, Kind, List, Whole},
    },
};
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap, HashSet},
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

mod find;

/// Files read at the same time.
const READS: usize = 4;
/// The most text kept. Past it the files farthest from the view are read again later.
const TEXT: usize = 8 * 1024 * 1024;
/// As in Orca, more changed lines than this are shown on request.
const LARGE: u64 = 10_000;
/// An untracked file's patch ends here.
const LARGE_FILE: u64 = 256 * 1024;
/// The room of what is said below a header.
const FOOT: f32 = 36.0;
/// The widest that something between the lines is.
const CARD: f32 = 860.0;

/// What the page around adds to the files.
pub(crate) trait Around {
    /// Draws one of the cards given to [`Stack::set_cards`], with whether it is at its own line
    /// and what is searched in it.
    fn card(&mut self, ui: &mut Ui, key: u64, placed: bool, find: Option<&mut InCard>);
    fn above_tree(&mut self, ui: &mut Ui);
}

impl Around for () {
    fn card(&mut self, _: &mut Ui, _: u64, _: bool, _: Option<&mut InCard>) {}
    fn above_tree(&mut self, _: &mut Ui) {}
}

enum Patch {
    Unread,
    Read { truncated: bool },
    Failed(String),
}

struct Read {
    view: Box<DiffView>,
    truncated: bool,
}

/// Why a file is not read as soon as it comes near.
#[derive(Clone, Copy)]
struct Bar {
    text: &'static str,
    /// Whether it is read on request.
    opens: bool,
}

impl Bar {
    fn new(whole: &Whole, file: &whole::File) -> Option<Self> {
        let lines = file
            .lines
            .map_or(0, |(added, removed)| u64::from(added) + u64::from(removed));
        let picture = || crate::workbench::is_picture(Path::new(&file.path));
        let (text, opens) = match file.kind {
            _ if matches!(whole, Whole::Pull(_)) && file.patch.is_none() && !picture() => {
                if lines > 0 {
                    (
                        "GitHub leaves out this diff because the file or the pull request is large.",
                        true,
                    )
                } else if file.record.starts_with("renamed ") {
                    (
                        "This file was renamed. GitHub lists no changed lines in it.",
                        false,
                    )
                } else {
                    (
                        "GitHub lists no changed lines: the file is binary or empty, or only its mode changed.",
                        false,
                    )
                }
            }
            Kind::Repository => (
                "This folder is a repository of its own. Open it as a workspace to see its changes.",
                false,
            ),
            Kind::Conflict if *whole == Whole::Staged => (
                "This file has conflicts. See them in the unstaged changes.",
                false,
            ),
            _ if numstat::is_generated(&file.path) => {
                ("Generated files are not shown by default.", true)
            }
            _ if lines > LARGE => ("Large diffs are not shown by default.", true),
            Kind::Untracked if file.size.is_some_and(|size| size > LARGE_FILE) && !picture() => {
                ("Large files are not shown by default.", true)
            }
            _ => return None,
        };
        Some(Self { text, opens })
    }
}

struct Section {
    file: whole::File,
    bar: Option<Bar>,
    patch: Patch,
    /// Only the file's header until its patch is read.
    view: Option<Box<DiffView>>,
    /// The file changed after the last read began. Its old lines stay until the new are here.
    stale: bool,
    /// None while it can only be guessed.
    height: Option<f32>,
    /// The part of it that the view takes.
    body: f32,
    /// The frame it was last laid out in.
    fitted: Option<u64>,
    /// The text that was let go, to know it again.
    left: Option<Id>,
    /// What stands between its lines.
    cards: Vec<Card>,
}

impl Section {
    fn new(whole: &Whole, file: whole::File) -> Self {
        Self {
            bar: Bar::new(whole, &file),
            file,
            patch: Patch::Unread,
            view: None,
            stale: false,
            height: None,
            body: 0.0,
            fitted: None,
            left: None,
            cards: vec![],
        }
    }

    fn read(&self) -> bool {
        matches!(self.patch, Patch::Read { .. })
    }

    /// Whether its patch becomes another one whenever the file does. Git names the object of a
    /// tracked file there, but not of the others.
    fn tells(&self) -> bool {
        let whole = |view: &DiffView| view.text.contains("\n@@") && !view.text.contains('\u{fffd}');
        self.read()
            && match self.file.kind {
                Kind::Conflict => false,
                Kind::Untracked => self.view.as_deref().is_some_and(whole),
                _ => true,
            }
    }

    /// Whether it is going to be read once it comes near.
    fn waits(&self) -> bool {
        matches!(self.patch, Patch::Unread) && self.bar.is_none()
    }
}

#[derive(Clone, Copy)]
enum Place {
    /// How far the section's start is above the view, or below it if negative.
    Distance(f64),
    Line(usize),
    /// So far below the start of a line, or that distance while the line is not shown.
    Below(usize, f64, f64),
    /// Wherever this match is seen best.
    Found(Spot),
}

/// The top of the view, by what is there.
#[derive(Clone, Copy)]
struct Goal {
    section: usize,
    place: Place,
}

/// The same for a page that is left, to come back to it: the file, and how many rows below.
#[derive(Clone)]
struct Left(String, f64);

/// A step on its way to the next change, which may be in a file that is not read yet.
#[derive(Clone, Copy)]
struct Seek {
    section: usize,
    forward: bool,
    left: usize,
}

/// What is said below a header: the text, a button's label and whether it is an error.
type Foot<'a> = (&'a str, Option<&'static str>, bool);

pub(crate) struct Stack {
    worktree: PathBuf,
    whole: Whole,
    truncated: bool,
    sections: Vec<Section>,
    /// The same files for the tree, by their place here in the place of a header's line.
    files: Vec<File>,
    folded: BTreeSet<usize>,
    viewed: BTreeSet<usize>,
    tree: Tree,
    /// Where the last step went, by section and line, or the file last gone to.
    at: Option<(usize, usize)>,
    seek: Option<Seek>,
    goal: Option<Goal>,
    /// Where each section starts, and the end of the last, as they were drawn. These numbers
    /// grow too large for the scroll area's own.
    tops: Vec<f64>,
    offset: f64,
    /// The scroll area's number for the offset, which the wheel and the bar change.
    seen: Option<f32>,
    row: f32,
    reads: Arc<()>,
    reading: Vec<(usize, Job<Read>)>,
    pictures: Arc<()>,
    /// A note with text whose file is not on this page, or not read yet.
    stray: Option<Box<DiffView>>,
    /// The sections with the two ends of the selected text.
    selected: Option<(usize, usize)>,
    /// The section and card with what has the keyboard, and that itself.
    typing: Option<(usize, u64, Id)>,
    pub split: bool,
    pub notes: bool,
    pub previews: Option<PathBuf>,
    pub previewed: Option<String>,
    /// The files with unsaved edits in the editor.
    pub unsaved: HashSet<String>,
    /// The line to go on with there.
    pub edit: Option<Edit>,
    /// The file and lines of the review comment that is being written.
    pub chosen: Option<(String, Lines)>,
    /// Those that one was asked for.
    pub picked: Option<(String, Lines)>,
    search: Search,
    /// How many files of the comparison are not in the list, or not yet.
    pub unlisted: usize,
}

/// The name of a file as this page tells it. In a pull request it is a stranger's: what does
/// not show is written out.
fn named<'a>(whole: &Whole, path: &'a str) -> Cow<'a, str> {
    match whole {
        Whole::Pull(_) => hidden::reveal(path)
            .replace(char::is_control, "\u{fffd}")
            .into(),
        _ => path.into(),
    }
}

/// The header alone. A name's line breaks would be lines of the patch.
fn heading(whole: &Whole, file: &whole::File) -> String {
    let clean = |path: &str| named(whole, path).replace(char::is_control, "\u{fffd}");
    let path = clean(&file.path);
    if file.kind == Kind::Conflict {
        return format!("diff --cc {path}\n");
    }
    let old = file.old_path.as_deref().map_or(path.clone(), clean);
    format!("diff --git a/{old} b/{path}\n")
}

fn view_of(whole: &Whole, file: &whole::File, text: String) -> DiffView {
    let name = named(whole, &file.path);
    let mut view = DiffView::section(text, &name);
    if matches!(whole, Whole::Pull(_)) {
        view.commentable(&name);
        view.edits.refused = Some(edit::PULL);
    } else {
        view.editable(&whole.source(file));
    }
    view
}

/// GitHub's patch below what Git says before it, with what does not show written out.
fn pull_text(whole: &Whole, file: &whole::File, patch: &str) -> String {
    let mut text = heading(whole, file);
    let old = named(whole, file.old_path.as_deref().unwrap_or(&file.path));
    let path = named(whole, &file.path);
    text += &match file.record.split(' ').next().unwrap_or_default() {
        "added" => "new file\n".to_owned(),
        "removed" => "deleted file\n".to_owned(),
        "renamed" => format!("rename from {old}\nrename to {path}\n"),
        "copied" => format!("copy from {old}\ncopy to {path}\n"),
        _ => String::new(),
    };
    for line in patch.split_inclusive('\n') {
        // A line ending is a change of its own, which the diff shows.
        let end = ["\r\n", "\n"].into_iter().find(|end| line.ends_with(end));
        let end = end.unwrap_or_default();
        text += &hidden::reveal(&line[..line.len() - end.len()]);
        text += end;
    }
    text
}

/// Whether a picture is shown in the place of lines.
fn pictured(file: &whole::File) -> bool {
    file.patch.is_none() && crate::workbench::is_picture(Path::new(&file.path))
}

/// Reads the patch of a file as it is shown.
fn patch_of(worktree: &Path, whole: &Whole, file: &whole::File) -> io::Result<Changes> {
    let mut patch = match whole {
        Whole::Pull(_) if pictured(file) => Changes {
            text: "Binary files differ\n".to_owned(),
            truncated: false,
        },
        _ => whole.read(worktree, file)?,
    };
    if matches!(whole, Whole::Pull(_)) {
        patch.text = pull_text(whole, file, &patch.text);
    } else if patch.text.is_empty() {
        patch.text = heading(whole, file);
    }
    Ok(patch)
}

impl Stack {
    pub fn new(worktree: &Path, list: List) -> Self {
        let mut stack = Self {
            worktree: worktree.to_owned(),
            whole: list.whole.clone(),
            truncated: false,
            sections: vec![],
            files: vec![],
            folded: Default::default(),
            viewed: Default::default(),
            tree: Tree::default(),
            at: None,
            seek: None,
            goal: None,
            tops: vec![],
            offset: 0.0,
            seen: None,
            row: 0.0,
            reads: Default::default(),
            reading: vec![],
            pictures: Default::default(),
            stray: None,
            selected: None,
            typing: None,
            split: false,
            notes: false,
            previews: None,
            previewed: None,
            unsaved: Default::default(),
            edit: None,
            chosen: None,
            picked: None,
            search: Search::default(),
            unlisted: 0,
        };
        stack.refresh(list);
        stack
    }

    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    /// Goes on with the note and the search of the page before, and counts the reads it still has
    /// running. Of a pull request the closed folders stay closed too.
    pub fn follow(&mut self, mut old: Self) {
        self.reads = old.reads.clone();
        self.search = std::mem::take(&mut old.search).again();
        if matches!(self.whole, Whole::Pull(_)) {
            self.tree.closed = std::mem::take(&mut old.tree.closed);
        }
        self.stray = old.leave();
    }

    /// The note being written, once it has text, when the page goes.
    pub fn leave(self) -> Option<Box<DiffView>> {
        let views = self.sections.into_iter().filter_map(|section| section.view);
        self.stray
            .into_iter()
            .chain(views)
            .find(|view| view.noting())
    }

    pub fn carry_note(&mut self, note: Option<DiffView>) {
        self.stray = note.map(Box::new);
    }

    pub fn unfinished(&self) -> Option<Note> {
        let views = self.sections.iter().filter_map(|s| s.view.as_ref());
        self.stray
            .iter()
            .chain(views)
            .find_map(|view| view.unfinished())
    }

    /// Reads everything again as it comes near, whether or not it seems to have changed.
    pub fn outdate(&mut self) {
        self.search.outdate();
        for section in &mut self.sections {
            section.stale = true;
        }
    }

    /// Takes a newer list of the same comparison. What did not change stays as it is, and what
    /// the user looks at stays in its place.
    pub fn refresh(&mut self, list: List) {
        let looked = self.looked_at();
        let mut before: HashMap<_, _> = std::mem::take(&mut self.sections)
            .into_iter()
            .enumerate()
            .map(|(i, section)| ((section.file.path.clone(), section.file.kind), (i, section)))
            .collect();
        let mut moved = vec![None; before.len()];
        let mut changed = BTreeSet::new();
        (self.whole, self.truncated) = (list.whole, list.truncated);
        for file in list.files {
            let old = before.remove(&(file.path.clone(), file.kind));
            let section = match old {
                None => Section::new(&self.whole, file),
                Some((was, mut old)) => {
                    moved[was] = Some(self.sections.len());
                    let same = old.file == file;
                    if !same {
                        changed.insert(was);
                    }
                    if same && !matches!(old.patch, Patch::Failed(_)) {
                        // Its folder does not tell when something changes inside.
                        old.stale |= old.file.kind == Kind::Submodule;
                        old
                    } else if old.read() {
                        // Lines that are shown already are not taken away again.
                        let stale = true;
                        Section { file, stale, ..old }
                    } else {
                        let view = old.view.filter(|view| view.noting());
                        let section = Section::new(&self.whole, file);
                        Section { view, ..section }
                    }
                }
            };
            self.sections.push(section);
        }
        for (_, section) in before.into_values() {
            if let Some(view) = section.view.filter(|view| view.noting()) {
                self.stray = Some(view);
            }
        }
        let to = |i: &usize| moved.get(*i).copied().flatten();
        let module = |i: usize| self.sections[i].file.kind == Kind::Submodule;
        let same = |i: &usize| !changed.contains(i) && !to(i).is_some_and(module);
        self.search.moved(to, same);
        let keep = |marks: &BTreeSet<usize>| marks.iter().filter_map(to).collect();
        (self.folded, self.viewed) = (keep(&self.folded), keep(&self.viewed));
        for i in changed.iter().filter_map(to) {
            // Marked, and nothing can tell whether what was marked is still the same.
            if self.viewed.contains(&i) && !self.sections[i].tells() {
                self.viewed.remove(&i);
                self.fold(i, false);
                if let Some(view) = &mut self.sections[i].view {
                    view.viewed.clear();
                }
            }
        }
        let reading = std::mem::take(&mut self.reading).into_iter();
        self.reading = reading
            .filter(|(i, _)| !changed.contains(i))
            .filter_map(|(i, job)| Some((to(&i)?, job)))
            .collect();
        self.at = self.at.and_then(|(i, line)| Some((to(&i)?, line)));
        self.seek = self.seek.and_then(|seek| {
            let section = to(&seek.section)?;
            Some(Seek { section, ..seek })
        });
        self.selected = (self.selected).and_then(|(from, end)| Some((to(&from)?, to(&end)?)));
        self.typing = (self.typing).and_then(|(i, card, id)| Some((to(&i)?, card, id)));
        self.goal = looked.and_then(|goal| {
            // Without its file the page stays at the next one that is left.
            let next = (goal.section..moved.len()).find(|i| moved[*i].is_some());
            let next = next.or_else(|| (0..goal.section).rev().find(|i| moved[*i].is_some()))?;
            Some(Goal {
                section: moved[next]?,
                place: if next == goal.section {
                    goal.place
                } else {
                    Place::Distance(0.0)
                },
            })
        });
        self.tops.clear();
        self.files = (self.sections.iter().enumerate())
            .map(|(i, section)| {
                let read = section.view.as_ref().filter(|_| section.read());
                let read = read.and_then(|view| view.files.first());
                let (added, removed) = match (section.file.lines, read) {
                    (Some(lines), _) => lines,
                    (None, Some(file)) => (file.2, file.3),
                    (None, None) => (0, 0),
                };
                let name = named(&self.whole, &section.file.path);
                (i, name.into_owned(), added, removed)
            })
            .collect();
        self.tree.reset();
    }

    /// Goes to a file as a click in the tree does.
    pub fn reveal(&mut self, path: &str) -> bool {
        let find = |old| {
            (self.sections.iter()).position(|Section { file, .. }| match old {
                false => file.path == path,
                true => file.old_path.as_deref() == Some(path),
            })
        };
        let found = find(false).or_else(|| find(true));
        if let Some(i) = found {
            self.go(i, 0, 0);
        }
        found.is_some()
    }

    /// The file at the top of the view, unless that is the page's start.
    pub fn top(&self) -> Option<&str> {
        let goal = self.looked_at()?;
        Some(&self.sections[goal.section].file.path)
    }

    /// The files marked as viewed, by their place in the list.
    pub fn viewed(&self) -> &BTreeSet<usize> {
        &self.viewed
    }

    /// Tells which of the files that joined the list after `from` others were viewed. Those
    /// start folded, and so do all if the others are.
    pub fn joined(&mut self, from: usize, viewed: impl Fn(&str) -> bool) {
        let folded = self.folded.len() == from && self.viewed.len() < from;
        for i in from..self.sections.len() {
            let viewed = viewed(&self.sections[i].file.path);
            if viewed {
                self.viewed.insert(i);
            }
            if viewed || folded {
                self.fold(i, true);
            }
        }
    }

    /// Lists only these files in the tree, by their place, or all of them.
    pub fn list_only(&mut self, files: Option<BTreeSet<usize>>) {
        self.tree.list_only(files);
    }

    pub fn reread_pictures(&mut self) {
        for section in &mut self.sections {
            if let Some(view) = &mut section.view {
                view.reread_pictures();
            }
        }
    }

    /// Takes what is to stand between the lines, by the path of its file. What stays the same
    /// keeps its height. Leaves the ones whose file is not here.
    pub fn set_cards(&mut self, cards: &mut HashMap<String, Vec<Card>>) {
        let folded = &self.folded;
        let own = (self.sections.iter())
            .map(|section| cards.remove(&section.file.path).unwrap_or_default());
        let own: Vec<_> = own.collect();
        for ((i, section), mut now) in self.sections.iter_mut().enumerate().zip(own) {
            // Something said before the file got its name. Its line is not one of this file, as
            // another one can have the name now.
            if let Some(old) = &section.file.old_path {
                let before = cards.remove(old).unwrap_or_default().into_iter();
                now.extend(before.map(|card| Card {
                    under: None,
                    ..card
                }));
            }
            let asked = |card: &Card| (card.key, card.under, card.said.clone());
            if !(section.cards.iter().map(asked)).eq(now.iter().map(asked)) {
                self.search.cards_changed(i);
            }
            let known: HashMap<_, _> = section.cards.iter().map(|c| (c.key, c.drawn)).collect();
            for card in &mut now {
                card.drawn = known.get(&card.key).copied().flatten();
            }
            // One in view gets its new height from its layout, which keeps the lines in place.
            if section.fitted.is_none() && !folded.contains(&i) {
                let sum = |cards: &[Card]| cards.iter().map(Card::height).sum::<f32>();
                let more = sum(&now) - sum(&section.cards);
                section.height = section.height.map(|height| height + more);
            }
            section.cards = now;
        }
    }

    /// The place at the top of the view, unless that is the page's start: what is new there
    /// should show.
    fn looked_at(&self) -> Option<Goal> {
        let laid = self.tops.len() == self.sections.len() + 1;
        let away = laid && self.offset >= 1.0;
        self.goal.or_else(|| away.then(|| self.anchor(0.0)))
    }

    fn go(&mut self, section: usize, line: usize, top: usize) {
        self.fold(section, false);
        self.seek = None;
        self.at = Some((section, line));
        self.goal = Some(Goal {
            section,
            place: Place::Line(top),
        });
    }

    fn fold(&mut self, i: usize, folded: bool) {
        let changed = if folded {
            self.folded.insert(i)
        } else {
            self.folded.remove(&i)
        };
        if changed {
            let section = &mut self.sections[i];
            section.height = None;
            if let Some(view) = &mut section.view {
                view.fold(0, folded);
            }
        }
    }

    fn fold_all(&mut self, folded: bool) {
        if self.tops.len() == self.sections.len() + 1 && self.goal.is_none() {
            let section = self.section_at(self.offset);
            let distance = (self.offset - self.tops[section]).min(f64::from(self.row));
            self.goal = Some(Goal {
                section,
                place: Place::Distance(if folded { 0.0 } else { distance }),
            });
        }
        for i in 0..self.sections.len() {
            self.fold(i, folded);
        }
    }

    /// `editor.nextChange` or its reverse, from file to file. Past either end it starts over.
    fn step(&mut self, ctx: &Context, forward: bool) {
        let count = self.sections.len();
        let mut section = if forward { 0 } else { count - 1 };
        if let Some((i, line)) = self.at {
            let waits = self.sections[i].waits();
            if let Some(view) = self.sections[i].view.as_mut() {
                view.sync_whitespace(ctx);
                if let Some((line, top)) = view.projection.next(Some(line), forward) {
                    return self.go(i, line, top);
                }
            }
            section = if forward && waits {
                i
            } else {
                self.beside(i, forward)
            };
        }
        self.seek = Some(Seek {
            section,
            forward,
            left: count,
        });
    }

    fn beside(&self, i: usize, forward: bool) -> usize {
        let count = self.sections.len();
        (if forward { i + 1 } else { i + count - 1 }) % count
    }

    /// Takes a step further, up to a file that has to be read first.
    fn advance(&mut self, ctx: &Context) {
        while let Some(seek) = self.seek {
            let i = seek.section;
            let section = &mut self.sections[i];
            let countless = match section.file.lines {
                Some(lines) => lines == (0, 0) && section.file.kind != Kind::Submodule,
                None => section.file.kind != Kind::Untracked,
            };
            let waits = section.waits();
            match (&section.patch, &mut section.view) {
                (Patch::Read { .. }, Some(view)) => {
                    view.sync_whitespace(ctx);
                    if let Some((line, top)) = view.projection.next(None, seek.forward) {
                        return self.go(i, line, top);
                    }
                }
                (Patch::Unread, _) if countless => {}
                (Patch::Unread, _) if waits => return,
                _ => return self.go(i, 0, 0),
            }
            self.seek = (seek.left > 1).then(|| Seek {
                section: self.beside(i, seek.forward),
                left: seek.left - 1,
                ..seek
            });
        }
    }

    /// What is said below the header, or the end, of a file that is not folded.
    fn foot(&self, i: usize) -> Option<Foot<'_>> {
        if self.folded.contains(&i) {
            return None;
        }
        let section = &self.sections[i];
        match &section.patch {
            Patch::Unread => Some(match section.bar {
                Some(bar) => (bar.text, bar.opens.then_some("Load diff"), false),
                None => ("Loading diff…", None, false),
            }),
            Patch::Failed(error) => Some((error.as_str(), Some("Retry"), true)),
            Patch::Read { truncated: true } => Some((
                "Only the first 256 KiB of this file's diff are shown.",
                None,
                false,
            )),
            Patch::Read { .. } => {
                let bare = section.view.as_ref().is_some_and(|v| v.lines.len() < 2);
                bare.then_some(("There is no difference in this file any more.", None, false))
            }
        }
    }

    /// The height, or a guess at it.
    fn height(&self, i: usize) -> f64 {
        let section = &self.sections[i];
        let row = f64::from(self.row);
        if let Some(height) = section.height {
            return f64::from(height);
        }
        if self.folded.contains(&i) {
            return row;
        }
        let cards: f32 = section.cards.iter().map(Card::height).sum();
        let rows = match (&section.patch, section.file.lines) {
            (Patch::Failed(_), _) => 0,
            (Patch::Unread, _) if section.bar.is_some() => 0,
            (_, Some((added, removed))) => 10 + u64::from(added) + u64::from(removed),
            // Some forty bytes a line.
            _ if section.file.kind == Kind::Untracked => 5 + section.file.size.unwrap_or(0) / 40,
            _ => 5,
        };
        row + (rows as f64 * row).max(f64::from(FOOT)) + f64::from(cards)
    }

    fn stack_up(&mut self) {
        let mut tops = std::mem::take(&mut self.tops);
        tops.clear();
        let mut top = 0.0;
        tops.push(top);
        for i in 0..self.sections.len() {
            top += self.height(i);
            tops.push(top);
        }
        self.tops = tops;
    }

    fn section_at(&self, offset: f64) -> usize {
        let after = self.tops[1..].partition_point(|end| *end <= offset);
        after.min(self.sections.len() - 1)
    }

    /// The sections with a part between two heights.
    fn within(&self, from: f64, to: f64) -> Range<usize> {
        let last = self.tops[..self.sections.len()].partition_point(|top| *top < to);
        self.section_at(from).min(last)..last
    }

    /// What stays in place while the heights around it change.
    fn anchor(&self, height: f64) -> Goal {
        let mut section = self.section_at(self.offset);
        // Another page may have been open since this one was drawn.
        let last = self.sections.iter().filter_map(|s| s.fitted).max();
        let known = |i: &usize| {
            let section = &self.sections[*i];
            section.height.is_some() && section.fitted.is_some() && section.fitted == last
        };
        // Of a file whose height is only guessed, or from an earlier layout, the end is in the
        // wrong place, so rather a header after it, unless its own is still in view.
        if !known(&section) && self.offset > self.tops[section] + f64::from(self.row) {
            let bottom = self.offset + height;
            let mut after =
                (section + 1..self.sections.len()).take_while(|i| self.tops[*i] < bottom);
            let next = after.clone().find(known).or_else(|| after.next());
            section = next.unwrap_or(section);
        }
        Goal {
            section,
            place: Place::Distance(self.offset - self.tops[section]),
        }
    }

    /// Takes over how far the page was scrolled since the last frame.
    fn scrolled(&mut self, ctx: &Context, id: Id) {
        let now = State::load(ctx, id).map_or(0.0, |state| state.offset.y);
        if let Some(seen) = self.seen {
            self.offset += f64::from(now - seen);
            // Less than this is the scroll area's own rounding.
            if (now - seen).abs() > 1.0 {
                self.goal = None;
                self.search.stop();
            }
            return;
        }
        self.offset = f64::from(now);
        if now > 0.0
            && self.goal.is_none()
            && let Some(Left(path, distance)) = ctx.data(|data| data.get_temp(id))
            && let Some(section) = self.files.iter().position(|file| file.1 == path)
        {
            self.goal = Some(Goal {
                section,
                place: Place::Distance(distance * f64::from(self.row)),
            });
        }
    }

    /// Lays out what is in view, whose real heights decide what that is.
    fn settle(&mut self, ui: &Ui, size: Vec2) -> Range<usize> {
        let (height, row) = (f64::from(size.y), f64::from(self.row));
        if self.tops.len() != self.sections.len() + 1 {
            self.stack_up();
        }
        let Goal { section, place } = self.goal.unwrap_or_else(|| self.anchor(height));
        let line = |stack: &Self, line| {
            let view = stack.sections[section].view.as_ref()?;
            view.place(line).map(f64::from)
        };
        let distance = match place {
            Place::Distance(distance) => {
                // The same line, should the lines now be laid out in another way.
                let looked = self.line_at(section, distance);
                let changed = self.fit(ui, section, size.x);
                let looked = looked.filter(|_| changed);
                let now = looked.and_then(|(at, below)| {
                    let view = self.sections[section].view.as_ref()?;
                    // Of a line only its first row, but all of what stands below it.
                    let most = if view.has_room(at) { below } else { row };
                    Some(line(self, at)? + below.min(most))
                });
                now.unwrap_or(distance)
            }
            Place::Line(at) => {
                self.fit(ui, section, size.x);
                line(self, at).unwrap_or(0.0)
            }
            Place::Below(at, below, distance) => {
                self.fit(ui, section, size.x);
                line(self, at).map_or(distance, |top| top + below)
            }
            Place::Found(spot) => self.found_at(ui, section, spot, size),
        };
        let view = loop {
            self.stack_up();
            let most = (self.height(section) - row).max(0.0);
            let end = (self.tops[self.sections.len()] - height).max(0.0);
            self.offset = (self.tops[section] + distance.min(most)).clamp(0.0, end);
            let view = self.within(self.offset, self.offset + height);
            let mut moved = false;
            for i in self.drawn(&view) {
                moved |= self.fit(ui, i, size.x);
            }
            if !moved {
                break view;
            }
        };
        if self.sections[section].height.is_some() && !self.awaits(section, place) {
            self.goal = None;
        }
        view
    }

    /// The line of the patch so far below a section's start, and how far below that line's own
    /// start.
    fn line_at(&self, section: usize, distance: f64) -> Option<(usize, f64)> {
        let view = self.sections[section].view.as_ref()?;
        let (line, top) = view.line_at(distance as f32)?;
        Some((line, distance - f64::from(top)))
    }

    /// The sections in view, and those that would lose something if they were left out.
    fn drawn(&self, view: &Range<usize>) -> Vec<usize> {
        let held = |i: &usize| view.contains(i) || self.held(*i);
        (0..self.sections.len()).filter(held).collect()
    }

    fn held(&self, i: usize) -> bool {
        self.in_selection(i)
            || self.typing.is_some_and(|(section, ..)| section == i)
            || (self.sections[i].view.as_ref()).is_some_and(|view| view.held())
    }

    fn in_selection(&self, i: usize) -> bool {
        let within = |(from, to): (usize, usize)| (from.min(to)..=from.max(to)).contains(&i);
        self.selected.is_some_and(within) && self.sections[i].read()
    }

    /// Lays out one section, once a frame. Reports whether its height changed.
    fn fit(&mut self, ui: &Ui, i: usize, width: f32) -> bool {
        let frame = ui.ctx().cumulative_pass_nr();
        if self.sections[i].fitted == Some(frame) {
            return false;
        }
        let before = self.height(i);
        let foot = self.foot(i).map_or(0.0, |_| FOOT);
        let waits = foot > 0.0 && self.sections[i].waits();
        let marks = (self.folded.contains(&i), self.viewed.contains(&i));
        let whole = &self.whole;
        let section = &mut self.sections[i];
        let view = section.view.get_or_insert_with(|| {
            let text = heading(whole, &section.file);
            let mut view = view_of(whole, &section.file, text);
            if let Some(file) = view.files.first_mut() {
                (file.2, file.3) = section.file.lines.unwrap_or_default();
            }
            view.mark(marks);
            Box::new(view)
        });
        (view.split, view.notes) = (self.split, self.notes);
        view.previews.clone_from(&self.previews);
        view.edits.unsaved = self.unsaved.contains(&section.file.path);
        view.pictures.share(&self.pictures);
        if let Some(picker) = &mut view.picker {
            let chosen = self.chosen.as_ref();
            let here = chosen.filter(|(path, _)| *path == section.file.path);
            picker.chosen = here.map(|(_, lines)| *lines);
        }
        // Until its lines are here, what belongs to them would stand below the header.
        let coming = matches!(section.patch, Patch::Unread) && section.bar.is_none();
        view.set_rooms(if coming { &[] } else { &section.cards });
        view.matches = self.search.matches(i, view.id);
        view.prepare(ui, width);
        section.body = view.measure(ui, width);
        section.fitted = Some(frame);
        if !waits {
            section.height = Some(section.body + foot);
        }
        self.height(i) != before
    }

    /// egui ends a text selection once it misses one of its ends, so these are drawn as well.
    fn track_selection(&mut self, ctx: &Context, content: Rect) {
        let (pressed, down, shift, at) = ctx.input(|i| {
            let pointer = &i.pointer;
            let (pressed, down) = (pointer.primary_pressed(), pointer.primary_down());
            (pressed, down, i.modifiers.shift, pointer.interact_pos())
        });
        if !pressed && !LabelSelectionState::load(ctx).has_selection() {
            self.selected = None;
        }
        let Some(at) = at.filter(|_| down && self.tops.len() == self.sections.len() + 1) else {
            return;
        };
        let below = content.clamp(at).y - content.top();
        let section = self.section_at(self.offset + f64::from(below));
        match &mut self.selected {
            Some((_, to)) if !pressed || shift => *to = section,
            _ if pressed && content.contains(at) => self.selected = Some((section, section)),
            _ => {}
        }
    }

    fn take_reads(&mut self, ctx: &Context) {
        if self.reading.is_empty() {
            return;
        }
        let held = pointer_held(ctx);
        let mut done = vec![];
        let sections = &self.sections;
        self.reading.retain(|(i, job)| {
            // Lines must not move under a drag, nor a note land on another one.
            if held && sections[*i].read() {
                return true;
            }
            match job.poll() {
                Some(result) => done.push((*i, result)),
                None => return true,
            }
            false
        });
        for (i, result) in done {
            self.take(i, result);
        }
    }

    fn take(&mut self, i: usize, result: io::Result<Read>) {
        let looked = self.looked_at().filter(|goal| goal.section == i);
        let looked = looked.and_then(|goal| match goal.place {
            Place::Distance(distance) => Some((self.line_at(i, distance)?, distance)),
            _ => None,
        });
        let section = &mut self.sections[i];
        let drawn = section.fitted.is_some();
        let old = section.view.take();
        let mut read = match result {
            Ok(read) => read,
            Err(error) => {
                section.patch = Patch::Failed(error.to_string());
                section.height = None;
                // The next patch may be another one.
                if !matches!(self.whole, Whole::Pull(_)) {
                    self.viewed.remove(&i);
                }
                if let Some(old) = old.filter(|old| old.noting()) {
                    self.stray = Some(old);
                }
                return;
            }
        };
        let now = Patch::Read {
            truncated: read.truncated,
        };
        let was = std::mem::replace(&mut section.patch, now);
        let mut view = match (was, old) {
            (Patch::Read { truncated }, Some(mut old)) => {
                if !truncated && !read.truncated && old.matches_patch(&read.view.text) {
                    old.reread_pictures();
                    old
                } else {
                    if !drawn {
                        section.height = None;
                    }
                    // What changed above the line that is looked at does not move it.
                    if let Some(((line, below), distance)) = looked
                        && let Some(line) = read.view.moved_line(&old, line)
                    {
                        let place = Place::Below(line, below, distance);
                        self.goal = Some(Goal { section: i, place });
                    }
                    if let Some((_, line)) = self.at.as_mut().filter(|at| at.0 == i) {
                        *line = read.view.moved_change(&old, *line);
                    }
                    read.view.restore_sections(&old, truncated, read.truncated);
                    read.view.keep_pictures(&mut old);
                    read.view
                }
            }
            (_, old) => {
                let left = section.left.take();
                let same = left.is_none_or(|left| left == read.view.id);
                if !same && !matches!(self.whole, Whole::Pull(_)) {
                    self.viewed.remove(&i);
                }
                let marks = (self.folded.contains(&i), self.viewed.contains(&i));
                read.view.mark(marks);
                if let Some(old) = old {
                    // Both begin with the header, the only line there was to note.
                    read.view.comments.resume(&old.comments, 0, 0);
                }
                read.view
            }
        };
        if let Some(stray) = self.stray.take() {
            let here = |note: Note| note.path == section.file.path;
            if stray.unfinished().is_some_and(here) {
                view.carry_note(&stray);
            } else {
                self.stray = Some(stray);
            }
        }
        if let Some(file) = view.files.first_mut() {
            // Everywhere the numbers Git counts, which are not always the lines of the patch.
            let lines = section.file.lines.unwrap_or((file.2, file.3));
            (file.2, file.3) = lines;
            (self.files[i].2, self.files[i].3) = lines;
        }
        self.search.shown(i, view.id);
        section.view = Some(view);
        self.sync_marks(i);
    }

    /// Takes over whether a section is folded and viewed from its own header.
    fn sync_marks(&mut self, i: usize) -> bool {
        let Some(view) = &self.sections[i].view else {
            return false;
        };
        let mut changed = false;
        for (mark, all) in [
            (view.folded.contains(&0), &mut self.folded),
            (view.viewed.contains(&0), &mut self.viewed),
        ] {
            changed |= if mark { all.insert(i) } else { all.remove(&i) };
        }
        if changed {
            self.sections[i].height = None;
        }
        changed
    }

    fn start_reads(&mut self, ctx: &Context, view: Range<usize>, near: Range<usize>) {
        let free = (READS + 1).saturating_sub(Arc::strong_count(&self.reads));
        if free == 0 {
            return;
        }
        let noted = self.stray.as_ref().and_then(|view| view.unfinished());
        let noted = noted.and_then(|note| self.files.iter().position(|file| file.1 == note.path));
        let wanted = [self.seek.map(|seek| seek.section), noted];
        let around = (view.clone()).chain(view.end..near.end.max(view.end));
        let around = around.chain((near.start.min(view.start)..view.start).rev());
        // A mark on a file that changed has to go, wherever the file is.
        let marked = (self.folded.union(&self.viewed).copied()).filter(|i| self.sections[*i].stale);
        let mut due = vec![];
        for i in wanted.into_iter().flatten().chain(around).chain(marked) {
            if due.len() == free {
                break;
            }
            let section = &self.sections[i];
            let read = match section.patch {
                Patch::Unread => {
                    section.waits() && (!self.folded.contains(&i) || wanted.contains(&Some(i)))
                }
                Patch::Read { .. } => section.stale,
                Patch::Failed(_) => false,
            };
            if read && !due.contains(&i) && !self.reading.iter().any(|(reading, _)| *reading == i) {
                due.push(i);
            }
        }
        for i in due {
            // Set again during the read, it is read once more.
            self.sections[i].stale = false;
            let job = self.read(ctx, i);
            self.reading.push((i, job));
        }
    }

    fn read(&self, ctx: &Context, i: usize) -> Job<Read> {
        let (worktree, whole) = (self.worktree.clone(), self.whole.clone());
        let (file, turn, window) = (
            self.sections[i].file.clone(),
            self.reads.clone(),
            ctx.clone(),
        );
        Job::start(ctx, move || {
            let _turn = turn;
            let picture = pictured(&file);
            let patch = patch_of(&worktree, &whole, &file)?;
            let mut view = view_of(&whole, &file, patch.text);
            match &whole {
                Whole::Pull(pull) if picture => {
                    let name = named(&whole, &file.path);
                    view.show_picture(&worktree, &name, pull.picture(&file));
                }
                Whole::Pull(_) => {}
                _ => view.compare_pictures(&worktree, &whole.source(&file)),
            }
            view.sync_whitespace(&window);
            view.marks = Some(view.projection.marks(&view.text, &view.lines));
            Ok(Read {
                view: Box::new(view),
                truncated: patch.truncated,
            })
        })
    }

    /// Lets go of what is far from the view: first its layout and pictures, then its text.
    fn tidy(&mut self, near: &Range<usize>, frame: u64) {
        let mut text = 0;
        let mut far = vec![];
        for i in 0..self.sections.len() {
            if self.sections[i].view.is_none() {
                continue;
            }
            let away = !near.contains(&i) && !self.held(i);
            let section = &mut self.sections[i];
            let view = section.view.as_mut().expect("checked above");
            if section.fitted != Some(frame) {
                view.pictures.rest();
            }
            if away && section.fitted.take().is_some() {
                view.invalidate_layout();
            }
            if section.read() {
                text += view_size(section);
                if away && !section.stale {
                    far.push((near.start.abs_diff(i), i));
                }
            } else if away {
                section.view = None;
            }
        }
        far.sort_unstable();
        let pull = matches!(self.whole, Whole::Pull(_));
        while text > TEXT
            && let Some((_, i)) = far.pop()
        {
            let section = &mut self.sections[i];
            text -= view_size(section);
            section.left = section.view.as_ref().map(|view| view.id);
            (section.view, section.patch) = (None, Patch::Unread);
            if pull && section.file.patch.is_none() {
                // It may have come from GitHub, which is asked for it on request only.
                section.bar = Bar::new(&self.whole, &section.file);
                section.height = None;
            }
        }
    }

    /// Draws the page. Reports a note the user wrote for one of its lines.
    pub fn show(&mut self, ui: &mut Ui, active: bool) -> Option<Note> {
        self.show_with(ui, active, &mut ())
    }

    pub fn show_with(
        &mut self,
        ui: &mut Ui,
        active: bool,
        around: &mut dyn Around,
    ) -> Option<Note> {
        if self.is_empty() {
            return None;
        }
        let ctx = ui.ctx().clone();
        self.row = super::row_height(ui);
        let focused = ctx.memory(|memory| memory.focused());
        self.typing = self.typing.filter(|(.., id)| focused == Some(*id));
        if self.seen.is_none() && preferences::starts_collapsed(&ctx) {
            self.fold_all(true);
            if let Some((i, _)) = self.at {
                self.fold(i, false);
            }
        }
        self.take_reads(&ctx);
        let count = self.sections.len();
        let folded = self.folded.len() == count;
        let (tree, fold) = preferences::combined_controls(ui, count, self.truncated, folded);
        if let Some(fold) = fold {
            self.fold_all(fold);
        }
        self.find(ui, active);
        if step_pressed(ui, active) {
            let forward = !ui.input(|i| i.modifiers.shift);
            self.step(&ctx, forward);
        }
        let there = (self.at).is_some_and(|(i, _)| self.sections[i].view.is_some());
        if edit::pressed(ui, active && there)
            && let Some((i, line)) = self.at
            && let Some(view) = &mut self.sections[i].view
        {
            (view.at, view.editing) = (Some(line), Some(0));
            self.edit = view.take_edit(&ctx);
        }
        self.advance(&ctx);
        if tree {
            let at = self.at.map(|(i, _)| i);
            let reveal = self
                .goal
                .is_some_and(|g| matches!(g.place, Place::Line(_) | Place::Found(_)));
            let above = |ui: &mut Ui| around.above_tree(ui);
            let chosen = (self.tree).show(ui, above, &self.files, &self.viewed, at, reveal);
            if let Some(i) = chosen {
                self.go(i, 0, 0);
            }
        }
        let content = ui.available_rect_before_wrap();
        let height = f64::from(content.height());
        let id = ui.make_persistent_id(Id::new("scroll_area"));
        self.scrolled(&ctx, id);
        self.track_selection(&ctx, content);
        let view = self.settle(ui, content.size());
        let given = self.offset as f32;
        self.seen = Some(given);
        let Goal { section, place } = self.anchor(0.0);
        if let Place::Distance(distance) = place {
            let rows = distance / f64::from(self.row);
            let left = Left(self.files[section].1.clone(), rows);
            ctx.data_mut(|data| data.insert_temp(id, left));
        }
        let mut note = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .animated(false)
            .vertical_scroll_offset(given)
            .show_viewport(ui, |ui, _| {
                ui.set_height(self.tops[count] as f32);
                ui.set_clip_rect(ui.clip_rect().intersect(content));
                note = self.draw(ui, content, &view, active, around);
            });
        if self.goal.is_none() {
            self.search.sideways = false;
        }
        let near = self.within(self.offset - height, self.offset + 2.0 * height);
        self.start_reads(&ctx, view, near.clone());
        self.tidy(&near, ctx.cumulative_pass_nr());
        note
    }

    fn draw(
        &mut self,
        ui: &mut Ui,
        content: Rect,
        view: &Range<usize>,
        active: bool,
        around: &mut dyn Around,
    ) -> Option<Note> {
        let noting = |section: &Section| section.view.as_ref().is_some_and(|v| v.noting());
        let writes = self.sections.iter().position(noting);
        let stray = self.stray.is_some();
        let mut note = None;
        let mut next = 0;
        for i in self.drawn(view) {
            let file = &self.sections[i].file;
            let salt = Id::new((&file.path, file.kind)).value() as usize;
            let top = content.top() + (self.tops[i] - self.offset) as f32;
            let size = vec2(content.width(), self.height(i) as f32);
            let mut rect = Rect::from_min_size(egui::pos2(content.left(), top), size);
            // Selected text out of view is drawn beside the window, for egui to find its end.
            let away = !view.contains(&i) && self.in_selection(i);
            if away {
                rect = rect.translate(vec2(-1e5, 0.0));
            }
            // The same IDs whichever sections are before it.
            ui.skip_ahead_auto_ids(salt.wrapping_sub(next));
            next = salt.wrapping_add(2);
            let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
            let mut cards = ui.new_child(UiBuilder::new().max_rect(rect));
            if away {
                child.set_clip_rect(rect);
            }
            // One note at a time, wherever it is.
            let active = active && !stray && writes.is_none_or(|writes| writes == i);
            note = self.draw_section(&mut child, i, rect, active).or(note);
            if !away {
                self.draw_cards(&mut cards, i, content, around);
            }
        }
        if let Some(stray) = &mut self.stray {
            note = stray.comments.compose_alone(ui, active).or(note);
            if !stray.comments.held() {
                self.stray = None;
            }
        }
        note
    }

    fn draw_section(&mut self, ui: &mut Ui, i: usize, rect: Rect, active: bool) -> Option<Note> {
        let section = &mut self.sections[i];
        let view = section.view.as_mut()?;
        let (body, below) = rect.split_top_bottom_at_y(rect.top() + section.body);
        let salt = (&section.file.path, section.file.kind);
        let layout = Layout::top_down(Align::Min);
        let builder = UiBuilder::new().max_rect(body).layout(layout);
        let note = view.show_active(&mut ui.new_child(builder.id_salt(salt)), active);
        if let Some(path) = view.previewed.take() {
            self.previewed = Some(path);
        }
        view.at = self.at.filter(|at| at.0 == i).map(|at| at.1);
        self.edit = view.take_edit(ui.ctx()).or(self.edit.take());
        if let Some(lines) = view.picked.take() {
            self.picked = Some((section.file.path.clone(), lines));
        }
        if std::mem::take(&mut view.copied) {
            toast::copy(ui.ctx(), &section.file.path, "file path");
        }
        let mut clicked = false;
        if let Some((text, button, failed)) = self.foot(i) {
            let file = &self.sections[i].file;
            let room = Rect::from_min_size(below.min, vec2(below.width(), FOOT));
            let layout = Layout::left_to_right(Align::Center);
            let builder = UiBuilder::new()
                .max_rect(room.shrink2(vec2(12.0, 0.0)))
                .layout(layout);
            let ui = &mut ui.new_child(builder.id_salt((&file.path, file.kind, "foot")));
            let path = &self.files[i].1;
            clicked = button.is_some_and(|label| {
                let button = controls::ghost_button(ui, true, label);
                let name = || format!("{label}: {path}");
                button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name()));
                button.on_hover_text(path).clicked()
            });
            let text = egui::RichText::new(text).size(12.0);
            let text = if failed {
                text.color(theme::palette(ui.ctx()).destructive)
            } else {
                text.weak()
            };
            ui.add(egui::Label::new(text).truncate());
        }
        if clicked {
            let section = &mut self.sections[i];
            // Its header stays, with a note that is being written there.
            (section.bar, section.patch, section.height) = (None, Patch::Unread, None);
            ui.ctx().request_repaint();
        }
        if self.sync_marks(i) {
            ui.ctx().request_repaint();
        }
        note
    }

    /// Draws what stands between the lines of a section. What is less than a view away is drawn
    /// once, out of sight, so that its height is known before it comes into view. One that is
    /// typed in is always drawn, or egui would take the keyboard from it.
    fn draw_cards(&mut self, ui: &mut Ui, i: usize, content: Rect, around: &mut dyn Around) {
        let near = content.expand2(vec2(0.0, content.height()));
        let section = &mut self.sections[i];
        let Some(view) = &section.view else { return };
        let focused = ui.memory(|memory| memory.focused());
        let (mut moved, mut found) = (false, None);
        let mut next = 0usize;
        for room in &view.rooms {
            let Some(band) = room.band else { continue };
            let key = room.card.key;
            let typing = self.typing.is_some_and(|(_, card, _)| card == key);
            let seen = band.intersects(content);
            if !seen && !typing && (room.card.drawn.is_some() || !band.intersects(near)) {
                continue;
            }
            let min = band.min + vec2(ranges::GUTTER, 6.0);
            let width = (band.width() - ranges::GUTTER - 12.0).clamp(1.0, CARD);
            // The same IDs whichever cards are drawn before it.
            ui.skip_ahead_auto_ids((key as usize).wrapping_sub(next));
            next = (key as usize).wrapping_add(1);
            let mut builder = UiBuilder::new()
                .id_salt(("card", key))
                .max_rect(Rect::from_min_size(min, vec2(width, f32::INFINITY)))
                .layout(Layout::top_down(Align::Min));
            // Tab must not lead to what is not seen.
            builder.disabled = !seen && !typing;
            let mut child = ui.new_child(builder);
            child.set_clip_rect(ui.clip_rect().intersect(band));
            let mut find = self.search.in_card(i, key);
            around.card(&mut child, key, room.placed, find.as_mut());
            if let Some(find) = find.filter(InCard::opens) {
                found = Some(find.at.unwrap_or(child.min_rect()));
            }
            let shown = child.min_rect().intersect(content);
            let inside = |id: &Id| {
                let found = ui.ctx().read_response(*id);
                found.is_some_and(|found| found.rect.intersects(shown))
            };
            if let Some(id) = focused.filter(inside) {
                self.typing = Some((i, key, id));
            }
            let height = (child.min_rect().height() + 12.0).ceil();
            if let Some(card) = section.cards.iter_mut().find(|card| card.key == key)
                && card.drawn != Some(height)
            {
                card.drawn = Some(height);
                moved = true;
            }
        }
        if moved {
            ui.ctx().request_repaint();
        } else if let Some(at) = found.filter(|_| self.goal.is_none()) {
            // Only now the card has its height, with all that had to open in it.
            self.search.going = false;
            if !content.y_range().contains(at.top()) || !content.y_range().contains(at.bottom()) {
                let below = f64::from(at.center().y - content.center().y);
                let place = Place::Distance(self.offset - self.tops[i] + below);
                self.goal = Some(Goal { section: i, place });
                ui.ctx().request_repaint();
            }
        }
    }
}

#[cfg(test)]
impl Stack {
    /// The files of a patch, all read.
    pub fn of(patch: &str) -> Self {
        let whole = DiffView::new(patch.to_owned());
        let lines: Vec<_> = patch.split_inclusive('\n').collect();
        let ends = whole.files.iter().skip(1).map(|file| file.0);
        let texts: Vec<String> = (whole.files.iter().zip(ends.chain([lines.len()])))
            .map(|(file, end)| lines[file.0..end].concat())
            .collect();
        let files = whole.files.iter().zip(&texts);
        let files = files.map(|((_, path, added, removed), text)| whole::File {
            path: path.clone(),
            old_path: None,
            kind: Kind::Tracked,
            lines: Some((*added, *removed)),
            size: None,
            record: text.clone(),
            written: None,
            patch: None,
        });
        let list = List {
            whole: Whole::Unstaged,
            files: files.collect(),
            truncated: false,
        };
        let mut stack = Self::new(Path::new("nowhere"), list);
        for (section, text) in stack.sections.iter_mut().zip(texts) {
            section.view = Some(Box::new(DiffView::section(text, &section.file.path)));
            section.patch = Patch::Read { truncated: false };
        }
        stack
    }

    pub fn noting_on(note: Note) -> Self {
        let mut stack = Self::of("");
        stack.stray = Some(Box::new(DiffView::noting_on(note)));
        stack
    }

    pub fn reading(&self) -> bool {
        !self.reading.is_empty()
    }

    /// The patches that are read, one after the other.
    pub fn text(&self) -> String {
        let read = self.sections.iter().filter(|section| section.read());
        read.map(|section| section.view.as_ref().unwrap().text.as_str())
            .collect()
    }

    pub fn views(&mut self) -> impl Iterator<Item = &mut DiffView> {
        let views = self.sections.iter_mut();
        views.filter_map(|section| section.view.as_deref_mut())
    }
}

#[cfg(test)]
mod pull_tests;
#[cfg(test)]
mod tests;

fn view_size(section: &Section) -> usize {
    section.view.as_ref().map_or(0, |view| view.text.len())
}

impl DiffView {
    /// One file of several.
    fn section(text: String, path: &str) -> Self {
        let mut view = Self::new(text);
        view.section = true;
        view.name(path);
        view
    }

    fn mark(&mut self, (folded, viewed): (bool, bool)) {
        if folded {
            self.folded.insert(0);
        }
        if viewed {
            self.viewed.insert(0);
        }
    }

    /// The height of what it shows, once that is prepared.
    fn measure(&mut self, ui: &Ui, width: f32) -> f32 {
        let p = theme::palette(ui.ctx());
        if self.split {
            let [old, new] = self.columns(ui, p);
            old.size().y.max(new.size().y)
        } else {
            self.inline(ui, p, width).size().y
        }
    }

    /// How far down a line of the patch was laid out.
    pub(super) fn place(&self, line: usize) -> Option<f32> {
        let raw = &self.shown.as_ref()?.raw;
        self.top_of(raw.iter().position(|raw| *raw == line)?)
    }

    /// How far down one of the shown rows was laid out.
    pub(super) fn top_of(&self, mut line: usize) -> Option<f32> {
        let galley = if self.split {
            let (sides, old, _) = self.sides.as_ref()?;
            line = *sides.rows.get(line)?;
            old
        } else {
            &self.galley
        };
        // A wrapped line has several rows.
        let mut ends = 0;
        let mut rows = galley.as_ref()?.3.rows.iter();
        let row = rows.find(|row| {
            let found = ends == line;
            ends += usize::from(row.row.ends_with_newline);
            found
        })?;
        Some(row.pos.y)
    }

    /// The line of the patch that was laid out so far down, and where it starts.
    pub(super) fn line_at(&self, height: f32) -> Option<(usize, f32)> {
        let raw = &self.shown.as_ref()?.raw;
        let galley = if self.split {
            &self.sides.as_ref()?.1
        } else {
            &self.galley
        };
        let rows = &galley.as_ref()?.3.rows;
        let within = rows.partition_point(|row| row.pos.y <= height);
        let shown = |line: usize| {
            if !self.split {
                return Some(line);
            }
            let sides = &self.sides.as_ref()?.0;
            let side = |lines: &[Option<usize>]| lines.get(line).copied().flatten();
            side(&sides.modified).or_else(|| side(&sides.removed))
        };
        // What stands below a line counts as a part of it.
        let below = |line| {
            let rows = self.shown.as_ref().zip(shown(line));
            rows.is_some_and(|(rows, line)| rows.room(line).is_some())
        };
        let (mut line, mut top, mut next) = (0, 0.0, 0);
        for pair in rows.get(..within)?.windows(2) {
            if pair[0].row.ends_with_newline {
                next += 1;
                if !below(next) {
                    (line, top) = (next, pair[1].pos.y);
                }
            }
        }
        let line = shown(line)?;
        Some((*raw.get(line)?, top))
    }

    /// Where a line of the patch before is in this one, unless lines changed on both sides of it.
    fn moved_line(&self, old: &Self, line: usize) -> Option<usize> {
        let before: Vec<_> = old.text.lines().collect();
        let now: Vec<_> = self.text.lines().collect();
        // Both name what changed elsewhere in the file.
        let same = |(a, b): (&&str, &&str)| {
            a == b || (["index ", "@@"].iter()).any(|s| a.starts_with(s) && b.starts_with(s))
        };
        if line < now.len() && before.iter().zip(&now).take(line + 1).all(same) {
            return Some(line);
        }
        let below = before.len().checked_sub(line)?;
        let mut after = before.iter().rev().zip(now.iter().rev()).take(below);
        (below <= now.len() && after.all(same)).then(|| now.len() - below)
    }

    /// The same for the change last gone to. If it changed as well, it is the nearest one now.
    fn moved_change(&self, old: &Self, at: usize) -> usize {
        let near = || (super::changes(&self.lines).into_iter()).min_by_key(|c| c.abs_diff(at));
        self.moved_line(old, at).or_else(near).unwrap_or(at)
    }

    /// Has the lines of the patch before at the same place, in a tab of one file.
    pub(crate) fn stay(&mut self, old: &Self) {
        let at = old.at.map(|at| self.moved_change(old, at));
        let Some((_, offset)) = old.place else { return };
        let top = old.line_at(offset - 8.0);
        let kept = top.and_then(|(line, top)| Some((self.moved_line(old, line)?, offset - top)));
        (self.at, self.reveal, self.kept) = (at, None, kept);
    }

    /// Whether something would end if this was not drawn: a note, a selection or a large picture.
    fn held(&self) -> bool {
        let picks = self.picker.as_ref().is_some_and(|picker| picker.dragging());
        self.comments.held() || self.pictures.large() || picks
    }
}
