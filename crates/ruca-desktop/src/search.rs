//! Finds files of the open workspace by name and by content, skipping what Git ignores.

use crate::Desktop;
use crate::controls::{self, RowFill};
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::navigation::Navigation;
use crate::theme;
use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::egui::{
    self, Align2, Color32, FontId, Frame, Key, Margin, Modifiers, Pos2, Rect, Response, Sense,
    Stroke, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Listing and searching stop here: a larger workspace is covered in part.
const MAX_FILES: usize = 50_000;
const MAX_HITS: usize = 1_000;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Orca's request limits: longer text is never scanned for, and a longer name query never
/// listed.
const MAX_TEXT_BYTES: usize = 8 * 1024;
const MAX_NAME_BYTES: usize = 2 * 1024;
/// The file names shown before Orca's Show all.
const NAMES_SHOWN: usize = 5;

/// The regular files under `root`, by path in it. Symbolic links are not followed.
fn walk(root: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .filter_map(move |entry| entry.path().strip_prefix(root).ok().map(Path::to_owned))
}

/// The files of the workspace, and whether the list was cut short.
pub fn files(root: &Path) -> (Vec<PathBuf>, bool) {
    let mut walk = walk(root);
    let files: Vec<PathBuf> = walk.by_ref().take(MAX_FILES).collect();
    let partial = walk.next().is_some();
    (files, partial)
}

/// How well a path answers what was typed; lower is better. A file name that starts with it
/// comes first, then one that holds it, then the folders, and last the letters in order, as
/// `wbrs` finds `workbench.rs`.
fn rank(path: &Path, query: &str) -> Option<u8> {
    let whole = path.to_string_lossy().to_ascii_lowercase();
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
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

/// The best `limit` answers to `query`, best first and shorter paths before longer ones.
pub fn matches(files: &[PathBuf], query: &str, limit: usize) -> Vec<PathBuf> {
    let query = query.trim().to_ascii_lowercase();
    let mut ranked: Vec<_> = files
        .iter()
        .filter_map(|path| Some((rank(path, &query)?, path.as_os_str().len(), path)))
        .collect();
    ranked.sort();
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, _, path)| path.clone())
        .collect()
}

#[derive(Debug, PartialEq)]
pub struct Hit {
    pub path: PathBuf,
    /// Counted from one.
    pub line: usize,
    pub text: String,
    /// Where in `text` the line matched, in bytes.
    pub found: Range<usize>,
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
            regex::escape(query)
        };
        let body = if self.word {
            format!(r"\b(?:{body})\b")
        } else {
            body
        };
        // Lines are matched one at a time, and a whole file first: ^ and $ are a line's ends.
        regex::RegexBuilder::new(&body)
            .case_insensitive(!self.case)
            .multi_line(true)
            .size_limit(1 << 20)
            .build()
            .map_err(|_| "Invalid regular expression".to_owned())
    }
}

/// A comma-separated list of globs as patterns over a workspace path: `*` within a folder,
/// `**` across folders, and a glob without a slash also matching a name anywhere.
fn globs(list: &str) -> Vec<regex::Regex> {
    list.split(',')
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .filter_map(|glob| {
            let mut body = String::new();
            let mut chars = glob.trim_start_matches("./").chars().peekable();
            while let Some(c) = chars.next() {
                match c {
                    '*' if chars.peek() == Some(&'*') => {
                        chars.next();
                        body.push_str(".*");
                    }
                    '*' => body.push_str("[^/]*"),
                    '?' => body.push_str("[^/]"),
                    c => body.push_str(&regex::escape(&c.to_string())),
                }
            }
            // A folder named alone takes what is inside it.
            let tail = if glob.contains('*') { "" } else { "(/.*)?" };
            let anywhere = if glob.contains('/') { "^" } else { "(^|.*/)" };
            regex::Regex::new(&format!("{anywhere}{body}{tail}$")).ok()
        })
        .collect()
}

