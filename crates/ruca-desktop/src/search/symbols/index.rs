//! A short-lived workspace scan. The UI hands over a bounded copy of open buffers.
//! Disk reads, parsing and ranking are all done on workers.
use super::{Call, Symbol, Wanted, parse};
use crate::{
    document::{self, Document, FileIdentity},
    explorer::Explorer,
    unsaved_files,
};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use ignore::gitignore::GitignoreBuilder;
use parse::Language;
use std::{
    collections::HashMap,
    io,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) const TIME: Duration = Duration::from_secs(30);
pub(super) const FILE: usize = 1024 * 1024;
const OPEN: usize = 16 * FILE;
const BYTES: usize = 64 * FILE;
const FILES: usize = 20_000;
const ENTRIES: usize = 200_000;
const SYMBOLS: usize = 100_000;
const DEPTH: usize = 128;
const RULE_BYTES: usize = 256 * 1024;

fn skip(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.starts_with('.')
        || matches!(
            lower.split('.').next(),
            Some("secret" | "secrets" | "credentials" | "kubeconfig")
        )
        || matches!(
            lower.as_str(),
            "node_modules"
                | "target"
                | "build"
                | "dist"
                | "out"
                | "coverage"
                | "vendor"
                | "__pycache__"
                | "venv"
                | "site-packages"
                | "bower_components"
                | "deriveddata"
        )
}

pub(super) fn allowed(path: &Path) -> bool {
    Language::of(path).is_some()
        && path.components().all(|part| {
            matches!(part, Component::Normal(name) if name.to_str().is_some_and(|s|
                !skip(s) && !s.chars().any(char::is_control) && !s.to_ascii_lowercase().contains(".min.")))
        })
        && !unsaved_files::secret(path)
}

/// A restored document without a backing file carries the identity of the
/// workspace directory. A deleted ordinary file still has its own identity.
fn same_root(workspace: &Path, root: &Dir, identity: &FileIdentity) -> bool {
    let same =
        |dir: Dir| FileIdentity::from_file(dir.into_std_file()).is_ok_and(|id| &id == identity);
    root.try_clone().is_ok_and(same)
        && workspace.symlink_metadata().is_ok_and(|m| m.is_dir())
        && crate::explorer::open_root(workspace).is_ok_and(same)
}

fn missing(workspace: &Path, root: &Dir, path: &Path, identity: &FileIdentity) -> bool {
    if !same_root(workspace, root, identity) {
        return false;
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    let folder = root.try_clone().and_then(|dir| {
        parent
            .iter()
            .try_fold(dir, |dir, part| dir.open_dir_nofollow(part))
    });
    folder.is_ok_and(|dir| {
        dir.symlink_metadata(name)
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
    })
}

/// The walker can filter the parent, but has no entry to match against a
/// filename rule. Read only bounded, regular rule files in this workspace.
/// A nearer match wins within each kind, and .ignore has higher priority.
fn ignored(root: &Dir, mut path: &Path, left: &mut usize) -> Option<bool> {
    let mut dir = root.try_clone().ok()?;
    let mut found = [None; 2];
    while let Some(part) = path.iter().next() {
        for (decision, file) in found.iter_mut().zip([".ignore", ".gitignore"]) {
            let bytes = match document::read_file(&dir, Path::new(file), (*left).min(64 * 1024)) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return None,
            };
            *left = left.checked_sub(bytes.len())?;
            let mut rules = GitignoreBuilder::new("");
            for line in std::str::from_utf8(&bytes).ok()?.lines() {
                rules.add_line(None, line).ok()?;
            }
            let rules = rules.build().ok()?;
            let matched = rules.matched(path, false);
            if !matched.is_none() {
                *decision = Some(matched.is_ignore());
            }
        }
        path = path.strip_prefix(part).ok()?;
        if path.as_os_str().is_empty() {
            break;
        }
        dir = dir.open_dir_nofollow(part).ok()?;
    }
    Some(found[0].or(found[1]).unwrap_or(false))
}

impl Document {
    pub(crate) fn recovered_source(&self) -> bool {
        self.real.is_none() && self.stale && self.dirty()
    }

    /// Check the tab once more before focusing it, without opening a replacement.
    pub(crate) fn can_revisit_source(&self, explorer: &Explorer) -> bool {
        self.recovered_source()
            && super::supported(self)
            && !unsaved_files::secret(&explorer.path.join(&self.path))
            && missing(&explorer.path, &explorer.root, &self.path, &self.identity)
    }
}

