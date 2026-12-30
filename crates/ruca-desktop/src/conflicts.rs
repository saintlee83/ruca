//! Orca's Conflict Review tab: the files a merge, rebase or cherry-pick left conflicted, and the
//! one on the page in the source editor, where its conflicts are settled one at a time.

use crate::controls;
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io,
    ops::Range,
    path::{Path, PathBuf},
    time::Duration,
};
mod navigation;
pub(crate) use navigation::{editor_navigation, marker_line};

use crate::{
    Desktop,
    document::{Document, Text},
    explorer::Explorer,
    job::Job,
    navigation::Navigation,
    tabs::Tab,
    workbench::conflict_blocks::Blocks,
};
use cap_std::{fs::Dir, time::SystemTime};
use ruca_workspace::Store;
use ruca_workspace::index::conflict::{
    Resolution, Unmerged, marker_size,
    markers::{self, WIDTH, bare, between, bracket, marker},
    resolve, times, unmerged,
};
use ruca_workspace::index::paused::{Side, Sides, sides, stashed};

/// One conflict of a file by its marker lines, counted from zero, and the names that Git gave its
/// current and incoming side.
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    pub start: usize,
    /// Where the text begins that both sides had before, if Git wrote it down.
    pub base: Option<usize>,
    pub middle: usize,
    pub end: usize,
    pub names: [String; 2],
}

impl Region {
    /// The lines of its current or its incoming side.
    pub fn side(&self, incoming: bool) -> Range<usize> {
        if incoming {
            self.middle + 1..self.end
        } else {
            self.start + 1..self.base.unwrap_or(self.middle)
        }
    }
}

/// A file's text as its conflict markers split it.
pub struct Split<'a> {
    pub found: Vec<Region>,
    /// The markers of `found`, except the separators.
    markers: Vec<&'a str>,
    /// Lines outside of them that have the form of a marker, and of one that stands between the
    /// texts of a conflict.
    strays: Vec<&'a str>,
    loose: Vec<&'a str>,
    /// A marker is missing, or more lines than one could be the same marker.
    unclear: bool,
}

/// The name after a marker, which Git gives the side.
fn name(line: &str, width: usize) -> String {
    line[width..].trim().to_owned()
}

/// Splits a text by the conflict markers in it, which are at least `width` wide.
pub fn split(text: &str, width: usize) -> Split<'_> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut split = Split {
        found: vec![],
        markers: vec![],
        strays: vec![],
        loose: vec![],
        unclear: false,
    };
    let mut at = 0;
    while at < lines.len() {
        // Git uses wider markers when file contents can contain shorter
        // marker-like lines. Only a marker of this block's width is syntax.
        let block = marker(lines[at].as_bytes(), b'<');
        if block < width {
            if bracket(lines[at].as_bytes(), width.min(WIDTH)) {
                split.strays.push(lines[at]);
            } else if between(bare(lines[at].as_bytes()), width) {
                split.loose.push(lines[at]);
            }
            at += 1;
            continue;
        }
        let start = at;
        let mut markers = vec![lines[start]];
        let (mut base, mut middle, mut side) = (None, start, 0);
        let mut unclear = false;
        at += 1;
        let is = |line: &str, byte| marker(line.as_bytes(), byte) == block;
        while at < lines.len() && !is(lines[at], b'>') && !is(lines[at], b'<') {
            let line = lines[at];
            at += 1;
            if is(line, b'|') && side != 1 {
                unclear |= side == 2;
                side = 2;
                base = base.or(Some(at - 1));
                markers.push(line);
            } else if is(line, b'=') && line.trim_end_matches(['\r', '\n']).len() == block {
                // A side can have such a line too, as below a heading.
                unclear |= side == 1;
                if side != 1 {
                    (side, middle) = (1, at - 1);
                }
            }
        }
        split.unclear |= unclear;
        if at < lines.len() && side == 1 && is(lines[at], b'>') {
            markers.push(lines[at]);
            let names = [lines[start], lines[at]].map(|line| name(line, block));
            split.markers.append(&mut markers);
            split.found.push(Region {
                start,
                base,
                middle,
                end: at,
                names,
            });
            at += 1;
        } else {
            split.unclear = true;
            // Another conflict can begin where this one was not ended.
            at += usize::from(at < lines.len() && is(lines[at], b'>'));
        }
    }
    split
}

/// What a conflict is settled with.
#[derive(Clone, Copy)]
pub enum Take {
    Current,
    Incoming,
    Both,
}

