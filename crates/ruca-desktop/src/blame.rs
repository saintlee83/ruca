//! Who last changed the line the editor's cursor is on, for the status bar.

use crate::job::Job;
use eframe::egui;
use ruca_workspace::index::{GitInspect, inspect_git};
use std::path::{Path, PathBuf};

/// A workspace, a file in it and a line counted from one.
type Line = (PathBuf, PathBuf, u32);

#[derive(Default)]
pub struct Blame {
    /// The line the answer or the read in flight is for.
    asked: Option<Line>,
    job: Option<Job<String>>,
    pub answer: Option<String>,
}

/// Reads one line of `git blame -l --date=iso-strict`: the commit, the author and the day.
fn parse(line: &str) -> Option<String> {
    let (commit, rest) = line.split_once(" (")?;
    let commit = commit.trim_start_matches('^').get(..8)?;
    // The author may hold spaces; the date and the line number after it do not. Git pads
    // each field to a column, so more than one space can come between them.
    let inside = rest.split_once(") ").map_or(rest, |(inside, _)| inside);
    let (before, _) = inside.trim_end().rsplit_once(' ')?;
    let (author, date) = before.trim_end().rsplit_once(' ')?;
    if commit.bytes().all(|byte| byte == b'0') {
        return Some("Not committed yet".into());
    }
    Some(format!("{}, {} · {commit}", author.trim(), date.get(..10)?))
}

impl Blame {
    /// Reads the blame of `line` when it is not the one already read. One read runs at a
    /// time, so a cursor that moves fast only asks for where it rests.
    pub fn follow(&mut self, ctx: &egui::Context, line: Option<Line>) {
        if let Some(result) = self.job.as_ref().and_then(|job| job.poll()) {
            self.job = None;
            // A file Git does not know, or a line past its end, simply has no blame.
            self.answer = result.ok();
        }
        if self.job.is_some() || self.asked == line {
            return;
        }
        self.asked.clone_from(&line);
        self.answer = None;
        if let Some((workspace, path, line)) = line {
            self.job = Some(Job::start(ctx, move || {
                let view = GitInspect::Blame {
                    path: &path,
                    lines: Some((line, line)),
                };
                let out = inspect_git(Path::new(&workspace), view)?;
                parse(out.text.lines().next().unwrap_or_default())
                    .ok_or_else(|| std::io::Error::other("no blame"))
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn a_blame_line_names_its_author_day_and_commit() {
        let id = "a".repeat(40);
        let line = format!("{id} (Ada Lovelace 2026-01-31T10:00:00+09:00 12) let x = (1) ;");
        assert_eq!(parse(&line).unwrap(), "Ada Lovelace, 2026-01-31 · aaaaaaaa");
        // A root commit is marked, and a renamed file is named before the author.
        let line = format!("^{id} old/name.rs (Ada 2026-01-31T10:00:00+09:00 1)");
        assert_eq!(parse(&line).unwrap(), "Ada, 2026-01-31 · aaaaaaaa");
        // A date in UTC ends in "Z" and is padded to the width of one with an offset.
        let line = format!("{id} (Ada   2026-01-31T01:00:00Z       7) x");
        assert_eq!(parse(&line).unwrap(), "Ada, 2026-01-31 · aaaaaaaa");
        let line = format!(
            "{} (Not Committed Yet 2026-01-31T10:00:00+09:00 3) x",
            "0".repeat(40)
        );
        assert_eq!(parse(&line).unwrap(), "Not committed yet");
        assert_eq!(parse(""), None);
    }
}
