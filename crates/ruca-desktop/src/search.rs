//! Finds files of the open workspace by name and by content, skipping what Git ignores.

mod content;
pub(crate) mod latest;
pub(crate) mod symbols;

use crate::Desktop;
use crate::controls::{self, RowFill};
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::navigation::Navigation;
use crate::right_sidebar::{Activity, RowAsk, explorer_row_menu};
use crate::shortcuts::{self, Command};
use crate::theme;
use crate::workbench::{go_to_line, typing};
use content::{Cut, End, Hit, MAX_HITS, Why};
use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::egui::{
    self, Align2, Color32, FontId, Frame, Key, Margin, Modifiers, Pos2, Rect, Response, Sense,
    Stroke, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use latest::{Latest, Wanted};
use ruca_workspace::{reach, spelling};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use unicode_normalization::{UnicodeNormalization, is_nfc};

/// The names listed stop here, at about 100 MB of them: those of a larger workspace are covered
/// in part.
pub(crate) const MAX_FILES: usize = 1_000_000;
/// The notes listed stop here.
const MAX_NOTES: usize = 50_000;
/// What a list says at its end when it stopped at a limit.
pub(crate) const NAMES_CUT: &str = "Only the first 1,000,000 files are listed";
const BEST_CUT: &str = "Only the best 50,000 of these are listed";
const MATCHES_CUT: &str = "Only the first 2000 matches are listed";
const LEFT_CUT: &str = "Only 200 of these files are listed";
const TIME_CUT: &str = "Stopped after 60 seconds, not all files were searched";
/// Orca's request limits: longer text is never scanned for, and a longer name query never
/// listed.
const MAX_TEXT_BYTES: usize = 8 * 1024;
const MAX_NAME_BYTES: usize = 2 * 1024;
/// Orca's limit for a query from selected text, in characters.
const MAX_SELECTED: usize = 2 * 1024;
/// The file names shown before Orca's Show all.
const NAMES_SHOWN: usize = 5;
/// And after it. Every row takes part in each frame.
const NAMES_LISTED: usize = 50_000;
/// Only the recently searched workspaces keep an in-memory draft.
const MAX_DRAFTS: usize = 64;
const TEXT_DELAY: f64 = 0.300;

/// A Git worktree starts a new set of ignore rules. Its parent folder
/// can ignore all worktrees, including the one we are searching.
fn workspace_walk(root: &Path) -> ignore::WalkBuilder {
    let repository = root.ancestors().any(|dir| dir.join(".git").exists());
    let mut walk = ignore::WalkBuilder::new(root);
    walk.require_git(repository);
    walk
}

/// The regular files under `root` in the order of their names, by path in it, and as errors the
/// folders that cannot be read. Symbolic links are not followed.
fn entries(root: &Path) -> impl Iterator<Item = Result<PathBuf, PathBuf>> + Send + '_ {
    fn unreadable(error: &ignore::Error) -> Option<&Path> {
        match error {
            ignore::Error::WithPath { path, .. } => Some(path),
            ignore::Error::WithDepth { err, .. } => unreadable(err),
            _ => None,
        }
    }
    let inside = move |path: &Path| path.strip_prefix(root).ok().map(Path::to_owned);
    workspace_walk(root)
        .hidden(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|entry| entry.file_name() != ".git")
        .build()
        .filter_map(move |entry| match entry {
            Ok(entry) if entry.file_type()?.is_file() => inside(entry.path()).map(Ok),
            Ok(_) => None,
            // What went meanwhile is not missed.
            Err(e) if e.io_error()?.kind() == io::ErrorKind::NotFound => None,
            Err(e) => inside(unreadable(&e)?).map(Err),
        })
}

/// The regular files under `root`, by path in it.
fn walk(root: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    entries(root).filter_map(Result::ok)
}

/// The Markdown files of the workspace, at most [`MAX_NOTES`]. As in Orca, notes that Git ignores
/// are among them, and folders with a dot, except `.github`, are not.
pub(crate) fn notes<'a>(
    root: &'a Path,
    stop: &'a AtomicBool,
) -> impl Iterator<Item = PathBuf> + use<'a> {
    let mut walk = ignore::WalkBuilder::new(root);
    walk.standard_filters(false).filter_entry(|entry| {
        let folder = entry.file_type().is_some_and(|kind| kind.is_dir());
        entry.depth() == 0 || !folder || has_notes(entry.file_name())
    });
    let files = regular(root, &walk).take_while(|_| !stop.load(Ordering::Relaxed));
    files.filter(|path| is_note(path)).take(MAX_NOTES)
}

/// Whether notes in a folder of this name are found.
fn has_notes(folder: &OsStr) -> bool {
    let name = folder.as_encoded_bytes();
    name == b".github" || !name.starts_with(b".") && name != b"node_modules"
}

/// Whether [`notes`] finds a file with this path in the workspace.
pub(crate) fn finds_note(path: &Path) -> bool {
    is_note(path) && path.parent().into_iter().flatten().all(has_notes)
}

/// Whether the name is one of a Markdown file.
pub(crate) fn is_note(path: &Path) -> bool {
    let kinds = ["md", "mdx", "markdown"];
    let kind = path.extension();
    kind.is_some_and(|kind| kinds.iter().any(|known| kind.eq_ignore_ascii_case(known)))
}

/// The regular files that are found, by path in `root`. Symbolic links are not followed.
fn regular<'a>(
    root: &'a Path,
    walk: &ignore::WalkBuilder,
) -> impl Iterator<Item = PathBuf> + use<'a> {
    walk.build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .filter_map(move |entry| entry.path().strip_prefix(root).ok().map(Path::to_owned))
}

/// The names of a workspace. A million of them take long to free, so many are left to a worker,
/// whoever held them last.
pub(crate) struct Names<T: Send + 'static>(Vec<T>);

impl<T: Send> From<Vec<T>> for Names<T> {
    fn from(names: Vec<T>) -> Self {
        Self(names)
    }
}

impl<T: Send> Default for Names<T> {
    fn default() -> Self {
        Self(vec![])
    }
}

impl<T: Send> std::ops::Deref for Names<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.0
    }
}

impl<T: Send> Drop for Names<T> {
    fn drop(&mut self) {
        if self.len() > 10_000 {
            let names = std::mem::take(&mut self.0);
            // Without a thread they are freed here.
            let _ = std::thread::Builder::new().spawn(move || drop(names));
        }
    }
}

/// A list of names, and whether it was cut short.
type Listing = (Names<PathBuf>, bool);

/// The files of the workspace. Ends once nobody wants them.
fn files(root: &Path, wanted: &Wanted) -> Listing {
    let mut walk = walk(root).take_while(|_| wanted.still());
    let files: Vec<PathBuf> = walk.by_ref().take(MAX_FILES).collect();
    let partial = walk.next().is_some();
    (files.into(), partial)
}

/// A name as it is compared: small letters, and composed as a keyboard types them. macOS keeps
/// the decomposed names some programs write.
pub(crate) fn fold(text: &str) -> String {
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        text.nfc().collect::<String>().to_lowercase()
    }
}

/// How well a path answers what was typed; lower is better. A file name that starts with it
/// comes first, then one that holds it, then the folders, and last the letters in order, as
/// `wbrs` finds `workbench.rs`.
fn rank(path: &Path, query: &str) -> Option<u8> {
    let whole = fold(&crate::slash_path(path));
    let name = whole.rsplit('/').next().unwrap_or_default();
    if name.starts_with(query) {
        Some(0)
    } else if name.contains(query) {
        Some(1)
    } else if whole.contains(query) {
        Some(2)
    } else {
        let mut letters = whole.chars();
        query
            .chars()
            .all(|wanted| letters.any(|letter| letter == wanted))
            .then_some(3)
    }
}

fn wanted(query: &str) -> String {
    fold(&crate::slash_path(Path::new(query.trim())))
}

/// The best `limit` answers to `query`, best first and shorter paths before longer ones, and how
/// many there are in all. For a worker: it goes through every name. Ends once nobody wants it.
fn best(files: &[PathBuf], query: &str, limit: usize, asked: &Wanted) -> (Vec<PathBuf>, usize) {
    let query = wanted(query);
    let mut ranked: Vec<_> = files
        .iter()
        .take_while(|_| asked.still())
        .filter_map(|path| Some((rank(path, &query)?, path.as_os_str().len(), path)))
        .collect();
    let total = ranked.len();
    // Putting all of them in order takes far longer than finding the few that are shown.
    if limit < total {
        ranked.select_nth_unstable(limit);
        ranked.truncate(limit);
    }
    ranked.sort();
    let paths = ranked.into_iter().map(|(_, _, path)| path.clone());
    (paths.collect(), total)
}

/// Orca's search options: Match Case, Match Whole Word, Use Regular Expression, and the
/// files to include and to exclude, globs separated by commas.
#[derive(Clone, Default, PartialEq)]
pub struct Options {
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    pub include: String,
    pub exclude: String,
}

impl Options {
    /// The pattern a line must match, or why the regular expression is no pattern.
    fn pattern(&self, query: &str) -> Result<regex::Regex, String> {
        let body = if self.regex {
            query.to_owned()
        } else {
            literal(query)
        };
        let body = if self.word {
            // As ripgrep does it: `call()` ends where no word goes on, too.
            format!(r"\b{{start-half}}(?:{body})\b{{end-half}}")
        } else {
            body
        };
        // Lines are matched one at a time, and a whole file first: ^ and $ are a line's ends.
        regex::RegexBuilder::new(&body)
            .case_insensitive(!self.case)
            .multi_line(true)
            .crlf(true)
            .build()
            .map_err(|_| "Invalid regular expression".to_owned())
    }
}

/// The pattern for `text`, with its accents and Hangul syllables composed or not: a keyboard
/// types the one, and a file can hold either.
pub(crate) fn literal(text: &str) -> String {
    let exact = regex::escape(text);
    if text.is_ascii() {
        return exact;
    }
    let form = |c: char| {
        let composed = regex::escape(c.encode_utf8(&mut [0; 4]));
        let apart: String = std::iter::once(c).nfd().collect();
        if apart.chars().eq([c]) {
            composed
        } else {
            format!("(?:{composed}|{})", regex::escape(&apart))
        }
    };
    let either: String = text.nfc().map(form).collect();
    // Some characters are never what composing gives.
    if is_nfc(text) {
        either
    } else {
        format!("(?:{exact}|{either})")
    }
}

/// A comma-separated list of globs, split where a comma is not in braces, in a class or escaped.
fn patterns(list: &str) -> Vec<String> {
    let list = crate::slash_path(Path::new(list));
    let mut patterns = vec![String::new()];
    let (mut escaped, mut braces, mut class) = (false, 0usize, false);
    for c in list.chars() {
        match c {
            _ if escaped => {}
            '[' => class = true,
            ']' => class = false,
            '{' if !class => braces += 1,
            '}' if !class => braces = braces.saturating_sub(1),
            ',' if !class && braces == 0 => {
                patterns.push(String::new());
                continue;
            }
            _ => {}
        }
        escaped = c == '\\' && !escaped;
        patterns.last_mut().expect("one at least").push(c);
    }
    let trimmed = patterns.iter().map(|glob| glob.trim().to_owned());
    trimmed.filter(|glob| !glob.is_empty()).collect()
}

/// Globs over workspace paths, read as ripgrep reads them for Orca: a line of `.gitignore`
/// each, so that a folder named takes what is inside it.
fn globs(patterns: &[String]) -> io::Result<Option<Gitignore>> {
    if patterns.is_empty() {
        return Ok(None);
    }
    let mut globs = GitignoreBuilder::new("");
    globs.allow_unclosed_class(false);
    for glob in patterns {
        let line = match glob.strip_prefix("./") {
            Some(rest) => format!("/{rest}"),
            None if glob.starts_with('#') => format!("\\{glob}"),
            None => glob.clone(),
        };
        globs
            .add_line(None, &line)
            .map_err(|_| io::Error::other(format!("Invalid file pattern: {glob}")))?;
    }
    globs.build().map(Some).map_err(io::Error::other)
}

/// The Go to File palette while it is open.
pub struct QuickOpen {
    pub query: String,
    root: PathBuf,
    /// The list of files that `shown` is from.
    listing: Weak<()>,
    /// The workspace's files opened lately, the latest first: Orca lists them first.
    recent: Vec<PathBuf>,
    /// The rows for a text, and whether the files were listed by then.
    shown: Latest<(String, bool), Shown>,
    symbols: Option<Box<symbols::Symbols>>,
}

impl QuickOpen {
    pub fn new(workspace: PathBuf, recent: Vec<PathBuf>) -> Self {
        // Closed tabs remember files deleted or renamed since.
        let (inside, mut there) = (workspace.clone(), recent.clone());
        let there = reach::within(&workspace, move || {
            there.retain(|path| inside.join(path).is_file());
            there
        });
        Self::start(workspace, there.unwrap_or(recent))
    }

