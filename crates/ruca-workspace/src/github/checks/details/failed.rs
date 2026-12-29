//! What the failed steps of some jobs printed around their errors and last, as a prompt can carry
//! it: without credentials, escape sequences and the time before each line.
use super::{Api, check_head, excerpt, id, invalid, text};
use crate::github::{checks::instance::Target, needed, remote_with};
use crate::redact;
use jiff::Timestamp;
use regex_automata::meta::Regex;
use serde_json::Value;
use std::{
    io,
    ops::Range,
    path::Path,
    sync::{LazyLock, atomic::AtomicBool},
    time::Duration,
};

/// How many jobs [`read`] is for, as in Orca.
pub const JOBS: usize = 5;
const LINES: usize = 150;
/// Lines of the end that are always shown. A test run can go on for thousands after its failure.
const END: usize = 30;
/// Lines shown before and after one that tells of an error.
const AROUND: (usize, usize) = (5, 15);
/// Lines that are looked at for a secret that begins before the first shown line or goes on after
/// the last, and the bytes of each.
const BEYOND: usize = 100;
const LONG: usize = 4096;
const WIDTH: usize = 500;

/// How test programs begin what they say of a failure. A summary of tests that passed has
/// "0 failed", so small letters are no sign.
static FAILS: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\#\#\[error\] | \bFAIL(?:ED|URES?)?\b | ^\s*[Ff]ailures?: | \bpanic(?:ked\ at|:)
        | ^Traceback\ \(",
    )
});
/// What compilers and other programs say of an error. Tests that pass print it as well.
static ERRORS: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?:error|Error|ERROR) (?: \[\w+\] | \ [A-Z]+\d+ )? : | npm\ ERR! | \b[Ff]atal:
        | \.\.\.\ FAIL",
    )
});

fn regex(pattern: &str) -> Regex {
    Regex::new(&format!("(?x){pattern}")).expect("a fixed pattern")
}

pub struct Log {
    pub step: Option<String>,
    pub lines: Vec<String>,
}

/// The logs of GitHub Actions `jobs` of commit `head` in `repo`, each or why it has none. A job has
/// the ID of its check run. Once `stop` is set, no further request is made.
pub fn read(
    path: &Path,
    repo: &str,
    head: &str,
    jobs: &[u64],
    stop: &AtomicBool,
) -> io::Result<Vec<io::Result<Log>>> {
    let selected = Target::for_remote(path, remote_with(path, repo)?)?;
    if !selected.target.slug.eq_ignore_ascii_case(repo) {
        return Err(invalid("The GitHub remote changed"));
    }
    // GitHub gives no log to a reader without an account, not even of a public repository.
    let token = selected.token.as_deref();
    let token = Some(token.ok_or_else(|| needed("read logs"))?);
    let one = &|job: u64| {
        let mut api = Api::for_target(&selected.target, token, Duration::from_secs(25))?;
        api.stop = Some(stop);
        of_job(&api, job, head)
    };
    Ok(std::thread::scope(|scope| {
        let reads: Vec<_> = jobs
            .iter()
            .take(JOBS)
            .map(|&job| scope.spawn(move || one(job)))
            .collect();
        let gone = |_| Err(io::Error::other("Could not read GitHub job log"));
        reads
            .into_iter()
            .map(|read| read.join().unwrap_or_else(gone))
            .collect()
    }))
}

pub(super) fn of_job(api: &Api<'_>, job: u64, head: &str) -> io::Result<Log> {
    let row = api.json(&format!("/actions/jobs/{job}"))?;
    if id(&row["id"]) != Some(job) {
        return Err(invalid("GitHub returned a different job"));
    }
    check_head(&row, head)?;
    let steps = row["steps"].as_array().map_or(&[][..], Vec::as_slice);
    // The steps that a job skips or cancels come after the one that failed or ran out of time.
    let step = ["failure", "timed_out", "cancelled"]
        .iter()
        .find_map(|end| steps.iter().find(|step| step["conclusion"] == *end));
    let ran = step.and_then(|step| {
        let time = |key: &str| text(&step[key])?.parse::<Timestamp>().ok();
        Some((time("started_at")?, time("completed_at")?))
    });
    let log = api.log(job, None, head, &|raw| ending(raw, ran))?;
    if log.is_empty() {
        return Err(invalid("The GitHub job log is empty"));
    }
    Ok(Log {
        step: step.and_then(name),
        lines: log.lines().map(str::to_owned).collect(),
    })
}

/// A step without a name has its command as one.
fn name(step: &Value) -> Option<String> {
    let name = redact::shown(text(&step["name"])?).replace('\n', " ");
    Some(cut(&name)).filter(|name| !name.is_empty())
}

fn cut(line: &str) -> String {
    match line.len() <= WIDTH {
        true => line.to_owned(),
        false => format!("{}…", start(line, WIDTH)),
    }
}

