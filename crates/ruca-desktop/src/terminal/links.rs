//! Resolve printed source references against the open workspace. Match text
//! in UTF-8, then map the original displayed span back onto the VT grid.
use super::{Link, cells::Line};
use cap_std::fs::Dir;
use regex::Regex;
use std::{
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

mod given;
pub(super) use given::{given, target, told};

#[derive(Clone, Copy)]
pub(crate) struct Workspace<'a> {
    pub path: &'a Path,
    pub root: &'a Dir,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Source {
    pub path: PathBuf,
    pub position: Option<Position>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Position {
    line: usize,
    column: usize,
}

impl Position {
    pub(crate) fn from_one_based(line: usize, column: Option<usize>) -> Option<Self> {
        (line > 0).then_some(Self {
            line,
            column: column.unwrap_or(1).max(1),
        })
    }

    /// Diagnostics use one-based columns. Keep an out-of-bounds column on
    /// the requested line, including a final empty line.
    pub fn byte(self, text: &str) -> usize {
        let start = crate::find::line_start(text, self.line.max(1));
        let line = text[start..].split('\n').next().unwrap_or_default();
        start
            + line
                .char_indices()
                .nth(self.column.saturating_sub(1))
                .map_or(line.len(), |(i, _)| i)
    }
}

impl Source {
    pub fn available(&self, root: &Dir) -> bool {
        // Use the same directory capability as the editor. Reject symlink
        // aliases and check again when navigation is actually committed.
        root.symlink_metadata(&self.path).is_ok_and(|m| m.is_file())
            && root.canonicalize(&self.path).is_ok_and(|p| p == self.path)
    }
}

impl Workspace<'_> {
    pub(crate) fn source(
        self,
        cwd: &Path,
        name: &str,
        position: Option<Position>,
    ) -> Option<Source> {
        if name.is_empty() || name.contains("://") || name.chars().any(char::is_control) {
            return None;
        }
        let printed = Path::new(name);
        let relative = if printed.is_absolute() {
            printed.strip_prefix(self.path).ok()?.to_owned()
        } else {
            cwd.strip_prefix(self.path).ok()?.join(printed)
        };
        let mut path = PathBuf::new();
        for component in relative.components() {
            match component {
                Component::Normal(part) => {
                    if part.eq_ignore_ascii_case(".git") {
                        return None;
                    }
                    #[cfg(windows)]
                    if part.to_string_lossy().contains(':')
                        || part.to_string_lossy().ends_with(['.', ' '])
                    {
                        return None;
                    }
                    path.push(part);
                }
                Component::CurDir => {}
                Component::ParentDir if path.pop() => {}
                _ => return None,
            }
        }
        // Do not turn an unresolved path containing ".." into an
        // unrelated file by dropping non-existent or linked components.
        if relative != path && self.root.canonicalize(&relative).ok()? != path {
            return None;
        }
        let source = Source { path, position };
        source.available(self.root).then_some(source)
    }
}

fn positive(text: &str) -> Option<usize> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|n| *n > 0)
}

/// Read the path field in a Git rename/copy summary or stat, anchored by its
/// percentage or count. Git can print spaces, literal braces and pipes here.
fn rename(line: &str) -> Option<(Range<usize>, String)> {
    if !line.contains(" => ") {
        return None;
    }
    let line = line.trim_end();
    let (start, field) = if let Some(prefix) = [" rename ", " copy "]
        .into_iter()
        .find(|prefix| line.starts_with(prefix))
    {
        let (field, percent) = line[prefix.len()..].strip_suffix("%)")?.rsplit_once(" (")?;
        if percent.parse::<u8>().ok()? > 100 {
            return None;
        }
        (prefix.len(), field)
    } else {
        let (field, stats) = line.strip_prefix(' ')?.rsplit_once(" | ")?;
        let stats = stats.trim_start();
        let (count, bars) = stats.split_once(' ').unwrap_or((stats, ""));
        if stats != "Bin"
            && !stats.starts_with("Bin ")
            && (count.parse::<u64>().is_err() || !bars.bytes().all(|b| matches!(b, b'+' | b'-')))
        {
            return None;
        }
        (1, field.trim_end())
    };
    let arrow = field.find(" => ")?;
    let open = field[..arrow]
        .rmatch_indices('{')
        .map(|(i, _)| i)
        .find(|i| *i == 0 || field[..*i].ends_with('/'))?;
    let close = field[arrow + 4..]
        .match_indices('}')
        .map(|(i, _)| arrow + 4 + i)
        .find(|i| *i + 1 == field.len() || field[*i + 1..].starts_with('/'))?;
    let prefix = &field[..open];
    if prefix.starts_with(".../") {
        return None;
    }
    let mut target = format!(
        "{prefix}{}{}",
        &field[arrow + 4..close],
        &field[close + 1..]
    );
    if open == 0 && close == arrow + 4 && target.starts_with('/') {
        target.remove(0);
    }
    if target.ends_with('/') || Path::new(&target).is_absolute() {
        return None;
    }
    Some((start..start + field.len(), target))
}