    fn start(workspace: PathBuf, recent: Vec<PathBuf>) -> Self {
        Self {
            query: String::new(),
            root: workspace,
            listing: Weak::new(),
            recent,
            symbols: None,
            shown: Latest::default(),
        }
    }
}

/// Go to file's files, each with the section it is listed under.
type FileRows = Vec<(PathBuf, &'static str)>;
/// Its rows, how many other files match, and the place that the text names in the one chosen.
type Shown = (FileRows, usize, Option<Place>);
/// A line and perhaps a column, counted from one.
type Place = (usize, Option<usize>);

/// The file a query like `name.rs:42:7` is for, and the place in it. A colon can also be part
/// of a file's name, which then goes first.
fn target<'a>(files: &[PathBuf], query: &'a str) -> (&'a str, Option<Place>) {
    let query = query.trim();
    let named = |name: &str| {
        let wanted = wanted(name);
        // Not the letters in order alone: `a:42` would be found in `a:b42`.
        files
            .iter()
            .any(|path| rank(path, &wanted).is_some_and(|rank| rank < 3))
            || Path::new(name).is_absolute() && Path::new(name).is_file()
    };
    let mut name = query;
    // Two numbers at most, the last of them perhaps still to be typed.
    for _ in 0..2 {
        match name.rsplit_once(':') {
            Some((file, number))
                if !file.is_empty()
                    && number.bytes().all(|b| b.is_ascii_digit())
                    && !named(name) =>
            {
                name = file;
            }
            _ => break,
        }
    }
    (name, go_to_line::place(&query[name.len()..]))
}

/// Go to file's rows for `query`: an absolute path inside `root` that names a file, the
/// recent files that match, then the best other matches; and how many more match.
fn file_rows(
    root: &Path,
    files: &[PathBuf],
    recent: &[PathBuf],
    query: &str,
    asked: &Wanted,
) -> (FileRows, usize) {
    let query = query.trim();
    let wanted = wanted(query);
    let mut rows = vec![];
    let typed = Path::new(query);
    if typed.is_absolute()
        && reach::answers(root).is_ok()
        && let Some(inside) = spelling::within(root, typed)
        && root.join(&inside).is_file()
    {
        rows.push((spelling::on_disk(root, &inside), "Open file"));
    }
    let recent: Vec<&PathBuf> = recent
        .iter()
        .filter(|path| wanted.is_empty() || rank(path, &wanted).is_some())
        .take(5)
        .collect();
    rows.extend(recent.iter().map(|path| ((*path).clone(), "Recent")));
    let (best, total) = best(files, query, 12 + recent.len(), asked);
    let rest: Vec<PathBuf> = best
        .into_iter()
        .filter(|path| !recent.contains(&path))
        .take(12)
        .collect();
    // Paths are slow to compare, their lengths are not.
    let is_recent = |path: &&PathBuf| {
        let mut recent = recent.iter();
        recent.any(|r| r.as_os_str().len() == path.as_os_str().len() && r == path)
    };
    let listed = rest.len() + files.iter().filter(is_recent).count();
    rows.extend(rest.into_iter().map(|path| (path, "Files")));
    (rows, total.saturating_sub(listed))
}

/// What a search among all names found.
#[derive(Default)]
pub struct Found {
    /// The best ones, best first.
    pub paths: Vec<PathBuf>,
    /// How many there are in all.
    total: usize,
    /// Some file has the extension that the query ends in.
    pub extension: bool,
}

/// Where a workspace's files are searched by name. Two of them can be in view at once, each with
/// a query of its own.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Finder {
    CreateMenu,
    EmptyWorkspace,
    Explorer,
}

/// A workspace's files listed and searched off the UI thread, for Go to File, the + menu, the page
/// of an empty workspace and the Explorer.
pub struct FileList {
    pub root: PathBuf,
    job: Option<Job<Listing>>,
    pub(crate) files: Arc<Names<PathBuf>>,
    /// The workspace holds more files than were listed.
    partial: bool,
    /// Why they could not be listed.
    failed: Option<String>,
    /// For each finder, what answers a query, the best so many of them.
    found: HashMap<Finder, Latest<(String, usize), Found>>,
    /// The listing goes on as long as this list is kept.
    kept: Arc<()>,
}

impl FileList {
    pub fn start(ctx: &egui::Context, root: PathBuf) -> Self {
        let walked = root.clone();
        let (kept, wanted) = Wanted::new();
        Self {
            job: Some(Job::on(ctx, &root, move || Ok(files(&walked, &wanted)))),
            root,
            files: Arc::default(),
            partial: false,
            failed: None,
            found: HashMap::new(),
            kept,
        }
    }

    pub(crate) fn loading(&self) -> bool {
        self.job.is_some()
    }

    /// Takes the listing in once it is done; a failed one leaves no files to match.
    pub fn poll(&mut self) {
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            self.failed = result.as_ref().err().map(io::Error::to_string);
            let (files, partial) = result.unwrap_or_default();
            (self.files, self.partial) = (Arc::new(files), partial);
            self.found.clear();
        }
    }

    /// What the list of names has to say for itself, below what was found.
    pub fn note(&self) -> Option<&'static str> {
        if self.loading() {
            Some("Searching files…")
        } else {
            self.partial.then_some(NAMES_CUT)
        }
    }

    /// The best `limit` answers to `query`, and whether they are for this query. Until a worker has
    /// them, those of the last one stay, so that the list does not blink at every letter. They are
    /// only to be looked at and clicked: with `key` one was pressed that acts on the first or the
    /// marked row, and there are none but those for this query.
    pub fn find(
        &mut self,
        ctx: &egui::Context,
        finder: Finder,
        query: &str,
        limit: usize,
        key: bool,
    ) -> (Option<&Found>, bool) {
        if self.loading() {
            return (None, false);
        }
        let latest = self.found.entry(finder).or_default();
        let current = latest.ask(ctx, (query.to_owned(), limit), key, || {
            let (files, query) = (self.files.clone(), query.to_owned());
            move |wanted: &Wanted| {
                let (paths, total) = best(&files, &query, limit, wanted);
                let extension = Path::new(&query).extension();
                Found {
                    paths,
                    total,
                    extension: extension
                        .is_some_and(|e| files.iter().any(|f| f.extension() == Some(e))),
                }
            }
        });
        let known = latest.known().filter(|_| current || !key);
        (known.map(|(_, found)| found), current)
    }
}

/// What a text scan is for: the workspace, the query and the options.
type Scan = (PathBuf, String, Options);

/// What a text scan came to.
enum Outcome {
    /// The matches, and what the scan did not get to.
    Hits(Vec<Hit>, End),
    Failed(String),
    /// A limit kept the scan from running: the same input cannot do better.
    Skipped(&'static str),
}

/// Only the active draft owns a timer, a worker or results. Leaving a workspace
/// retires the old scan, even when the same query is restored a moment later.
enum ScanState {
    Waiting(f64),
    Running(Worker),
    Done(Outcome),
}

struct Worker {
    job: Job<End>,
    /// The matches found since the last frame, and those before.
    hits: mpsc::Receiver<Vec<Hit>>,
    found: Vec<Hit>,
    started: Instant,
    cancelled: Arc<AtomicBool>,
}

impl Worker {
    /// It looks at the time between two files. A read that hangs, from a network disk that is
    /// gone for example, never lets it.
    fn hangs(&self) -> bool {
        self.left().is_zero()
    }

