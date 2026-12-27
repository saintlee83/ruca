//! What an agent's edit changed, taken from the provider's own events and never from the file,
//! which may have changed since.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt::Write as _;

mod opencode;
pub(super) use opencode::{hunks, opencode};

/// The most of an edit's diff that is kept.
const PATCH_LIMIT: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Added,
    #[default]
    Edited,
    Deleted,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    /// As the provider wrote it: absolute, or relative to the conversation's folder.
    pub path: String,
    pub kind: Kind,
    /// The provider said the change was made. An edit that waits, failed or was denied is not.
    #[serde(default)]
    pub landed: bool,
    /// The lines of the whole edit, also when the kept diff is cut.
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub removed: usize,
    /// The hunks of a unified diff, without file headers; empty when the provider named only
    /// the file. A hunk whose place in the file is unknown starts at line 0 on both sides.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub patch: String,
    /// Only the start of the diff was kept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// What Claude's result says about the edit it answers.
#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    Created,
    Changed(String),
    Unsaid,
}

impl Edit {
    pub(super) fn of(path: &str, kind: Kind, patch: String) -> Self {
        let mut edit = Self {
            path: path.to_owned(),
            kind,
            ..Self::default()
        };
        edit.keep(patch);
        edit
    }

    fn keep(&mut self, patch: String) {
        // Without file headers, the first character alone tells a line's kind.
        let count = |sign| patch.lines().filter(|line| line.starts_with(sign)).count();
        (self.added, self.removed) = (count('+'), count('-'));
        (self.patch, self.cut) = (patch, false);
        self.cut_at(PATCH_LIMIT);
    }

    /// Leaves at most `limit` characters of the diff.
    pub(super) fn cut_at(&mut self, limit: usize) {
        if let Some((end, _)) = self.patch.char_indices().nth(limit) {
            self.patch.truncate(end);
            self.patch.push('…');
            self.cut = true;
        }
    }

    pub(super) fn settle(&mut self, outcome: Outcome, failed: bool) {
        self.landed = !failed;
        match outcome {
            _ if failed => self.keep(String::new()),
            Outcome::Created => self.kind = Kind::Added,
            Outcome::Changed(patch) => {
                self.kind = Kind::Edited;
                self.keep(patch);
            }
            // A Write that may have replaced a file: calling all of its lines new could be false.
            Outcome::Unsaid if self.kind == Kind::Added => {
                self.kind = Kind::Edited;
                self.keep(String::new());
            }
            Outcome::Unsaid => {}
        }
    }
}

/// Whether a provider's path can name a file.
pub(super) fn named(path: &str) -> bool {
    !path.is_empty() && path.len() <= 4096
}

/// A whole text as new lines.
fn whole(content: &str) -> String {
    let count = content.lines().count();
    let mut patch = String::new();
    if count > 0 {
        let _ = writeln!(patch, "@@ -0,0 +1,{count} @@");
        push(&mut patch, '+', content.lines());
    }
    patch
}

/// The diff of a change that Codex's app-server tells of. `codex exec` names only the file.
pub(super) fn codex(kind: Kind, change: &Value) -> String {
    let diff = change["diff"].as_str().unwrap_or("");
    match kind {
        // Of a file that is new or gone it gives the content.
        Kind::Added => whole(diff),
        Kind::Deleted => rewritten(diff, ""),
        Kind::Edited => {
            let place = change["moved"].as_str().unwrap_or("");
            let lines = diff.strip_suffix(&format!("\n\nMoved to: {place}"));
            hunks(lines.unwrap_or(diff))
        }
    }
}