/// The place of a conflict in the text, and what stands there once it is settled.
pub fn settle(text: &str, region: &Region, take: Take) -> (Range<usize>, String) {
    // The last marker can end the text without a newline.
    let lines = text.split_inclusive('\n').skip(region.start);
    let mut at: usize = text
        .split_inclusive('\n')
        .take(region.start)
        .map(str::len)
        .sum();
    let mut place = at..at;
    let mut kept = [String::new(), String::new()];
    for (number, line) in (region.start..=region.end).zip(lines) {
        at += line.len();
        place.end = at;
        for (incoming, kept) in kept.iter_mut().enumerate() {
            if region.side(incoming == 1).contains(&number) {
                kept.push_str(line);
            }
        }
    }
    let [current, incoming] = kept;
    let kept = match take {
        Take::Current => current,
        Take::Incoming => incoming,
        Take::Both => current + &incoming,
    };
    (place, kept)
}

#[cfg(test)]
thread_local! {
    /// How often the conflicts of a text were looked for.
    pub(crate) static FOUND: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Tells Git's markers in a file from lines of it that only look like them.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Rule {
    width: usize,
    /// Those lines, which the base or a side has in its own text, and how often at most.
    own: HashMap<Vec<u8>, usize>,
}

impl Rule {
    /// The conflicts in the file's text as it is now, or None where nobody can be sure of them.
    pub fn find(&self, text: &str) -> Option<Vec<Region>> {
        #[cfg(test)]
        FOUND.set(FOUND.get() + 1);
        let split = split(text, self.width);
        // A side's own line is no marker, and any other line like one may be.
        let own = |line: &&str| self.own.contains_key(bare(line.as_bytes()));
        let sure = !split.unclear && !split.markers.iter().any(own) && split.strays.iter().all(own);
        // Without a conflict nothing may be left of one either. Git's own look counts the same.
        let left = || {
            let lines = split.strays.iter().chain(&split.loose);
            let times = times(lines.map(|line| bare(line.as_bytes())));
            (times.iter()).any(|(line, times)| self.own.get(*line).is_none_or(|most| times > most))
        };
        (sure && !(split.found.is_empty() && left())).then_some(split.found)
    }
}

/// The conflicted file on the page, as it was when it was read.
#[derive(Clone, PartialEq)]
struct Shown {
    path: String,
    /// None once Git no longer has it as unmerged.
    conflict: Option<Unmerged>,
    /// Its text, or why there is none to show.
    text: Result<String, String>,
    /// How its conflicts are found in that. None once Git has it in none.
    rule: Option<Rule>,
    /// Conflict markers are or may be left in it.
    marked: bool,
    /// A save prevented a complete read of this file.
    locked: bool,
    /// What its sides are, as far as Git tells.
    sides: Option<Sides>,
    /// Its length and when it was written, for the bytes that are not shown.
    stamp: Option<(u64, Option<SystemTime>)>,
    /// The worktree has it, and as a regular file, which the editor can open.
    present: bool,
    regular: bool,
}

// On Windows a save locks the old file until it has installed its replacement.
// Reading through a different handle can fail with ERROR_LOCK_VIOLATION.
pub(crate) fn locked(error: &io::Error) -> bool {
    cfg!(windows) && error.raw_os_error() == Some(33)
}

impl Shown {
    /// A locked file offers no resolution, even when one side deleted it.
    fn blocked(mut self, error: io::Error) -> (Self, Option<Document>) {
        self.locked = true;
        self.marked = true;
        self.present = true;
        self.text = Err(error.to_string());
        (self, None)
    }