/// grep -n emits path:LINE:match and path-LINE-context. Try a bounded set
/// of candidates, longest first, since a file can itself contain "-12-".
fn grep(line: &str) -> impl Iterator<Item = (usize, usize, Position)> + '_ {
    let mut choices = Vec::new();
    for (split, marker) in line.match_indices(['-', ':']).take(32) {
        let rest = &line[split + 1..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let Some(line_number) = positive(&rest[..digits]) else {
            continue;
        };
        if !rest[digits..].starts_with(marker) {
            continue;
        }
        if marker == "-" {
            let Some((prefix, ext)) = line[..split].rsplit_once('.') else {
                continue;
            };
            if prefix.is_empty()
                || ext.contains(['/', '\\'])
                || !ext.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '+'))
            {
                continue;
            }
        }
        let mut end = split + 1 + digits;
        let mut column = 1;
        if marker == ":" {
            let after = &line[end + 1..];
            let n = after.bytes().take_while(u8::is_ascii_digit).count();
            if let Some(value) = positive(&after[..n])
                && (n == after.len() || after[n..].starts_with([':', ' ', '\t']))
            {
                column = value;
                end += 1 + n;
            }
        }
        choices.push((
            split,
            end,
            Position {
                line: line_number,
                column,
            },
        ));
        if choices.len() == 4 {
            break;
        }
    }
    choices.into_iter().rev()
}

pub(crate) fn diagnostic(word: &str) -> Option<(&str, Position)> {
    let (head, tail) = word.rsplit_once(':')?;
    let number = positive(tail)?;
    if let Some((file, earlier)) = head.rsplit_once(':')
        && !earlier.is_empty()
        && earlier.bytes().all(|b| b.is_ascii_digit())
    {
        return Some((
            file,
            Position {
                line: positive(earlier)?,
                column: number,
            },
        ));
    }
    Some((
        head,
        Position {
            line: number,
            column: 1,
        },
    ))
}

/// Stack traces wrap a path in parentheses, but a spaced path can itself
/// contain a parenthesized folder. Only a separator after ')' distinguishes
/// such a folder from the closing wrapper or a suffix like " (deleted)".
fn spaced_frames(text: &str, clicked: usize, exists: impl Fn(&str) -> bool) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    if !text.contains(' ') || !(text.contains(")/") || text.contains(")\\")) {
        return spans;
    }
    static WORD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?:[^\s()\[\]{}'",;<>|`]|\([^()\s]*\)[\\/])+"#).unwrap());
    static ROOTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:~|\.{1,2}|[A-Za-z]:)?[\\/]").unwrap());
    static FILENAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\.[\p{L}\p{N}][\p{L}\p{N}\p{M}_+-]*(?::[0-9]+){0,2}[.:!?]*$").unwrap()
    });

    // Grow at most ten words. A dot can be part of a spaced directory or
    // filename, so only a location, punctuation or a new link ends a frame.
    let words: Vec<_> = WORD.find_iter(text).collect();
    for (i, first) in words.iter().enumerate() {
        if first.start() > clicked {
            break;
        }
        let base = first.as_str();
        let explicit = base.contains(['/', '\\']);
        if base.contains("://") || base.contains('(') || diagnostic(base).is_some() {
            continue;
        }
        let before = spans.len();
        let mut end = first.end();
        let mut folder = false;
        let mut filename = false;
        for next in words[i + 1..].iter().take(10) {
            let word = next.as_str();
            let gap = &text[end..next.start()];
            if gap.is_empty()
                || !gap.bytes().all(|b| b == b' ')
                || ROOTED.is_match(word)
                || word.contains("://")
            {
                break;
            }
            // Two adjacent paths are separate only if the first is real.
            // A dotted prefix outside the workspace is still authoritative.
            if word.contains(['/', '\\'])
                && (filename
                    || (!folder && !word.contains('(') && FILENAME.is_match(base) && exists(base)))
            {
                break;
            }
            end = next.end();
            folder |= word.contains('(');
            let trimmed = word.trim_end_matches(['.', ':']);
            let location = diagnostic(trimmed).is_some();
            if folder && !trimmed.ends_with(['/', '\\']) {
                let word_span = next.start()..next.start() + trimmed.len();
                // After a complete leaf (even a missing Makefile), a new
                // slash-qualified word can be a separate link. Keep the
                // longer reading first for real folders like "My Documents".
                if spans.len() > before
                    && word_span.contains(&clicked)
                    && trimmed.contains(['/', '\\'])
                    && !trimmed.contains('(')
                {
                    spans.push(word_span.clone());
                }
                spans.push(first.start()..word_span.end);
                filename |= FILENAME.is_match(trimmed);
            }
            if location || trimmed != word {
                break;
            }
        }
        // Keep shorter readings of the same start, even before the pointer.
        // A real file there can leave a standalone link after it.
        if !spans[before..].iter().any(|span| span.contains(&clicked)) {
            spans.truncate(before);
        } else if exists(base) {
            // An existing independent file can precede a second path.
            spans.push(first.range());
        } else if explicit {
            // Never try an explicit directory again with its prefix removed.
            break;
        }
    }
    // The prefix before the next space can itself name a real file.
    spans.sort_by_key(|span| std::cmp::Reverse((span.contains(&clicked), span.len())));
    spans
}

