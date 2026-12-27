//! All files of a comparison, and the patch of one of them at a time. A patch of everything has
//! to end somewhere, and what comes after that end would be missing without a word.
use super::{
    Base, DIFF, Revision, Scope, command, comparison,
    file::{self, Source, Target, valid_path},
    files_command, history, numstat, root,
};
use crate::{ChangeView, Changes, changes::bounded_bytes, github::pull_details, invalid, spelling};
use std::{
    collections::HashMap, fs, io, path::Path, process::Command, sync::Arc, time::SystemTime,
};

/// The most files listed.
pub const MOST: usize = 20_000;
/// The most Git's own lists of them are read to, several times what so many names take.
const LISTED: usize = 16 * 1024 * 1024;
const RAW: [&str; 4] = ["--raw", "--numstat", "-z", "--no-abbrev"];

/// What is compared, fixed to the commits it was listed for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Whole {
    Unstaged,
    Staged,
    /// The files as they are now, against the commit where the branch left its base.
    Since(Revision),
    Committed(Revision),
    /// One commit against its first parent.
    Commit(String),
    /// A pull request as GitHub lists its files.
    Pull(pull_details::Revision),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Tracked,
    Submodule,
    Conflict,
    Untracked,
    /// An untracked folder that is a repository of its own, which Git does not look into.
    Repository,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub old_path: Option<String>,
    pub kind: Kind,
    /// Lines added and removed; none where Git counts none, as for binary and untracked files.
    pub lines: Option<(u32, u32)>,
    /// The size of the file on disk, for a comparison with the working tree.
    pub size: Option<u64>,
    /// Git's record, with the objects it compared, and when the file on disk was written. With
    /// these a file that changed again differs from its earlier listing.
    pub record: String,
    pub written: Option<SystemTime>,
    /// The patch from its first hunk on, where the list came with it, as from GitHub.
    pub patch: Option<Arc<str>>,
}

#[derive(Clone, Debug)]
pub struct List {
    pub whole: Whole,
    /// By path.
    pub files: Vec<File>,
    /// There are more files than these.
    pub truncated: bool,
}

/// The files of a view of the Changes tab.
pub fn list(worktree: &Path, view: ChangeView, base: &Base, scope: Scope) -> io::Result<List> {
    let path = root(worktree)?;
    let whole = match view {
        ChangeView::Staged => Whole::Staged,
        ChangeView::Branch if scope == Scope::WorkingTree => Whole::Since(comparison(&path, base)?),
        ChangeView::Branch => Whole::Committed(comparison(&path, base)?),
        ChangeView::Summary | ChangeView::Unstaged => Whole::Unstaged,
    };
    whole.list(&path)
}

pub fn commit(worktree: &Path, id: &str) -> io::Result<List> {
    let path = root(worktree)?;
    let git = history::diff(&path, &history::metadata(&path, id)?, &RAW);
    let (files, truncated) =
        listed(git).map_err(|_| invalid("This commit's patch is unavailable locally."))?;
    Ok(Whole::Commit(id.to_owned()).sorted(files, truncated))
}

fn listed(mut git: Command) -> io::Result<(Vec<File>, bool)> {
    let (bytes, truncated) = bounded_bytes(&mut git, LISTED)?;
    Ok((parse(&String::from_utf8_lossy(&bytes)), truncated))
}

/// Git's raw records, each with its paths, and after them the counts of the same files.
fn parse(text: &str) -> Vec<File> {
    let mut files: Vec<File> = vec![];
    let mut places = HashMap::new();
    let mut rest = text;
    while let Some(raw) = rest.strip_prefix(':') {
        let mut fields = raw.split('\0');
        let record = fields.next().unwrap_or_default();
        let status = record.rsplit(' ').next().unwrap_or_default();
        let renamed = status.starts_with(['R', 'C']);
        // A list that was cut off may end within a name.
        let Some((end, _)) = raw.match_indices('\0').nth(1 + usize::from(renamed)) else {
            return files;
        };
        rest = &raw[end + 1..];
        let old_path = renamed.then(|| fields.next().unwrap_or_default().to_owned());
        let path = fields.next().unwrap_or_default();
        if let Some(&at) = places.get(path) {
            let file: &mut File = &mut files[at];
            // The file of a conflict, beside the record of the conflict. Any other two only look
            // the same because their names are no UTF-8.
            if file.kind == Kind::Conflict {
                file.record.push_str(record);
                continue;
            }
        }
        places.insert(path, files.len());
        files.push(File {
            path: path.to_owned(),
            old_path,
            kind: match status {
                "U" => Kind::Conflict,
                _ if record.split(' ').take(2).any(|mode| mode == "160000") => Kind::Submodule,
                _ => Kind::Tracked,
            },
            lines: None,
            size: None,
            record: record.to_owned(),
            written: None,
            patch: None,
        });
    }
    for counted in numstat::records(rest) {
        if let Some(&at) = places.get(counted.path) {
            files[at].lines = counted.lines;
        }
    }
    files
}