    /// The file as it is now, with the document that an editor needs of it.
    fn read(
        worktree: &Path,
        path: &str,
        conflict: Option<&Unmerged>,
    ) -> io::Result<(Self, Option<Document>)> {
        let mut shown = Self {
            path: path.to_owned(),
            conflict: conflict.cloned(),
            text: Err(String::new()),
            rule: None,
            marked: false,
            locked: false,
            sides: None,
            stamp: None,
            present: false,
            regular: false,
        };
        if !ruca_workspace::comparison::file::valid_path(path) {
            shown.text = Err(
                "Ruca cannot open a file of this name. Settle it with Git in a terminal.".into(),
            );
            return Ok((shown, None));
        }
        if conflict.is_some_and(|conflict| conflict.submodule) {
            shown.text = Err("This conflict is about a submodule, which Ruca cannot settle. In a terminal, check out the commit to keep inside it, then run git add for it, or remove it with git rm.".into());
            return Ok((shown, None));
        }
        if conflict.is_some() {
            // Without them the sides still have the names in the markers.
            shown.sides = sides(worktree).unwrap_or_default();
        }
        let root = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
        let meta = match root.symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if locked(&error) => return Ok(shown.blocked(error)),
            Err(error) => {
                use io::ErrorKind::{NotADirectory, NotFound};
                shown.text = Err(if !matches!(error.kind(), NotFound | NotADirectory) {
                    (shown.present, shown.marked) = (true, true);
                    error.to_string()
                } else if conflict.is_none() {
                    "This file was deleted.".into()
                } else {
                    "This file is not in the workspace.".into()
                });
                return Ok((shown, None));
            }
        };
        shown.stamp = Some((meta.len(), meta.modified().ok()));
        shown.regular = meta.is_file();
        shown.present = shown.regular || meta.is_symlink();
        // The same rule holds for the + in Source Control. What cannot be read may have them.
        if let Some(conflict) = conflict {
            shown.marked = match markers::left(worktree, path, conflict) {
                Ok(None) => false,
                Err(error) if locked(&error) => return Ok(shown.blocked(error)),
                _ => true,
            };
        }
        // Use the editor's regular-file, encoding and disk identity checks.
        let mut opened = None;
        shown.text = match Document::open(&root, path.into()) {
            Ok(document) => {
                if let Some(conflict) = conflict {
                    let width = marker_size(worktree, path)?;
                    let split = split(&document.text, width);
                    let lines = split
                        .markers
                        .iter()
                        .chain(&split.strays)
                        .chain(&split.loose);
                    let lines = lines.map(|line| bare(line.as_bytes()));
                    // It can stand in a side, where it is loose only once that is settled.
                    let line = "=".repeat(width);
                    let lines = lines.chain([line.as_bytes()]).collect();
                    let own = conflict.own(worktree, &lines)?.into_iter();
                    let own = own.map(|(line, most)| (line.to_vec(), most)).collect();
                    // A stash can come back while something else is in progress.
                    let stash = |region: &Region| region.names[1] == "Stashed changes";
                    if split.found.iter().any(stash) {
                        shown.sides = stashed(worktree).ok();
                    }
                    shown.rule = Some(Rule { width, own });
                }
                let text = document.text.to_string();
                opened = Some(document);
                Ok(text)
            }
            Err(error) if locked(&error) => return Ok(shown.blocked(error)),
            Err(_) if meta.is_symlink() => {
                Err("This is a link, which has no text to compare.".into())
            }
            Err(_) if meta.is_dir() => {
                let mut told = "A folder is now where this file was.".to_owned();
                if conflict.is_some() {
                    told +=
                        " To settle the conflict, move the folder away or give it another name.";
                }
                Err(told)
            }
            Err(error) => Err(error.to_string()),
        };
        Ok((shown, opened))
    }

    /// A folder is in its place, which has to go before anything is decided.
    fn replaced(&self) -> bool {
        self.stamp.is_some() && !self.present
    }

    /// Whether this can settle the conflict, as far as it does not depend on the file's text.
    fn allows(&self, choice: Resolution) -> bool {
        self.conflict.as_ref().is_some_and(|conflict| {
            !self.locked
                && !conflict.submodule
                && ruca_workspace::comparison::file::valid_path(&self.path)
                && !self.replaced()
                && choice.allowed_for(conflict.code, self.present)
        })
    }

    /// How the conflict can be settled with the file as it stands.
    fn choices(&self) -> impl Iterator<Item = (&'static str, Resolution)> {
        [
            ("Mark resolved", Resolution::MarkResolved),
            ("Keep file", Resolution::KeepFile),
            ("Keep deleted", Resolution::KeepDeletion),
        ]
        .into_iter()
        .filter(|(_, choice)| {
            self.allows(*choice) && (!self.marked || *choice == Resolution::KeepDeletion)
        })
    }

    /// What there is to decide about a file without conflicts in its text.
    fn hint(&self) -> String {
        if self.locked {
            return String::new();
        }
        let of = |which: &str, incoming| match self.side(incoming) {
            Some(side) => format!("the {which} side ({})", side.name),
            None => format!("the {which} side"),
        };
        let (current, incoming) = (of("current", false), of("incoming", true));
        let conflict = self
            .conflict
            .as_ref()
            .filter(|conflict| !conflict.submodule && !self.replaced());
        match conflict.map(|conflict| conflict.code) {
            Some("DU") => {
                return format!(
                    "Deleted by {current}, and changed by {incoming}. Decide whether to restore it."
                );
            }
            Some("UD") => {
                return format!(
                    "Deleted by {incoming}, and changed by {current}. Decide whether to keep it."
                );
            }
            Some("DD") => "Both sides deleted or renamed this file.",
            Some("AU" | "UA") => {
                "Only one side has a file of this name, often after a rename. Review whether to keep it."
            }
            Some("UU" | "AA") if self.text.is_err() && self.present && !self.marked => {
                "Git could not combine the two sides. Marking this resolved keeps the file as it is now in the workspace."
            }
            Some("UU" | "AA") if !self.present => {
                "Both sides have this file. Put it back to use it, or keep it deleted."
            }
            None if self.text.is_ok() => "Git no longer has this file in conflict.",
            _ if self.text.is_ok() && !self.marked => NONE_LEFT,
            _ => "",
        }
        .to_owned()
    }

    fn side(&self, incoming: bool) -> Option<&Side> {
        let sides = self.sides.as_ref()?;
        Some([&sides.current, &sides.incoming][usize::from(incoming)])
    }
}