    fn left(&self) -> Duration {
        (content::TIME_LIMIT + Duration::from_secs(5)).saturating_sub(self.started.elapsed())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Draft {
    project: PathBuf,
    workspace: PathBuf,
    pub(super) query: String,
    options: Options,
    details: bool,
    /// Only an explicit request searches file contents. Editing the query ends it.
    text: bool,
    /// The query is text selected elsewhere, which is searched for however short it is.
    selected: bool,
}

enum Focus {
    Select,
    End,
}

const SEARCH_FILES: &str = "Search files";

/// The panel shortcut and the global one, in the user's chosen bindings.
fn search_tip(ctx: &egui::Context, chords: &shortcuts::Chords) -> String {
    let mut keys: Vec<_> = [Command::Find, Command::Search]
        .into_iter()
        .filter_map(|command| shortcuts::keys(ctx, chords, command))
        .filter(|label| !label.is_empty())
        .collect();
    keys.dedup();
    if keys.is_empty() {
        SEARCH_FILES.to_owned()
    } else {
        format!("{SEARCH_FILES} ({})", keys.join(" / "))
    }
}

/// Orca's combined search field. File names are searched for as one types, while
/// a text scan waits for a pause after its request or the last option change.
#[derive(Default)]
pub struct Search {
    pub(super) draft: Draft,
    recent: VecDeque<Draft>,
    scan: Option<(Scan, ScanState)>,
    /// Orca's Show all: every file name that answers, not the first few.
    all_names: bool,
    /// Files whose lines are folded away in the text results.
    folded: HashSet<PathBuf>,
    /// The row picked by the keys or a click; none is the first that can be.
    active: Option<usize>,
    /// The highlight goes to the first text result once it arrives.
    text_first: bool,
    /// An empty, open field lasts only until the workspace changes.
    open: bool,
    focus: Option<Focus>,
    /// The match its file shows once that is open.
    chosen: Option<Hit>,
}

impl Search {
    /// Returns whether the Explorer switched to another workspace.
    pub fn select(&mut self, project: &Path, workspace: &Path) -> bool {
        let belongs = |d: &Draft| d.project == project && d.workspace == workspace;
        if belongs(&self.draft) {
            return false;
        }
        let old = std::mem::take(self);
        self.recent = old.recent;
        if !old.draft.query.trim().is_empty()
            || old.draft.details
            || old.draft.options != Options::default()
        {
            self.recent.push_front(old.draft);
            self.recent.truncate(MAX_DRAFTS);
        }
        self.draft = self
            .recent
            .iter()
            .position(belongs)
            .and_then(|index| self.recent.remove(index))
            .unwrap_or_else(|| Draft {
                project: project.to_owned(),
                workspace: workspace.to_owned(),
                ..Draft::default()
            });
        self.open = !self.draft.query.trim().is_empty();
        true
    }

    /// Removing a project also removes drafts for its linked checkouts.
    pub fn forget(&mut self, path: &Path) {
        let keep = |d: &Draft| d.workspace != path && d.project != path;
        self.recent.retain(keep);
        if !keep(&self.draft) {
            self.dismiss();
            self.draft = Draft::default();
        }
    }

    /// Orca's Find: the field takes the keyboard and searches the text it holds.
    pub fn find(&mut self) {
        self.draft.text = true;
        self.focus_query();
    }

    /// Orca's Find with text selected: its lines without their indentation, one after another.
    fn find_selected(&mut self, text: &str) {
        let mut query = String::new();
        for line in text.split(['\n', '\r']).map(str::trim) {
            if !query.is_empty() && !line.is_empty() {
                query.push(' ');
            }
            query.push_str(line);
            if query.len() > 4 * MAX_SELECTED {
                break;
            }
        }
        if let Some((end, _)) = query.char_indices().nth(MAX_SELECTED) {
            query.truncate(end);
        }
        if query.is_empty() {
            return;
        }
        self.edited();
        // It is text, not a pattern.
        self.draft.query = if self.draft.options.regex {
            regex::escape(&query)
        } else {
            query
        };
        self.draft.selected = true;
    }

    /// Whether a match in `path` waits for the editor to show it.
    pub(crate) fn waits_for(&self, path: &Path) -> bool {
        self.chosen.as_ref().is_some_and(|hit| hit.path == path)
    }

    /// Where the match chosen in `path` is in `text`, once.
    pub(crate) fn take_place(&mut self, path: &Path, text: &str) -> Option<Range<usize>> {
        let hit = self.chosen.take_if(|hit| hit.path == path)?;
        Some(hit.place(text))
    }

    /// Drops the match if another file than its own was opened, which now has the name `path`.
    pub(crate) fn opened(&mut self, told: &Path, path: &Path) {
        self.chosen.take_if(|hit| hit.path != told);
        if let Some(hit) = &mut self.chosen {
            path.clone_into(&mut hit.path);
        }
    }

    /// Ends a scan that nobody sees. The panel starts it again when it comes back.
    pub(crate) fn out_of_sight(&mut self) {
        if self.pending() {
            self.scan = None;
        }
    }

    /// A panel-local Find selects the text without starting a content scan.
    pub(super) fn focus_query(&mut self) {
        self.open = true;
        self.focus = Some(Focus::Select);
    }

    pub(super) fn dismiss(&mut self) {
        self.clear();
        self.open = false;
        self.focus = None;
    }

    fn field_id(&self) -> egui::Id {
        egui::Id::new(("explorer-search", &self.draft.workspace))
    }

    /// The tree and its empty area need a keyboard owner even if a landing
    /// page or chat beside them would otherwise take focus automatically.
    pub(super) fn tree_id(&self) -> egui::Id {
        egui::Id::new(("explorer-shell", &self.draft.workspace))
    }

    pub(super) fn register_panel(&self, ui: &Ui) {
        let rect = ui.max_rect();
        let shell = ui.interact(rect, self.tree_id(), Sense::focusable_noninteractive());
        if ui.input(|i| i.pointer.primary_pressed())
            && ui.rect_contains_pointer(rect)
            && !egui::Popup::is_any_open(ui.ctx())
        {
            shell.request_focus();
        }
        // Else egui takes the focus along with an arrow, to a button beside the rows.
        let arrows = egui::EventFilter {
            horizontal_arrows: true,
            vertical_arrows: true,
            ..Default::default()
        };
        ui.memory_mut(|m| m.set_focus_lock_filter(shell.id, arrows));
    }

    pub(super) fn tree_focused(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.has_focus(self.tree_id()))
    }

    pub(super) fn owns_focus(&self, ctx: &egui::Context) -> bool {
        let Some(id) = ctx.memory(|m| m.focused()) else {
            return false;
        };
        if id == self.field_id() || id == self.tree_id() {
            return true;
        }
        let Some(panel) = ctx.read_response(self.tree_id()) else {
            return false;
        };
        ctx.read_response(id).is_some_and(|widget| {
            widget.layer_id == panel.layer_id
                && widget.interact_rect.is_positive()
                && panel.rect.contains(widget.interact_rect.center())
        })
    }

    pub(super) fn editing_filter(&self, ctx: &egui::Context) -> bool {
        let id = self.field_id();
        ctx.memory(|m| {
            m.has_focus(id.with("files to include")) || m.has_focus(id.with("files to exclude"))
        })
    }

    pub(super) fn toggle_button(&mut self, ui: &mut Ui, chords: &shortcuts::Chords) -> Response {
        let tip = search_tip(ui.ctx(), chords);
        let button = controls::small_icon_button_tip(ui, Icon::Search, SEARCH_FILES, &tip);
        if button.clicked() {
            if self.open {
                self.dismiss();
                button.request_focus();
            } else {
                self.open = true;
                self.focus = Some(Focus::End);
            }
        }
        if !self.open
            && (!self.draft.options.include.trim().is_empty()
                || !self.draft.options.exclude.trim().is_empty())
        {
            let p = theme::palette(ui.ctx());
            ui.painter().circle_filled(
                button.rect.right_top() + vec2(-3.0, 3.0),
                2.5,
                p.foreground,
            );
        }
        button
    }

    pub fn find_in(&mut self, folder: &Path) {
        // The folder's own name, whatever it holds. In a class rather than after a backslash,
        // which is a slash on Windows.
        let mut include = String::new();
        for c in crate::slash_path(folder).chars() {
            match c {
                '\\' => include.push_str(r"\\"),
                '*' | '?' | '[' | '{' | '}' | ',' => include.extend(['[', c, ']']),
                _ => include.push(c),
            }
        }
        self.draft.options.include = format!("/{include}/**");
        self.find();
    }

    /// Back to the tree. The current workspace's options stay.
    fn clear(&mut self) {
        self.draft.query.clear();
        self.edited();
    }

    fn edited(&mut self) {
        self.draft.text = false;
        self.draft.selected = false;
        self.all_names = false;
        self.invalidate();
    }

    pub fn invalidate(&mut self) {
        self.scan = None;
        self.folded.clear();
        self.active = None;
        self.text_first = false;
    }

    /// Repeated requests during a scan or debounce leave its deadline alone.
    fn ask(&mut self) {
        self.draft.text = true;
        self.text_first = true;
        if matches!(
            self.scan,
            Some((_, ScanState::Done(Outcome::Hits(..) | Outcome::Failed(_))))
        ) {
            self.scan = None;
        }
    }

    fn pending(&self) -> bool {
        matches!(
            self.scan,
            Some((_, ScanState::Waiting(_) | ScanState::Running(_)))
        )
    }

    /// `named` once the names are listed. They go above the matches, which wait for them.
    fn advance(&mut self, ctx: &egui::Context, now: f64, named: bool) {
        let draft = &self.draft;
        if !draft.text || !draft.searchable() {
            self.scan = None;
            return;
        }
        if self
            .scan
            .as_ref()
            .is_none_or(|((root, query, options), _)| {
                *root != draft.workspace || *query != draft.query || *options != draft.options
            })
        {
            let live = (
                draft.workspace.clone(),
                draft.query.clone(),
                draft.options.clone(),
            );
            self.scan = Some((live, ScanState::Waiting(now + TEXT_DELAY)));
        }
        let (scan, state) = self.scan.as_mut().expect("scheduled above");
        if let ScanState::Running(worker) = state
            && !worker.hangs()
        {
            // One that hangs has no frame drawn for it.
            ctx.request_repaint_after(worker.left());
        }
        match state {
            ScanState::Waiting(until) if *until > now => {
                ctx.request_repaint_after_secs((*until - now) as f32);
            }
            ScanState::Waiting(_) => {
                *state = if let Some(why) = too_long(&scan.1, &scan.2) {
                    ScanState::Done(Outcome::Skipped(why))
                } else {
                    let (root, query, options) = scan.clone();
                    let cancelled = Arc::new(AtomicBool::new(false));
                    let flag = Arc::clone(&cancelled);
                    let (tx, hits) = mpsc::channel();
                    let repaint = ctx.clone();
                    let send = move |hits| {
                        let _ = tx.send(hits);
                        // A frame for every file would keep the window busy.
                        repaint.request_repaint_after(Duration::from_millis(50));
                    };
                    let job = Job::on(ctx, &scan.0, move || {
                        content::scan(&root, &query, &options, content::TIME_LIMIT, &flag, send)
                    });
                    ScanState::Running(Worker {
                        job,
                        hits,
                        found: vec![],
                        started: Instant::now(),
                        cancelled,
                    })
                };
            }
            ScanState::Running(worker) if !named && !worker.hangs() => {}
            ScanState::Running(worker) => {
                // Asked first: no match comes after the end.
                let ended = worker.job.poll().or_else(|| {
                    let end = End {
                        cut: Some(Cut::Time),
                        ..End::default()
                    };
                    worker.hangs().then_some(Ok(end))
                });
                worker.found.extend(worker.hits.try_iter().flatten());
                if let Some(ended) = ended {
                    *state = ScanState::Done(match ended {
                        Ok(end) => Outcome::Hits(std::mem::take(&mut worker.found), end),
                        Err(e) => Outcome::Failed(e.to_string()),
                    });
                }
            }
            ScanState::Done(_) => {}
        }
    }
}

/// Orca's notice for text that is not scanned for: a query or pattern over its limit.
fn too_long(query: &str, options: &Options) -> Option<&'static str> {
    if query.len() > MAX_TEXT_BYTES {
        Some("Search text is too long")
    } else if options.include.len() > MAX_TEXT_BYTES {
        Some("Include pattern is too long")
    } else if options.exclude.len() > MAX_TEXT_BYTES {
        Some("Exclude pattern is too long")
    } else {
        None
    }
}

impl Draft {
    /// Orca scans text for two characters or more: one alone matches too much to be of use,
    /// unless it is what the user selected.
    fn searchable(&self) -> bool {
        let least = if self.selected { 1 } else { 2 };
        self.query.trim().chars().count() >= least
    }
}

/// Orca's summary of the include and exclude patterns in effect, empty when there are none.
fn summary(options: &Options) -> String {
    let (include, exclude) = (options.include.trim(), options.exclude.trim());
    let parts = [
        (!include.is_empty()).then(|| format!("Include: {include}")),
        (!exclude.is_empty()).then(|| format!("Exclude: {exclude}")),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// A row of the results under the field, in Orca's order: file names, then text.
#[derive(Debug, PartialEq)]
enum Row<'a> {
    /// A section, Files or Text, and its count, empty when it has none to give.
    Heading(&'static str, String),
    Name(&'a Path),
    /// Orca's Show all, with how many names answer.
    ShowAll(usize),
    /// A muted line: no results, a section with none, too many, or a limit's notice.
    Note(&'static str),
    /// A scan that failed, and why.
    Failed(&'a str),
    /// The ask for the text; typing alone never scans it.
    SearchText,
    /// Holds the ask's place while its scan runs.
    Searching,
    /// A file with matches: how many, and whether they are folded away.
    File(&'a Path, usize, bool),
    /// A match in its line, and how many digits the file's line numbers take.
    Line(&'a Hit, usize),
    /// How many files the scan did not search, and whether they are folded away.
    Left(usize, bool),
    /// One of them, and why.
    Unsearched(&'a Path, Why),
}

/// Stands for the files not searched among those folded: no file has this path.
const LEFT: &str = "";

impl Row<'_> {
    /// The rows the keys land on and Enter or a click acts on.
    fn selectable(&self) -> bool {
        matches!(
            self,
            Row::Name(_)
                | Row::ShowAll(_)
                | Row::SearchText
                | Row::File(..)
                | Row::Line(..)
                | Row::Left(..)
                | Row::Unsearched(_, Why::Large | Why::Encoding)
        )
    }
}

/// Orca's combined rows. `names` holds the names shown, how many answer and whether the
/// listing was cut short, or nothing while there is nothing true to say of them; `text` is
/// the outcome of the scan asked for, and `running` what one that still runs has found.
fn combined_rows<'a>(
    names: Option<(&'a [PathBuf], usize, bool)>,
    text: Option<&'a Outcome>,
    running: Option<&'a [Hit]>,
    can_ask: bool,
    folded: &HashSet<PathBuf>,
) -> Vec<Row<'a>> {
    let text = text.filter(|_| running.is_none());
    // A miss on both halves is one row. Without an ask the text never ran: that is no miss.
    let no_names = names.is_some_and(|(_, total, cut)| total == 0 && !cut);
    if no_names
        && matches!(text, Some(Outcome::Hits(hits, end)) if hits.is_empty() && *end == End::default())
    {
        return vec![Row::Note("No results")];
    }
    let mut rows = vec![];
    match names {
        Some((_, 0, cut)) => rows.extend([
            Row::Heading("Files", String::new()),
            Row::Note(if cut { NAMES_CUT } else { "No files" }),
        ]),
        Some((shown, total, cut)) => {
            let count = if cut {
                format!("{total}+")
            } else {
                total.to_string()
            };
            rows.push(Row::Heading("Files", count));
            rows.extend(shown.iter().map(|path| Row::Name(path)));
            if shown.len() >= NAMES_LISTED && total > shown.len() {
                rows.push(Row::Note(BEST_CUT));
            } else if total > shown.len() {
                rows.push(Row::ShowAll(total));
            }
            if cut {
                rows.push(Row::Note(NAMES_CUT));
            }
        }
        None => {}
    }
    // More matches come after those there are, so that no row moves under the pointer.
    if let Some(hits) = running {
        if !hits.is_empty() {
            text_rows(&mut rows, hits, format!("{}+", hits.len()), folded);
        }
        rows.push(Row::Searching);
        return rows;
    }
    let heading = || Row::Heading("Text", String::new());
    match text {
        None if can_ask => rows.push(Row::SearchText),
        None => {}
        // A failure may pass; a limit settles the same input the same way again.
        Some(Outcome::Failed(why)) => {
            rows.extend([heading(), Row::Failed(why)]);
            if can_ask {
                rows.push(Row::SearchText);
            }
        }
        Some(Outcome::Skipped(why)) => rows.extend([heading(), Row::Note(why)]),
        Some(Outcome::Hits(hits, end)) => {
            // The heading is in view, the end of a long list is not.
            let count = match end.cut {
                Some(Cut::Matches) => format!("first {MAX_HITS} matches"),
                Some(Cut::Time) => {
                    let limit = content::TIME_LIMIT.as_secs();
                    format!("{}, stopped after {limit} s", hits.len())
                }
                None if hits.is_empty() => String::new(),
                None => hits.len().to_string(),
            };
            text_rows(&mut rows, hits, count, folded);
            match end.cut {
                Some(Cut::Matches) => rows.push(Row::Note(MATCHES_CUT)),
                Some(Cut::Time) => rows.push(Row::Note(TIME_CUT)),
                None if hits.is_empty() => rows.push(Row::Note("No matches")),
                None => {}
            }
            if end.left_out > 0 {
                let fold = folded.contains(Path::new(LEFT));
                rows.push(Row::Left(end.left_out, fold));
                let left = end.left.iter().filter(|_| !fold);
                rows.extend(left.map(|(path, why)| Row::Unsearched(path, *why)));
                if !fold && end.left.len() < end.left_out {
                    rows.push(Row::Note(LEFT_CUT));
                }
            }
        }
    }
    rows
}

/// The matches under a heading with their `count`, those of a file under the file.
fn text_rows<'a>(
    rows: &mut Vec<Row<'a>>,
    hits: &'a [Hit],
    count: String,
    folded: &HashSet<PathBuf>,
) {
    rows.push(Row::Heading("Text", count));
    for hits in hits.chunk_by(|a, b| a.path == b.path) {
        let path = &hits[0].path;
        let fold = folded.contains(path);
        rows.push(Row::File(path, hits.len(), fold));
        if !fold {
            let digits = hits[hits.len() - 1].line.to_string().len();
            rows.extend(hits.iter().map(|hit| Row::Line(hit, digits)));
        }
    }
}

/// Orca's highlighted row: the first text result after an ask from the keys, else the row
/// picked while it can still be, else the first that can be; never Search text while the
/// names are still to come, so Enter cannot pass over them.
fn highlighted(
    rows: &[Row],
    picked: Option<usize>,
    text_first: bool,
    names_loading: bool,
) -> Option<usize> {
    if text_first {
        let found = rows
            .iter()
            .position(|r| matches!(r, Row::File(..) | Row::Line(..)));
        return found.or_else(|| rows.iter().position(|r| matches!(r, Row::Name(_))));
    }
    picked
        .filter(|&at| rows.get(at).is_some_and(Row::selectable))
        .or_else(|| {
            rows.iter()
                .position(|r| r.selectable() && !(names_loading && matches!(r, Row::SearchText)))
        })
}

/// Where ↑ or ↓ moves the highlight: the next row that can be picked, stopping at the ends.
fn step(rows: &[Row], from: Option<usize>, down: bool) -> Option<usize> {
    let next = match (from, down) {
        (None, true) => rows.iter().position(Row::selectable),
        (None, false) => rows.iter().rposition(Row::selectable),
        (Some(at), true) => (at + 1..rows.len()).find(|&i| rows[i].selectable()),
        (Some(at), false) => rows[..at].iter().rposition(Row::selectable),
    };
    next.or(from)
}

/// Orca's preview of a line found: its start when that fits a narrow sidebar, else a few
/// words before the match after an ellipsis, so the match stays in view.
fn preview(hit: &Hit) -> (String, &str, &str) {
    let text = hit.text.as_str();
    let Some(matched) = text.get(hit.found.clone()) else {
        return (text.to_owned(), "", "");
    };
    let before = text[..hit.found.start].trim_start();
    let after = &text[hit.found.end..];
    let count = before.chars().count();
    if count + matched.chars().count() <= 26 || count <= 12 {
        let cut = if hit.cut { "…" } else { "" };
        return (format!("{cut}{before}"), matched, after);
    }
    let start = before
        .char_indices()
        .nth(count - 12)
        .map_or(0, |(at, _)| at);
    let tail = &before[start..];
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
    // The context opens on a whole word, never part of one.
    let on_word = !before[..start].chars().next_back().is_some_and(word);
    let boundary = tail
        .char_indices()
        .zip(tail.chars().skip(1))
        .find(|((_, a), b)| !word(*a) && word(*b));
    let context = match boundary {
        Some(((at, a), _)) if !on_word => &tail[at + a.len_utf8()..],
        _ => tail,
    };
    (format!("…{context}"), matched, after)
}

impl Desktop {
    /// `sidebar.search.toggle`: the Explorer's field takes the keyboard, and the text it holds
    /// is searched for, or what is selected in the editor that has the keyboard.
    pub(crate) fn find_in_files(&mut self, ctx: &egui::Context) {
        if let Some((file, id)) = self.front_editor()
            && let Some(explorer) = &self.explorer
            && let Some(doc) = explorer.documents.iter().find(|doc| doc.path == file)
            && let source = id.with("source")
            && ctx.memory(|m| m.has_focus(source))
            // What an input method composes is selected too, but not for this.
            && !typing::composing(ctx, source)
            && let Some(state) = egui::TextEdit::load_state(ctx, source)
            && let Some(range) = state.cursor.char_range()
        {
            let text = egui::TextBuffer::char_range(&doc.text, range.as_sorted_char_range());
            self.search.find_selected(text);
        }
        self.show_side(crate::side_room::Side::Right);
        self.activity = Activity::Explorer;
        self.search.find();
    }

    /// `worktree.quickOpen`: a palette over the workspace's files.
    pub(crate) fn quick_open(&mut self, ctx: &egui::Context) {
        if self.symbol_palette(ctx) {
            return;
        }
        let front = self.front_editor().map(|(file, _)| file.to_owned());
        let documents = self
            .explorer
            .iter()
            .flat_map(|explorer| &explorer.documents);
        let text = { documents }.find(|doc| Some(&doc.path) == front.as_ref());
        let text = text.map(|doc| doc.text.as_str());
        let Some(palette) = &mut self.quick_open else {
            return;
        };
        if self.plus_files.as_ref().map(|f| &f.root) != Some(&palette.root) {
            self.plus_files = Some(FileList::start(ctx, palette.root.clone()));
        }
        let names = self.plus_files.as_mut().expect("started above");
        names.poll();
        if let Some(why) = names.failed.take() {
            self.error = Some(why);
        }
        // Rows of a list before this one can name files that are gone.
        let list = Arc::downgrade(&names.kept);
        if !palette.listing.ptr_eq(&list) {
            (palette.listing, palette.shown) = (list, Latest::default());
        }
        let key = ctx.input(|i| {
            [Key::Enter, Key::ArrowUp, Key::ArrowDown]
                .iter()
                .any(|key| i.key_pressed(*key))
        });
        let place = go_to_line::row(text, &palette.query);
        let QuickOpen {
            query,
            root,
            listing: _,
            symbols: _,
            recent,
            shown,
        } = palette;
        let (chosen, closed) = controls::palette(
            ctx,
            "quick-open",
            "Go to file, #symbol or :line",
            if let Some(Err(prompt)) = &place {
                prompt
            } else if shown.known().is_none_or(|((_, listed), _)| !listed) {
                "Loading files…"
            } else {
                "No file matches."
            },
            None,
            query,
            |ui, field| ui.add(field),
            |query| {
                if query.starts_with('#') {
                    // First frame after typing the prefix. File rows cannot be chosen here.
                    ctx.request_repaint();
                    return vec![];
                }
                if let Some(place) = go_to_line::row(text, query) {
                    return place.into_iter().collect();
                }
                let before = shown.known().map(|((text, _), _)| text.clone());
                let question = (query.to_owned(), !names.loading());
                let current = shown.ask(ctx, question, key, || {
                    let (root, files) = (root.clone(), names.files.clone());
                    let (recent, query) = (recent.clone(), query.to_owned());
                    move |wanted: &Wanted| {
                        let (name, place) = target(&files, &query);
                        let (rows, more) = file_rows(&root, &files, &recent, name, wanted);
                        (rows, more, place)
                    }
                });
                if !current {
                    // The rows of the text before stay in view, but Enter is not for them.
                    let enter = |event: &egui::Event| {
                        matches!(
                            event,
                            egui::Event::Key {
                                key: Key::Enter,
                                pressed: true,
                                ..
                            }
                        )
                    };
                    ctx.input_mut(|i| i.events.retain(|event| !enter(event)));
                } else if before.is_some_and(|text| text != query) {
                    // The mark goes to the best row again, not along with one of those before.
                    let id = egui::Id::new("quick-open");
                    ctx.data_mut(|d| {
                        d.insert_temp(id, 0_usize);
                        d.remove::<egui::Id>(controls::palette_mark(id));
                    });
                }
                let Some((_, (paths, more, _))) = shown.known() else {
                    return vec![];
                };
                let mut rows: Vec<controls::PaletteRow> = paths
                    .iter()
                    .map(|(path, section)| {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        let folder = path.parent().unwrap_or(Path::new("")).to_string_lossy();
                        controls::PaletteRow {
                            section: Some(section),
                            ..controls::PaletteRow::new(name, folder)
                        }
                    })
                    .collect();
                if *more > 0 {
                    rows.push(controls::PaletteRow {
                        section: Some("Files"),
                        ..controls::PaletteRow::new(
                            format!("{more} more matches"),
                            "Type more to narrow the list",
                        )
                    });
                }
                if names.partial {
                    rows.push(controls::PaletteRow {
                        section: Some("Files"),
                        ..controls::PaletteRow::new(NAMES_CUT, "Enter a full path to open another")
                    });
                }
                rows
            },
        );
        let to_line = |palette: &mut QuickOpen| palette.query.starts_with(':');
        if chosen.is_some()
            && let Some(palette) = self.quick_open.take_if(to_line)
        {
            self.go_to_line(ctx, &palette.query);
            return;
        }
        // The rows after the files are notes: choosing one changes nothing.
        let picked = chosen.and_then(|index| {
            let palette = self.quick_open.as_ref()?;
            let ((text, _), (paths, _, place)) = palette.shown.known()?;
            let (path, _) = paths.get(index)?;
            // A row of the text before was clicked: the place is the one typed since.
            let place = if *text == palette.query {
                *place
            } else {
                let names = self.plus_files.as_ref()?;
                target(&names.files, &palette.query).1
            };
            Some((palette.root.clone(), path.clone(), place))
        });
        if let Some((root, path, place)) = picked {
            self.quick_open = None;
            if let Some((line, column)) = place
                && let Some(at) = crate::terminal::SourcePosition::from_one_based(line, column)
            {
                self.go_to(ctx, &root, &path, at);
                // A match in it may still wait, if the file was refused before.
                self.search.chosen = None;
            }
            self.next = Some(Navigation::File(path));
        } else if closed {
            self.quick_open = None;
        }
    }

    /// A modal, a popup or a text edit outside the query retains its own keys.
    pub(super) fn explorer_find_blocked(&self, ctx: &egui::Context) -> bool {
        self.renaming_entry.is_some()
            || self.form.is_some()
            || self.prompt.is_some()
            || self.quick_open.is_some()
            || self.palette.is_some()
            || self.rebinding.is_some()
            || self.board_open
            || self.search.editing_filter(ctx)
            || egui::Popup::is_any_open(ctx)
            || ctx.input(|i| {
                i.events
                    .iter()
                    .any(|event| matches!(event, egui::Event::Ime(_)))
            })
    }

    /// With the tree focused, slash opens an empty search and ordinary text seeds it.
    pub(super) fn type_in_explorer(&mut self, ctx: &egui::Context) {
        if !self.search.tree_focused(ctx)
            || !self.search.draft.query.trim().is_empty()
            || self.explorer_find_blocked(ctx)
        {
            return;
        }
        let seed = ctx.input_mut(|input| {
            let modifiers = input.modifiers;
            if modifiers.command || modifiers.ctrl || modifiers.alt {
                return None;
            }
            let typed: String = input
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            let slash = input.consume_key(Modifiers::NONE, Key::Slash);
            if !slash && (typed.trim().is_empty() || typed.contains(char::is_control)) {
                return None;
            }
            input
                .events
                .retain(|event| !matches!(event, egui::Event::Text(_)));
            Some(if typed == "/" { String::new() } else { typed })
        });
        if let Some(seed) = seed {
            self.search.edited();
            self.search.draft.query = seed;
            self.search.open = true;
            self.search.focus = Some(Focus::End);
        }
    }

    /// Orca's one search field of the Explorer and, while it holds a query, the files named
    /// like it and the text found, in place of the tree. Gives whether they cover the tree.
    pub(crate) fn explorer_search(
        &mut self,
        ui: &mut Ui,
        workspace: &Path,
        toggle: &Response,
    ) -> bool {
        if !self.search.open && self.search.draft.query.trim().is_empty() {
            return false;
        }
        self.search.open = true;
        let p = theme::palette(ui.ctx());
        let id = self.search.field_id();
        if let Some(focus) = self.search.focus.take() {
            use egui::text::{CCursor, CCursorRange};
            let end = CCursor::new(self.search.draft.query.chars().count());
            let range = match focus {
                Focus::Select => CCursorRange::two(CCursor::new(0), end),
                Focus::End => CCursorRange::one(end),
            };
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(range));
            state.store(ui.ctx(), id);
            ui.memory_mut(|m| m.request_focus(id));
        }
        let focused = ui.memory(|m| m.has_focus(id));
        // ↑ and ↓ move the highlight while the field has the keyboard, never its cursor.
        let (up, down) = if focused {
            ui.input_mut(|i| {
                let up = i.consume_key(Modifiers::NONE, Key::ArrowUp);
                (up, i.consume_key(Modifiers::NONE, Key::ArrowDown))
            })
        } else {
            (false, false)
        };
        let search = &mut self.search;
        let listing = self.plus_files.as_ref().filter(|f| f.root == workspace);
        let names_wait =
            search.draft.query.len() <= MAX_NAME_BYTES && listing.is_none_or(|f| f.job.is_some());
        let busy = !search.draft.query.trim().is_empty() && (names_wait || search.pending());
        let mut cleared = false;
        let field = Frame::new()
            .inner_margin(Margin {
                left: 8,
                right: 8,
                top: 2,
                bottom: 6,
            })
            .show(ui, |ui| {
                let field = controls::strip(ui, 28.0, 0.0, |ui| {
                    let shell = ui.max_rect();
                    let color = if focused { p.ring } else { p.input };
                    let fill = ui.visuals().text_edit_bg_color();
                    let stroke = Stroke { width: 1.0, color };
                    ui.painter()
                        .rect(shell, theme::RADIUS, fill, stroke, egui::StrokeKind::Inside);
                    let options = &search.draft.options;
                    let filters = summary(options);
                    // Orca keeps the options in view while they narrow the search, and
                    // otherwise under the pointer or with the keyboard.
                    let shown = !search.draft.query.is_empty()
                        || options.case
                        || options.word
                        || options.regex
                        || search.draft.details
                        || !filters.is_empty()
                        || focused
                        || ui.rect_contains_pointer(shell);
                    // A near-minimum sidebar leaves the query the room; Escape still clears.
                    let clear = shell.width() > 240.0;
                    let options_width = if clear { 132.0 } else { 102.0 };
                    let right = options_width + if busy { 18.0 } else { 0.0 } + 10.0;
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(8.0);
                    ui.add(icons::widget(Icon::Search, 12.0, p.muted_foreground));
                    ui.add_space(6.0);
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut search.draft.query)
                            .id(id)
                            .frame(false)
                            .margin(Margin::ZERO)
                            .font(theme::sans(12.0))
                            .hint_text("Search")
                            .desired_width(ui.available_width() - right),
                    );
                    ui.add_space(6.0);
                    if busy {
                        ui.add(crate::motion::Spinner::new().size(12.0));
                        ui.add_space(6.0);
                    }
                    if shown {
                        if clear {
                            let action = if search.draft.query.is_empty() {
                                "Close search"
                            } else {
                                "Clear search"
                            };
                            cleared = field_button(ui, id, Icon::Close, action, None).clicked();
                            ui.add_space(6.0);
                        }
                        let options = &mut search.draft.options;
                        for (on, icon, name) in [
                            (&mut options.case, Icon::CaseSensitive, "Match Case"),
                            (&mut options.word, Icon::WholeWord, "Match Whole Word"),
                            (&mut options.regex, Icon::Regex, "Use Regular Expression"),
                        ] {
                            if field_button(ui, id, icon, name, Some(*on)).clicked() {
                                *on = !*on;
                            }
                            ui.add_space(2.0);
                        }
                        let details = match filters.as_str() {
                            "" => "Toggle search details".to_owned(),
                            filters => format!("Toggle search details ({filters})"),
                        };
                        let open = search.draft.details || !filters.is_empty();
                        if field_button(ui, id, Icon::ListFilter, &details, Some(open)).clicked() {
                            search.draft.details = !search.draft.details;
                        }
                    }
                    field
                });
                if search.draft.details {
                    let options = &mut search.draft.options;
                    for (name, hint, patterns) in [
                        (
                            "files to include",
                            "e.g. *.ts, src/**",
                            &mut options.include,
                        ),
                        (
                            "files to exclude",
                            "e.g. *.min.js, dist/**",
                            &mut options.exclude,
                        ),
                    ] {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(name)
                                .size(11.0)
                                .color(p.muted_foreground),
                        );
                        ui.add_space(4.0);
                        ui.add(
                            egui::TextEdit::singleline(patterns)
                                .id(id.with(name))
                                .hint_text(hint)
                                .font(theme::sans(12.0))
                                .desired_width(f32::INFINITY),
                        );
                    }
                }
                field
            })
            .inner;
        if field.changed() {
            search.edited();
        }
        // Escape first clears a query, then returns focus to the disclosure.
        let escape = field.lost_focus()
            && !egui::Popup::is_any_open(ui.ctx())
            && !ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))))
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if cleared || escape {
            if search.draft.query.is_empty() {
                search.dismiss();
                toggle.request_focus();
                return false;
            }
            search.clear();
            field.request_focus();
        }
        // Enter acts on the highlighted row; Command-Enter asks for the text.
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let ask = field.has_focus()
            && ui.input(|i| i.modifiers.command_only() && i.key_pressed(Key::Enter));
        let query = search.draft.query.clone();
        if query.trim().is_empty() {
            return false;
        }

        // The names: the workspace listed off the UI thread, ranked as Go to File ranks them.
        if self.plus_files.as_ref().map(|f| f.root.as_path()) != Some(workspace) {
            self.plus_files = Some(FileList::start(ui.ctx(), workspace.to_owned()));
        }
        let files = self.plus_files.as_mut().expect("started above");
        files.poll();
        // Orca lists no names for a query this long: an empty list would read as none found.
        let skipped = query.len() > MAX_NAME_BYTES;
        let partial = files.partial;
        let limit = if search.all_names {
            NAMES_LISTED
        } else {
            NAMES_SHOWN
        };
        let key = enter || ask || up || down;
        let found = if skipped {
            None
        } else {
            files.find(ui.ctx(), Finder::Explorer, &query, limit, key).0
        };
        let names_loading = !skipped && found.is_none();
        let names = found.map(|found| (&found.paths[..], found.total, partial));

        let can_ask = search.draft.searchable();
        if ask && can_ask {
            search.ask();
        }
        search.advance(ui.ctx(), ui.input(|i| i.time), !names_loading);
        let (text, running) = match &search.scan {
            None => (None, None),
            Some((_, ScanState::Done(found))) => (Some(found), None),
            Some((_, ScanState::Running(worker))) if !names_loading => {
                (None, Some(&worker.found[..]))
            }
            Some(_) => (None, Some(&[][..])),
        };
        let list = combined_rows(names, text, running, can_ask, &search.folded);

        let mut active = highlighted(&list, search.active, search.text_first, names_loading);
        if up || down {
            active = step(&list, active, down);
            search.active = active;
            search.text_first = false;
        }
        if focused {
            tell(ui, id, &list, active, &query);
        }
        let heights: Vec<f32> = list
            .iter()
            .enumerate()
            .map(|(at, row)| height(row, at))
            .collect();
        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        let mut picked = if enter { active } else { None };
        let mut menu_action = None;
        let menu_key = focused && ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10));
        // Drawn a screenful at a time: Show all and a scan can list thousands of rows.
        egui::ScrollArea::vertical()
            .id_salt(("explorer-search-results", workspace))
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                // Orca's list pads 4 points above the rows and 8 below.
                ui.set_height(heights.iter().sum::<f32>() + 12.0);
                if (up || down)
                    && let Some(at) = active
                {
                    let top = ui.max_rect().top() + 4.0 + heights[..at].iter().sum::<f32>();
                    let rows = top..=top + heights[at];
                    ui.scroll_to_rect(Rect::from_x_y_ranges(ui.max_rect().x_range(), rows), None);
                }
                Frame::new()
                    .inner_margin(Margin::symmetric(8, 0))
                    .show(ui, |ui| {
                        let (mut top, mut placed) = (4.0, false);
                        for (at, row) in list.iter().enumerate() {
                            let bottom = top + heights[at];
                            if bottom >= viewport.min.y && top <= viewport.max.y {
                                if !placed {
                                    ui.add_space(top);
                                    placed = true;
                                }
                                let response = if let Row::Name(path) = row {
                                    let response = ui
                                        .push_id((workspace, *path), |ui| {
                                            draw_row(ui, row, at, active == Some(at), &query, fill)
                                        })
                                        .inner;
                                    // A filtered hit cannot include a hidden tree selection.
                                    crate::workbench::file_drop::row(
                                        response,
                                        workspace,
                                        path,
                                        Some(&[]),
                                    )
                                } else {
                                    draw_row(ui, row, at, active == Some(at), &query, fill)
                                };
                                if response.clicked() {
                                    picked = Some(at);
                                }
                                if let Row::Name(path) = row
                                    && let Some(action) = name_menu(
                                        &response,
                                        &field,
                                        workspace,
                                        path,
                                        menu_key && active == Some(at),
                                        self.file_copy.ready(),
                                    )
                                {
                                    menu_action = Some((path.to_path_buf(), action));
                                }
                            } else if placed {
                                break;
                            }
                            top = bottom;
                        }
                    });
            });

        if let Some((path, action)) = menu_action {
            // New entries and inline rename must be visible in the tree.
            if matches!(action, RowAsk::Create(..) | RowAsk::Rename(..))
                && let Some(explorer) = &mut self.explorer
            {
                self.search.dismiss();
                explorer.reveal(&path);
                self.tree_scroll = Some(path);
            }
            self.explorer_action(ui.ctx(), workspace, action);
            return true;
        }
        enum Pick {
            Open(PathBuf, Option<Hit>),
            ShowAll,
            Ask,
            Fold(PathBuf),
        }
        let pick = picked.and_then(|at| match &list[at] {
            Row::Name(path) | Row::Unsearched(path, _) => {
                Some(Pick::Open(path.to_path_buf(), None))
            }
            Row::Line(hit, _) => Some(Pick::Open(hit.path.clone(), Some((*hit).clone()))),
            Row::File(path, ..) => Some(Pick::Fold(path.to_path_buf())),
            Row::Left(..) => Some(Pick::Fold(LEFT.into())),
            Row::ShowAll(_) => Some(Pick::ShowAll),
            Row::SearchText => Some(Pick::Ask),
            _ => None,
        });
        if picked.is_some() {
            search.active = picked;
            search.text_first = false;
            ui.ctx().request_repaint();
        }
        // A row that stays in the results keeps the keyboard in the field, as Orca's do.
        if enter && matches!(pick, Some(Pick::ShowAll | Pick::Ask | Pick::Fold(_))) {
            field.request_focus();
        }
        match pick {
            Some(Pick::Open(path, hit)) => {
                search.chosen = hit;
                self.next = Some(Navigation::File(path));
            }
            // Show all goes with its row, so the highlight starts again from the top.
            Some(Pick::ShowAll) => (search.all_names, search.active) = (true, None),
            Some(Pick::Ask) => search.ask(),
            Some(Pick::Fold(path)) if search.folded.contains(&path) => {
                search.folded.remove(&path);
            }
            Some(Pick::Fold(path)) => {
                search.folded.insert(path);
            }
            None => {}
        }
        true
    }
}

