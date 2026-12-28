//! Who last changed the line the editor's cursor is on, as Orca tells it: in the status bar,
//! at the end of the line, and in a card on hover.

use crate::{explorer::sparse, job::Job};
use eframe::egui::{self, RichText, Ui};
use ruca_workspace::index::{GitInspect, inspect_git};
use std::{
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// A workspace, a file in it and a line counted from one.
type Line = (PathBuf, PathBuf, u32);

/// What an answer was read from: the commit checked out, and the time and size of the file.
type Source = (Vec<u8>, Option<(SystemTime, u64)>);

fn source(workspace: &Path, path: &Path) -> io::Result<Source> {
    let (_, head) = sparse::git(workspace, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    let file = std::fs::metadata(workspace.join(path)).ok();
    let file = file.and_then(|file| Some((file.modified().ok()?, file.len())));
    Ok((head, file))
}

#[derive(Default)]
pub struct Blame {
    /// The line the answer or the read in flight is for.
    asked: Option<Line>,
    job: Option<Job<(Source, LineBlame)>>,
    /// The workspace changed since the read began, so the same line may answer differently.
    stale: bool,
    source: Option<Source>,
    pub answer: Option<LineBlame>,
}

/// One line's last change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineBlame {
    pub commit: String,
    pub author: String,
    pub email: String,
    /// When it was written, in seconds since 1970, and the author's zone in minutes east.
    pub time: i64,
    pub zone: i32,
    pub summary: String,
}

/// Reads `git blame --porcelain` for one line.
fn parse(porcelain: &str) -> Option<LineBlame> {
    let mut lines = porcelain.lines();
    let commit = lines.next()?.split(' ').next()?;
    if commit.len() < 8 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut blame = LineBlame {
        commit: commit.to_owned(),
        ..Default::default()
    };
    for line in lines.take_while(|line| !line.starts_with('\t')) {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        match key {
            "author" => blame.author = value.to_owned(),
            "author-mail" => blame.email = value.trim_matches(['<', '>']).to_owned(),
            "author-time" => blame.time = value.parse().ok()?,
            "author-tz" => {
                let sign = if value.starts_with('-') { -1 } else { 1 };
                let digits = value.trim_start_matches(['+', '-']);
                let (hours, minutes) = (digits.get(..2)?, digits.get(2..4)?);
                blame.zone =
                    sign * (hours.parse::<i32>().ok()? * 60 + minutes.parse::<i32>().ok()?);
            }
            "summary" => blame.summary = value.to_owned(),
            _ => {}
        }
    }
    Some(blame)
}

/// Seconds since 1970, now.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Orca's coarse relative time: `just now`, `5 minutes ago`, `3 months ago`.
pub(crate) fn ago(seconds: i64) -> String {
    let unit = |n: i64, name: &str| format!("{n} {name}{} ago", if n == 1 { "" } else { "s" });
    const DAY: i64 = 86_400;
    match seconds.max(0) {
        s if s < 60 => "just now".to_owned(),
        s if s < 3_600 => unit(s / 60, "minute"),
        s if s < DAY => unit(s / 3_600, "hour"),
        s if s < 30 * DAY => unit(s / DAY, "day"),
        s if s < 365 * DAY => unit(s / (30 * DAY), "month"),
        s => unit(s / (365 * DAY), "year"),
    }
}

/// The year, month and day of a day counted from 1970-01-01 (Hinnant's civil_from_days).
fn civil(days: i64) -> (i64, usize, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month as usize, day)
}

impl LineBlame {
    pub fn uncommitted(&self) -> bool {
        self.commit.bytes().all(|b| b == b'0')
    }

    /// `Ada Lovelace, 3 months ago`, shared by the line's annotation and the status bar.
    pub fn line(&self, now: i64) -> String {
        if self.uncommitted() {
            "Uncommitted changes".to_owned()
        } else {
            format!("{}, {}", self.author, ago(now - self.time))
        }
    }

    /// When it was written, in the author's zone: `Jan 31, 2026, 10:00`.
    fn date(&self) -> String {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let at = self.time + i64::from(self.zone) * 60;
        let (year, month, day) = civil(at.div_euclid(86_400));
        let minutes = at.rem_euclid(86_400) / 60;
        format!(
            "{} {day}, {year}, {:02}:{:02}",
            MONTHS[month - 1],
            minutes / 60,
            minutes % 60
        )
    }
}

/// Orca's blame hover card: the author and mail, the date and the commit, and its summary.
pub fn card(ui: &mut Ui, blame: &LineBlame) {
    if blame.uncommitted() {
        ui.label("Uncommitted changes");
        return;
    }
    let heading = if blame.email.is_empty() {
        blame.author.clone()
    } else {
        format!("{} <{}>", blame.author, blame.email)
    };
    ui.label(RichText::new(heading).strong());
    ui.horizontal(|ui| {
        ui.label(format!("{} ·", blame.date()));
        ui.label(RichText::new(blame.commit.get(..8).unwrap_or_default()).monospace());
    });
    if !blame.summary.is_empty() {
        ui.label(&blame.summary);
    }
}