const NONE_LEFT: &str = "No conflict markers are left in this file.";

const CHANGED: &str =
    "The file or its conflict changed since it was shown. Nothing was done. Look at it again.";

const UNMARKED: &str = "The file was saved, but not marked as resolved. Look at it again.";

/// `text` with the name of a side, if it has one.
pub(crate) fn named(text: &str, name: &str) -> String {
    if name.is_empty() {
        return text.to_owned();
    }
    let mut short: String = name.chars().take(48).collect();
    if short.len() < name.len() {
        short.push('…');
    }
    format!("{text}: {short}")
}

/// What one look at the worktree found.
struct Look {
    now: BTreeMap<String, Unmerged>,
    shown: Option<Shown>,
    document: Option<Document>,
}

impl Look {
    fn take(worktree: &Path, selected: Option<String>) -> io::Result<Self> {
        Self::with_wait(worktree, selected, std::thread::sleep)
    }

    // A save replaces the file, so read the index, metadata, markers and
    // document together again. Never repeat an action that changes the index.
    fn with_wait(
        worktree: &Path,
        selected: Option<String>,
        mut wait: impl FnMut(Duration),
    ) -> io::Result<Self> {
        let mut delays = [10, 20, 40, 80].into_iter();
        loop {
            let now = unmerged(worktree)?;
            let path = selected.as_ref().or_else(|| now.keys().next());
            let read = path.map(|path| Shown::read(worktree, path, now.get(path)));
            let (shown, document) = read.transpose()?.unzip();
            if shown.as_ref().is_some_and(|s| s.locked)
                && let Some(ms) = delays.next()
            {
                wait(Duration::from_millis(ms));
                continue;
            }
            return Ok(Self {
                shown,
                document: document.flatten(),
                now,
            });
        }
    }
}

/// Settles the conflict of a file if the worktree still has what was on the page.
fn run(store: &Store, worktree: &Path, shown: &Shown, choice: Resolution) -> io::Result<()> {
    let now = unmerged(worktree)?;
    if shown.locked || Shown::read(worktree, &shown.path, now.get(&shown.path))?.0 != *shown {
        return Err(io::Error::other(CHANGED));
    }
    resolve(store, worktree, Path::new(&shown.path), choice)
}

/// What the tab asks the window for.
pub enum Ask {
    Open(PathBuf),
    /// The file on the page is to be saved.
    Save,
    /// The worktree or its index changed.
    Changed,
}

/// How an act went, then the look taken after it. A read alone has no act.
type Read = (Option<io::Result<()>>, io::Result<Look>);

/// The review of one worktree: every file found conflicted since it was opened, and which
/// one is on the page.
pub struct ConflictReview {
    worktree: PathBuf,
    /// The two letters Git gave each file last, and whether it is still conflicted.
    files: BTreeMap<String, (&'static str, bool)>,
    /// None until the worktree was read once.
    read_at: Option<String>,
    shown: Option<Shown>,
    selected: Option<String>,
    /// The document of the file on the page, by the name it is open under: the same one that a
    /// tab of the file has.
    file: Option<PathBuf>,
    /// The documents that no other tab shows.
    held: BTreeSet<PathBuf>,
    /// The editor stands on the page, and what the conflicts add to it.
    editing: bool,
    pub(crate) blocks: Option<Blocks>,
    /// There are too many documents to open the one of the page.
    full: bool,
    /// The text that was saved to be marked as resolved, which waits for the look after that, and
    /// the file to go to then.
    settles: Option<Text>,
    next: Option<String>,
    /// Why the last act failed, and why the worktree could not be read.
    failed: Option<String>,
    unread: Option<String>,
    job: Option<Job<Read>>,
    /// The job changes the worktree, so nothing takes its place.
    acting: bool,
    /// The worktree changed since the job began, so it is read again after it.
    outdated: bool,
    /// The frame this was last drawn in, and the state of the worktree it was drawn for.
    drawn: Option<(u64, u64)>,
}

impl ConflictReview {
    pub fn open(worktree: &Path) -> Self {
        Self {
            worktree: worktree.to_owned(),
            files: BTreeMap::new(),
            read_at: None,
            shown: None,
            selected: None,
            file: None,
            held: BTreeSet::new(),
            editing: false,
            blocks: None,
            full: false,
            settles: None,
            next: None,
            failed: None,
            unread: None,
            job: None,
            acting: false,
            outdated: false,
            drawn: None,
        }
    }

    /// Lets what it is settling end when the window closes: cut short, it could leave the index
    /// locked or a file set aside.
    fn finish(&self) {
        if let Some(job) = self.job.as_ref().filter(|_| self.acting) {
            job.settle(Duration::from_secs(10));
        }
    }