/// The edit a tool call of Claude or Gemini asks for. Its result decides whether it was made.
pub(super) fn asked(name: &str, input: &Value) -> Option<Edit> {
    let text = |value: &Value| value.as_str().unwrap_or("").to_owned();
    let replaced = |edit: &Value| snippet(&text(&edit["old_string"]), &text(&edit["new_string"]));
    let (path, kind, patch) = match name {
        "Write" | "write_file" => {
            let patch = whole(input["content"].as_str().unwrap_or(""));
            ("file_path", Kind::Added, patch)
        }
        "Edit" | "replace" => ("file_path", Kind::Edited, replaced(input)),
        "MultiEdit" => {
            let edits = input["edits"].as_array().into_iter().flatten();
            ("file_path", Kind::Edited, edits.map(replaced).collect())
        }
        // Its input has the new cell only, so what it replaced is unknown.
        "NotebookEdit" => ("notebook_path", Kind::Edited, String::new()),
        _ => return None,
    };
    let path = input[path].as_str().filter(|path| named(path))?;
    Some(Edit::of(path, kind, patch))
}

/// Reads the structured result beside a tool result, or the result's words without one.
pub(super) fn outcome(result: &Value, words: &str) -> Outcome {
    if result["type"] == "create" || words.trim_start().starts_with("File created successfully") {
        return Outcome::Created;
    }
    let mut patch = String::new();
    for hunk in result["structuredPatch"].as_array().into_iter().flatten() {
        let number = |key: &str| hunk[key].as_u64().unwrap_or(0);
        let _ = writeln!(
            patch,
            "@@ -{},{} +{},{} @@",
            number("oldStart"),
            number("oldLines"),
            number("newStart"),
            number("newLines")
        );
        for line in hunk["lines"].as_array().into_iter().flatten() {
            patch.push_str(line.as_str().unwrap_or("").trim_end_matches('\r'));
            patch.push('\n');
        }
    }
    if patch.is_empty() {
        Outcome::Unsaid
    } else {
        Outcome::Changed(patch)
    }
}

/// A replaced text as one hunk, the lines both share at its ends as context.
fn snippet(old: &str, new: &str) -> String {
    let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let same = |(a, b): &(&&str, &&str)| a == b;
    let head = old.iter().zip(&new).take_while(same).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev());
    let tail = tail.take_while(same).count();
    let (gone, come) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let mut patch = String::new();
    if !gone.is_empty() || !come.is_empty() {
        let _ = writeln!(patch, "@@ -0,{} +0,{} @@", old.len(), new.len());
        push(&mut patch, ' ', old[..head].iter().copied());
        push(&mut patch, '-', gone.iter().copied());
        push(&mut patch, '+', come.iter().copied());
        push(&mut patch, ' ', old[old.len() - tail..].iter().copied());
    }
    patch
}

/// A file rewritten from one whole text to another, as one hunk from its first to its last
/// changed line.
pub(super) fn rewritten(old: &str, new: &str) -> String {
    // shortcut: unchanged lines between two changes count as changed, use a diff if that misleads
    const AROUND: usize = 3;
    let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev());
    let tail = tail.take_while(|(a, b)| a == b).count();
    let from = head.saturating_sub(AROUND);
    let (gone, come) = (old.len() - tail, new.len() - tail);
    let after = tail.min(AROUND);
    let mut patch = String::new();
    if head < gone || head < come {
        let (before, now) = (gone + after - from, come + after - from);
        let place = |lines: usize| if lines == 0 { from } else { from + 1 };
        let (left, right) = (place(before), place(now));
        let _ = writeln!(patch, "@@ -{left},{before} +{right},{now} @@");
        push(&mut patch, ' ', old[from..head].iter().copied());
        push(&mut patch, '-', old[head..gone].iter().copied());
        push(&mut patch, '+', new[head..come].iter().copied());
        push(&mut patch, ' ', old[gone..gone + after].iter().copied());
    }
    patch
}

fn push<'a>(patch: &mut String, sign: char, lines: impl Iterator<Item = &'a str>) {
    for line in lines {
        patch.push(sign);
        patch.push_str(line);
        patch.push('\n');
    }
}

#[cfg(test)]
mod tests;
