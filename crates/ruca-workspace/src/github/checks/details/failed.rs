//! What the failed steps of some jobs printed last, as a prompt can carry it: without credentials,
//! escape sequences and the time before each line.
use super::{Api, check_head, id, invalid, text};
use crate::github::{checks::instance::Target, needed, remote_with};
use crate::redact;
use jiff::Timestamp;
use serde_json::Value;
use std::{io, path::Path, sync::atomic::AtomicBool, time::Duration};

/// How many jobs [`read`] is for, as in Orca.
pub const JOBS: usize = 5;
const LINES: usize = 150;
/// Lines and bytes that are looked at for a secret that began before the first shown line.
const BEFORE: usize = 400;
const SCAN: usize = 256 * 1024;
const WIDTH: usize = 500;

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
        false => format!("{}…", &line[..line.floor_char_boundary(WIDTH)]),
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
    let step = &step[step.len().saturating_sub(LINES + BEFORE)..];
    let whole = step.iter().map(|(_, line)| *line).collect::<Vec<_>>();
    let whole = whole.join("\n");
    let mut from = whole.ceil_char_boundary(whole.len().saturating_sub(SCAN));
    if from > 0 {
        // The rest of a line can be the rest of a secret.
        from = whole[from..].find('\n').map_or(whole.len(), |at| from + at);
    }
    let seen = redact::tidy(&whole[from..]);
    let first = seen.rmatch_indices('\n').nth(LINES - 1);
    let shown = redact::redact_from(&seen, first.map_or(0, |(at, _)| at + 1));
    shown
        .trim_matches('\n')
        .lines()
        .map(cut)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests;