impl Whole {
    /// The commits compared, of a comparison with a base.
    pub fn revision(&self) -> Option<&Revision> {
        match self {
            Self::Since(revision) | Self::Committed(revision) => Some(revision),
            _ => None,
        }
    }

    fn list(self, path: &Path) -> io::Result<List> {
        let working = matches!(self, Self::Unstaged | Self::Since(_));
        let mut git = if working {
            files_command(path)?
        } else {
            command(path)
        };
        git.args(DIFF).args(RAW).arg("--find-renames");
        match &self {
            Self::Staged => {
                git.arg("--cached");
            }
            Self::Since(revision) => {
                git.arg(&revision.merge_base);
            }
            Self::Committed(revision) => {
                git.args([&revision.merge_base, &revision.head]);
            }
            Self::Unstaged | Self::Commit(_) | Self::Pull(_) => {}
        }
        git.arg("--");
        let (mut files, mut truncated) = listed(git)?;
        if working {
            let mut git = command(path);
            git.args(["ls-files", "--others", "--exclude-standard", "-z"]);
            let (names, more) = bounded_bytes(&mut git, LISTED)?;
            truncated |= more;
            let names = String::from_utf8_lossy(&names);
            let complete = names.rsplit_once('\0').map_or("", |(names, _)| names);
            let doubles = spelling::doubles(path, complete.split_terminator('\0'))?;
            let new = complete.split_terminator('\0');
            files.extend(new.filter(|name| !doubles.contains(name)).map(|name| {
                let folder = name.strip_suffix('/');
                File {
                    path: folder.unwrap_or(name).to_owned(),
                    old_path: None,
                    kind: match folder {
                        Some(_) => Kind::Repository,
                        None => Kind::Untracked,
                    },
                    lines: None,
                    size: None,
                    record: String::new(),
                    written: None,
                    patch: None,
                }
            }));
            for file in files.iter_mut().filter(|file| valid_path(&file.path)) {
                if let Ok(found) = fs::symlink_metadata(path.join(&file.path)) {
                    file.size = Some(found.len());
                    file.written = found.modified().ok();
                }
            }
        }
        Ok(self.sorted(files, truncated))
    }

    fn sorted(self, mut files: Vec<File>, truncated: bool) -> List {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let truncated = truncated || files.len() > MOST;
        files.truncate(MOST);
        List {
            whole: self,
            files,
            truncated,
        }
    }

    /// The versions that the patch of `file` compares, as a tab of its own names them. A file's
    /// changes since the base have no such tab, nor those in a pull request.
    pub fn source(&self, file: &File) -> Source {
        match self {
            _ if file.kind == Kind::Untracked => Source::Untracked,
            Self::Unstaged | Self::Since(_) => Source::Unstaged,
            Self::Staged => Source::Staged,
            Self::Committed(revision) => Source::Committed(revision.clone()),
            Self::Commit(id) => Source::Commit(id.clone()),
            Self::Pull(pull) => Source::Commit(pull.head.clone()),
        }
    }

    /// The patch of one listed file, with the same limits as in a tab of its own.
    pub fn read(&self, worktree: &Path, file: &File) -> io::Result<Changes> {
        if let Self::Pull(pull) = self {
            return pull.file_patch(worktree, file);
        }
        let mut names = [Some(&file.path), file.old_path.as_ref()]
            .into_iter()
            .flatten();
        if !names.all(|name| valid_path(name)) {
            return Err(invalid(
                "This file's name has characters that Ruca cannot open. Use Git in a terminal to see its changes.",
            ));
        }
        match self {
            Self::Unstaged | Self::Since(_) if file.kind == Kind::Conflict => {
                file::conflict(&root(worktree)?, &file.path)
            }
            Self::Since(revision) if file.kind != Kind::Untracked => file::since(
                &root(worktree)?,
                &revision.merge_base,
                &file.path,
                file.old_path.as_deref(),
            ),
            _ => Target {
                path: file.path.clone(),
                old_path: file.old_path.clone(),
                source: self.source(file),
            }
            .read(worktree),
        }
    }
}

#[cfg(test)]
mod tests;