    /// Reads the worktree again. A read still under way is of an older state: it is dropped.
    fn refresh(&mut self, ctx: &egui::Context) {
        self.outdated = self.acting;
        if !self.acting {
            let (worktree, selected) = (self.worktree.clone(), self.selected.clone());
            self.job = Some(Job::on(ctx, &self.worktree, move || {
                Ok((None, Look::take(&worktree, selected)))
            }));
        }
    }

    fn act(&mut self, ctx: &egui::Context, store: &Store, choice: Resolution) {
        let Some(shown) = self.shown.clone().filter(|_| !self.acting) else {
            return;
        };
        self.acting = true;
        self.failed = None;
        let (store, worktree, selected) =
            (store.clone(), self.worktree.clone(), self.selected.clone());
        self.job = Some(Job::start(ctx, move || {
            let done = run(&store, &worktree, &shown, choice);
            Ok((Some(done), Look::take(&worktree, selected)))
        }));
    }

    /// Takes in what the job found. Tells whether it changed the worktree.
    fn poll(&mut self, ctx: &egui::Context, explorer: &mut Explorer) -> bool {
        let Some(result) = self.job.as_ref().and_then(Job::poll) else {
            return false;
        };
        self.job = None;
        self.acting = false;
        let (done, look) = result.unwrap_or_else(|error| (None, Err(error)));
        let changed = matches!(done, Some(Ok(())));
        if matches!(done, Some(Err(_))) {
            // The page stays with the file that this is about.
            self.next = None;
        }
        self.failed = match done {
            Some(done) => done.err().map(|error| error.to_string()),
            None => self.failed.take(),
        };
        match look {
            Ok(look) => {
                self.unread = None;
                for (_, live) in self.files.values_mut() {
                    *live = false;
                }
                let now = look.now.into_iter();
                (self.files).extend(now.map(|(path, conflict)| (path, (conflict.code, true))));
                if self.selected.is_none() {
                    self.selected = look.shown.as_ref().map(|shown| shown.path.clone());
                }
                self.shown = look.shown;
                self.take_in(explorer, look.document);
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                self.read_at = Some(format!("{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60));
            }
            Err(error) => self.unread = Some(format!("Could not read the conflicts. {error}")),
        }
        if self.outdated {
            self.refresh(ctx);
        }
        changed
    }

    /// Has the file on the page in the explorer's documents, where a tab of it has it, too:
    /// there is one text of a file, wherever it is edited.
    fn take_in(&mut self, explorer: &mut Explorer, read: Option<Document>) {
        (self.file, self.full) = (None, false);
        let Some(shown) = &self.shown else {
            return;
        };
        let told = Path::new(&shown.path);
        if read.is_none() && !explorer.documents.iter().any(|doc| doc.path == told) {
            return;
        }
        let path = explorer.spelled(told);
        // Its own tab may not have opened it yet, and has a place for it where no other file has.
        explorer.open_expected(&path);
        if explorer.current(&path).is_none() {
            let Some(mut read) = read else {
                return;
            };
            if explorer.full() {
                self.full = true;
                return;
            }
            read.path.clone_from(&path);
            explorer.expect_no_more(|file| file == path);
            explorer.documents.push(read);
            self.held.insert(path.clone());
        }
        let Some(doc) = explorer.documents.iter().find(|doc| doc.path == path) else {
            return;
        };
        let sides = [false, true].map(|incoming| shown.side(incoming).map(|s| s.name.clone()));
        let old = self.blocks.take().filter(|blocks| blocks.file == path);
        let place = place(&self.worktree, &shown.path);
        let mut blocks = old.unwrap_or_else(|| Blocks::new(&path, place));
        blocks.follow(shown.rule.as_ref(), sides, &doc.text);
        self.blocks = Some(blocks);
        self.file = Some(path);
    }

    /// The file in the editor on the page.
    pub(crate) fn file(&self) -> Option<&Path> {
        self.file.as_deref().filter(|_| self.editing)
    }

    /// Whether only the review has this document.
    pub(crate) fn holds(&self, path: &Path) -> bool {
        self.held.contains(path)
    }

    /// The formatter wrote a file that was saved with the text `before`.
    pub(crate) fn formatted(&mut self, file: &Path, before: &str, now: &Text) {
        if self.file.as_deref() == Some(file)
            && let Some(saved) = self.settles.as_mut().filter(|saved| **saved == *before)
        {
            saved.clone_from(now);
        }
    }

    /// Marks the file as resolved that was saved for it, once a look has seen what was saved.
    /// `busy` says that its formatter still runs.
    fn settle_saved(
        &mut self,
        ctx: &egui::Context,
        store: &Store,
        doc: Option<&Document>,
        busy: bool,
    ) {
        if busy || self.job.is_some() {
            return;
        }
        let Some(saved) = self.settles.take() else {
            return;
        };
        // For the file that was picked meanwhile.
        ctx.request_repaint();
        if doc.is_some_and(Document::dirty) {
            return;
        }
        // Another program or a save by itself can have written another one since.
        let same = doc.is_some_and(|doc| doc.text == *saved);
        let same = |shown: &&Shown| same && shown.text.as_ref() == Ok(&*saved);
        let shown = self.shown.as_ref().filter(same);
        let marks = |shown: &Shown| {
            let mut choices = shown.choices();
            choices.any(|(_, choice)| choice == Resolution::MarkResolved)
        };
        if shown.is_some_and(marks) {
            self.act(ctx, store, Resolution::MarkResolved);
        } else if shown.is_none_or(|shown| shown.conflict.is_some()) {
            let marked = "The file was saved, but it may still have conflict markers.";
            self.failed = Some(shown.map_or(UNMARKED, |_| marked).into());
            self.next = None;
        }
    }

    /// Draws the tab but the editor of its file, which comes under what this draws. `state`
    /// changes when something in the worktree did, which is then read again, as it is when the
    /// tab comes back into view.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        explorer: &mut Explorer,
        state: u64,
    ) -> Option<Ask> {
        let p = theme::palette(ui.ctx());
        let mut ask = None;
        self.editing = false;
        if self.poll(ui.ctx(), explorer) {
            ask = Some(Ask::Changed);
            if let Some(shown) = &self.shown {
                ui.data_mut(|d| d.remove::<usize>(place(&self.worktree, &shown.path)));
            }
        }
        let frame = ui.ctx().cumulative_frame_nr();
        let current = |(at, of): (u64, u64)| frame.saturating_sub(at) <= 1 && of == state;
        if !self.drawn.is_some_and(current) {
            // A worktree that changes all the time must not keep a slow read from ending.
            self.outdated = self.job.is_some();
            if !self.outdated {
                self.refresh(ui.ctx());
            }
        }
        self.drawn = Some((frame, state));
        let unresolved = self.files.values().filter(|(_, live)| *live).count();
        let refresh = controls::toolbar_rows(ui, p.card, |ui| {
            if let Some(at) = &self.read_at {
                let s = if unresolved == 1 { "" } else { "s" };
                ui.label(RichText::new(format!("{unresolved} unresolved conflict{s}")).strong());
                ui.label(RichText::new(format!("Snapshot captured at {at} UTC.")).weak());
            }
            controls::row_for(ui, controls::button_width(ui, "Refresh"));
            ui.button("Refresh").clicked()
        });
        if refresh {
            self.failed = None;
            self.refresh(ui.ctx());
        }
        for error in self.failed.iter().chain(&self.unread) {
            // In line with the bar above it.
            let line = egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 6));
            line.show(ui, |ui| ui.colored_label(p.destructive, error));
        }
        if self.read_at.is_none() {
            if self.unread.is_none() {
                ui.add_space(24.0);
                ui.vertical_centered(crate::motion::spinner);
            }
            return ask;
        }
        if unresolved == 0 && self.unread.is_none() {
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
        let mut chosen = None;
        egui::SidePanel::left(ui.id().with("conflict-files"))
            .default_width(220.0)
            .show_inside(ui, |ui| {
                ui.label(RichText::new("Files").strong());
                let edited = explorer.documents.iter().filter(|doc| doc.dirty());
                let edited: HashSet<&Path> = edited.map(|doc| doc.path.as_path()).collect();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (title, live) in [("Unresolved", true), ("Resolved", false)] {
                            let mut shown = (self.files.iter())
                                .filter(|(_, (_, now))| *now == live)
                                .peekable();
                            if shown.peek().is_none() {
                                continue;
                            }
                            ui.label(RichText::new(title).size(11.0).weak());
                            for (path, (code, _)) in shown {
                                let picked =
                                    self.next.as_ref().or(self.selected.as_ref()) == Some(path);
                                let kind = crate::recipes::conflict_kind(code);
                                let mut label = format!("{path}  ·  {kind}");
                                if edited.contains(Path::new(path)) {
                                    label += "  ·  Unsaved";
                                }
                                if ui.selectable_label(picked, label).clicked() {
                                    chosen = Some(path.clone());
                                }
                            }
                        }
                    });
            });
        self.next = chosen.or(self.next.take());
        if let Some(path) = (self.next).take_if(|_| self.settles.is_none() && !self.acting) {
            self.selected = Some(path);
            self.failed = None;
            self.refresh(ui.ctx());
        }
        let Some(shown) = (self.shown.as_ref()).filter(|s| self.selected.as_ref() == Some(&s.path))
        else {
            if self.job.is_some() && self.selected.is_some() {
                ui.vertical_centered(crate::motion::spinner);
            }
            return ask;
        };
        let path = &shown.path;
        let doc = (self.file.as_ref())
            .and_then(|file| explorer.documents.iter().find(|doc| doc.path == *file));
        if self.file.is_some() && doc.is_none() {
            // Its own tab was closed, and the document with it.
            self.file = None;
            if self.job.is_none() {
                self.refresh(ui.ctx());
            }
            return ask;
        }
        let dirty = doc.is_some_and(Document::dirty);
        // Edits over a file that can no longer be read are still there to be saved elsewhere.
        self.editing = doc.is_some() && (shown.text.is_ok() || dirty);
        let found = (self.blocks.as_ref().filter(|_| self.editing))
            .map_or(Some(&[][..]), |blocks| blocks.found.as_deref());
        let settled = found.is_some_and(<[Region]>::is_empty);
        let place = place(&self.worktree, path);
        let (mut selected, mut jump) = (None, None);
        // In line with the bars above it and below.
        let page = ui;
        let room = page.available_rect_before_wrap();
        let room = room.shrink2(egui::vec2(12.0, 0.0));
        let ui = &mut page.new_child(egui::UiBuilder::new().max_rect(room));
        ui.horizontal_wrapped(|ui| {
            (selected, jump) = navigation::buttons(ui, place, found.map_or(0, <[Region]>::len));
            if shown.regular && ui.button("Open file").clicked() {
                ask = Some(Ask::Open(PathBuf::from(path)));
            }
            if !self.editing {
                ui.add(egui::Label::new(RichText::new(path).monospace()).truncate())
                    .on_hover_text(path);
            }
        });
        // Until what was just saved is looked at, nobody knows anything of it.
        let looked = || doc.is_none_or(|doc| shown.text.as_ref() == Ok(&*doc.text));
        let unsure = found.is_none() || settled && shown.marked && !dirty && looked();
        if self.full {
            ui.label("Too many files are open to show this one. Close an editor tab, then press Refresh.");
        } else if shown.conflict.is_some() && unsure {
            ui.colored_label(
                p.destructive,
                if self.editing {
                    "Ruca cannot be sure where the conflicts in this file begin and end. Settle them by hand in the text. If a line that looks like a marker belongs to it, mark the file as resolved in Source Control afterwards, which asks first."
                } else {
                    "This file may hold conflict markers. Settle them in a program that can edit it, then mark it as resolved in Source Control."
                },
            );
        }
        if let Some(sides) = &shown.sides {
            for (which, side) in [("Current", &sides.current), ("Incoming", &sides.incoming)] {
                let text = format!("{which} is {}, {}.", side.name, side.about);
                ui.label(RichText::new(text).size(12.0).weak());
            }
        }
        if let Err(why) = &shown.text {
            ui.label(RichText::new(why).weak());
        }
        // Of a file that cannot be read nobody knows how its conflicts are found.
        let mark = dirty && settled && shown.text.is_ok() && shown.allows(Resolution::MarkResolved);
        let hint = if mark {
            NONE_LEFT.to_owned()
        } else {
            shown.hint()
        };
        if settled && !hint.is_empty() {
            ui.label(RichText::new(hint).weak());
        }
        let mut act = None;
        ui.horizontal_wrapped(|ui| {
            if self.settles.is_some() {
                crate::motion::spinner(ui);
            } else if mark {
                if ui.button("Save and mark as resolved").clicked() {
                    ask = Some(Ask::Save);
                }
            } else if dirty && shown.choices().next().is_some() {
                ui.label(RichText::new("Save or undo the edits before you decide.").weak());
            } else if !dirty {
                for (label, choice) in shown.choices() {
                    if ui.button(label).clicked() {
                        act = Some(choice);
                    }
                }
            }
        });
        if act.is_some() && doc.is_some_and(|doc| shown.text.as_ref() != Ok(&*doc.text)) {
            // What is on the page is not what was looked at last.
            self.failed = Some(CHANGED.into());
            self.refresh(ui.ctx());
        } else if let Some(choice) = act {
            self.act(ui.ctx(), store, choice);
        }
        if let Some(blocks) = &mut self.blocks {
            (blocks.selected, blocks.jump) = (selected, jump);
        }
        let used = ui.min_rect();
        page.advance_cursor_after_rect(used);
        ask
    }
}

