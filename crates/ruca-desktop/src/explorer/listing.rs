//! Lists the open folders of a tree on a worker, all that are due in one go.
use super::{Entry, Folder, MAX_ENTRIES, copy, sparse};
use cap_std::fs::Dir;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// How long the tree waits for Git. A pipe called `.gitignore`, for one, never answers.
const LIMIT: Duration = Duration::from_secs(10);

pub(super) type Listed = Vec<(PathBuf, io::Result<Folder>)>;

/// What a worker needs of the tree, as it was when the worker began.
pub(super) struct Reader {
    pub root: Arc<Dir>,
    pub path: PathBuf,
    /// The roots chosen in a sparse checkout, which are never reached through a link.
    pub chosen: Vec<PathBuf>,
    pub hide_ignored: bool,
    pub follow_symlinks: bool,
    pub hide_dotfiles: bool,
    pub limits: BTreeMap<PathBuf, usize>,
}

impl Folder {
    pub(super) fn sort(&mut self) {
        self.entries
            .sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
    }
}

pub(super) fn is_dotfile(name: Option<&OsStr>) -> bool {
    name.is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
}

impl Reader {
    pub(super) fn list(&self, due: BTreeSet<PathBuf>) -> Listed {
        let mut listed = Listed::new();
        for directory in due {
            // Nobody waits for the rest once the tree is gone.
            if Arc::strong_count(&self.root) == 1 {
                break;
            }
            let folder = self.read(&directory);
            listed.push((directory, folder));
        }
        if self.hide_ignored {
            leave_out_ignored(&self.path, &mut listed);
        }
        for (_, folder) in &mut listed {
            if let Ok(folder) = folder {
                folder.sort();
            }
        }
        listed
    }

    fn read(&self, directory: &Path) -> io::Result<Folder> {
        let items = if directory.as_os_str().is_empty() {
            self.root.entries()?
        } else if self.chosen.iter().any(|chosen| chosen == directory) {
            copy::folder(&self.root, directory)?.entries()?
        } else {
            self.root.read_dir(directory)?
        };
        let mut entries = Vec::new();
        // Git's own directory is not part of the work, and its files are not for editing.
        let mut items = items.filter(|item| {
            !item.as_ref().is_ok_and(|i| {
                let name = i.file_name();
                name == ".git" || self.hide_dotfiles && is_dotfile(Some(&name))
            })
        });
        let limit = self.limits.get(directory).copied().unwrap_or(MAX_ENTRIES);
        for item in items.by_ref().take(limit) {
            let item = item?;
            let kind = item.file_type()?;
            // A link is followed only inside the workspace: the directory refuses the rest.
            let linked_dir = kind.is_symlink()
                && self.follow_symlinks
                && self
                    .root
                    .metadata(directory.join(item.file_name()))
                    .is_ok_and(|m| m.is_dir());
            entries.push(Entry {
                name: item.file_name(),
                is_dir: kind.is_dir() || linked_dir,
                can_open: kind.is_dir() || kind.is_file() || linked_dir,
            });
        }
        let truncated = items.next().transpose()?.is_some();
        Ok(Folder { entries, truncated })
    }
}

/// Takes out what Git ignores, asking it once for all folders. It stops at a path behind a link
/// or in a submodule, which it cannot tell of: that folder stays whole, and it is asked again
/// for those after it.
fn leave_out_ignored(workspace: &Path, listed: &mut Listed) {
    let mut folders: Vec<(&Path, &mut Vec<Entry>)> = listed
        .iter_mut()
        .filter_map(|(path, folder)| Some((&**path, &mut folder.as_mut().ok()?.entries)))
        .filter(|(_, entries)| !entries.is_empty())
        .collect();
    let until = Instant::now() + LIMIT;
    let mut next = 0;
    while next < folders.len() {
        let rest = folders[next..].iter();
        let paths = rest.flat_map(|(path, entries)| entries.iter().map(|e| path.join(&e.name)));
        let Some(answers) = git_ignored(workspace, paths, until) else {
            return;
        };
        let mut answers = answers.into_iter();
        while let Some((_, entries)) = folders.get_mut(next) {
            next += 1;
            let stopped = answers.len() < entries.len();
            entries.retain(|_| answers.next() != Some(true));
            if stopped {
                break;
            }
        }
    }
}

/// Whether Git ignores each of `paths`, relative to the workspace, up to the first one that it
/// cannot tell of. Best effort: `None` outside a repository, without Git, or when it has not
/// ended by `until`.
fn git_ignored(
    workspace: &Path,
    paths: impl Iterator<Item = PathBuf>,
    until: Instant,
) -> Option<Vec<bool>> {
    // A name that Git can always tell of in a repository comes first. The `./` keeps a name
    // that starts with a colon from being read as a pattern.
    let mut input = b"./a\0".to_vec();
    for path in paths {
        input.extend_from_slice(b"./");
        input.extend_from_slice(path.as_os_str().as_encoded_bytes());
        input.push(0);
    }
    // Files, not pipes: Git can then be waited for, and ended, without reading along.
    let (mut asked, mut said) = (tempfile::tempfile().ok()?, tempfile::tempfile().ok()?);
    asked.write_all(&input).ok()?;
    asked.rewind().ok()?;
    let mut child = sparse::command(workspace)
        // An answer for every path, also for one that no pattern matches.
        .args([
            "check-ignore",
            "--stdin",
            "-z",
            "--verbose",
            "--non-matching",
        ])
        .stdin(asked)
        .stdout(said.try_clone().ok()?)
        .spawn()
        .ok()?;
    while child.try_wait().ok()?.is_none() {
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut out = Vec::new();
    said.rewind().ok()?;
    said.read_to_end(&mut out).ok()?;
    let fields: Vec<&[u8]> = out.split(|b| *b == 0).collect();
    // Each answer is the pattern's file, its line, the pattern and the path.
    let mut answers = fields.chunks_exact(4).map(|answer| {
        // A pattern that starts with `!` takes the path back in.
        !answer[2].is_empty() && !answer[2].starts_with(b"!")
    });
    answers.next()?;
    Some(answers.collect())
}

#[cfg(test)]
mod tests;
