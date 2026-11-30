//! Finds files of the open workspace by name and by content, skipping what Git ignores.

use crate::controls::{self, RowFill};
use crate::job::Job;
use crate::navigation::Navigation;
use crate::theme;
use crate::{Desktop, icons};
use eframe::egui::{self, Frame, Margin, Rect, Ui, pos2, vec2};
use std::fs;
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

/// The lines under `root` that hold `query`, ignoring ASCII case, and whether the search
/// stopped at its limit. Binary files and files over 1 MiB are skipped.
// shortcut: one thread reads every file on each search, search in parallel or keep an index when workspaces outgrow it.
pub fn grep(root: &Path, query: &str) -> (Vec<Hit>, bool) {
    let needle = query.to_ascii_lowercase();
    let mut hits = Vec::new();
    for path in walk(root).take(MAX_FILES) {
        let full = root.join(&path);
        if fs::metadata(&full).map_or(true, |meta| meta.len() > MAX_FILE_BYTES) {
            continue;
        }
        let Ok(bytes) = fs::read(&full) else { continue };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        if text.contains('\0') || !text.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        for (index, line) in text.lines().enumerate() {
            if !line.to_ascii_lowercase().contains(&needle) {
                continue;
            }
            if hits.len() == MAX_HITS {
                return (hits, true);
            }
            hits.push(Hit {
                path: path.clone(),
                line: index + 1,
                text: line.trim().chars().take(200).collect(),
            });
        }
    }
    (hits, false)
}

/// The Go to File palette while it is open.
pub struct QuickOpen {
    query: String,
    /// The listing in flight; a finished job must not be asked again.
    listing: Option<Job<(Vec<PathBuf>, bool)>>,
    files: Vec<PathBuf>,
    /// The answers to the text they were ranked for.
    shown: Option<(String, Vec<PathBuf>)>,
}

impl QuickOpen {
    /// Opens the palette and lists the workspace's files on a worker thread.
    pub fn start(ctx: &egui::Context, workspace: PathBuf) -> Self {
        Self {
            query: String::new(),
            listing: Some(Job::start(ctx, move || Ok(files(&workspace)))),
            files: vec![],
            shown: None,
        }
    }
}

/// The search panel of the right sidebar.
#[derive(Default)]
pub struct Search {
    query: String,
    job: Option<Job<(PathBuf, Vec<Hit>, bool)>>,
    /// The workspace searched, what was found, and whether the search stopped early.
    result: Option<(PathBuf, Vec<Hit>, bool)>,
    /// The field takes the keyboard the next time the panel is drawn.
    pub focus: bool,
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
        let (files, shown) = (&palette.files, &mut palette.shown);
        let (chosen, closed) = controls::palette(
            ctx,
            "quick-open",
            "Go to file",
            "No file matches.",
            &mut palette.query,
            |query| {
                // Ranking every file is too much to repeat each frame.
                if shown.as_ref().map(|(ranked, _)| ranked.as_str()) != Some(query) {
                    *shown = Some((query.to_owned(), matches(files, query, 12)));
                }
                let (_, paths) = shown.as_ref().unwrap();
                paths
                    .iter()
                    .map(|path| {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        let folder = path.parent().unwrap_or(Path::new("")).to_string_lossy();
                        (name.into_owned(), folder.into_owned())
                    })
                    .collect()
            },
        );
        if let Some(index) = chosen
            && let Some(palette) = self.quick_open.take()
            && let Some((_, mut paths)) = palette.shown
        {
            self.next = Some(Navigation::File(paths.swap_remove(index)));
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
        let search = &mut self.search;
        controls::bar(ui, 28.0, 12.0, p.sidebar, |ui| {
            controls::category(ui, "Search");
        });
        Frame::new()
            .inner_margin(Margin {
                left: 8,
                right: 8,
                top: 8,
                bottom: 4,
            })
            .show(ui, |ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut search.query)
                        .hint_text("Search files")
                        .desired_width(f32::INFINITY),
                );
                if std::mem::take(&mut search.focus) {
                    field.request_focus();
                }
                let query = search.query.trim();
                if field.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && !query.is_empty()
                {
                    let (root, query) = (workspace.clone(), query.to_owned());
                    search.job = Some(Job::start(ui.ctx(), move || {
                        let (hits, partial) = grep(&root, &query);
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
                controls::empty_state(ui, "Type, then press Enter.");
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
            (0, _) => "No results.".to_owned(),
            (count, false) => format!("{count} results in {files} files"),
            (count, true) => format!("The first {count} results, in {files} files"),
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

        let (mut hits, partial) = grep(root.path(), "NEEDLE");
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
        Ok(())
    }
}
