//! Where a printed path leads: into the pane's workspace, or into another one that Ruca knows,
//! and nowhere else. It asks the disk, so it is for a worker.
use super::{Position, Source, diagnostic, ordinary};
use crate::terminal::Link;
use cap_std::fs::Dir;
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// A folder of a workspace, or a file of another workspace than the pane's.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Place {
    pub workspace: PathBuf,
    /// Its path in the workspace, empty for the workspace's own folder.
    pub source: Source,
    pub folder: bool,
}

impl Place {
    /// Whether the folder is still there, and no link stands for it.
    pub(crate) fn has_folder(&self, root: &Dir) -> bool {
        let path = &self.source.path;
        path.as_os_str().is_empty()
            || (root.symlink_metadata(path).is_ok_and(|m| m.is_dir())
                && root.canonicalize(path).is_ok_and(|p| p == *path))
    }
}

pub(in crate::terminal) struct Scope {
    /// The workspace of the pane.
    pub here: PathBuf,
    /// Where relative paths start: the folder the shell said it is in.
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
    pub others: Vec<PathBuf>,
}

/// A name as a disk compares it that takes names in either case, or with their letters taken
/// apart. Where the disk tells two such names apart, its answer decides.
fn folded(name: &OsStr) -> String {
    let name = name.to_string_lossy();
    name.nfc().collect::<String>().to_lowercase()
}

/// The rest of a path after a folder that it is in, by the names alone.
fn inside<'a>(path: &'a Path, folder: &Path) -> Option<&'a Path> {
    let mut rest = path.components();
    for name in folder.components() {
        let part = rest.next()?;
        if part != name && folded(part.as_os_str()) != folded(name.as_os_str()) {
            return None;
        }
    }
    Some(rest.as_path())
}

impl Scope {
    fn all(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.here).chain(&self.others)
    }

    /// The innermost workspace that a path is in, by its name alone.
    fn owner(&self, path: &Path) -> Option<&PathBuf> {
        self.all()
            .filter(|workspace| inside(path, workspace).is_some())
            .max_by_key(|workspace| (workspace.components().count(), path.starts_with(workspace)))
    }

    /// Whether the way to a workspace goes through `path`, or it is in one.
    fn near(&self, path: &Path) -> bool {
        self.owner(path).is_some() || self.all().any(|w| inside(w, path).is_some())
    }

    /// A name as Git prints it, from the top of its checkout.
    pub(super) fn in_checkout(&self, name: &str) -> Option<Link> {
        let top = self.owner(&self.cwd).unwrap_or(&self.here);
        self.leads(top, name, None).filter(is_file)
    }

    /// A word that can end in a line and a column.
    pub(super) fn resolve(&self, word: &str) -> Option<Link> {
        if let Some((name, at)) = diagnostic(word)
            && let Some(link) = self.find(name, Some(at))
        {
            return Some(link);
        }
        self.find(word, None)
    }

    pub(super) fn find(&self, name: &str, position: Option<Position>) -> Option<Link> {
        self.leads(&self.cwd, name, position)
    }

    fn leads(&self, from: &Path, name: &str, position: Option<Position>) -> Option<Link> {
        if name.is_empty() || name.contains("://") || name.chars().any(char::is_control) {
            return None;
        }
        let separator = std::path::is_separator;
        let named = match name
            .strip_prefix('~')
            .and_then(|n| n.strip_prefix(separator))
        {
            Some(rest) => self.home.as_ref()?.join(rest.trim_start_matches(separator)),
            None => from.join(name),
        };
        // First by the name alone: a path elsewhere, such as on a server, is never touched.
        let (mut path, mut steps) = (PathBuf::new(), vec![]);
        for part in named.components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    if !self.near(&path) || !path.pop() {
                        return None;
                    }
                }
                part => {
                    path.push(part);
                    steps.push(path.clone());
                }
            }
        }
        let workspace = self.owner(&path)?;
        let named_inside = inside(&path, workspace)?;
        if !named_inside
            .components()
            .all(|part| matches!(part, Component::Normal(name) if ordinary(name)))
        {
            return None;
        }
        // No link in a workspace is followed, not even to see where it leads: that can be a server
        // too. What leads to a workspace is the user's own.
        let above = |step: &Path| self.all().any(|w| inside(w, step).is_some());
        let plain = |step: &Path| fs::symlink_metadata(step).is_ok_and(|m| !m.is_symlink());
        if !steps.iter().all(|step| above(step) || plain(step)) {
            return None;
        }
        let found = named.canonicalize().ok()?;
        let root = workspace.canonicalize().ok()?;
        let real = found.strip_prefix(&root).ok()?;
        // Only the spelling may differ. Otherwise a link came in between just now.
        if folded(real.as_os_str()) != folded(named_inside.as_os_str()) {
            return None;
        }
        let kind = fs::metadata(&found).ok()?;
        let folder = kind.is_dir();
        // A folder has no lines.
        if !(kind.is_file() || (folder && position.is_none())) {
            return None;
        }
        let source = Source {
            path: real.to_owned(),
            position,
        };
        Some(if *workspace == self.here && !folder {
            Link::File(source)
        } else {
            Link::Place(Place {
                workspace: workspace.clone(),
                source,
                folder,
            })
        })
    }
}

pub(super) fn is_file(link: &Link) -> bool {
    !matches!(link, Link::Place(place) if place.folder)
}

#[cfg(test)]
mod tests;
