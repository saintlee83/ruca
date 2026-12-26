//! The search through the text of a workspace's files, on several threads. What it finds comes
//! in the order of the walk, whichever thread is done first, so a list of it grows at its end.

use super::{Options, entries, globs, patterns};
use crate::document::{Document, regular_file};
use crate::find::line_start;
use cap_std::fs::{Dir, File};
use ignore::gitignore::Gitignore;
use regex::Regex;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Orca's limits for the matches of a search and the size of a file.
pub(super) const MAX_HITS: usize = 2_000;
const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// Orca gives up after 15 seconds. Here the results are there meanwhile, and can be waited for.
pub(super) const TIME_LIMIT: Duration = Duration::from_secs(60);
/// The files not searched that are listed by name.
const MAX_LEFT: usize = 200;
/// How much is kept of a line, in bytes.
const CONTEXT: usize = 500;
/// Where Git looks for a zero byte, which text has none of. A log can have one further on.
const HEAD: usize = 8_000;
/// How much of a file is searched before the search looks whether it is still wanted.
const BLOCK: usize = 256 * 1024;

/// A match, several of them for a line that has several, as in Orca.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hit {
    pub path: PathBuf,
    /// Counted from one.
    pub line: usize,
    /// The bytes of the line before the match, and those of the match.
    pub column: usize,
    pub len: usize,
    /// The line, or the part of it around the match, and whether something before that is left out.
    pub text: String,
    pub cut: bool,
    /// Where in `text` the match is.
    pub found: Range<usize>,
}

impl Hit {
    pub(super) fn of(path: &Path, line: usize, text: &str, found: Range<usize>) -> Self {
        let lead = (text.len() - text.trim_start().len()).min(found.start);
        let room = CONTEXT.saturating_sub(found.len()) / 2;
        let from = text.floor_char_boundary(found.start.saturating_sub(room));
        let from = from.max(lead);
        let end = text.trim_end().len().max(found.end);
        let to = text.floor_char_boundary(end.min(from + CONTEXT));
        Self {
            path: path.to_owned(),
            line,
            column: found.start,
            len: found.len(),
            text: text[from..to].to_owned(),
            cut: from > lead,
            found: found.start - from..found.end.min(to) - from,
        }
    }

    /// Where the match is in the file as the editor has it now: in its place, or where its line
    /// went. If that is gone, the same words close by, and at last the line it was in.
    pub(crate) fn place(&self, now: &str) -> Range<usize> {
        let line = line_start(now, self.line);
        let expected = line + self.column;
        let nearest = |wanted: &str, expected: usize| {
            let there = now.get(expected..);
            if there.is_some_and(|text| text.starts_with(wanted)) {
                return Some(expected);
            }
            let found = now.match_indices(wanted).map(|(at, _)| at);
            found.min_by_key(|at| at.abs_diff(expected))
        };
        let words = &self.text[self.found.clone()];
        let context = nearest(&self.text, expected.saturating_sub(self.found.start));
        let Some(at) = context.map(|at| at + self.found.start).or_else(|| {
            nearest(words, expected).filter(|at| !words.is_empty() && at.abs_diff(expected) < 4096)
        }) else {
            return line..line;
        };
        // Only the beginning of a very long match was kept.
        let whole = at..at + self.len;
        match now.get(whole.clone()) {
            Some(text) if !text.contains('\n') => whole,
            _ => at..at + words.len(),
        }
    }
}

/// What a search stopped at before it was through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Cut {
    Matches,
    Time,
}

/// Why a file was not searched, or not all of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Why {
    Large,
    Encoding,
    Unreadable,
}

impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Why::Large => "over 5 MiB",
            Why::Encoding => "unknown encoding",
            Why::Unreadable => "not readable",
        }
    }
}

/// How a search came to its end.
#[derive(Debug, Default, PartialEq)]
pub(super) struct End {
    pub cut: Option<Cut>,
    /// The first files that were not searched, by path, and how many there are.
    pub left: Vec<(PathBuf, Why)>,
    pub left_out: usize,
}

/// What the threads found, put in the order of the walk.
struct Board<F> {
    /// The matches of files read before one that comes ahead of them.
    early: BTreeMap<usize, Vec<Hit>>,
    next: usize,
    /// All matches so far, and how many of them were handed over.
    total: usize,
    sent: usize,
    send: F,
    end: End,
}

