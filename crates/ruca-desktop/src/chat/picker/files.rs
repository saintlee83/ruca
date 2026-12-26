//! The files and folders of a workspace for the `@` picker, in the order of Orca's
//! `quick-open-path-search`: what was open lately, then the names that hold what was typed, and
//! last the paths that only have its letters in order.
use super::super::hidden;
use crate::{job::Job, search::fold};
use eframe::egui;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

/// As many as Orca lists.
const SHOWN: usize = 20;
const LIMIT: usize = 50_000;

struct Entry {
    /// From the workspace, with `/`. A folder ends in one.
    path: String,
    key: String,
}

/// What was looked for, and what it found.
struct Found {
    query: String,
    recent: Vec<PathBuf>,
    paths: Vec<String>,
    named: usize,
}

#[derive(Default)]
pub(super) struct Files {
    root: PathBuf,
    read: Option<Job<Vec<Entry>>>,
    list: Vec<Entry>,
    found: Option<Found>,
}

impl Files {
    /// Reads the files of `root` afresh, off the window's thread.
    pub fn open(&mut self, root: &Path, ctx: &egui::Context) {
        if self.root == root && self.read.is_some() {
            return;
        }
        let of = root.to_owned();
        *self = Self {
            root: root.to_owned(),
            read: Some(Job::start(ctx, move || {
                let out = crate::explorer::sparse::command(&of)
                    .args([
                        "ls-files",
                        "-z",
                        "--cached",
                        "--others",
                        "--exclude-standard",
                    ])
                    .output()?;
                let names = out.stdout.split(|byte| *byte == 0);
                let names = names.filter_map(|name| std::str::from_utf8(name).ok());
                // A name can hold a line break or hidden text, and it goes into the prompt.
                let shown = names.filter(|name| {
                    !name.is_empty()
                        && !name.contains(char::is_control)
                        && hidden::strip(name, None, None).1.is_none()
                });
                Ok(entries(shown.take(LIMIT)))
            })),
            ..Self::default()
        };
    }

    /// Whether the list is still being read.
    pub fn loading(&mut self) -> bool {
        if let Some(read) = self.read.as_ref().and_then(Job::poll) {
            self.list = read.unwrap_or_default();
            self.read = None;
            self.found = None;
        }
        self.read.is_some()
    }

    /// The best ones for what follows the `@`, and how many of them, from the first on, have it
    /// in their name.
    pub fn find(&mut self, query: &str, recent: &[PathBuf]) -> (&[String], usize) {
        let known = |found: &Found| found.query == query && found.recent == recent;
        if !self.found.as_ref().is_some_and(known) {
            self.found = Some(self.search(query, recent));
        }
        let found = self.found.as_ref();
        found.map_or((&[], 0), |found| (&found.paths, found.named))
    }

    fn search(&self, query: &str, recent: &[PathBuf]) -> Found {
        let term = fold(query).replace('\\', "/");
        // `./x` is the same file as `x`.
        let mut term = term.as_str();
        while let Some(rest) = term.strip_prefix("./").filter(|rest| !rest.is_empty()) {
            term = rest;
        }
        let recent_at: HashMap<_, _> = recent
            .iter()
            .enumerate()
            .map(|(at, path)| (crate::slash_path(path), at))
            .collect();
        let entries = self.list.iter().enumerate();
        let mut best: Vec<_> = entries
            .filter_map(|(at, entry)| {
                let score = distance(&entry.key, term)?;
                let lately = recent_at.get(entry.path.as_str());
                Some((lately.copied().unwrap_or(usize::MAX), score, at))
            })
            .collect();
        if best.len() > SHOWN {
            best.select_nth_unstable(SHOWN);
            best.truncate(SHOWN);
        }
        best.sort_unstable();
        let best: Vec<_> = best.iter().map(|(.., at)| &self.list[*at]).collect();
        let named = |entry: &&&Entry| name(&entry.key).contains(term);
        Found {
            query: query.to_owned(),
            recent: recent.to_owned(),
            named: best.iter().take_while(named).count(),
            paths: best.iter().map(|entry| entry.path.clone()).collect(),
        }
    }

    #[cfg(test)]
    pub fn of(root: &Path, names: &[&str]) -> Self {
        Self {
            root: root.to_owned(),
            list: entries(names.iter().copied()),
            ..Self::default()
        }
    }
}

/// The files, then the folders they are in, the outer ones first and no more than Orca lists.
fn entries<'a>(names: impl Iterator<Item = &'a str>) -> Vec<Entry> {
    let entry = |path: &str| Entry {
        path: path.to_owned(),
        key: fold(path),
    };
    let mut known = HashSet::new();
    let (mut files, mut folders) = (vec![], vec![]);
    for name in names {
        // One in a merge conflict is listed up to three times.
        if !known.insert(name) {
            continue;
        }
        files.push(entry(name));
        let mut inner = name;
        while let Some(at) = inner.rfind('/') {
            // With its `/`, which `inner` goes on without.
            if !known.insert(&name[..=at]) {
                break;
            }
            folders.push(&name[..=at]);
            inner = &name[..at];
        }
    }
    folders.sort_by_key(|path| path.matches('/').count());
    folders.truncate(files.len().div_ceil(8).max(256));
    files.extend(folders.into_iter().map(entry));
    files
}

fn name(path: &str) -> &str {
    let path = path.strip_suffix('/').unwrap_or(path);
    path.rsplit('/').next().unwrap_or(path)
}