impl Blame {
    /// Reads the line again: a commit, a checkout or a save can change who wrote it last.
    pub fn again(&mut self) {
        self.stale = true;
    }

    /// Reads the blame of `line` when it is not the one already read. One read runs at a
    /// time, so a cursor that moves fast only asks for where it rests.
    pub fn follow(&mut self, ctx: &egui::Context, line: Option<Line>) {
        if let Some(result) = self.job.as_ref().and_then(|job| job.poll()) {
            self.job = None;
            // A file Git does not know, or a line past its end, simply has no blame.
            (self.source, self.answer) = result.ok().unzip();
        }
        // The same line read again keeps its answer until the new one is there.
        if self.asked != line {
            (self.source, self.answer) = (None, None);
        }
        if self.job.is_some() || (self.asked == line && !self.stale) {
            return;
        }
        self.stale = false;
        self.asked.clone_from(&line);
        if let Some((workspace, path, line)) = line {
            let before = self.source.clone().zip(self.answer.clone());
            self.job = Some(Job::on(ctx, &workspace.clone(), move || {
                // An agent changes other files all the time, and blame can take seconds.
                let now = source(&workspace, &path)?;
                if let Some(before) = before.filter(|(source, _)| *source == now) {
                    return Ok(before);
                }
                let view = GitInspect::BlameLine { path: &path, line };
                let out = inspect_git(&workspace, view)?;
                let blame = parse(&out.text).ok_or_else(|| io::Error::other("no blame"))?;
                Ok((now, blame))
            }));
        }
    }

    /// The blame read for a line of `file`, with the line, once it has been read.
    pub fn of_file(&self, file: &Path) -> Option<(u32, &LineBlame)> {
        let (_, path, line) = self.asked.as_ref()?;
        (path == file).then_some((*line, self.answer.as_ref()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_read_again_once_the_workspace_changed() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let git = |args: &[&str]| -> std::io::Result<()> {
            let out = std::process::Command::new("git")
                .current_dir(root.path())
                .args([
                    "-c",
                    "user.name=Tester",
                    "-c",
                    "user.email=t@example.invalid",
                ])
                .args(["-c", "commit.gpgSign=false"])
                .args(args)
                .output()?;
            assert!(out.status.success(), "{out:?}");
            Ok(())
        };
        git(&["init", "-q", "-b", "main"])?;
        std::fs::write(root.path().join("file"), "one\n")?;
        git(&["add", "."])?;
        git(&["commit", "-qm", "first"])?;
        std::fs::write(root.path().join("file"), "two\n")?;
        let ctx = egui::Context::default();
        let mut blame = Blame::default();
        let line = || Some((root.path().to_owned(), "file".into(), 1));
        let read = |blame: &mut Blame| {
            blame.follow(&ctx, line());
            while blame.job.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(5));
                blame.follow(&ctx, line());
            }
            blame.answer.clone().unwrap()
        };
        assert!(read(&mut blame).uncommitted());
        git(&["commit", "-qam", "second"])?;
        blame.again();
        assert_eq!(read(&mut blame).summary, "second");
        // What changes elsewhere does not blame the line again.
        blame.answer.as_mut().unwrap().summary = "kept".into();
        std::fs::write(root.path().join("other"), "agent\n")?;
        blame.again();
        assert_eq!(read(&mut blame).summary, "kept");
        std::fs::write(root.path().join("file"), "three\n")?;
        blame.again();
        assert!(read(&mut blame).uncommitted());
        Ok(())
    }

    #[test]
    fn a_line_s_blame_is_told_as_orca_tells_it() {
        let id = "a".repeat(40);
        let porcelain = format!(
            "{id} 12 12 1\nauthor Ada Lovelace\nauthor-mail <ada@example.invalid>\n\
             author-time 1769821200\nauthor-tz +0900\ncommitter Ada\nsummary Count the engine\n\
             filename src/lib.rs\n\tlet x = 1;\n"
        );
        let blame = parse(&porcelain).unwrap();
        assert_eq!(blame.author, "Ada Lovelace");
        assert_eq!(blame.email, "ada@example.invalid");
        assert_eq!(blame.summary, "Count the engine");
        // 2026-01-31T01:00:00Z is ten in the morning in the author's zone.
        assert_eq!(blame.date(), "Jan 31, 2026, 10:00");
        assert_eq!(blame.line(blame.time + 30), "Ada Lovelace, just now");
        assert_eq!(
            blame.line(blame.time + 3 * 86_400),
            "Ada Lovelace, 3 days ago"
        );
        assert_eq!(
            blame.line(blame.time + 400 * 86_400),
            "Ada Lovelace, 1 year ago"
        );
        let none = format!("{} 3 3 1\nauthor Not Committed Yet\n", "0".repeat(40));
        assert_eq!(parse(&none).unwrap().line(0), "Uncommitted changes");
        assert_eq!(parse(""), None);
    }
}