impl<F: FnMut(Vec<Hit>)> Board<F> {
    fn take(&mut self, index: usize, path: PathBuf, hits: Vec<Hit>, left: Option<Why>) {
        if let Some(why) = left {
            self.end.left_out += 1;
            if self.end.left.len() < MAX_LEFT {
                self.end.left.push((path, why));
            }
        }
        self.total += hits.len();
        self.early.insert(index, hits);
        while let Some(mut hits) = self.early.remove(&self.next) {
            self.next += 1;
            hits.truncate(MAX_HITS - self.sent);
            self.sent += hits.len();
            if !hits.is_empty() {
                (self.send)(hits);
            }
        }
    }
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Hands every match under `root` of `query` as `options` say to `send`, file by file, until
/// `limit` is over or `cancelled` is set. Binary files have no text and are left out.
pub(super) fn scan(
    root: &Path,
    query: &str,
    options: &Options,
    limit: Duration,
    cancelled: &AtomicBool,
    send: impl FnMut(Vec<Hit>) + Send,
) -> io::Result<End> {
    let pattern = options.pattern(query).map_err(io::Error::other)?;
    // `!` among the files to include leaves some out, as in Orca.
    let (left_out, include): (Vec<_>, Vec<_>) = patterns(&options.include)
        .into_iter()
        .partition(|glob| glob.starts_with('!'));
    let mut exclude = patterns(&options.exclude);
    exclude.extend(left_out.iter().map(|glob| glob[1..].to_owned()));
    let (include, exclude) = (globs(&include)?, globs(&exclude)?);
    let named =
        |globs: &Gitignore, path: &Path| globs.matched_path_or_any_parents(path, false).is_ignore();
    let excluded = |path: &Path| exclude.as_ref().is_some_and(|globs| named(globs, path));
    let wanted =
        |path: &Path| include.as_ref().is_none_or(|globs| named(globs, path)) && !excluded(path);
    let folder = crate::explorer::open_root(root)?;
    let until = Instant::now() + limit;
    let late = AtomicBool::new(false);
    let files = Mutex::new(entries(root).enumerate());
    let board = Mutex::new(Board {
        early: BTreeMap::new(),
        next: 0,
        total: 0,
        sent: 0,
        send,
        end: End::default(),
    });
    let work = || {
        let (mut bytes, mut near) = (vec![], None);
        loop {
            // The matches of the files handed out so far come before those of any other.
            if cancelled.load(Ordering::Relaxed) || lock(&board).total > MAX_HITS {
                return;
            }
            let (index, entry) = {
                let mut files = lock(&files);
                let Some(next) = files.next() else {
                    return;
                };
                // Under the lock: no file after one that was given up is searched.
                if Instant::now() > until {
                    late.store(true, Ordering::Relaxed);
                    return;
                }
                next
            };
            let (path, hits, left) = match entry {
                Ok(path) if !wanted(&path) => (path, vec![], None),
                Ok(path) => {
                    let (hits, left) = match text(&folder, &mut near, &path, &mut bytes) {
                        // What it cannot say is no Latin letter, so only others can be missed.
                        Ok(Some((text, odd))) => (
                            search(&pattern, &path, &text, cancelled),
                            (odd && !query.is_ascii()).then_some(Why::Encoding),
                        ),
                        Ok(None) => (vec![], None),
                        Err(why) => (vec![], Some(why)),
                    };
                    (path, hits, left)
                }
                // Nobody misses what is in a folder that was left out by its name.
                Err(folder) if excluded(&folder.join("_")) => (folder, vec![], None),
                Err(folder) => (folder, vec![], Some(Why::Unreadable)),
            };
            lock(&board).take(index, path, hits, left);
        }
    };
    // Half the processors, and four at most, leave the machine to whatever else goes on.
    let threads = std::thread::available_parallelism().map_or(1, |all| all.get() / 2);
    std::thread::scope(|scope| {
        for _ in 0..threads.clamp(1, 4) {
            scope.spawn(work);
        }
    });
    let board = board.into_inner().unwrap_or_else(PoisonError::into_inner);
    let mut end = board.end;
    end.left.sort_by(|(a, _), (b, _)| a.cmp(b));
    end.cut = if board.total > MAX_HITS {
        Some(Cut::Matches)
    } else {
        late.into_inner().then_some(Cut::Time)
    };
    Ok(end)
}

/// A file under `root`. The folder it is in stays open in `near` for the next one: going down
/// from the root for every file takes longer than reading it.
fn open(root: &Dir, near: &mut Option<(PathBuf, Dir)>, path: &Path) -> io::Result<File> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    if near.as_ref().is_none_or(|(at, _)| at != parent) {
        let folder = if parent.as_os_str().is_empty() {
            root.try_clone()?
        } else {
            root.open_dir(parent)?
        };
        *near = Some((parent.to_owned(), folder));
    }
    let (_, folder) = near.as_ref().expect("opened above");
    let file = regular_file(folder, Path::new(name), false);
    // There cap-std lets nobody delete a folder while it is open.
    if cfg!(windows) {
        *near = None;
    }
    file
}