/// Where the conflict is kept that was gone to last in a file.
fn place(worktree: &Path, path: &str) -> egui::Id {
    egui::Id::new(("conflict-review", worktree, path))
}

/// The editor of a file in the review. That of its own tab can be in view beside it.
pub(crate) fn editor_id(workspace: &Path, file: &Path) -> egui::Id {
    egui::Id::new(("conflict-editor", workspace, file))
}

impl Desktop {
    /// Shows a workspace's conflicts, read afresh, but after what is being settled there.
    pub(crate) fn open_conflicts(&mut self, workspace: &Path) {
        let edited = self.unsaved_in_review(workspace).is_some();
        (self.conflict_reviews)
            .retain(|of, review| of != workspace || review.acting || !review.held.is_empty());
        if let Some(review) = self.conflict_reviews.get_mut(workspace) {
            // It is read again as it is drawn. Only edits keep the page where it is.
            review.drawn = None;
            if !edited && !review.acting && review.settles.is_none() {
                (review.job, review.read_at) = (None, None);
                (review.selected, review.next) = (None, None);
                review.files.clear();
            }
        }
        let bench = self.benches.entry(workspace.to_owned()).or_default();
        bench.reveal(Tab::Conflicts);
    }

    /// Lets go of the documents that the review of the workspace needs no more. Those with edits
    /// that nothing shows get a tab of their own from `settle_tabs`.
    pub(crate) fn settle_review(&mut self) {
        let (Some(workspace), Some(explorer)) = (&self.workspace, &mut self.explorer) else {
            return;
        };
        let Some(review) = self.conflict_reviews.get_mut(workspace) else {
            return;
        };
        let tabs = self.benches.get(workspace);
        let has = |wanted: &Tab| tabs.is_some_and(|tabs| tabs.index_of(&wanted.key()).is_some());
        let open = has(&Tab::Conflicts);
        let shown = review.file.clone().filter(|_| open);
        // One that was asked about stays until the answer has closed the review.
        let asked = match &self.next {
            Some(Navigation::CloseFile { path, .. }) => Some(path),
            _ => None,
        };
        review.held.retain(|path| {
            !has(&Tab::File(path.clone()))
                && explorer.documents.iter().any(|doc| doc.path == *path)
                && ([shown.as_ref(), asked].contains(&Some(path)) || !explorer.close_saved(path))
        });
        if !open {
            if let Some(file) = review
                .selected
                .as_ref()
                .filter(|_| review.settles.is_some())
            {
                self.error = Some(format!(
                    "{file} was saved, but not marked as resolved, because the conflict review was closed before that."
                ));
            }
            review.held.clear();
            if !review.acting {
                self.conflict_reviews.remove(workspace);
            }
        }
    }