/// Virtualized rows move as results arrive. A menu belongs to the path
/// that opened it, never the row at its old index.
fn name_menu(
    response: &Response,
    field: &Response,
    workspace: &Path,
    path: &Path,
    keyboard: bool,
    can_paste: bool,
) -> Option<RowAsk> {
    let id = field.id.with(("file-menu", path));
    let ctx = &response.ctx;
    if keyboard {
        field.surrender_focus();
        egui::Popup::open_id(ctx, id);
    }
    let mut popup = egui::Popup::context_menu(response).id(id);
    // Shift+F10 has no pointer position to anchor the menu to.
    if popup.is_open() && egui::Popup::position_of_id(ctx, id).is_none() {
        popup = popup.at_position(response.rect.left_bottom());
    }
    let menu = popup.show(|ui| explorer_row_menu(ui, workspace, path, None, &[], can_paste))?;
    if menu.response.should_close()
        && matches!(
            menu.inner,
            None | Some(RowAsk::Copy(..) | RowAsk::CopyPaths(..) | RowAsk::Paste(..))
        )
        && !menu.response.clicked_elsewhere()
    {
        field.request_focus();
    }
    menu.inner
}

/// Orca's icon button of the search field: a toggle, filled while on, or a plain action.
fn field_button(
    ui: &mut Ui,
    field: egui::Id,
    icon: Icon,
    label: &str,
    on: Option<bool>,
) -> Response {
    // The spinner before these controls disappears as a scan completes.
    // A press and release can straddle that frame. Keep the same hit target.
    let size = vec2(24.0, 24.0);
    let (_, bounds) = ui.allocate_space(size);
    let rect = ui.layout().align_size_within_rect(size, bounds);
    let response = ui.interact(rect, field.with(label), Sense::click());
    response.widget_info(|| match on {
        Some(on) => WidgetInfo::selected(WidgetType::Button, true, on, label),
        None => WidgetInfo::labeled(WidgetType::Button, true, label),
    });
    let p = theme::palette(ui.ctx());
    let (on, hot) = (on == Some(true), response.hovered() || response.has_focus());
    if on || hot {
        let wash = p.wash(if on { 0.15 } else { 0.08 });
        ui.painter().rect_filled(rect, theme::RADIUS, wash);
    }
    let ink = if on || hot {
        p.foreground
    } else {
        p.muted_foreground
    };
    let glyph = Rect::from_center_size(rect.center(), vec2(12.0, 12.0));
    icons::paint(ui.painter(), glyph, icon, ink);
    response.on_hover_text(label)
}

