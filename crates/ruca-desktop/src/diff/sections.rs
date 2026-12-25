//! File sections and their local review state. Header offsets are transient:
//! another file added above a reviewed file changes every following offset.
use super::{DiffView, Line};
use std::collections::{BTreeSet, HashMap};

pub(super) type File = (usize, String, u32, u32);

// Git quotes even with core.quotePath=false when the name contains a
// tab, quotation mark or backslash. Decode one escape at a time so a real
// backslash followed by the letter t stays distinct from an actual tab.
fn unescape(value: &str) -> Option<String> {
    let mut chars = value.chars();
    let mut decoded = String::new();
    while let Some(ch) = chars.next() {
        decoded.push(if ch == '\\' {
            match chars.next()? {
                '\\' => '\\',
                '"' => '"',
                't' => '\t',
                _ => return None,
            }
        } else {
            ch
        });
    }
    Some(decoded)
}

fn destination(header: &str) -> String {
    if let Some((_, path)) = header.rsplit_once(r#" "b/"#)
        && let Some(decoded) = path.strip_suffix('"').and_then(unescape)
    {
        return decoded;
    }
    // The literal path itself can contain " b/". Prefer a split whose old
    // and new names agree. Rename metadata below supplies the new name.
    if let Some(names) = header.strip_prefix("a/") {
        for (at, _) in names.match_indices(" b/") {
            let new = &names[at + 3..];
            if &names[..at] == new {
                return new.to_owned();
            }
        }
    }
    header
        .rsplit_once(" b/")
        .map_or(header, |(_, path)| path)
        .to_owned()
}

/// A path as Git prints it alone on a header line, quoted or not.
fn printed(path: &str) -> String {
    let path = path.trim_end_matches('\t');
    path.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .and_then(unescape)
        .unwrap_or_else(|| path.to_owned())
}

/// Keep full IDs in the comparison text, but display the usual short IDs
/// so Git bookkeeping does not force horizontal scrolling on both sides.
pub(super) fn index_label(line: &str) -> Option<String> {
    let (old, rest) = line.strip_prefix("index ")?.split_once("..")?;
    if !matches!(old.len(), 40 | 64) || !old.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let (new, suffix) = rest.split_at_checked(old.len())?;
    if !new.bytes().all(|b| b.is_ascii_hexdigit())
        || (!suffix.is_empty() && !suffix.starts_with(char::is_whitespace))
    {
        return None;
    }
    Some(format!("index {}..{}{suffix}", &old[..7], &new[..7]))
}

/// Index each file once and count only hunk payload. A type change is a
/// deletion followed by creation of the same name in a second Git section.
pub(super) fn files_of(text: &str, lines: &[Line]) -> Vec<File> {
    let mut files = Vec::new();
    let mut previous = "";
    let mut deleted = false;
    let mut entries = text.lines().zip(lines).enumerate().peekable();
    while let Some((at, (line, kind))) = entries.next() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let created = entries
                .peek()
                .is_some_and(|(_, (line, _))| line.starts_with("new file mode "));
            if !(rest == previous && deleted && created) {
                files.push((at, destination(rest), 0, 0));
            }
            previous = rest;
            deleted = entries
                .peek()
                .is_some_and(|(_, (line, _))| line.starts_with("deleted file mode "));
        } else if let Some(path) = line
            .strip_prefix("diff --cc ")
            .or_else(|| line.strip_prefix("diff --combined "))
        {
            // A file with conflicts.
            files.push((at, printed(path), 0, 0));
            previous = "";
        } else if let Some(file) = files.last_mut() {
            match kind {
                Line::Added => file.2 += 1,
                Line::Removed => file.3 += 1,
                Line::Meta => {
                    if let Some(path) = line
                        .strip_prefix("rename to ")
                        .or_else(|| line.strip_prefix("copy to "))
                        .or_else(|| line.strip_prefix("+++ b/"))
                    {
                        file.1 = printed(path);
                    }
                }
                _ => {}
            }
        }
    }
    files
}

