//! The marks that Git writes into a file it could not merge, and what is left of them. A file is
//! not to be called resolved unasked while it may have some.
use super::{Unmerged, marker_size};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{fs::Dir, time::SystemTime};
use std::{
    borrow::Cow,
    fmt,
    io::{self, Read},
    path::Path,
};

/// The width Git gives its markers unless the project sets another.
pub const WIDTH: usize = 7;

/// The most of a file that is searched for them.
const SEARCHED: u64 = 64 * 1024 * 1024;

/// How many of `byte` a line begins with, if that makes it one of Git's markers: a name or
/// nothing follows.
pub fn marker(line: &[u8], byte: u8) -> usize {
    let width = line.iter().take_while(|b| **b == byte).count();
    let named = matches!(line.get(width), None | Some(b' ' | b'\r' | b'\n'));
    if named { width } else { 0 }
}

/// A line without its end.
pub fn bare(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Whether a line has the form of a marker that begins or ends a conflict.
pub fn bracket(line: &[u8], width: usize) -> bool {
    marker(line, b'<').max(marker(line, b'>')) >= width
}

/// What is or may be left of a conflict in a file, as it was when it was read.
#[derive(Clone, Debug, PartialEq)]
pub struct Left {
    pub path: String,
    /// The lines like a marker, by their numbers. None where the file is too large to search.
    pub lines: Vec<(usize, String)>,
    conflict: Unmerged,
    size: u64,
    modified: Option<SystemTime>,
}

impl fmt::Display for Left {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = &self.path;
        match &self.lines[..] {
            [] => write!(
                f,
                "{path} is too large to search for conflict markers. Make sure that none is left"
            )?,
            [(at, line), more @ ..] => {
                write!(
                    f,
                    "{path} may still have conflict markers in it: \"{line}\" in line {at}"
                )?;
                match more.len() {
                    0 => {}
                    1 => write!(f, " and 1 more")?,
                    n => write!(f, " and {n} more")?,
                }
                write!(f, ". Settle the conflict in the file first")?;
            }
        }
        write!(
            f,
            ". If the file is as it should be, run git add for it in a terminal."
        )
    }
}

impl std::error::Error for Left {}

/// What keeps a file from being marked as resolved, if that is why this went wrong.
pub fn why(error: &io::Error) -> Option<&Left> {
    error.get_ref()?.downcast_ref()
}

/// What is left of its conflict in the file at `path`. None too for what has no text that Git
/// could mark, as a link.
pub fn left(worktree: &Path, path: &str, conflict: &Unmerged) -> io::Result<Option<Left>> {
    let root = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
    let regular = match root.symlink_metadata(path) {
        Ok(meta) => meta.is_file(),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            false
        }
        Err(e) => return Err(e),
    };
    if !regular {
        return Ok(None);
    }
    let mut options = cap_std::fs::OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = root.open_with(path, &options)?;
    let meta = file.metadata()?;
    let mut bytes = vec![];
    if meta.len() <= SEARCHED {
        file.take(SEARCHED + 1).read_to_end(&mut bytes)?;
    }
    let searched = meta.len() <= SEARCHED && bytes.len() as u64 <= SEARCHED;
    let lines = if searched {
        lines(worktree, path, conflict, &bytes)?
    } else {
        vec![]
    };
    let marked = !searched || !lines.is_empty();
    Ok(marked.then(|| Left {
        path: path.to_owned(),
        lines,
        conflict: conflict.clone(),
        size: meta.len(),
        modified: meta.modified().ok(),
    }))
}

fn lines(
    worktree: &Path,
    path: &str,
    conflict: &Unmerged,
    bytes: &[u8],
) -> io::Result<Vec<(usize, String)>> {
    let width = marker_size(worktree, path)?;
    // In UTF-16 every letter of a marker has a zero byte beside it.
    let text: Cow<[u8]> = if bytes.contains(&0) {
        bytes.iter().copied().filter(|byte| *byte != 0).collect()
    } else {
        bytes.into()
    };
    let marks: [&[u8]; 3] = [b"\xef\xbb\xbf", b"\xff\xfe", b"\xfe\xff"];
    let text = (marks.iter().find_map(|mark| text.strip_prefix(*mark))).unwrap_or(&text);
    let like = |(_, line): &(usize, &[u8])| bracket(line, width.min(WIDTH));
    let found = text.split(|byte| *byte == b'\n').map(bare).enumerate();
    let mut found: Vec<_> = found.filter(like).collect();
    // A side can have lines like them in its own text, of which Git makes its own ones wider.
    let shorter = found.iter().map(|(_, line)| *line);
    let shorter = shorter.filter(|line| marker(line, b'<') < width).collect();
    let own = conflict.own(worktree, &shorter)?;
    found.retain(|(_, line)| !own.contains(line));
    let said = |line| String::from_utf8_lossy(line).chars().take(200).collect();
    Ok(found
        .into_iter()
        .map(|(at, line)| (at + 1, said(line)))
        .collect())
}