/// A row's height with the room above it: Orca sets the text section and each file a
/// little apart from the rows before them.
fn height(row: &Row, at: usize) -> f32 {
    match row {
        Row::Heading("Text", _) if at > 0 => 30.0,
        Row::File(..) => 28.0,
        Row::Line(..) => 20.0,
        _ => 24.0,
    }
}

/// A path's file name, and the folder it is in, empty at the workspace's top.
fn name_and_folder(path: &Path) -> (String, String) {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let folder = path.parent().unwrap_or(Path::new("")).display().to_string();
    (name.into_owned(), folder)
}

/// What a row says to assistive technology, as Orca labels its options.
fn row_label(row: &Row, query: &str) -> String {
    match row {
        Row::Heading(name, _) => (*name).to_owned(),
        Row::Name(path) => name_and_folder(path).0,
        Row::ShowAll(total) => format!("Show all {total}"),
        Row::Note(note) => (*note).to_owned(),
        Row::Failed(_) => "Search failed".to_owned(),
        Row::SearchText => format!("Search text for \"{query}\""),
        Row::Searching => "Searching…".to_owned(),
        Row::File(path, count, folded) => {
            let (name, folder) = name_and_folder(path);
            let matches = if *count == 1 { "match" } else { "matches" };
            let state = if *folded { "collapsed" } else { "expanded" };
            match folder.as_str() {
                "" => format!("{name}, {count} {matches}, {state}"),
                folder => format!("{name}, {folder}, {count} {matches}, {state}"),
            }
        }
        Row::Line(hit, _) => {
            let (before, matched, after) = preview(hit);
            let shown = format!("{before}{matched}{after}");
            format!("Line {}: {}", hit.line, shown.trim())
        }
        Row::Left(count, folded) => {
            let state = if *folded { "collapsed" } else { "expanded" };
            format!("{}, {state}", not_searched(*count))
        }
        Row::Unsearched(path, why) => {
            format!("{}, not searched: {}", path.display(), why.text())
        }
    }
}

