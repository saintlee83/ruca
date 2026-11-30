//! Finds files of the open workspace by name and by content, skipping what Git ignores.

use crate::controls::{self, RowFill};
use crate::job::Job;
use crate::navigation::Navigation;
use crate::theme;
use crate::{Desktop, icons};
use eframe::egui::{self, Frame, Margin, Rect, Ui, pos2, vec2};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Listing and searching stop here: a larger workspace is covered in part.
const MAX_FILES: usize = 50_000;
const MAX_HITS: usize = 1_000;
const MAX_FILE_BYTES: u64 = 1024 * 1024;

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
}

/// Orca's search options: Match Case, Match Whole Word, Use Regular Expression, and the
/// files to include and to exclude, globs separated by commas.
#[derive(Clone, Default)]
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
            if !pattern.is_match(line) {
                continue;
            }
            if hits.len() == MAX_HITS {
                return Ok((hits, true));
            }
            hits.push(Hit {
                path: path.clone(),
                line: index + 1,
                text: line.trim().chars().take(200).collect(),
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

/// A workspace's files listed off the UI thread, for the + menu's search.
pub struct FileList {
    pub root: PathBuf,
    job: Option<Job<(Vec<PathBuf>, bool)>>,
    pub files: Vec<PathBuf>,
}

impl FileList {
    pub fn start(ctx: &egui::Context, root: PathBuf) -> Self {
        let walked = root.clone();
        Self {
            root,
            job: Some(Job::start(ctx, move || Ok(files(&walked)))),
            files: vec![],
        }
    }

    /// Takes the listing in once it is done; a failed one leaves no files to match.
    pub fn poll(&mut self) {
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            self.files = result.map(|(files, _)| files).unwrap_or_default();
        }
    }
}

/// The search panel of the right sidebar.
#[derive(Default)]
pub struct Search {
    query: String,
    options: Options,
    /// Orca's search details: the include and exclude fields shown.
    details: bool,
    job: Option<Job<(PathBuf, Vec<Hit>, bool)>>,
    /// The workspace searched, what was found, and whether the search stopped early.
    result: Option<(PathBuf, Vec<Hit>, bool)>,
    /// The field takes the keyboard the next time the panel is drawn.
    pub focus: bool,
}

impl Search {
    /// Orca's Find in Folder: the search of the files under `folder`, its field ready.
    pub fn find_in(&mut self, folder: &Path) {
        self.options.include = format!("{}/**", folder.display());
        self.details = true;
        self.focus = true;
    }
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

    /// The right sidebar's search: the lines of the workspace that hold the text.
    pub(crate) fn search_panel(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        // Orca's Contents mode of the Explorer; Names goes back to the tree.
        let names = controls::bar(ui, 28.0, 12.0, p.sidebar, |ui| {
            crate::right_sidebar::explorer_mode(ui, true) == Some(false)
        });
        if names {
            self.activity = crate::right_sidebar::Activity::Explorer;
            return;
        }
        let search = &mut self.search;
        Frame::new()
            .inner_margin(Margin {
                left: 8,
                right: 8,
                top: 8,
                bottom: 4,
            })
            .show(ui, |ui| {
                // Orca's query row: the field, its three toggles and the search details.
                let field = ui
                    .horizontal(|ui| {
                        let field = ui.add(
                            egui::TextEdit::singleline(&mut search.query)
                                .hint_text("Search files")
                                .desired_width(ui.available_width() - 108.0),
                        );
                        let options = &mut search.options;
                        for (on, short, name) in [
                            (&mut options.case, "Aa", "Match Case"),
                            (&mut options.word, "ab", "Match Whole Word"),
                            (&mut options.regex, ".*", "Use Regular Expression"),
                        ] {
                            ui.toggle_value(on, egui::RichText::new(short).monospace())
                                .on_hover_text(name);
                        }
                        ui.toggle_value(&mut search.details, "⋯")
                            .on_hover_text("Toggle search details");
                        field
                    })
                    .inner;
                if search.details {
                    let active = [&search.options.include, &search.options.exclude]
                        .iter()
                        .filter(|g| !g.trim().is_empty())
                        .count();
                    if active > 0 {
                        ui.label(
                            egui::RichText::new(format!("{active} active"))
                                .size(11.0)
                                .weak(),
                        );
                    }
                    ui.label(egui::RichText::new("files to include").size(12.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut search.options.include)
                            .hint_text("e.g. *.ts, src/**")
                            .desired_width(f32::INFINITY),
                    );
                    ui.label(egui::RichText::new("files to exclude").size(12.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut search.options.exclude)
                            .hint_text("e.g. *.min.js, dist/**")
                            .desired_width(f32::INFINITY),
                    );
                }
                if std::mem::take(&mut search.focus) {
                    field.request_focus();
                }
                let query = search.query.trim();
                if field.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && !query.is_empty()
                {
                    let (root, query) = (workspace.clone(), query.to_owned());
                    let options = search.options.clone();
                    search.job = Some(Job::start(ui.ctx(), move || {
                        let (hits, partial) = grep(&root, &query, &options)?;
                        Ok((root, hits, partial))
                    }));
                    field.request_focus();
                }
            });
        if let Some(job) = &search.job
            && let Some(result) = job.poll()
        {
            search.job = None;
            match result {
                // The search may have started in another workspace than the one open now.
                Ok(found) => search.result = Some(found),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        // What was found in another workspace is not this one's.
        if search
            .result
            .as_ref()
            .is_some_and(|(root, ..)| root != &workspace)
        {
            search.result = None;
        }
        let Some((_, hits, partial)) = &search.result else {
            if search.job.is_some() {
                ui.add_space(8.0);
                ui.vertical_centered(|ui| ui.spinner());
            } else {
                let said = if search.query.trim().is_empty() {
                    "Type to search in files"
                } else {
                    "Press Enter to search"
                };
                controls::empty_state(ui, said);
            }
            return;
        };
        // One row per file, then one per line found in it.
        let mut rows: Vec<(&Hit, bool)> = Vec::with_capacity(hits.len() * 2);
        for (index, hit) in hits.iter().enumerate() {
            if index == 0 || hits[index - 1].path != hit.path {
                rows.push((hit, true));
            }
            rows.push((hit, false));
        }
        let files = rows.iter().filter(|(_, header)| *header).count();
        let summary = match (hits.len(), partial) {
            (0, _) => "No results. Try another search or adjust your filters.".to_owned(),
            (count, false) => format!("{count} results in {files} files"),
            (count, true) => format!("{count} results in {files} files (results truncated)"),
        };
        Frame::new()
            .inner_margin(Margin::symmetric(12, 4))
            .show(ui, |ui| {
                ui.label(egui::RichText::new(summary).size(12.0).weak());
            });
        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        let mut open = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical()
            .id_salt("search-results")
            .auto_shrink([false, false])
            .show_rows(ui, 24.0, rows.len(), |ui, range| {
                for (hit, header) in &rows[range] {
                    let name = hit.path.to_string_lossy();
                    let label = if *header {
                        name.to_string()
                    } else {
                        format!("{name}:{} {}", hit.line, hit.text)
                    };
                    let (rect, response) = controls::row(ui, 24.0, false, true, fill, &label);
                    let (left, middle) = (rect.left() + 8.0, rect.center().y);
                    if *header {
                        icons::paint(
                            ui.painter(),
                            Rect::from_center_size(pos2(left + 7.0, middle), vec2(14.0, 14.0)),
                            crate::file_icons::for_path(&name),
                            p.muted_foreground,
                        );
                        controls::text(
                            ui,
                            pos2(left + 20.0, middle),
                            rect.width() - 36.0,
                            &name,
                            theme::sans(13.0),
                            p.foreground,
                        );
                    } else {
                        let used = controls::text(
                            ui,
                            pos2(left + 20.0, middle),
                            48.0,
                            &hit.line.to_string(),
                            theme::mono(11.0),
                            p.muted_foreground,
                        );
                        controls::text(
                            ui,
                            pos2(left + 28.0 + used, middle),
                            rect.width() - used - 44.0,
                            &hit.text,
                            theme::mono(12.0),
                            p.foreground,
                        );
                    }
                    if response.clicked() {
                        open = Some((hit.path.clone(), (!header).then_some(hit.line)));
                    }
                }
            });
        if let Some((path, line)) = open {
            self.reveal_line = line.map(|line| (path.clone(), line));
            self.next = Some(Navigation::File(path));
        }
    }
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
}
