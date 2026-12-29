//! How far Git says it is. And a clone that says so, and why it failed without the login in its
//! address.
use super::{uninterrupted, watch};
use crate::git;
use std::{
    ffi::OsStr,
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

/// How far a clone or a checkout is, as Git counts it: each phase from the start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CloneProgress {
    pub phase: &'static str,
    pub percent: u8,
}

/// Only these words of Git's are shown, as a server can send any text along.
const PHASES: [&str; 7] = [
    "Counting objects",
    "Compressing objects",
    "Receiving objects",
    "Resolving deltas",
    "Checking out files",
    "Updating files",
    "Filtering content",
];

/// Git for `source` into the empty folder `into`, until `stop` is set.
pub(super) fn clone(
    parent: &Path,
    source: &OsStr,
    into: &Path,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(CloneProgress),
) -> io::Result<()> {
    let mut shown = None;
    let _ = git::await_shell(|| stop.load(Ordering::Relaxed));
    uninterrupted(stop)?;
    let mut git = git::git(parent);
    git::lend_what_the_shell_says(&mut git, parent);
    let output = watch(
        git.env("GIT_ALLOW_PROTOCOL", "https:ssh:file")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["clone", "--progress", "--no-local", "--"])
            .arg(source)
            .arg(into),
        stop,
        &mut |said| {
            // Git writes over a line of progress with the next one.
            let now = last(said);
            if let Some(now) = now.filter(|_| now != shown) {
                shown = Some(now);
                progress(now);
            }
        },
    )?;
    if output.status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "Git {}: {}",
        output.status,
        reason(&output.stderr, &source.to_string_lossy())
    )))
}

/// How far Git was when it last said so.
pub(crate) fn last(said: &[u8]) -> Option<CloneProgress> {
    lines(said).rev().find_map(parse)
}

/// What Git said apart from how far it was.
pub(crate) fn without(said: &[u8]) -> Vec<u8> {
    said.split_inclusive(|byte| matches!(byte, b'\r' | b'\n'))
        .filter(|line| last(line).is_none())
        .flatten()
        .copied()
        .collect()
}

fn lines(said: &[u8]) -> impl DoubleEndedIterator<Item = &str> {
    said.split(|byte| matches!(byte, b'\r' | b'\n'))
        .filter_map(|line| std::str::from_utf8(line.trim_ascii()).ok())
        .filter(|line| !line.is_empty())
}

fn parse(line: &str) -> Option<CloneProgress> {
    let (phase, rest) = line
        .strip_prefix("remote: ")
        .unwrap_or(line)
        .split_once(':')?;
    let percent = rest.split_once('%')?.0.trim().parse().ok()?;
    let phase = PHASES.into_iter().find(|known| *known == phase)?;
    (percent <= 100).then_some(CloneProgress { phase, percent })
}

/// What Git said last, without its progress and without a login.
fn reason(said: &[u8], source: &str) -> String {
    let noise = [
        "Cloning into",
        "remote: Enumerating objects",
        "remote: Total ",
    ];
    let login = login(source).map(|login| format!("{login}@"));
    let said: Vec<_> = lines(said)
        .filter(|line| parse(line).is_none() && !noise.iter().any(|n| line.starts_with(n)))
        .map(|line| {
            let line = login.as_ref().map_or(line.into(), |l| line.replace(l, ""));
            let shown = without_logins(&line);
            shown
                .chars()
                .filter(|c| !c.is_control())
                .take(500)
                .collect::<String>()
        })
        .collect();
    said[said.len().saturating_sub(12)..].join("\n")
}

/// The user name, and the password or token with it, that an address holds.
fn login(source: &str) -> Option<&str> {
    if Path::new(source).is_absolute() {
        return None;
    }
    let (scheme, rest) = source.split_once("://").unwrap_or(("", source));
    let host = rest.split('/').next().unwrap_or(rest);
    if let Some((login, _)) = host.rsplit_once('@') {
        return Some(login);
    }
    // A slash in a password ends the host for Git, which then prints all of it.
    let (_, port) = host.split_once(':')?;
    let odd = !scheme.is_empty() && !port.bytes().all(|byte| byte.is_ascii_digit());
    odd.then(|| rest.rsplit_once('@'))?.map(|(login, _)| login)
}

/// `line` without the login of any address in it, and without what follows a `?` there, which can
/// be a token. The user's settings can add either to an address.
fn without_logins(line: &str) -> String {
    let mut shown = String::new();
    let mut rest = line;
    while let Some((before, address)) = rest.split_once("://") {
        let host = address
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '\'' | '"' | '?' | '#'))
            .unwrap_or(address.len());
        let login = address[..host].rfind('@').map_or(0, |at| at + 1);
        shown.extend([before, "://"]);
        rest = &address[login..];
    }
    shown += rest;
    let ends = |c: char| c.is_whitespace() || matches!(c, '\'' | '"');
    let mut plain = String::new();
    for word in shown.split_inclusive(ends) {
        let (word, end) = word.split_at(word.trim_end_matches(ends).len());
        let kept = word.find('?').filter(|_| word.contains("://"));
        plain.extend([&word[..kept.unwrap_or(word.len())], end]);
    }
    plain
}

#[cfg(test)]
mod tests;