/// Tells a screen reader what was found, as the headings count it, and the marked row.
fn tell(ui: &Ui, field: egui::Id, rows: &[Row], active: Option<usize>, query: &str) {
    // The counts go up all the while it runs.
    let runs = rows.contains(&Row::Searching);
    let found = rows.iter().filter_map(|row| match row {
        Row::Searching => Some(row_label(row, query)),
        _ if runs => None,
        Row::Heading(name, count) if !count.is_empty() => Some(format!("{name} {count}")),
        Row::Note(_) | Row::Failed(_) => Some(row_label(row, query)),
        _ => None,
    });
    let mut found = found.collect::<Vec<_>>().join(", ");
    if !found.is_empty() {
        found.insert_str(0, "Search: ");
    }
    controls::say(ui, field.with("found"), &found);
    let Some(at) = active else { return };
    let row = match &rows[at] {
        Row::Name(path) => {
            let (name, folder) = name_and_folder(path);
            [name, folder].join(", ").trim_end_matches(", ").to_owned()
        }
        row => row_label(row, query),
    };
    let place = |rows: &[Row]| rows.iter().filter(|row| row.selectable()).count();
    controls::say_row(ui, field, &row, place(&rows[..at]), place(rows));
}

fn not_searched(count: usize) -> String {
    let files = if count == 1 { "file" } else { "files" };
    format!("{count} {files} not searched")
}

/// One elided line in `font` from parts in their own colors, a marked part on Orca's
/// highlight. Gives the width it took.
fn marked(
    ui: &Ui,
    left_center: Pos2,
    max_width: f32,
    font: FontId,
    parts: &[(&str, Color32, bool)],
) -> f32 {
    let p = theme::palette(ui.ctx());
    // Orca's --annotation-highlight at 30%.
    let amber = if p.dark {
        Color32::from_rgb(0xfb, 0xbf, 0x24)
    } else {
        icons::AMBER
    };
    let mut job = LayoutJob::default();
    for &(text, color, on) in parts {
        let background = if on {
            amber.gamma_multiply(0.3)
        } else {
            Color32::TRANSPARENT
        };
        let format = TextFormat {
            font_id: font.clone(),
            color,
            background,
            ..Default::default()
        };
        job.append(text, 0.0, format);
    }
    job.wrap = TextWrapping {
        max_width: max_width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let size = galley.size();
    let at = pos2(left_center.x, left_center.y - size.y / 2.0);
    ui.painter().galley(at, galley, p.foreground);
    size.x
}

/// Draws one row of the results, returning its click and menu target.
fn draw_row(
    ui: &mut Ui,
    row: &Row,
    at: usize,
    active: bool,
    query: &str,
    fill: RowFill,
) -> Response {
    let p = theme::palette(ui.ctx());
    let (fg, muted) = (p.foreground, p.muted_foreground);
    let size = if matches!(row, Row::Line(..)) {
        20.0
    } else {
        24.0
    };
    ui.add_space(height(row, at) - size);
    let label = row_label(row, query);
    let (rect, response) = if row.selectable() {
        controls::row(ui, size, active, true, fill, &label)
    } else {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), size), Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &label));
        (rect, response)
    };
    let (left, middle, right) = (rect.left() + 8.0, rect.center().y, rect.right() - 8.0);
    let line = |ui: &Ui, x: f32, to: f32, text: &str, size: f32, color: Color32| {
        controls::text(ui, pos2(x, middle), to - x, text, theme::sans(size), color)
    };
    let icon = |ui: &Ui, icon: Icon| {
        let rect = Rect::from_center_size(pos2(left + 7.0, middle), vec2(14.0, 14.0));
        icons::paint(ui.painter(), rect, icon, muted);
    };
    let at_right = |ui: &Ui, text: &str| {
        let font = theme::sans(11.0);
        ui.painter()
            .text(pos2(right, middle), Align2::RIGHT_CENTER, text, font, muted)
    };
    match row {
        Row::Heading(name, count) => {
            let count = at_right(ui, count);
            line(ui, left, count.left() - 8.0, name, 11.0, muted);
        }
        Row::Name(path) => {
            let (name, folder) = name_and_folder(path);
            icon(ui, crate::file_icons::for_path(&name));
            // The query where the name holds it, as Orca marks what matched in a name.
            let wanted = query.trim().to_ascii_lowercase();
            let found = (!wanted.is_empty())
                .then(|| name.to_ascii_lowercase().find(&wanted))
                .flatten()
                .map_or(0..0, |start| start..start + wanted.len());
            let parts = [
                (&name[..found.start], fg, false),
                (&name[found.clone()], fg, true),
                (&name[found.end..], fg, false),
            ];
            let from = pos2(left + 20.0, middle);
            let used = marked(ui, from, right - from.x, theme::sans(12.0), &parts);
            line(ui, from.x + used + 6.0, right, &folder, 11.0, muted);
        }
        Row::ShowAll(_) => {
            let color = if active || response.hovered() {
                fg
            } else {
                muted
            };
            line(ui, left, right, &label, 12.0, color);
        }
        Row::Note(note) => {
            line(ui, left, right, note, 12.0, muted);
        }
        Row::Failed(_) => {
            line(ui, left, right, &label, 12.0, p.destructive);
        }
        Row::SearchText => {
            icon(ui, Icon::Search);
            let keys = if cfg!(target_os = "macos") {
                "⌘↵"
            } else {
                "Ctrl+↵"
            };
            let keys = at_right(ui, keys);
            line(ui, left + 20.0, keys.left() - 6.0, &label, 12.0, fg);
        }
        Row::Searching => {
            line(ui, left + 20.0, right, &label, 12.0, muted);
        }
        Row::File(path, count, _) => {
            let (name, folder) = name_and_folder(path);
            icon(ui, crate::file_icons::for_path(&name));
            let count = at_right(ui, &count.to_string());
            let used = line(ui, left + 20.0, count.left() - 6.0, &name, 12.0, fg);
            line(
                ui,
                left + 26.0 + used,
                count.left() - 6.0,
                &folder,
                11.0,
                muted,
            );
        }
        Row::Left(count, _) => {
            line(ui, left, right, &not_searched(*count), 12.0, muted);
        }
        Row::Unsearched(path, why) => {
            let (name, folder) = name_and_folder(path);
            icon(ui, crate::file_icons::for_path(&name));
            let why = at_right(ui, why.text());
            let to = why.left() - 6.0;
            let used = line(ui, left + 20.0, to, &name, 12.0, muted);
            line(ui, left + 26.0 + used, to, &folder, 11.0, muted);
        }
        Row::Line(hit, digits) => {
            // Orca's line numbers end in one column per file, at its 28-point indent.
            let font = theme::sans(11.0);
            let digit = ui.fonts(|fonts| fonts.glyph_width(&font, '0'));
            let number = rect.left() + 28.0 + *digits as f32 * digit;
            let shown = hit.line.to_string();
            ui.painter().text(
                pos2(number, middle),
                Align2::RIGHT_CENTER,
                shown,
                font,
                muted,
            );
            let (before, matched, after) = preview(hit);
            let parts = [
                (before.as_str(), muted, false),
                (matched, fg, true),
                (after, muted, false),
            ];
            let from = pos2(number + 4.0, middle);
            marked(ui, from, right - from.x, theme::sans(12.0), &parts);
        }
    }
    let tip = match row {
        Row::Name(path) | Row::File(path, ..) | Row::Unsearched(path, _) => {
            path.display().to_string()
        }
        Row::Note(note) => (*note).to_owned(),
        Row::Line(hit, _) => format!("{}:{}", hit.path.display(), hit.line),
        Row::Failed(why) => (*why).to_owned(),
        _ => String::new(),
    };
    let response = if tip.is_empty() {
        response
    } else {
        response.on_hover_text(tip)
    };
    // Orca's copy menus of the text found.
    let copy = match row {
        Row::File(path, ..) => Some(("Copy Path", path.display().to_string())),
        Row::Line(hit, _) => Some((
            "Copy Line Path",
            format!("{}#L{}", hit.path.display(), hit.line),
        )),
        _ => None,
    };
    if let Some((item, value)) = copy {
        response.context_menu(|ui| {
            if ui.button(item).clicked() {
                crate::toast::copy(ui.ctx(), value.clone(), "path");
                ui.close();
            }
        });
    }
    response
}