#[derive(Default)]
pub(super) struct Index {
    pub symbols: Vec<Symbol>,
    pub partial: bool,
    /// The name the syntax tree found at the position that opened the palette.
    pub exact: Option<String>,
}

impl Drop for Index {
    fn drop(&mut self) {
        // As for the file list, free large collections of names off the UI thread.
        drop(crate::search::Names::from(std::mem::take(
            &mut self.symbols,
        )));
    }
}

pub(super) struct Scan {
    root: PathBuf,
    dir: Arc<Dir>,
    /// None means skip this file. Never substitute a stale copy from disk.
    open: HashMap<PathBuf, Option<String>>,
    recovered: HashMap<PathBuf, Arc<FileIdentity>>,
    call: Option<Call>,
}

impl Scan {
    pub fn new(explorer: &Explorer, call: Option<Call>) -> Self {
        let mut left = OPEN;
        let mut open = HashMap::new();
        let mut recovered = HashMap::new();
        let documents = &explorer.documents;
        // The invoking editor and unsaved buffers get the space first.
        let active = documents.get(explorer.active).into_iter();
        let dirty = documents.iter().filter(|doc| doc.dirty());
        for doc in active.chain(dirty).chain(documents) {
            if !allowed(&doc.path)
                || unsaved_files::secret(&explorer.path.join(&doc.path))
                || open.contains_key(&doc.path)
            {
                continue;
            }
            let take = doc.real.as_ref().is_none_or(|path| path == &doc.path)
                && !doc.read_only
                && doc.text.len() <= FILE.min(left);
            let text = take.then(|| {
                left -= doc.text.len();
                doc.text.to_string()
            });
            if doc.recovered_source() {
                recovered.insert(doc.path.clone(), doc.identity.clone());
            }
            open.insert(doc.path.clone(), text);
        }
        Self {
            root: explorer.path.clone(),
            dir: explorer.root.clone(),
            open,
            recovered,
            call,
        }
    }

    fn read(&mut self, path: &Path, left: &mut usize) -> Option<String> {
        // The walker does not follow links. Recheck against the editor's open
        // directory in case an ancestor was replaced while we were walking.
        if let Some(identity) = self.recovered.get(path) {
            if !missing(&self.root, &self.dir, path, identity) {
                return None;
            }
            let text = self.open.remove(path)??;
            *left = left.checked_sub(text.len())?;
            return Some(text);
        }
        if self.dir.canonicalize(path).ok()? != path {
            return None;
        }
        let (text, charged) = if let Some(text) = self.open.remove(path) {
            (text?, 0)
        } else {
            // Charge the raw bytes before decoding. A binary with a source
            // extension still costs a read, and UTF-16 can grow when decoded.
            let bytes = document::read_file(&self.dir, path, FILE.min(*left)).ok()?;
            *left -= bytes.len();
            (Document::decode_original(&bytes).ok()?, bytes.len())
        };
        *left = left.checked_sub(text.len().saturating_sub(charged))?;
        (text.len() <= FILE).then_some(text)
    }