/// The lines under `root` that match `query` as `options` say, and whether the search
/// stopped at its limit. Binary files and files over 1 MiB are skipped.
// shortcut: one thread reads every file on each search, search in parallel or keep an index when workspaces outgrow it.
pub fn grep(root: &Path, query: &str, options: &Options) -> io::Result<(Vec<Hit>, bool)> {
    let pattern = options.pattern(query).map_err(io::Error::other)?;
    let (include, exclude) = (globs(&options.include), globs(&options.exclude));
    let mut hits = Vec::new();
    for path in walk(root).take(MAX_FILES) {
        let shown = path.to_string_lossy();
        if (!include.is_empty() && !include.iter().any(|g| g.is_match(&shown)))
            || exclude.iter().any(|g| g.is_match(&shown))
        {
            continue;
        }
        let full = root.join(&path);
        if fs::metadata(&full).map_or(true, |meta| meta.len() > MAX_FILE_BYTES) {
            continue;
        }
        let Ok(bytes) = fs::read(&full) else { continue };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        if text.contains('\0') || !pattern.is_match(text) {
            continue;
        }
        for (index, line) in text.lines().enumerate() {
            let Some(found) = pattern.find(line) else {
                continue;
            };
            if hits.len() == MAX_HITS {
                return Ok((hits, true));
            }
            // The line is shown trimmed and cut short; the match is kept where it lands there.
            let lead = line.len() - line.trim_start().len();
            let shown: String = line.trim().chars().take(200).collect();
            let at = |byte: usize| byte.saturating_sub(lead).min(shown.len());
            hits.push(Hit {
                path: path.clone(),
                line: index + 1,
                found: at(found.start())..at(found.end()),
                text: shown,
            });
        }
    }
    Ok((hits, false))
}

/// The Go to File palette while it is open.
pub struct QuickOpen {
    query: String,
    root: PathBuf,
    /// The listing in flight; a finished job must not be asked again.
    listing: Option<Job<(Vec<PathBuf>, bool)>>,
    files: Vec<PathBuf>,
    /// The workspace's files opened lately, the latest first: Orca lists them first.
    recent: Vec<PathBuf>,
    /// The text the rows were ranked for, the rows with their sections, and how many other
    /// files match.
    shown: Option<(String, FileRows, usize)>,
}

impl QuickOpen {
    /// Opens the palette and lists the workspace's files on a worker thread.
    pub fn start(ctx: &egui::Context, workspace: PathBuf, recent: Vec<PathBuf>) -> Self {
        let root = workspace.clone();
        Self {
            query: String::new(),
            root,
            listing: Some(Job::start(ctx, move || Ok(files(&workspace)))),
            files: vec![],
            recent,
            shown: None,
        }
    }
}

