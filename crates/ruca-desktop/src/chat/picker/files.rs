//! The files and folders of a workspace for the `@` picker, in the order of Orca's
//! `quick-open-path-search`: what was open lately, then the names that hold what was typed, and
//! last the paths that only have its letters in order.
use super::super::hidden;
use crate::{
    job::Job,
    search::{
        MAX_FILES, Names, fold,
        latest::{Latest, Wanted},
    },
};
use eframe::egui;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

/// As many as Orca lists.
const SHOWN: usize = 20;

/// The best ones, and how many of them, from the first on, have the word in their name.
#[derive(Default)]
struct Found {
    paths: Vec<String>,
    named: usize,
}

#[derive(Default)]
pub(super) struct Files {
    root: PathBuf,
    read: Option<Job<(Names<String>, bool)>>,
    /// From the workspace, with `/`. A folder ends in one.
    list: Arc<Names<String>>,
    /// The workspace holds more files than are listed.
    pub partial: bool,
    /// For a word and what was open lately.
    found: Latest<(String, Vec<PathBuf>), Found>,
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
                let mut shown = names.filter(|name| {
                    !name.is_empty()
                        && !name.contains(char::is_control)
                        && hidden::strip(name, None, None).1.is_none()
                });
                let list = entries(shown.by_ref().take(MAX_FILES));
                Ok((list.into(), shown.next().is_some()))
            })),
            ..Self::default()
        };
    }

    /// Whether the list is still being read.
    pub fn loading(&mut self) -> bool {
        if let Some(read) = self.read.as_ref().and_then(Job::poll) {
            let (list, partial) = read.unwrap_or_default();
            (self.list, self.partial) = (Arc::new(list), partial);
            self.read = None;
            self.found = Latest::default();
        }
        self.read.is_some()
    }

    /// The best ones for what follows the `@`, how many of them, from the first on, have it in
    /// their name, and whether the list has to wait for them. Those of the word before stay until
    /// a worker has the new ones. With `key` one was pressed that acts on the list.
    pub fn find(
        &mut self,
        ctx: &egui::Context,
        query: &str,
        recent: &[PathBuf],
        key: bool,
    ) -> (&[String], usize, bool) {
        if self.read.is_some() {
            return (&[], 0, true);
        }
        let question = (query.to_owned(), recent.to_vec());
        let current = self.found.ask(ctx, question, key, || {
            let (list, query, recent) = (self.list.clone(), query.to_owned(), recent.to_vec());
            move |wanted: &Wanted| search(&list, &query, &recent, wanted)
        });
        match self.found.known() {
            Some((_, found)) => (&found.paths, found.named, key && !current),
            None => (&[], 0, true),
        }
    }

    #[cfg(test)]
    pub fn of(root: &Path, names: &[&str]) -> Self {
        Self {
            root: root.to_owned(),
            list: Arc::new(entries(names.iter().copied()).into()),
            ..Self::default()
        }
    }
}

/// For a worker: it goes through every name. Ends once nobody wants it.
fn search(list: &[String], query: &str, recent: &[PathBuf], wanted: &Wanted) -> Found {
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
    let entries = list.iter().enumerate().take_while(|_| wanted.still());
    let mut best: Vec<_> = entries
        .filter_map(|(at, path)| {
            let score = distance(&fold(path), term)?;
            let lately = recent_at.get(path.as_str());
            Some((lately.copied().unwrap_or(usize::MAX), score, at))
        })
        .collect();
    if best.len() > SHOWN {
        best.select_nth_unstable(SHOWN);
        best.truncate(SHOWN);
    }
    best.sort_unstable();
    let paths: Vec<_> = best.iter().map(|(.., at)| list[*at].clone()).collect();
    let named = |path: &&String| name(&fold(path)).contains(term);
    Found {
        named: paths.iter().take_while(named).count(),
        paths,
    }
}

/// The files, then the folders they are in, the outer ones first and no more than Orca lists.
fn entries<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut known = HashSet::new();
    let (mut files, mut folders) = (vec![], vec![]);
    for name in names {
        // One in a merge conflict is listed up to three times.
        if !known.insert(name) {
            continue;
        }
        files.push(name.to_owned());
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
    files.extend(folders.into_iter().map(str::to_owned));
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

    fn find<'a>(files: &'a mut Files, query: &str, recent: &[PathBuf]) -> (&'a [String], usize) {
        let ctx = egui::Context::default();
        while files.find(&ctx, query, recent, true).2 {}
        let (paths, named, _) = files.find(&ctx, query, recent, true);
        (paths, named)
    }

    fn found<'a>(files: &'a mut Files, query: &str) -> Vec<&'a str> {
        let (paths, _) = find(files, query, &[]);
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
        files.list.to_vec()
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
        assert_eq!(find(&mut files, "main", &[]).1, 4);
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
        let (paths, _) = find(&mut files, "main", &recent);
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
    fn the_last_of_very_many_is_found_on_a_worker_and_a_key_waits_for_it() {
        let many: Vec<_> = (0..60_000).map(|n| format!("mod{n}.rs")).collect();
        let mut names: Vec<_> = many.iter().map(String::as_str).collect();
        names.push("zoom.rs");
        let mut files = Files::of(Path::new("/w"), &names);
        assert_eq!(found(&mut files, "zoom"), ["zoom.rs"]);
        // Until the answer is there the last files stay, and a key is not for them.
        let ctx = egui::Context::default();
        let answer = files.found.hold(&ctx, ("mod7.rs".into(), vec![]));
        let (paths, _, wait) = files.find(&ctx, "mod7.rs", &[], false);
        assert_eq!((paths, wait), (&["zoom.rs".to_owned()][..], false));
        assert!(files.find(&ctx, "mod7.rs", &[], true).2);
        drop(answer);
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