fn resolve(word: &str, workspace: Workspace<'_>, cwd: &Path) -> Option<Source> {
    if let Some((file, at)) = diagnostic(word)
        && let Some(source) = workspace.source(cwd, file, Some(at))
    {
        return Some(source);
    }
    workspace.source(cwd, word, None)
}

pub(super) fn at(
    line: &Line,
    column: usize,
    workspace: Option<Workspace<'_>>,
    cwd: &Path,
    command: bool,
) -> Option<(Range<usize>, Link)> {
    let files = workspace.filter(|_| command);
    let text = line.text();
    if let Some((bytes, path)) = rename(text) {
        let columns = line.columns(bytes);
        if columns.contains(&column) {
            let workspace = files?;
            let target = workspace.source(workspace.path, &path, None)?;
            return Some((columns, Link::File(target)));
        }
    }
    let ordinary = line.link_word(column);
    if let Some((columns, word)) = &ordinary
        && (word.starts_with("http://") || word.starts_with("https://"))
    {
        return Some((columns.clone(), Link::Url((*word).to_owned())));
    }
    let workspace = files?;
    let clicked = line.byte_at(column)?;
    let grep_field = || {
        grep(text).find_map(|(split, end, at)| {
            workspace
                .source(cwd, &text[..split], Some(at))
                .map(|source| (0..end, source))
        })
    };
    // An unresolved frame must not fall back to an unrelated "copy" or
    // "file.rs" in the pane's cwd. A verified shorter path ends before
    // the pointer only when a separate link follows it.
    let frames = spaced_frames(text, clicked, |base| {
        workspace.source(cwd, base, None).is_some()
    });
    if let Some(first) = frames.first() {
        let whole = frames.iter().find_map(|span| {
            resolve(&text[span.clone()], workspace, cwd).map(|source| (span.clone(), source))
        });
        // Only a frame starting at column zero can itself be grep output.
        let context = (first.start == 0).then(grep_field).flatten();
        let (span, source) = context
            .into_iter()
            .chain(whole)
            .max_by_key(|(span, _)| (span.contains(&clicked), span.len()))?;
        if span.contains(&clicked) {
            return Some((line.columns(span), Link::File(source)));
        }
    }
    // A literal filename, including Go's !capital escapes or -12-, wins
    // over alternate readings of the same word.
    if let Some((columns, word)) = &ordinary
        && let Some(source) = resolve(word, workspace, cwd)
    {
        return Some((columns.clone(), Link::File(source)));
    }
    if let Some((span, source)) = grep_field()
        && span.contains(&clicked)
    {
        return Some((line.columns(span), Link::File(source)));
    }
    let (columns, word) = ordinary?;
    // A loader chain can link its individual path segments if the
    // whole word was not a file.
    if word.contains('!') {
        let mut start = line.byte_at(columns.start)?;
        for piece in word.split('!') {
            let end = start + piece.len();
            let range = line.columns(start..end);
            if range.contains(&column) && piece.contains(['/', '\\']) {
                return resolve(piece, workspace, cwd).map(|source| (range, Link::File(source)));
            }
            start = end + 1;
        }
    }
    None
}

#[cfg(test)]
mod tests;