/// How far a path is from what was typed, both folded. None if it has not all of its letters in
/// their order, where `-` and `_` can also stand for each other, for a space, and for nothing.
fn distance(path: &str, term: &str) -> Option<i32> {
    score(path, term).or_else(|| {
        if !term.contains(['-', '_']) {
            return None;
        }
        let same = |text: &str| text.replace(['_', ' '], "-");
        let loose = score(&same(path), &same(term));
        let loose = loose.or_else(|| score(path, &term.replace(['-', '_'], "")));
        loose.map(|score| score + 10)
    })
}

fn score(path: &str, term: &str) -> Option<i32> {
    if term.is_empty() {
        return Some(0);
    }
    let mut letters = path.char_indices();
    let (mut score, mut before, mut end) = (0, None, None);
    for wanted in term.chars() {
        loop {
            let (at, letter) = letters.next()?;
            let first = matches!(before.replace(letter), Some('/' | '.' | '-'));
            if letter == wanted {
                score += end.map_or(0, |end| at - end) as i32 - if first { 5 } else { 0 };
                end = Some(at + letter.len_utf8());
                break;
            }
        }
    }
    let name = name(path);
    if name.contains(term) {
        score -= 100;
        let dot = name.starts_with('.') && !term.starts_with('.');
        if let Some(rest) = name[usize::from(dot)..].strip_prefix(term) {
            // The whole name, or all of it but its ending.
            let whole = rest.is_empty() || rest.rfind('.') == Some(0);
            score -= if whole { 100 } else { 50 };
        }
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io,
        time::{Duration, Instant},
    };
    use unicode_normalization::UnicodeNormalization;

    fn found<'a>(files: &'a mut Files, query: &str) -> Vec<&'a str> {
        let (paths, _) = files.find(query, &[]);
        paths.iter().map(String::as_str).collect()
    }

    /// The files of `root` as Git lists them, folders behind.
    fn listed(root: &Path) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.open(root, &ctx);
        let until = Instant::now() + Duration::from_secs(90);
        while files.loading() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        files.list.into_iter().map(|entry| entry.path).collect()
    }

    #[test]
    fn better_matches_come_first_and_folders_are_found() {
        // A Mac can keep a name with its letters apart.
        let apart: String = "문서/회의록.md".nfd().collect();
        let names = [
            "docs/main/notes.md",
            "src/domain.rs",
            "src/main_window.rs",
            "src/main.rs",
            "src/main.rs",
            "src/chat/room.rs",
            "Read Me.md",
            &apart,
        ];
        let mut files = Files::of(Path::new("/w"), &names);
        // The whole name, the start of one, within one, and in the path.
        assert_eq!(
            found(&mut files, "main"),
            [
                "src/main.rs",
                "docs/main/",
                "src/main_window.rs",
                "src/domain.rs",
                "docs/main/notes.md",
            ]
        );
        assert_eq!(files.find("main", &[]).1, 4);
        assert_eq!(found(&mut files, "Chat"), ["src/chat/", "src/chat/room.rs"]);
        assert_eq!(found(&mut files, "./src\\main.r")[0], "src/main.rs");
        assert_eq!(found(&mut files, "main-win"), ["src/main_window.rs"]);
        assert_eq!(found(&mut files, "read-me"), ["Read Me.md"]);
        assert_eq!(found(&mut files, "회의"), [apart.as_str()]);
        let loose = found(&mut files, "rmain");
        assert_eq!((loose.len(), loose[2]), (3, "src/domain.rs"));
        assert!(found(&mut files, "mainx").is_empty());
        // Without a word they stand as Git lists them.
        assert_eq!(found(&mut files, "")[0], names[0]);

        // What was open lately is ahead of a better name, in its own order.
        let recent = ["src/domain.rs".into(), "docs/main/notes.md".into()];
        let (paths, _) = files.find("main", &recent);
        assert_eq!(paths[..3], [names[1], names[0], "src/main.rs"]);
    }

    #[test]
    fn only_the_best_of_many_are_listed() {
        let many: Vec<_> = (0..500).map(|n| format!("deep/{n}/unwanted.txt")).collect();
        let mut names: Vec<_> = many.iter().map(String::as_str).collect();
        names.push("wanted");
        let mut files = Files::of(Path::new("/w"), &names);
        let shown = found(&mut files, "wanted");
        assert_eq!((shown.len(), shown[0]), (SHOWN, "wanted"));
        // The inner folders are left out before the outer one.
        assert_eq!(files.list.len(), names.len() + 256);
        assert_eq!(found(&mut files, "deep")[0], "deep/");
    }

    #[test]
    fn a_file_with_any_name_can_be_mentioned() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let name = "문서/release notes.md";
        std::fs::create_dir(root.path().join("문서"))?;
        std::fs::write(root.path().join(name), "")?;
        #[cfg(unix)]
        for name in ["two\nlines.md", "turned\u{202e}dm.exe"] {
            std::fs::write(root.path().join(name), "")?;
        }
        let git = std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["init", "-q"])
            .status()?;
        assert!(git.success());
        assert_eq!(listed(root.path()), [name, "문서/"]);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_files_to_mention_are_listed_without_a_program_of_the_repository() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let ran = crate::explorer::sparse::tests::spied(root.path())?;
        assert!(!listed(root.path()).is_empty());
        assert!(!ran.exists());
        Ok(())
    }
}