#[cfg(test)]
mod window_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;
    use std::fs;

    fn files(root: &Path) -> (Vec<PathBuf>, bool) {
        let (_kept, asked) = Wanted::new();
        let (files, partial) = super::files(root, &asked);
        (files.to_vec(), partial)
    }

    fn matches(files: &[PathBuf], query: &str, limit: usize) -> Vec<PathBuf> {
        let (_kept, asked) = Wanted::new();
        best(files, query, limit, &asked).0
    }

    fn file_rows(
        root: &Path,
        files: &[PathBuf],
        recent: &[PathBuf],
        query: &str,
    ) -> (FileRows, usize) {
        let (_kept, asked) = Wanted::new();
        super::file_rows(root, files, recent, query, &asked)
    }

    /// Everything the scan finds, and how it ended.
    fn grep(root: &Path, query: &str, options: &Options) -> io::Result<(Vec<Hit>, End)> {
        let mut found = vec![];
        let running = AtomicBool::new(false);
        let end = content::scan(
            root,
            query,
            options,
            content::TIME_LIMIT,
            &running,
            |hits| {
                found.extend(hits);
            },
        )?;
        Ok((found, end))
    }

    #[test]
    fn a_query_names_a_place_after_the_file_unless_the_file_has_the_colon() {
        let files = ["src/name.rs", "log:42", "b/a:b42"].map(PathBuf::from);
        for (query, name, place) in [
            ("name.rs", "name.rs", None),
            (" src/name.rs:42 ", "src/name.rs", Some((42, None))),
            ("name.rs:42:7", "name.rs", Some((42, Some(7)))),
            // While it is typed, the file stays listed.
            ("name.rs:", "name.rs", None),
            ("name.rs:42:", "name.rs", Some((42, None))),
            ("other.rs:3", "other.rs", Some((3, None))),
            ("name.rs:x", "name.rs:x", None),
            // Some tools count columns from zero.
            ("name.rs:1:0", "name.rs", Some((1, Some(0)))),
            ("log:42", "log:42", None),
            ("log:4", "log:4", None),
            ("log:42:7", "log:42", Some((7, None))),
            ("log:42:7:2", "log:42", Some((7, Some(2)))),
            ("log:77", "log", Some((77, None))),
            // Its letters are in `b/a:b42` in this order, but that is no reason.
            ("a:42", "a", Some((42, None))),
        ] {
            assert_eq!(target(&files, query), (name, place), "{query}");
        }
    }

    #[test]
    fn go_to_file_lists_recents_first_counts_the_rest_and_opens_absolute_paths() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("main.rs"), "").unwrap();
        let files: Vec<PathBuf> = (0..20)
            .map(|n| PathBuf::from(format!("src/mod{n}.rs")))
            .chain([PathBuf::from("main.rs")])
            .collect();
        let recent = vec![PathBuf::from("src/mod7.rs")];
        let (rows, more) = file_rows(root.path(), &files, &recent, "");
        assert_eq!(rows[0], (PathBuf::from("src/mod7.rs"), "Recent"));
        assert_eq!(
            rows.iter().filter(|(p, _)| p.ends_with("mod7.rs")).count(),
            1
        );
        assert_eq!(rows.len() + more, files.len());
        // Only what is shown is put in order, and it is the same as of a whole ordered list.
        let ordered = matches(&files, "", usize::MAX);
        assert_eq!(matches(&files, "", 5), ordered[..5]);
        // A recent file that does not match stays out.
        let (rows, _) = file_rows(root.path(), &files, &recent, "main");
        assert_eq!(rows, [(PathBuf::from("main.rs"), "Files")]);
        let typed = root.path().join("main.rs").display().to_string();
        let (rows, _) = file_rows(root.path(), &files, &recent, &typed);
        assert_eq!(rows[0], (PathBuf::from("main.rs"), "Open file"));
        if cfg!(not(target_os = "linux")) {
            // The disk finds it in any letter case, and tells its name.
            let (rows, _) = file_rows(root.path(), &files, &recent, &typed.to_uppercase());
            assert_eq!(rows[0], (PathBuf::from("main.rs"), "Open file"));
        }
        let (rows, _) = file_rows(root.path(), &files, &recent, "/elsewhere/main.rs");
        assert!(rows.iter().all(|(_, section)| *section != "Open file"));
    }

    #[test]
    fn go_to_file_says_what_it_has_not_listed_and_offers_only_files_that_are_there()
    -> std::io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let workspace = h.state().workspace.clone().unwrap();
        fs::write(workspace.join("kept.rs"), "")?;
        let recent = vec!["gone.rs".into(), "kept.rs".into()];
        let mut palette = QuickOpen::new(workspace.clone(), recent);
        assert_eq!(palette.recent, [PathBuf::from("kept.rs")]);
        // A listing that still runs has not missed anything yet.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let mut names = FileList::start(&h.ctx, workspace);
        names.job = Some(Job::start(&h.ctx, move || {
            let _ = wait.recv();
            Ok((vec!["kept.rs".into()].into(), true))
        }));
        h.state_mut().plus_files = Some(names);
        palette.query = "nothing".into();
        h.state_mut().quick_open = Some(palette);
        h.run_steps(3);
        h.get_by_label("Loading files…");
        assert!(h.query_by_label("No file matches.").is_none());
        go.send(()).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while h.query_by_label(NAMES_CUT).is_none() {
            assert!(std::time::Instant::now() < until, "no note");
            h.run_steps(2);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Ok(())
    }

    #[test]
    fn files_are_listed_ranked_and_searched_without_what_git_ignores() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let write = |path: &str, bytes: &[u8]| {
            let full = root.path().join(path);
            fs::create_dir_all(full.parent().unwrap())?;
            fs::write(full, bytes)
        };
        write(".gitignore", b"target/\n")?;
        write(".git/config", b"needle")?;
        write("target/out.txt", b"needle")?;
        write("src/workbench.rs", b"one\n  A Needle here\n")?;
        write("src/deep/bench.rs", b"needle\nneedle again\n")?;
        write("image.bin", b"needle\0")?;

        let (mut listed, partial) = files(root.path());
        listed.sort();
        let names: Vec<_> = listed.iter().map(|p| crate::slash_path(p)).collect();
        assert_eq!(
            names,
            [
                ".gitignore",
                "image.bin",
                "src/deep/bench.rs",
                "src/workbench.rs"
            ]
        );
        assert!(!partial);

        // A name that starts with the text comes first, and letters in order still find a file.
        assert_eq!(
            matches(&listed, "bench", 2),
            [
                PathBuf::from("src/deep/bench.rs"),
                PathBuf::from("src/workbench.rs")
            ]
        );
        assert_eq!(
            matches(&listed, "deep", 9),
            [PathBuf::from("src/deep/bench.rs")]
        );
        assert_eq!(
            matches(&listed, "WBrs", 9),
            [PathBuf::from("src/workbench.rs")]
        );
        assert_eq!(
            matches(&listed, "src/deep/bench", 9),
            [PathBuf::from("src/deep/bench.rs")]
        );
        let native = Path::new("src").join("deep");
        assert_eq!(
            matches(&listed, &native.to_string_lossy(), 9),
            [PathBuf::from("src/deep/bench.rs")]
        );
        assert!(matches(&listed, "zzz", 9).is_empty());

        let (hits, end) = grep(root.path(), "NEEDLE", &Options::default())?;
        let found: Vec<_> = hits
            .iter()
            .map(|hit| (crate::slash_path(&hit.path), hit.line, hit.text.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("src/deep/bench.rs".into(), 1, "needle"),
                ("src/deep/bench.rs".into(), 2, "needle again"),
                ("src/workbench.rs".into(), 2, "A Needle here"),
            ]
        );
        assert_eq!(end, End::default());
        // The match is kept where it lands in the line as shown, trimmed.
        assert_eq!(hits[2].found, 2..8);

        // Orca's options: case, whole words, a regular expression, and globs.
        let count = |query: &str, options: Options| -> io::Result<usize> {
            Ok(grep(root.path(), query, &options)?.0.len())
        };
        let case = Options {
            case: true,
            ..Default::default()
        };
        assert_eq!(count("Needle", case)?, 1);
        let word = Options {
            word: true,
            ..Default::default()
        };
        assert_eq!(count("need", word)?, 0);
        let regex = Options {
            regex: true,
            ..Default::default()
        };
        assert_eq!(count("^needle$", regex.clone())?, 1);
        assert!(grep(root.path(), "(", &regex).is_err());
        let include = Options {
            include: "src/deep/**".into(),
            ..Default::default()
        };
        assert_eq!(count("needle", include)?, 2);
        let native = Options {
            include: native.join("**").display().to_string(),
            ..Default::default()
        };
        assert_eq!(count("needle", native)?, 2);
        let exclude = Options {
            exclude: "deep".into(),
            ..Default::default()
        };
        assert_eq!(count("needle", exclude)?, 1);
        let named = Options {
            include: "*.rs".into(),
            ..Default::default()
        };
        assert_eq!(count("needle", named)?, 3);
        Ok(())
    }

    #[test]
    fn a_worktree_in_an_ignored_folder_of_its_project_is_listed_and_searched() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let project = root.path().join("project");
        // As Ruca makes the folder for worktrees in a project.
        let fix = project.join(".ruca/worktrees/fix");
        let plain = root.path().join("plain");
        fs::create_dir_all(project.join(".git"))?;
        fs::create_dir_all(fix.join("src"))?;
        fs::create_dir(&plain)?;
        fs::write(project.join(".ruca/worktrees/.gitignore"), "*\n")?;
        fs::write(fix.join(".git"), "gitdir: elsewhere\n")?;
        // Its own rules count, also in a folder of it. So do those of one that Git does not know.
        for folder in [&fix, &plain] {
            fs::write(folder.join(".gitignore"), "*.log\n")?;
            fs::write(folder.join("b.log"), "needle")?;
            fs::write(folder.join("c.rs"), "needle")?;
        }
        fs::write(fix.join("src/a.rs"), "needle")?;
        fs::write(fix.join("src/a.log"), "needle")?;
        for (folder, expected) in [
            (&fix, &["c.rs", "src/a.rs"][..]),
            (&fix.join("src"), &["a.rs"]),
            (&plain, &["c.rs"]),
        ] {
            let (hits, end) = grep(folder, "needle", &Options::default())?;
            let paths = hits.iter().map(|hit| crate::slash_path(&hit.path));
            assert_eq!(paths.collect::<Vec<_>>(), expected);
            assert_eq!(end, End::default());
            let (mut listed, _) = files(folder);
            listed.retain(|path| path != Path::new(".gitignore"));
            assert_eq!(listed, hits.into_iter().map(|h| h.path).collect::<Vec<_>>());
        }
        Ok(())
    }

    /// The order of the names as it was while the window ranked them itself.
    fn ranked_before(files: &[PathBuf], query: &str, limit: usize) -> Vec<PathBuf> {
        let query = wanted(query);
        let mut ranked: Vec<_> = files
            .iter()
            .filter_map(|path| Some((rank(path, &query)?, path.as_os_str().len(), path)))
            .collect();
        ranked.sort();
        ranked.truncate(limit);
        ranked.into_iter().map(|(.., path)| path.clone()).collect()
    }

    #[test]
    fn a_worker_finds_the_same_names_in_the_same_order_and_the_last_of_very_many() {
        let decomposed: String = "문서/회의록 계획.md".nfd().collect();
        let mut names: Vec<PathBuf> = (0..120_000)
            .map(|n| format!("app/{:02}/mod{n}.rs", n % 40).into())
            .collect();
        names.extend(["web/zoom.ts", "zoom", ".github/zoom.yml", &decomposed].map(Into::into));
        let files = Arc::new(Names::from(names));
        let ctx = egui::Context::default();
        let mut list = FileList::start(&ctx, "/w".into());
        (list.job, list.files) = (None, files.clone());
        for (query, limit) in [
            ("", 5),
            ("zoom", 6),
            ("web/zoom.ts", 5),
            ("MOD11", 5),
            ("a3m7", 5),
            ("계획", 5),
            ("mod1", 50_000),
            ("nothing", 5),
        ] {
            while !list.find(&ctx, Finder::CreateMenu, query, limit, true).1 {}
            let (found, _) = list.find(&ctx, Finder::CreateMenu, query, limit, true);
            let found = found.unwrap();
            assert_eq!(found.paths, ranked_before(&files, query, limit), "{query}");
            let all = files
                .iter()
                .filter(|path| rank(path, &wanted(query)).is_some());
            assert_eq!(found.total, all.count(), "{query}");
            assert_eq!(found.extension, query == "web/zoom.ts");
        }
        // Each of the places has its own answer.
        while !list.find(&ctx, Finder::Explorer, "zoom", 5, true).1 {}
        let (found, current) = list.find(&ctx, Finder::CreateMenu, "nothing", 5, false);
        assert!(current && found.unwrap().paths.is_empty());
    }

    #[test]
    fn many_names_are_freed_on_another_thread_whoever_held_them_last() {
        struct Name(mpsc::Sender<std::thread::ThreadId>);
        impl Drop for Name {
            fn drop(&mut self) {
                let _ = self.0.send(std::thread::current().id());
            }
        }
        for (count, here) in [(3, true), (10_001, false)] {
            let (tell, freed) = mpsc::channel();
            let names: Vec<_> = (0..count).map(|_| Name(tell.clone())).collect();
            drop(tell);
            drop(Arc::new(Names::from(names)));
            let threads: Vec<_> = freed.iter().collect();
            assert_eq!(threads.len(), count);
            let me = std::thread::current().id();
            assert!(threads.iter().all(|id| (*id == me) == here));
        }
    }

    #[test]
    fn a_listing_that_nobody_wants_any_more_ends() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("a"), "")?;
        let (kept, asked) = Wanted::new();
        assert_eq!(super::files(root.path(), &asked).0.len(), 1);
        drop(kept);
        assert!(super::files(root.path(), &asked).0.is_empty());
        Ok(())
    }

    #[test]
    fn a_name_is_found_however_its_letters_are_composed() {
        let decomposed: String = "문서/Café 계획.md".nfd().collect();
        let files = [PathBuf::from(&decomposed), PathBuf::from("other.md")];
        for typed in ["계획", "CAFÉ", "문서/"] {
            assert_eq!(matches(&files, typed, 9), files[..1], "{typed}");
            let (rows, more) = file_rows(Path::new("/w"), &files, &files[..1], typed);
            assert_eq!((rows.len(), more), (1, 0), "{typed}");
        }
    }

    #[test]
    fn globs_name_the_files_ripgrep_would_take() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        for path in [
            "top.ts",
            "src/a.ts",
            "src/deep/b.tsx",
            "src/a,b {c}/c.rs",
            "vendor/d.ts",
            "src/vendor/e.ts",
        ] {
            let full = root.path().join(path);
            fs::create_dir_all(full.parent().unwrap())?;
            fs::write(full, "needle\r\n")?;
        }
        let find = |include: &str, exclude: &str| {
            let options = Options {
                regex: true,
                include: include.into(),
                exclude: exclude.into(),
                ..Default::default()
            };
            // The line's end is found in a file with Windows line endings too.
            let (hits, _) = grep(root.path(), "needle$", &options)?;
            let paths = hits.iter().map(|hit| crate::slash_path(&hit.path));
            io::Result::Ok(paths.map(Cow::into_owned).collect::<Vec<_>>())
        };
        assert_eq!(find("", "")?.len(), 6);
        assert_eq!(
            find("**/*.ts", "")?,
            ["src/a.ts", "src/vendor/e.ts", "top.ts", "vendor/d.ts"]
        );
        assert_eq!(find("src/**/*.ts", "")?, ["src/a.ts", "src/vendor/e.ts"]);
        assert_eq!(
            find("*.{tsx,rs}", "")?,
            ["src/a,b {c}/c.rs", "src/deep/b.tsx"]
        );
        assert_eq!(find("**/*.ts", "**/vendor/**")?, ["src/a.ts", "top.ts"]);
        assert_eq!(find("*.ts, !vendor", "")?, ["src/a.ts", "top.ts"]);
        assert_eq!(find("./vendor", "")?, ["vendor/d.ts"]);
        assert_eq!(
            find("[", "").unwrap_err().to_string(),
            "Invalid file pattern: ["
        );
        let mut search = Search::default();
        search.find_in(Path::new("vendor"));
        assert_eq!(find(&search.draft.options.include, "")?, ["vendor/d.ts"]);
        // The brackets would otherwise stand for the first folder.
        let mut folders = vec!["s", "src/a,b {c}", "[src]", "[!a]"];
        if cfg!(unix) {
            folders.extend([r"a\b", "a*?"]);
        }
        for folder in folders {
            fs::create_dir_all(root.path().join(folder))?;
            fs::write(root.path().join(folder).join("c.rs"), "needle\n")?;
            search.find_in(Path::new(folder));
            let include = &search.draft.options.include;
            assert_eq!(find(include, "")?, [format!("{folder}/c.rs")], "{include}");
        }
        Ok(())
    }

    fn hit(path: &str, line: usize, text: &str, word: &str) -> Hit {
        let at = text.find(word).unwrap_or(0);
        Hit::of(Path::new(path), line, text, at..at + word.len())
    }

    #[test]
    fn search_tooltip_lists_bound_shortcuts_once() {
        use shortcuts::{Bound, Chord};
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |_| {});
        let mut bindings = shortcuts::Chords::new();
        let local = shortcuts::keys(&ctx, &bindings, Command::Find).unwrap();
        let global = shortcuts::keys(&ctx, &bindings, Command::Search).unwrap();
        assert_eq!(
            search_tip(&ctx, &bindings),
            format!("Search files ({local} / {global})")
        );
        let chord = Chord::of(Command::Find, Modifiers::NONE, Key::F6).unwrap();
        for command in [Command::Find, Command::Search] {
            bindings.insert(shortcuts::name(command), Bound::One(chord.clone()));
        }
        assert_eq!(search_tip(&ctx, &bindings), "Search files (F6)");
        for command in [Command::Find, Command::Search] {
            bindings.insert(shortcuts::name(command), Bound::Many(vec![]));
        }
        assert_eq!(search_tip(&ctx, &bindings), "Search files");
    }

    #[test]
    fn explicit_text_search_waits_for_the_last_option_edit_and_cancels_stale_work() {
        let root = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut search = Search::default();
        search.select(root.path(), root.path());
        search.draft.query = "needle".into();
        search.advance(&ctx, 0.0, true);
        assert!(search.scan.is_none(), "typing only filters file names");

        search.ask();
        search.advance(&ctx, 1.0, true);
        search.draft.options.include = "*.rs".into();
        search.advance(&ctx, 1.2, true);
        search.ask();
        search.advance(&ctx, 1.499, true);
        assert!(matches!(search.scan, Some((_, ScanState::Waiting(_)))));
        search.advance(&ctx, 1.5, true);
        let Some((_, ScanState::Running(worker))) = &search.scan else {
            panic!("a duplicate request must not extend the timer");
        };
        let cancelled = worker.cancelled.clone();
        search.draft.options.case = true;
        search.advance(&ctx, 1.6, true);
        assert!(cancelled.load(Ordering::Relaxed));
        assert!(matches!(search.scan, Some((_, ScanState::Waiting(_)))));
        search.edited();
        search.advance(&ctx, 2.0, true);
        assert!(search.scan.is_none());
    }

    #[test]
    fn a_search_that_hangs_has_a_frame_to_end_in() {
        let (root, ctx) = (tempfile::tempdir().unwrap(), egui::Context::default());
        let mut search = Search::default();
        search.select(root.path(), root.path());
        search.draft.query = "needle".into();
        search.ask();
        search.advance(&ctx, 0.0, false);
        let (_go, wait) = mpsc::channel::<()>();
        let (_send, hits) = mpsc::channel();
        let stuck = move || {
            let _ = wait.recv();
            Ok(End::default())
        };
        search.scan.as_mut().unwrap().1 = ScanState::Running(Worker {
            job: Job::start(&ctx, stuck),
            hits,
            found: vec![],
            started: Instant::now() - Duration::from_secs(50),
            cancelled: Default::default(),
        });
        for named in [false, false, false, true] {
            let output = ctx.run(Default::default(), |ctx| search.advance(ctx, 0.0, named));
            let wait = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            assert!(wait <= Duration::from_secs(15), "{wait:?}");
        }
        let Some((_, ScanState::Running(worker))) = &mut search.scan else {
            panic!("it still runs");
        };
        worker.started -= Duration::from_secs(15);
        search.advance(&ctx, 0.0, false);
        assert!(matches!(search.scan, Some((_, ScanState::Done(_)))));
    }

    #[test]
    fn recent_drafts_are_bounded_and_removing_a_project_forgets_its_linked_checkouts() {
        let mut search = Search::default();
        let project = Path::new("project");
        for n in 0..=MAX_DRAFTS {
            search.select(project, &PathBuf::from(n.to_string()));
            search.draft.query = format!("query {n}");
        }
        search.select(project, Path::new("0"));
        assert_eq!(search.recent.len(), MAX_DRAFTS);
        assert!(search.draft.query.is_empty());
        search.select(project, Path::new("1"));
        assert_eq!(search.draft.query, "query 1");
        search.find_in(Path::new("src"));
        search.select(project, Path::new("2"));
        assert_eq!(search.draft.options.include, "");
        search.select(project, Path::new("1"));
        assert_eq!(search.draft.options.include, "/src/**");
        assert!(search.draft.text);
        search.forget(Path::new("2"));
        search.select(project, Path::new("2"));
        assert!(search.draft.query.is_empty());
        search.select(project, Path::new("1"));
        search.forget(project);
        assert!(search.recent.is_empty());
        assert!(search.draft.query.is_empty());
    }

    #[test]
    fn the_rows_list_names_as_typed_and_text_once_asked_for() {
        let paths: Vec<PathBuf> = (0..7)
            .map(|n| PathBuf::from(format!("src/plan{n}.md")))
            .collect();
        let none = HashSet::new();
        let first = || Row::Name(Path::new("src/plan0.md"));
        // Typing lists five names with Show all, and offers the text without scanning it.
        let rows = combined_rows(Some((&paths[..5], 7, false)), None, None, true, &none);
        assert_eq!(rows[..2], [Row::Heading("Files", "7".into()), first()]);
        assert_eq!(rows[6..], [Row::ShowAll(7), Row::SearchText]);
        // One character is too little to scan for; a listing cut short counts with a plus.
        let rows = combined_rows(Some((&paths[..1], 1, true)), None, None, false, &none);
        assert_eq!(rows[..2], [Row::Heading("Files", "1+".into()), first()]);
        assert_eq!(rows[2..], [Row::Note(NAMES_CUT)]);
        // While names load there is nothing to say of them; a running scan holds its place.
        assert_eq!(
            combined_rows(None, None, Some(&[]), true, &none),
            [Row::Searching]
        );
        // A miss on both halves is one row; a miss on one says so in its section.
        let missed = Outcome::Hits(vec![], End::default());
        let rows = combined_rows(Some((&[], 0, false)), Some(&missed), None, true, &none);
        assert_eq!(rows, [Row::Note("No results")]);
        let rows = combined_rows(
            Some((&paths[..1], 1, false)),
            Some(&missed),
            None,
            true,
            &none,
        );
        assert_eq!(
            rows[2..],
            [Row::Heading("Text", String::new()), Row::Note("No matches")]
        );
        // Lines come under their file, which folds them away; the count says the scan stopped.
        let hits = vec![
            hit("a.rs", 3, "needle", "needle"),
            hit("a.rs", 12, "needle", "needle"),
            hit("b.rs", 1, "needle", "needle"),
        ];
        // What a scan has found so far stands above the place of what is still to come.
        let rows = combined_rows(Some((&[], 0, false)), None, Some(&hits), true, &none);
        assert_eq!(rows[2], Row::Heading("Text", "3+".into()));
        assert_eq!((rows.len(), &rows[8]), (9, &Row::Searching));
        let end = End {
            cut: Some(Cut::Time),
            left: vec![("c.log".into(), Why::Large)],
            left_out: 2,
        };
        let found = Outcome::Hits(hits, end);
        let rows = combined_rows(Some((&[], 0, false)), Some(&found), None, true, &none);
        assert_eq!(
            rows[..2],
            [Row::Heading("Files", String::new()), Row::Note("No files")]
        );
        assert_eq!(
            rows[2],
            Row::Heading("Text", "3, stopped after 60 s".into())
        );
        assert_eq!(rows[3], Row::File(Path::new("a.rs"), 2, false));
        assert!(matches!(rows[5], Row::Line(hit, 2) if hit.line == 12));
        assert_eq!(
            rows[8..],
            [
                Row::Note(TIME_CUT),
                Row::Left(2, false),
                Row::Unsearched(Path::new("c.log"), Why::Large),
                Row::Note(LEFT_CUT)
            ]
        );
        let folded = HashSet::from([PathBuf::from("a.rs"), PathBuf::from(LEFT)]);
        let rows = combined_rows(None, Some(&found), None, true, &folded);
        assert_eq!(rows.last(), Some(&Row::Left(2, true)));
        assert_eq!(
            rows[1..3],
            [
                Row::File(Path::new("a.rs"), 2, true),
                Row::File(Path::new("b.rs"), 1, false)
            ]
        );
        // A failure offers the scan again; a limit settles it with its notice.
        let failed = Outcome::Failed("Invalid regular expression".into());
        let rows = combined_rows(None, Some(&failed), None, true, &none);
        assert_eq!(
            rows[1..],
            [Row::Failed("Invalid regular expression"), Row::SearchText]
        );
        let skipped = Outcome::Skipped("Search text is too long");
        let rows = combined_rows(None, Some(&skipped), None, true, &none);
        assert_eq!(
            rows,
            [
                Row::Heading("Text", String::new()),
                Row::Note("Search text is too long")
            ]
        );
    }

    #[test]
    fn the_highlight_starts_on_the_first_row_it_can_and_the_keys_stop_at_the_ends() {
        let paths = [PathBuf::from("a.md"), PathBuf::from("b.md")];
        let none = HashSet::new();
        // Files, a.md, b.md, Search text.
        let rows = combined_rows(Some((&paths[..], 2, false)), None, None, true, &none);
        assert_eq!(highlighted(&rows, None, false, false), Some(1));
        assert_eq!(step(&rows, Some(1), false), Some(1));
        assert_eq!(step(&rows, Some(2), true), Some(3));
        assert_eq!(step(&rows, Some(3), true), Some(3));
        assert_eq!(step(&rows, None, false), Some(3));
        // While the names load, Enter cannot pass over them to the text.
        let loading = combined_rows(None, None, None, true, &none);
        assert_eq!(highlighted(&loading, None, false, true), None);
        assert_eq!(highlighted(&loading, None, false, false), Some(0));
        // After an ask from the keys the highlight goes to the first text result; a row picked
        // that can no longer be gives way to the first.
        let found = vec![hit("c.md", 1, "a needle", "needle")];
        let found = Outcome::Hits(found, End::default());
        let rows = combined_rows(
            Some((&paths[..], 2, false)),
            Some(&found),
            None,
            true,
            &none,
        );
        assert_eq!(highlighted(&rows, Some(2), true, false), Some(4));
        assert_eq!(highlighted(&rows, Some(3), false, false), Some(1));
    }

    #[test]
    fn a_long_line_is_previewed_from_a_few_whole_words_before_its_match() {
        let short = hit("a", 1, "let x = needle;", "needle");
        assert_eq!(preview(&short), ("let x = ".to_owned(), "needle", ";"));
        let long = "let configuration_value = compute(alpha, needle)";
        let long = hit("a", 1, long, "needle");
        assert_eq!(preview(&long), ("…alpha, ".to_owned(), "needle", ")"));
        // Something before a match too long to be kept whole is left out, too.
        let line = format!("{}{}", "a".repeat(40), "b".repeat(900));
        let long = Hit::of(Path::new("a"), 1, &line, 40..940);
        let (before, matched, after) = preview(&long);
        assert_eq!((before.as_str(), matched.len(), after), ("…", 500, ""));
    }

    #[test]
    fn text_is_scanned_for_from_two_characters_and_under_orca_s_limits() {
        let typed = |query: &str| Draft {
            query: query.into(),
            ..Default::default()
        };
        assert!(!typed(" a ").searchable());
        assert!(typed("ab").searchable());
        let at_limit = "x".repeat(MAX_TEXT_BYTES);
        let over = "x".repeat(MAX_TEXT_BYTES + 1);
        assert_eq!(too_long(&at_limit, &Options::default()), None);
        assert_eq!(
            too_long(&over, &Options::default()),
            Some("Search text is too long")
        );
        let include = Options {
            include: over.clone(),
            ..Default::default()
        };
        assert_eq!(
            too_long("ab", &include),
            Some("Include pattern is too long")
        );
        let exclude = Options {
            exclude: over,
            ..Default::default()
        };
        assert_eq!(
            too_long("ab", &exclude),
            Some("Exclude pattern is too long")
        );
        let both = Options {
            include: "src/**".into(),
            exclude: "dist/**".into(),
            ..Default::default()
        };
        assert_eq!(summary(&both), "Include: src/** · Exclude: dist/**");
    }
}