    pub fn run(mut self, wanted: &Wanted, until: Instant) -> io::Result<Index> {
        let mut index = Index::default();
        let stopped = || !wanted.still() || Instant::now() >= until;
        if let Some(identity) = self.recovered.values().next()
            && !same_root(&self.root, &self.dir, identity)
        {
            return Err(io::Error::other(
                "The workspace changed. Reopen it to search symbols.",
            ));
        }
        let mut origin = None;
        if let Some(call) = &self.call {
            if let Some(identity) = self.recovered.get(&call.path)
                && !missing(&self.root, &self.dir, &call.path, identity)
            {
                return Err(io::Error::other(
                    "The recovered editor changed. Review it first.",
                ));
            }
            let lang =
                Language::of(&call.path).ok_or_else(|| io::Error::other("Unsupported file."))?;
            let text = self
                .open
                .get(&call.path)
                .and_then(Option::as_deref)
                .ok_or_else(|| io::Error::other("This editor is unavailable for symbol search."))?;
            let tree = lang
                .parse(text, wanted, until)
                .ok_or_else(|| io::Error::other("Could not parse this file in time."))?;
            let name = parse::reference(&tree, text, lang, call.byte, call.caret)
                .ok_or_else(|| io::Error::other("Place the cursor on a name in code."))?;
            index.exact = Some(name.to_owned());
            origin = Some((lang, tree));
        }
        let mut files = 0;
        let mut left = BYTES;
        let mut rule_bytes = RULE_BYTES;
        let walk = crate::search::workspace_walk(&self.root)
            .follow_links(false)
            .max_depth(Some(DEPTH))
            .filter_entry(|entry| {
                entry.depth() == 0 || entry.file_name().to_str().is_some_and(|s| !skip(s))
            })
            .build();
        // Visit missing buffers only under directories reached by the ordinary
        // walker. They share the entry, file, byte, time and declaration limits.
        enum Input {
            Disk(Result<ignore::DirEntry, ignore::Error>),
            Recovered(PathBuf),
        }
        let mut pending = HashMap::<PathBuf, Vec<PathBuf>>::new();
        for path in self.recovered.keys() {
            if let Some(parent) = path.parent()
                && path.components().count() <= DEPTH
            {
                pending
                    .entry(self.root.join(parent))
                    .or_default()
                    .push(path.clone());
            }
        }
        let inputs = walk.flat_map(move |entry| {
            let buffers = entry
                .as_ref()
                .ok()
                .filter(|e| e.file_type().is_some_and(|t| t.is_dir()))
                .and_then(|e| pending.remove(e.path()))
                .unwrap_or_default();
            std::iter::once(Input::Disk(entry)).chain(buffers.into_iter().map(Input::Recovered))
        });
        for (i, entry) in inputs.enumerate() {
            if stopped() || i >= ENTRIES {
                index.partial = true;
                break;
            }
            let path = match &entry {
                Input::Recovered(path) => match ignored(&self.dir, path, &mut rule_bytes) {
                    Some(false) => path.as_path(),
                    Some(true) => continue,
                    None => {
                        index.partial = true;
                        continue;
                    }
                },
                Input::Disk(Err(_)) => {
                    index.partial = true;
                    continue;
                }
                Input::Disk(Ok(entry)) => {
                    if entry.depth() == DEPTH && entry.file_type().is_some_and(|t| t.is_dir()) {
                        index.partial = true;
                    }
                    if !entry.file_type().is_some_and(|t| t.is_file()) {
                        continue;
                    }
                    let Ok(path) = entry.path().strip_prefix(&self.root) else {
                        continue;
                    };
                    // A new occupant is never the document that was recovered.
                    if self.recovered.contains_key(path) {
                        index.partial = true;
                        continue;
                    }
                    path
                }
            };
            let Some(language) = Language::of(path) else {
                continue;
            };
            if !allowed(path)
                || unsaved_files::secret(&self.root.join(path))
                || origin
                    .as_ref()
                    .is_some_and(|(lang, _)| !lang.compatible(language))
            {
                continue;
            }
            files += 1;
            if files > FILES || left == 0 {
                index.partial = true;
                break;
            }
            let Some(text) = self.read(path, &mut left) else {
                index.partial = true;
                continue;
            };
            // A definition search can skip parsing most of a large workspace.
            if index
                .exact
                .as_ref()
                .is_some_and(|name| !text.contains(name))
            {
                continue;
            }
            let here = self.call.as_ref().filter(|call| call.path == path);
            let fresh;
            let tree = if let (Some(_), Some((_, tree))) = (here, &origin) {
                tree
            } else {
                let Some(tree) = language.parse(&text, wanted, until) else {
                    index.partial = true;
                    continue;
                };
                fresh = tree;
                &fresh
            };
            let complete = parse::collect(
                tree,
                &text,
                Arc::new(path.to_owned()),
                language,
                here.map(|call| call.byte),
                |symbol| {
                    if index.exact.as_ref().is_none_or(|name| symbol.name == *name) {
                        index.symbols.push(symbol);
                    }
                    index.symbols.len() < SYMBOLS
                },
                stopped,
            );
            if !complete {
                index.partial = true;
                break;
            }
        }
        Ok(index)
    }
}

#[cfg(test)]
mod recovered;

#[test]
fn malformed_and_oversized_files_cannot_exhaust_the_read_budget_unnoticed() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = Path::new("sample.rs");
    let text = b"fn run() {}";
    std::fs::write(temp.path().join(path), text)?;
    std::fs::write(temp.path().join("bad.rs"), b"abc\0")?;
    let explorer = Explorer::open(temp.path())?;
    let mut scan = Scan::new(&explorer, None);
    let mut left = text.len();
    assert!(scan.read(Path::new("bad.rs"), &mut left).is_none());
    assert_eq!(left, text.len() - 4);
    assert!(scan.read(path, &mut left).is_none());
    assert_eq!(left, text.len() - 4);
    Ok(())
}