/// The line without the time that GitHub puts before it.
fn stamped(line: &str) -> (Option<Timestamp>, &str) {
    let time = line.split_once(' ').and_then(|(time, rest)| {
        let time = time.trim_start_matches('\u{feff}');
        let time = Some(time).filter(|t| t.len() >= 20 && t.ends_with('Z'))?;
        Some((time.parse().ok()?, rest))
    });
    time.map_or((None, line), |(time, rest)| (Some(time), rest))
}

/// The end of the log of the step that ran between two times, or of the whole job.
fn ending(raw: &str, ran: Option<(Timestamp, Timestamp)>) -> String {
    let error = |line: &str| line.contains("##[error]");
    let mut time = None;
    let mut rows = Vec::new();
    for line in raw.lines() {
        let (at, line) = stamped(line);
        time = at.or(time);
        rows.push((time.map(Timestamp::as_second), line));
    }
    let mut step = &rows[..0];
    if let Some((from, to)) = ran.map(|(from, to)| (from.as_second(), to.as_second())) {
        let first = rows.iter().position(|(at, _)| *at >= Some(from));
        step = &rows[first.unwrap_or(rows.len())..];
        // The times of a step are whole seconds, so the next one can begin in its last.
        let mut failed = false;
        let next = step.iter().position(|(at, line)| {
            failed |= error(line);
            let begins = ["##[group]Run ", "Post job cleanup.", "Cleaning up orphan"];
            *at > Some(to)
                || *at == Some(to) && failed && begins.iter().any(|b| line.starts_with(b))
        });
        step = &step[..next.unwrap_or(step.len())];
    }
    if step.is_empty() {
        // What a job cleans up after its last error says nothing of it.
        let last = rows.iter().rposition(|(_, line)| error(line));
        step = &rows[..last.map_or(rows.len(), |at| at + 1)];
    }
    let step: Vec<_> = step.iter().map(|(_, line)| *line).collect();
    let mut lines = vec![];
    let mut end = None;
    for part in parts(&step) {
        if let Some(end) = end.filter(|end| *end < part.start) {
            lines.push(format!("… {} lines …", part.start - end));
        }
        end = Some(part.end);
        lines.extend(redacted(&step, part).trim_matches('\n').lines().map(cut));
    }
    lines.join("\n")
}

fn start(line: &str, bytes: usize) -> &str {
    &line[..line.floor_char_boundary(bytes)]
}

/// What is shown of a step: its end, and what stands around its last failures. Errors count where
/// no failure is told of before the end.
fn parts(step: &[&str]) -> Vec<Range<usize>> {
    let mut shown = vec![false; step.len()];
    shown[step.len().saturating_sub(END)..].fill(true);
    let mut left = LINES - END;
    for (signs, names) in [(&FAILS, false), (&ERRORS, true)] {
        let tells = |at: &usize| {
            let line = start(step[*at], WIDTH);
            let clean = line.contains('\u{1b}').then(|| excerpt::clean(line));
            let line = clean.as_deref().unwrap_or(line).trim_end();
            // Such a line has only the name of a test. What went wrong comes later.
            signs.is_match(line) && (names || !line.ends_with("... FAILED"))
        };
        for at in (0..step.len()).rev().filter(tells) {
            let to = (at + 1 + AROUND.1).min(step.len());
            let around = &mut shown[at.saturating_sub(AROUND.0)..to];
            let more = around.iter().filter(|shown| !**shown).count();
            if more > left {
                break;
            }
            left -= more;
            around.fill(true);
        }
        if left < LINES - END {
            break;
        }
    }
    let first = shown.iter().position(|shown| *shown).unwrap_or_default();
    if shown[first..].iter().all(|shown| *shown) {
        shown[step.len().saturating_sub(LINES)..].fill(true);
    }
    let mut parts: Vec<Range<usize>> = vec![];
    for at in (0..step.len()).filter(|at| shown[*at]) {
        match parts.last_mut().filter(|part| part.end == at) {
            Some(part) => part.end = at + 1,
            None => parts.push(at..at + 1),
        }
    }
    parts
}

/// The lines of `part`, also without the rest of a secret that began before or goes on after.
fn redacted(step: &[&str], part: Range<usize>) -> String {
    let tidy = |lines: &[&str]| -> String {
        let tidy = |line: &&str| redact::tidy(start(line, LONG)) + "\n";
        lines.iter().map(tidy).collect()
    };
    let mut text = tidy(&step[part.start.saturating_sub(BEYOND)..part.start]);
    let from = text.len();
    text += &tidy(&step[part.clone()]);
    let to = text.len();
    text += &tidy(&step[part.end..(part.end + BEYOND).min(step.len())]);
    let mut shown = redact::redact_from(&text, from);
    let after = redact::redact_from(&text, to);
    if shown.ends_with(&after) {
        shown.truncate(shown.len() - after.len());
    }
    shown
}

#[cfg(test)]
mod tests;