/// Go to file's files, each with the section it is listed under.
type FileRows = Vec<(PathBuf, &'static str)>;

/// Go to file's rows for `query`: an absolute path inside `root` that names a file, the
/// recent files that match, then the best other matches; and how many more match.
fn file_rows(root: &Path, files: &[PathBuf], recent: &[PathBuf], query: &str) -> (FileRows, usize) {
    let query = query.trim();
    let wanted = query.to_ascii_lowercase();
    let mut rows = vec![];
    let typed = Path::new(query);
    if typed.is_absolute()
        && let Ok(inside) = typed.strip_prefix(root)
        && root.join(inside).is_file()
    {
        rows.push((inside.to_owned(), "Open file"));
    }
    let recent: Vec<&PathBuf> = recent
        .iter()
        .filter(|path| wanted.is_empty() || rank(path, &wanted).is_some())
        .take(5)
        .collect();
    rows.extend(recent.iter().map(|path| ((*path).clone(), "Recent")));
    let best = matches(files, query, 12 + recent.len());
    let rest: Vec<PathBuf> = best
        .into_iter()
        .filter(|path| !recent.contains(&path))
        .take(12)
        .collect();
    let total = files.iter().filter(|p| rank(p, &wanted).is_some()).count();
    let listed = rest.len() + files.iter().filter(|p| recent.contains(p)).count();
    rows.extend(rest.into_iter().map(|path| (path, "Files")));
    (rows, total.saturating_sub(listed))
}

/// A workspace's files listed off the UI thread, for the searches of the + menu and the
/// Explorer.
pub struct FileList {
    pub root: PathBuf,
    job: Option<Job<(Vec<PathBuf>, bool)>>,
    pub files: Vec<PathBuf>,
    /// The workspace holds more files than were listed.
    partial: bool,
    /// Every file that answers a query, best first, kept while the query stays.
    ranked: Option<(String, Vec<PathBuf>)>,
}

impl FileList {
    pub fn start(ctx: &egui::Context, root: PathBuf) -> Self {
        let walked = root.clone();
        Self {
            root,
            job: Some(Job::start(ctx, move || Ok(files(&walked)))),
            files: vec![],
            partial: false,
            ranked: None,
        }
    }

    /// Takes the listing in once it is done; a failed one leaves no files to match.
    pub fn poll(&mut self) {
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            (self.files, self.partial) = result.unwrap_or_default();
            self.ranked = None;
        }
    }

    /// Every file that answers `query`, best first. The Explorer draws them each frame, so
    /// they are ranked once per query.
    fn ranked(&mut self, query: &str) -> &[PathBuf] {
        if self
            .ranked
            .as_ref()
            .is_none_or(|(ranked, _)| ranked != query)
        {
            let all = matches(&self.files, query, usize::MAX);
            self.ranked = Some((query.to_owned(), all));
        }
        &self.ranked.as_ref().expect("ranked above").1
    }
}

/// What a text scan is for: the workspace, the query and the options.
type Scan = (PathBuf, String, Options);
/// The lines a scan found, and whether it stopped at its limit.
type Lines = (Vec<Hit>, bool);

/// What a text scan came to.
enum Found {
    /// The lines found, and whether the scan stopped at its limit.
    Hits(Vec<Hit>, bool),
    Failed(String),
    /// A limit kept the scan from running: the same input cannot do better.
    Skipped(&'static str),
}

/// Orca's one search field of the Explorer: file names as it is typed, the text of the
/// files once that is asked for.
#[derive(Default)]
pub struct Search {
    pub query: String,
    options: Options,
    /// Orca's search details: the include and exclude fields shown.
    details: bool,
    /// Orca's text intent: the workspace whose text was asked for. Editing the query ends
    /// it, so typing alone never scans contents.
    text: Option<PathBuf>,
    /// The scan in flight, and what it is for.
    job: Option<(Scan, Job<Lines>)>,
    /// The last scan's outcome, and what it was for.
    found: Option<(Scan, Found)>,
    /// Orca's Show all: every file name that answers, not the first few.
    all_names: bool,
    /// Files whose lines are folded away in the text results.
    folded: HashSet<PathBuf>,
    /// The row picked by the keys or a click; none is the first that can be.
    active: Option<usize>,
    /// The highlight goes to the first text result once it arrives.
    text_first: bool,
    /// The field takes the keyboard the next time the panel is drawn.
    pub focus: bool,
}

impl Search {
    /// Orca's Find: the field takes the keyboard, and the text of what it holds is searched.
    pub fn find(&mut self, workspace: Option<PathBuf>) {
        self.text = workspace;
        self.focus = true;
    }

    /// Orca's Find in Folder: the text of the files under `folder`.
    pub fn find_in(&mut self, workspace: &Path, folder: &Path) {
        self.options.include = format!("{}/**", folder.display());
        self.find(Some(workspace.to_owned()));
    }

    /// Back to the tree: the query, the ask for its text and what was found go; the
    /// options stay.
    pub fn clear(&mut self) {
        *self = Self {
            options: std::mem::take(&mut self.options),
            details: self.details,
            ..Self::default()
        };
    }