impl DiffView {
    /// Include the Git headers, status, old and new blob IDs, modes and
    /// complete patch. A truncated last section cannot prove equivalence.
    fn complete_sections(&self, truncated: bool) -> Vec<(usize, &str)> {
        let mut sections = Vec::with_capacity(self.files.len());
        let mut headers = self.files.iter().peekable();
        let mut previous = None;
        let mut offset = 0;
        for (at, line) in self.text.split_inclusive('\n').enumerate() {
            if headers.peek().is_some_and(|file| file.0 == at) {
                if let Some((start, byte)) = previous {
                    sections.push((start, &self.text[byte..offset]));
                }
                previous = Some((at, offset));
                headers.next();
            }
            offset += line.len();
        }
        if !truncated && let Some((start, byte)) = previous {
            sections.push((start, &self.text[byte..]));
        }
        sections
    }

    pub(crate) fn noting(&self) -> bool {
        self.comments.noting()
    }

    #[cfg(test)]
    pub(crate) fn noting_on(note: super::Note) -> Self {
        let mut view = Self::new(String::new());
        view.comments.begin(note);
        view
    }

    /// The note being written, as far as it is.
    pub(crate) fn unfinished(&self) -> Option<super::Note> {
        self.comments.unfinished()
    }

    /// Goes on with a note that has text, begun on another patch.
    pub(crate) fn carry_note(&mut self, old: &Self) {
        (self.comments).carry(&old.comments, &self.text, &self.lines, &self.files);
    }

    /// A note being written stays while its own file's section is the same: its line numbers
    /// then still name the same lines. Once it has text it always stays.
    fn restore_draft(&mut self, old: &Self, was_truncated: bool, truncated: bool) {
        self.carry_note(old);
        let Some(span) = old.comments.noted() else {
            return;
        };
        let sections = old.complete_sections(was_truncated);
        let Some((from, section)) = sections.into_iter().find(|(from, text)| {
            (*from..from + text.lines().count()).contains(&span) && !text.contains('\u{fffd}')
        }) else {
            return;
        };
        let mut same = self.complete_sections(truncated);
        same.retain(|(_, text)| *text == section);
        if let [(to, _)] = same[..] {
            self.comments.resume(&old.comments, from, to);
        }
    }

    /// The caller has verified the worktree, scope and comparison endpoints.
    /// Restore manual folding independently of Viewed, so a reviewed file
    /// deliberately opened for another look stays open on refresh.
    pub(crate) fn restore_sections(&mut self, old: &Self, was_truncated: bool, truncated: bool) {
        self.initialized = old.initialized;
        self.refreshes = old.refreshes + 1;
        self.restore_draft(old, was_truncated, truncated);
        self.tree.closed.clone_from(&old.tree.closed);
        if old.folded.is_empty() && old.viewed.is_empty() && old.opened.is_empty() {
            return;
        }
        let mut states = HashMap::new();
        for (header, text) in old.complete_sections(was_truncated) {
            if !text.contains('\u{fffd}') {
                let end = header + text.lines().count();
                // Opened lines move with their file.
                let opened: Vec<_> = (old.opened.iter())
                    .filter(|lines| (header..end).contains(&lines.start))
                    .map(|lines| lines.start - header..lines.end - header)
                    .collect();
                let state = (
                    old.folded.contains(&header),
                    old.viewed.contains(&header),
                    opened,
                );
                states
                    .entry(text)
                    .and_modify(|state| *state = None)
                    .or_insert(Some(state));
            }
        }
        let mut folded = BTreeSet::new();
        let mut viewed = BTreeSet::new();
        let mut shown_again = vec![];
        for (header, section) in self.complete_sections(truncated) {
            if let Some(Some((collapse, mark, opened))) = states.remove(section) {
                let moved =
                    |lines: std::ops::Range<usize>| lines.start + header..lines.end + header;
                shown_again.extend(opened.into_iter().map(moved));
                if collapse {
                    folded.insert(header);
                }
                if mark {
                    viewed.insert(header);
                }
            }
        }
        self.folded = folded;
        self.viewed = viewed;
        self.opened = shown_again;
    }
}