    /// The first document with unsaved edits that closing the workspace's review would lose.
    pub(crate) fn unsaved_in_review(&self, workspace: &Path) -> Option<PathBuf> {
        let open = self.workspace.as_deref() == Some(workspace);
        let review = self.conflict_reviews.get(workspace).filter(|_| open)?;
        let mut documents = self.explorer.as_ref()?.documents.iter();
        let held = documents.find(|doc| review.holds(&doc.path) && doc.dirty());
        held.map(|doc| doc.path.clone())
    }

    /// Draws the review: its files and choices, and under them the editor of one file.
    pub(crate) fn conflicts_tab(&mut self, ui: &mut Ui, workspace: &Path, focused: bool) {
        let Some(explorer) = &mut self.explorer else {
            return controls::empty_state(ui, "The folder of this workspace cannot be read.");
        };
        let review = (self.conflict_reviews.entry(workspace.to_owned()))
            .or_insert_with(|| ConflictReview::open(workspace));
        let state = self.review.file_generation;
        let ask = review.show(ui, &self.store, explorer, state);
        let file = review.file().map(Path::to_owned);
        let documents = &explorer.documents;
        let index = documents
            .iter()
            .position(|doc| Some(&doc.path) == file.as_ref());
        let doc = index.map(|index| &documents[index]);
        let formats = |doc: &Document| self.formatting.iter().any(|j| j.of(workspace, &doc.path));
        review.settle_saved(ui.ctx(), &self.store, doc, doc.is_some_and(formats));
        if focused && let Some(index) = index {
            // Another one was, until this frame.
            explorer.active = index;
        }
        match ask {
            Some(Ask::Open(file)) => self.next = Some(Navigation::File(file)),
            Some(Ask::Changed) => self.review.invalidate(),
            Some(Ask::Save) => {
                if let Some(index) = index {
                    explorer.active = index;
                    let saved = self.save_file(ui.ctx());
                    let documents = self.explorer.iter().flat_map(|e| &e.documents);
                    let text = { documents }.nth(index).map(|doc| doc.text.clone());
                    if let Some(review) = self.conflict_reviews.get_mut(workspace) {
                        review.settles = text.filter(|_| saved);
                    }
                }
            }
            None => {}
        }
        let Some(file) = file else {
            return;
        };
        let review = self.conflict_reviews.get_mut(workspace);
        let blocks = review.and_then(|review| review.blocks.take());
        // Its lines are marked over their whole width, which ends at the list of files.
        ui.set_clip_rect(ui.clip_rect().intersect(ui.available_rect_before_wrap()));
        let blocks = self.file_editor(ui, workspace, &file, focused, blocks);
        if let Some(review) = self.conflict_reviews.get_mut(workspace) {
            review.blocks = blocks;
        }
    }

    pub(crate) fn finish_conflicts(&self) {
        self.conflict_reviews
            .values()
            .for_each(ConflictReview::finish);
        self.review.finish_resolving();
    }
}

#[cfg(test)]
pub(crate) mod tests;