/// The text of a file, read to `bytes`, and whether some of it could not be made out. A binary
/// file has none, and one that went meanwhile is not missed.
fn text<'a>(
    root: &Dir,
    near: &mut Option<(PathBuf, Dir)>,
    path: &Path,
    bytes: &'a mut Vec<u8>,
) -> Result<Option<(Cow<'a, str>, bool)>, Why> {
    let file = match open(root, near, path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Why::Unreadable),
    };
    let unreadable = |_| Why::Unreadable;
    let large = file.metadata().map_err(unreadable)?.len() > MAX_FILE_BYTES;
    bytes.clear();
    // The beginning of a large file tells a film from a log.
    let limit = if large {
        HEAD as u64
    } else {
        MAX_FILE_BYTES + 1
    };
    file.take(limit).read_to_end(bytes).map_err(unreadable)?;
    let large = large || bytes.len() as u64 > MAX_FILE_BYTES;
    match decode(bytes) {
        Ok(None) => Ok(None),
        _ if large => Err(Why::Large),
        read => read,
    }
}

/// Text as the editor reads it, or as its **Open anyway** does.
fn decode(bytes: &[u8]) -> Result<Option<(Cow<'_, str>, bool)>, Why> {
    if [&b"\xff\xfe"[..], b"\xfe\xff", b"\0\0\xfe\xff"]
        .iter()
        .any(|mark| bytes.starts_with(mark))
    {
        let text = Document::decode_original(bytes).map_err(|_| Why::Encoding)?;
        return Ok(Some((text.into(), false)));
    }
    if bytes[..bytes.len().min(HEAD)].contains(&0) {
        return if unmarked_utf16(bytes) {
            Err(Why::Encoding)
        } else {
            Ok(None)
        };
    }
    let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes));
    let odd = matches!(text, Cow::Owned(_));
    Ok(Some((text, odd)))
}

/// UTF-16 without the mark the editor knows it by: nothing but text, some of it ASCII.
fn unmarked_utf16(bytes: &[u8]) -> bool {
    let units = bytes[..bytes.len().min(1024)].chunks_exact(2);
    [u16::from_le_bytes as fn([u8; 2]) -> u16, u16::from_be_bytes]
        .into_iter()
        .any(|unit| {
            let all = units.clone().map(|pair| unit([pair[0], pair[1]]));
            let ascii = all.clone().filter(|unit| *unit < 0x80).count();
            ascii * 8 >= units.len()
                && char::decode_utf16(all)
                    .all(|c| c.is_ok_and(|c| !c.is_control() || c.is_ascii_whitespace()))
        })
}

/// The matches in a text, line by line, and never many more than are listed.
fn search(pattern: &Regex, path: &Path, text: &str, cancelled: &AtomicBool) -> Vec<Hit> {
    let (mut hits, mut line, mut rest) = (vec![], 1, text);
    // These can match at the end of a line taken alone, and not in a block of them.
    let source = pattern.as_str();
    let alone = source.contains(r"\A")
        || source.contains(r"\z")
        || source.contains("(?") && source.contains('-');
    while !rest.is_empty() && !cancelled.load(Ordering::Relaxed) {
        let after = rest.as_bytes().get(BLOCK..).unwrap_or_default();
        let end = after.iter().position(|byte| *byte == b'\n');
        let end = end.map_or(rest.len(), |at| BLOCK + at + 1);
        let (block, next) = rest.split_at(end);
        // Most have no match, and the lines of those need no look each.
        if alone || pattern.is_match(block) {
            for (index, row) in block.lines().enumerate() {
                let before = hits.len();
                let mut place = None;
                for found in pattern.find_iter(row) {
                    if found.is_empty() {
                        place.get_or_insert(found.range());
                    } else if hits.len() <= MAX_HITS {
                        hits.push(Hit::of(path, line + index, row, found.range()));
                    } else {
                        return hits;
                    }
                }
                // A pattern can stand for a place alone, as `^$` for an empty line.
                if let Some(place) = place.filter(|_| hits.len() == before) {
                    hits.push(Hit::of(path, line + index, row, place));
                }
                if hits.len() > MAX_HITS {
                    return hits;
                }
            }
        }
        // Most files are one block, and nobody asks for the number of their last line.
        if !next.is_empty() {
            line += block.bytes().filter(|byte| *byte == b'\n').count();
        }
        rest = next;
    }
    hits
}

#[cfg(test)]
mod tests;