    /// The query was edited: it is a new search, whose text has not been asked for.
    fn edited(&mut self) {
        let query = std::mem::take(&mut self.query);
        self.clear();
        self.query = query;
    }

    /// Scans the workspace's text for the query, unless a limit settles it first.
    fn scan(&mut self, ctx: &egui::Context, scan: Scan) {
        if let Some(why) = too_long(&scan.1, &scan.2) {
            self.job = None;
            self.found = Some((scan, Found::Skipped(why)));
            return;
        }
        let (root, query, options) = scan.clone();
        let job = Job::start(ctx, move || grep(&root, &query, &options));
        self.job = Some((scan, job));
    }

    /// Orca's explicit ask for the text: a fresh scan, unless one runs for it already or a
    /// limit settled it.
    fn ask(&mut self, ctx: &egui::Context, live: Scan) {
        self.text = Some(live.0.clone());
        self.text_first = true;
        let running = self.job.as_ref().is_some_and(|(scan, _)| *scan == live);
        let settled = matches!(&self.found, Some((scan, Found::Skipped(_))) if *scan == live);
        if !running && !settled {
            self.scan(ctx, live);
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

/// Orca scans text for two characters or more: one alone matches too much to be of use.
fn searchable(query: &str) -> bool {
    query.trim().chars().count() >= 2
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
    /// A file with lines found: how many, and whether they are folded away.
    File(&'a Path, usize, bool),
    /// A line found, and how many digits the file's line numbers take.
    Line(&'a Hit, usize),
}

impl Row<'_> {
    /// The rows the keys land on and Enter or a click acts on.
    fn selectable(&self) -> bool {
        matches!(
            self,
            Row::Name(_) | Row::ShowAll(_) | Row::SearchText | Row::File(..) | Row::Line(..)
        )
    }
}

/// Orca's combined rows. `names` holds the names shown, how many answer and whether the
/// listing was cut short, or nothing while there is nothing true to say of them; `text` is
/// the outcome of the scan asked for, and `pending` whether one runs for it.
fn combined_rows<'a>(
    names: Option<(&'a [PathBuf], usize, bool)>,
    text: Option<&'a Found>,
    pending: bool,
    can_ask: bool,
    folded: &HashSet<PathBuf>,
) -> Vec<Row<'a>> {
    let text = text.filter(|_| !pending);
    // A miss on both halves is one row. Without an ask the text never ran: that is no miss.
    let no_names = names.is_some_and(|(_, total, cut)| total == 0 && !cut);
    if no_names && matches!(text, Some(Found::Hits(hits, false)) if hits.is_empty()) {
        return vec![Row::Note("No results")];
    }
    let mut rows = vec![];
    match names {
        Some((_, 0, cut)) => rows.extend([
            Row::Heading("Files", String::new()),
            Row::Note(if cut { "Too many matches" } else { "No files" }),
        ]),
        Some((shown, total, cut)) => {
            let count = if cut {
                format!("{total}+")
            } else {
                total.to_string()
            };
            rows.push(Row::Heading("Files", count));
            rows.extend(shown.iter().map(|path| Row::Name(path)));
            if total > shown.len() {
                rows.push(Row::ShowAll(total));
            }
        }
        None => {}
    }
    let heading = || Row::Heading("Text", String::new());
    match text {
        _ if pending => rows.push(Row::Searching),
        None if can_ask => rows.push(Row::SearchText),
        None => {}
        // A failure may pass; a limit settles the same input the same way again.
        Some(Found::Failed(why)) => {
            rows.extend([heading(), Row::Failed(why)]);
            if can_ask {
                rows.push(Row::SearchText);
            }
        }
        Some(Found::Skipped(why)) => rows.extend([heading(), Row::Note(why)]),
        Some(Found::Hits(hits, cut)) if hits.is_empty() => {
            rows.extend([
                heading(),
                Row::Note(if *cut {
                    "Too many matches"
                } else {
                    "No matches"
                }),
            ]);
            if *cut && can_ask {
                rows.push(Row::SearchText);
            }
        }
        Some(Found::Hits(hits, cut)) => {
            let count = match (hits.len(), *cut) {
                (MAX_HITS.., _) => format!("{MAX_HITS}+"),
                (count, true) => format!("{count}+"),
                (count, false) => count.to_string(),
            };
            rows.push(Row::Heading("Text", count));
            let mut digits = 1;
            for (at, hit) in hits.iter().enumerate() {
                let fold = folded.contains(&hit.path);
                if at == 0 || hits[at - 1].path != hit.path {
                    let lines = hits[at..].iter().take_while(|h| h.path == hit.path);
                    let (count, last) =
                        lines.fold((0, 0), |(n, last), h| (n + 1, h.line.max(last)));
                    digits = last.to_string().len();
                    rows.push(Row::File(&hit.path, count, fold));
                }
                if !fold {
                    rows.push(Row::Line(hit, digits));
                }
            }
        }
    }
    rows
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
        return (before.to_owned(), matched, after);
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
    /// `worktree.quickOpen`: a palette over the workspace's files.
    pub(crate) fn quick_open(&mut self, ctx: &egui::Context) {
        let Some(palette) = &mut self.quick_open else {
            return;
        };
        if let Some(result) = palette.listing.as_ref().and_then(Job::poll) {
            palette.listing = None;
            match result {
                Ok((files, _)) => palette.files = files,
                Err(e) => self.error = Some(e.to_string()),
            }
            palette.shown = None;
        }
        let QuickOpen {
            query,
            root,
            files,
            recent,
            shown,
            ..
        } = palette;
        let (chosen, closed) = controls::palette(
            ctx,
            "quick-open",
            "Go to file",
            "No file matches.",
            None,
            query,
            |query| {
                // Ranking every file is too much to repeat each frame.
                if shown.as_ref().map(|(ranked, ..)| ranked.as_str()) != Some(query) {
                    let (rows, more) = file_rows(root, files, recent, query);
                    *shown = Some((query.to_owned(), rows, more));
                }
                let (_, paths, more) = shown.as_ref().unwrap();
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
                rows
            },
        );
        // The count of further matches is a note: choosing it changes nothing.
        let picked = chosen.and_then(|index| {
            let (_, paths, _) = self.quick_open.as_ref()?.shown.as_ref()?;
            paths.get(index).map(|(path, _)| path.clone())
        });
        if let Some(path) = picked {
            self.quick_open = None;
            self.next = Some(Navigation::File(path));
        } else if closed {
            self.quick_open = None;
        }
    }

    /// Orca's one search field of the Explorer and, while it holds a query, the files named
    /// like it and the text found, in place of the tree. Gives whether they cover the tree.
    pub(crate) fn explorer_search(&mut self, ui: &mut Ui, workspace: &Path) -> bool {
        let p = theme::palette(ui.ctx());
        let id = egui::Id::new("explorer-search");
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
            search.query.len() <= MAX_NAME_BYTES && listing.is_none_or(|f| f.job.is_some());
        let busy = !search.query.trim().is_empty() && (names_wait || search.job.is_some());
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
                    let options = &search.options;
                    let filters = summary(options);
                    // Orca keeps the options in view while they narrow the search, and
                    // otherwise under the pointer or with the keyboard.
                    let shown = !search.query.is_empty()
                        || options.case
                        || options.word
                        || options.regex
                        || search.details
                        || !filters.is_empty()
                        || focused
                        || ui.rect_contains_pointer(shell);
                    // A near-minimum sidebar leaves the query the room; Escape still clears.
                    let clear = !search.query.is_empty() && shell.width() > 240.0;
                    let options_width = if clear { 132.0 } else { 102.0 };
                    let right = options_width + if busy { 18.0 } else { 0.0 } + 10.0;
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(8.0);
                    ui.add(icons::widget(Icon::Search, 12.0, p.muted_foreground));
                    ui.add_space(6.0);
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut search.query)
                            .id(id)
                            .frame(false)
                            .margin(Margin::ZERO)
                            .font(theme::sans(12.0))
                            .hint_text("Search")
                            .desired_width(ui.available_width() - right),
                    );
                    ui.add_space(6.0);
                    if busy {
                        ui.add(egui::Spinner::new().size(12.0));
                        ui.add_space(6.0);
                    }
                    if shown {
                        if clear {
                            cleared = field_button(ui, Icon::Close, "Clear search", None).clicked();
                            ui.add_space(6.0);
                        }
                        let options = &mut search.options;
                        for (on, icon, name) in [
                            (&mut options.case, Icon::CaseSensitive, "Match Case"),
                            (&mut options.word, Icon::WholeWord, "Match Whole Word"),
                            (&mut options.regex, Icon::Regex, "Use Regular Expression"),
                        ] {
                            if field_button(ui, icon, name, Some(*on)).clicked() {
                                *on = !*on;
                            }
                            ui.add_space(2.0);
                        }
                        let details = match filters.as_str() {
                            "" => "Toggle search details".to_owned(),
                            filters => format!("Toggle search details ({filters})"),
                        };
                        let open = search.details || !filters.is_empty();
                        if field_button(ui, Icon::ListFilter, &details, Some(open)).clicked() {
                            search.details = !search.details;
                        }
                    }
                    field
                });
                if search.details {
                    let options = &mut search.options;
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
                                .hint_text(hint)
                                .font(theme::sans(12.0))
                                .desired_width(f32::INFINITY),
                        );
                    }
                }
                field
            })
            .inner;
        if std::mem::take(&mut search.focus) {
            field.request_focus();
        }
        if field.changed() {
            search.edited();
        }
        if cleared {
            search.clear();
            field.request_focus();
        }
        // Escape empties the field and keeps the keyboard in it; from an empty one it leaves.
        let escape =
            field.lost_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if escape && !search.query.is_empty() {
            search.clear();
            field.request_focus();
        }
        // Enter acts on the highlighted row; Command-Enter asks for the text.
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let ask = field.has_focus()
            && ui.input(|i| i.modifiers.command_only() && i.key_pressed(Key::Enter));
        let query = search.query.clone();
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
        let names_loading = !skipped && files.job.is_some();
        let partial = files.partial;
        let names = if skipped || names_loading {
            None
        } else {
            let all = files.ranked(&query);
            let shown = if search.all_names {
                all
            } else {
                &all[..all.len().min(NAMES_SHOWN)]
            };
            Some((shown, all.len(), partial))
        };

        // The text: scanned once asked for, and again as the options under it change.
        if let Some((scan, job)) = &search.job
            && let Some(result) = job.poll()
        {
            let found = match result {
                Ok((hits, cut)) => Found::Hits(hits, cut),
                Err(e) => Found::Failed(e.to_string()),
            };
            search.found = Some((scan.clone(), found));
            search.job = None;
        }
        let live: Scan = (workspace.to_owned(), query.clone(), search.options.clone());
        let can_ask = searchable(&query);
        if ask && can_ask {
            search.ask(ui.ctx(), live.clone());
        }
        let asked = can_ask && search.text.as_deref() == Some(workspace);
        let current = search.found.as_ref().is_some_and(|(scan, _)| *scan == live);
        // One scan at a time: one for options changed under a running scan waits for it.
        if asked && !current && search.job.is_none() {
            search.scan(ui.ctx(), live.clone());
        }
        let running = search.job.as_ref().is_some_and(|(scan, _)| *scan == live);
        let pending = asked && (running || !current);
        let text = search.found.as_ref();
        let text = text
            .filter(|(scan, _)| asked && *scan == live)
            .map(|(_, found)| found);
        let list = combined_rows(names, text, pending, can_ask, &search.folded);

        let mut active = highlighted(&list, search.active, search.text_first, names_loading);
        if up || down {
            active = step(&list, active, down);
            search.active = active;
            search.text_first = false;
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
        // Drawn a screenful at a time: Show all and a scan can list thousands of rows.
        egui::ScrollArea::vertical()
            .id_salt("explorer-search-results")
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
                                if draw_row(ui, row, at, active == Some(at), &query, fill) {
                                    picked = Some(at);
                                }
                            } else if placed {
                                break;
                            }
                            top = bottom;
                        }
                    });
            });

        enum Pick {
            Open(PathBuf, Option<usize>),
            ShowAll,
            Ask,
            Fold(PathBuf),
        }
        let pick = picked.and_then(|at| match &list[at] {
            Row::Name(path) => Some(Pick::Open(path.to_path_buf(), None)),
            Row::Line(hit, _) => Some(Pick::Open(hit.path.clone(), Some(hit.line))),
            Row::File(path, ..) => Some(Pick::Fold(path.to_path_buf())),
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
            Some(Pick::Open(path, line)) => {
                self.reveal_line = line.map(|line| (path.clone(), line));
                self.next = Some(Navigation::File(path));
            }
            // Show all goes with its row, so the highlight starts again from the top.
            Some(Pick::ShowAll) => (search.all_names, search.active) = (true, None),
            Some(Pick::Ask) => search.ask(ui.ctx(), live),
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

/// Orca's icon button of the search field: a toggle, filled while on, or a plain action.
fn field_button(ui: &mut Ui, icon: Icon, label: &str, on: Option<bool>) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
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
    }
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

/// Draws one row of the results; gives whether it was clicked.
fn draw_row(ui: &mut Ui, row: &Row, at: usize, active: bool, query: &str, fill: RowFill) -> bool {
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
    let clicked = response.clicked();
    let tip = match row {
        Row::Name(path) | Row::File(path, ..) => path.display().to_string(),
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
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // A recent file that does not match stays out.
        let (rows, _) = file_rows(root.path(), &files, &recent, "main");
        assert_eq!(rows, [(PathBuf::from("main.rs"), "Files")]);
        let typed = root.path().join("main.rs").display().to_string();
        let (rows, _) = file_rows(root.path(), &files, &recent, &typed);
        assert_eq!(rows[0], (PathBuf::from("main.rs"), "Open file"));
        let (rows, _) = file_rows(root.path(), &files, &recent, "/elsewhere/main.rs");
        assert!(rows.iter().all(|(_, section)| *section != "Open file"));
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
        let names: Vec<_> = listed.iter().map(|p| p.to_string_lossy()).collect();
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
        assert!(matches(&listed, "zzz", 9).is_empty());

        let (mut hits, partial) = grep(root.path(), "NEEDLE", &Options::default())?;
        hits.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        let found: Vec<_> = hits
            .iter()
            .map(|hit| (hit.path.to_string_lossy(), hit.line, hit.text.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("src/deep/bench.rs".into(), 1, "needle"),
                ("src/deep/bench.rs".into(), 2, "needle again"),
                ("src/workbench.rs".into(), 2, "A Needle here"),
            ]
        );
        assert!(!partial);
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

    fn hit(path: &str, line: usize, text: &str, word: &str) -> Hit {
        let at = text.find(word).unwrap_or(0);
        Hit {
            path: path.into(),
            line,
            text: text.into(),
            found: at..at + word.len(),
        }
    }

    #[test]
    fn the_rows_list_names_as_typed_and_text_once_asked_for() {
        let paths: Vec<PathBuf> = (0..7)
            .map(|n| PathBuf::from(format!("src/plan{n}.md")))
            .collect();
        let none = HashSet::new();
        let first = || Row::Name(Path::new("src/plan0.md"));
        // Typing lists five names with Show all, and offers the text without scanning it.
        let rows = combined_rows(Some((&paths[..5], 7, false)), None, false, true, &none);
        assert_eq!(rows[..2], [Row::Heading("Files", "7".into()), first()]);
        assert_eq!(rows[6..], [Row::ShowAll(7), Row::SearchText]);
        // One character is too little to scan for; a listing cut short counts with a plus.
        let rows = combined_rows(Some((&paths[..1], 1, true)), None, false, false, &none);
        assert_eq!(rows, [Row::Heading("Files", "1+".into()), first()]);
        // While names load there is nothing to say of them; a running scan holds its place.
        assert_eq!(
            combined_rows(None, None, true, true, &none),
            [Row::Searching]
        );
        // A miss on both halves is one row; a miss on one says so in its section.
        let missed = Found::Hits(vec![], false);
        let rows = combined_rows(Some((&[], 0, false)), Some(&missed), false, true, &none);
        assert_eq!(rows, [Row::Note("No results")]);
        let rows = combined_rows(
            Some((&paths[..1], 1, false)),
            Some(&missed),
            false,
            true,
            &none,
        );
        assert_eq!(
            rows[2..],
            [Row::Heading("Text", String::new()), Row::Note("No matches")]
        );
        // Lines come under their file, which folds them away; the count says the scan stopped.
        let found = Found::Hits(
            vec![
                hit("a.rs", 3, "needle", "needle"),
                hit("a.rs", 12, "needle", "needle"),
                hit("b.rs", 1, "needle", "needle"),
            ],
            true,
        );
        let rows = combined_rows(Some((&[], 0, false)), Some(&found), false, true, &none);
        assert_eq!(
            rows[..2],
            [Row::Heading("Files", String::new()), Row::Note("No files")]
        );
        assert_eq!(rows[2], Row::Heading("Text", "3+".into()));
        assert_eq!(rows[3], Row::File(Path::new("a.rs"), 2, false));
        assert!(matches!(rows[5], Row::Line(hit, 2) if hit.line == 12));
        let folded = HashSet::from([PathBuf::from("a.rs")]);
        let rows = combined_rows(None, Some(&found), false, true, &folded);
        assert_eq!(
            rows[1..3],
            [
                Row::File(Path::new("a.rs"), 2, true),
                Row::File(Path::new("b.rs"), 1, false)
            ]
        );
        // A failure offers the scan again; a limit settles it with its notice.
        let failed = Found::Failed("Invalid regular expression".into());
        let rows = combined_rows(None, Some(&failed), false, true, &none);
        assert_eq!(
            rows[1..],
            [Row::Failed("Invalid regular expression"), Row::SearchText]
        );
        let skipped = Found::Skipped("Search text is too long");
        let rows = combined_rows(None, Some(&skipped), false, true, &none);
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
        let rows = combined_rows(Some((&paths[..], 2, false)), None, false, true, &none);
        assert_eq!(highlighted(&rows, None, false, false), Some(1));
        assert_eq!(step(&rows, Some(1), false), Some(1));
        assert_eq!(step(&rows, Some(2), true), Some(3));
        assert_eq!(step(&rows, Some(3), true), Some(3));
        assert_eq!(step(&rows, None, false), Some(3));
        // While the names load, Enter cannot pass over them to the text.
        let loading = combined_rows(None, None, false, true, &none);
        assert_eq!(highlighted(&loading, None, false, true), None);
        assert_eq!(highlighted(&loading, None, false, false), Some(0));
        // After an ask from the keys the highlight goes to the first text result; a row picked
        // that can no longer be gives way to the first.
        let found = Found::Hits(vec![hit("c.md", 1, "a needle", "needle")], false);
        let rows = combined_rows(
            Some((&paths[..], 2, false)),
            Some(&found),
            false,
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
    }

    #[test]
    fn text_is_scanned_for_from_two_characters_and_under_orca_s_limits() {
        assert!(!searchable(" a "));
        assert!(searchable("ab"));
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
