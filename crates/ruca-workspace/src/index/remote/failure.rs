//! Why Git could not push, pull or fetch: one plain sentence, and what Git, the server and hooks
//! said, without credentials.
use super::{PULL_DIVERGED, lines};
use crate::redact;
use std::{
    ffi::OsString,
    fmt,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    process::{Command, ExitStatus},
};

/// How much of the output is kept, from its end.
const LIMIT: usize = 16 * 1024;
/// How much is read for that. A credential is looked for in more than what is kept, so that one
/// the cut goes through is found.
const WINDOW: u64 = 4 * LIMIT as u64;
const CUT: &str = "[The output was longer. This is its end.]";

/// What Git's own words, or the server's, leave no doubt about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    Ahead,
    Moved,
    Protected,
    Rules,
    TooLarge,
    Refused,
    Hook,
    Access,
    Network,
    NoRepository,
    NoBranch,
    Locked,
    Changes,
    Conflict,
    Unfinished,
    Diverged,
}

impl Reason {
    /// Names a next step only where Source Control has a button for it.
    fn sentence(self) -> &'static str {
        match self {
            Self::Ahead => {
                "The remote branch has commits that your branch does not have, so the push was rejected. Fetch to see them."
            }
            Self::Moved => {
                "The remote branch is not where it was last seen, so nothing was replaced. Fetch and look at it first."
            }
            Self::Protected => "The server protects this branch and refused the push.",
            Self::Rules => {
                "The rules that the server has for this repository do not allow the push."
            }
            Self::TooLarge => {
                "A file in the commits is larger than the server allows, so it refused the push."
            }
            Self::Refused => "The server refused the push.",
            Self::Hook => "Pre-push hook failed.",
            Self::Access => {
                "No access. Git has no sign-in that the server accepts for this repository."
            }
            Self::Network => {
                "The server could not be reached. Check the network and the address of the remote."
            }
            Self::NoRepository => {
                "There is no such repository, or you have no access to it. Check the address of the remote."
            }
            Self::NoBranch => "The remote has no such branch or pull request.",
            Self::Locked => {
                "Another Git process is at work in this repository, or left a lock file behind. Try again once none runs."
            }
            Self::Changes => {
                "Files with uncommitted changes are in the way. Commit or discard them first."
            }
            Self::Conflict => "The pull stopped at a conflict. Resolve it, then continue or abort.",
            Self::Unfinished => {
                "A merge or another operation is not finished here. Continue or abort it first."
            }
            Self::Diverged => PULL_DIVERGED,
        }
    }
}

/// The failure of a Git that asked a server. Its text is the sentence, and below it the output.
#[derive(Debug)]
pub struct Failure {
    reason: Option<Reason>,
    pub sentence: String,
    pub output: String,
}

impl Failure {
    /// The `pre-push` hook of the repository refused, and the output ends with its own.
    pub fn hook(&self) -> bool {
        self.reason == Some(Reason::Hook)
    }

    pub(super) fn no_branch(&self) -> bool {
        self.reason == Some(Reason::NoBranch)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.sentence)?;
        if self.reason == Some(Reason::Diverged) || self.sentence.ends_with(&self.output) {
            return Ok(());
        }
        write!(f, "\n\n{}", self.output)
    }
}

impl std::error::Error for Failure {}

/// The failure an error of a transfer stands for, unless Git was not asked or was stopped.
pub fn why(error: &io::Error) -> Option<&Failure> {
    error.get_ref()?.downcast_ref()
}

/// `error` in one sentence, for where its output has no room.
pub fn brief(error: &io::Error) -> String {
    why(error).map_or_else(|| error.to_string(), |failure| failure.sentence.clone())
}

/// The sentence for what a `git` with these arguments said as it failed, if it leaves no doubt.
/// It has no word of the output in it.
pub fn sentence(args: &[&str], output: &[u8]) -> Option<&'static str> {
    let output = redact::tidy(&String::from_utf8_lossy(output));
    reason(args, &output, || false).map(Reason::sentence)
}

/// Runs `cmd` with `args` by `finish`, and explains it if it fails. Its standard output goes to
/// `answer` where that is asked for.
pub(super) fn explained(
    path: &Path,
    mut cmd: Command,
    args: &[&str],
    answer: Option<&File>,
    finish: impl FnOnce(Command) -> io::Result<ExitStatus>,
) -> io::Result<()> {
    // Files, not pipes: a program that Git leaves running, such as a shared SSH connection, does
    // not hold them open. They have no name and are gone with this call.
    // shortcut: they grow with what a hook prints, cap them if one is seen to fill the disk.
    let mut said = tempfile::tempfile()?;
    cmd.stdout(answer.unwrap_or(&said).try_clone()?)
        .stderr(said.try_clone()?)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args);
    speak_english(&mut cmd, std::env::var_os("LC_ALL"));
    let ended = finish(cmd)?;
    if ended.success() {
        return Ok(());
    }
    let (text, cut) = end_of(&mut said).unwrap_or_default();
    let hook = || {
        lines(path, &["rev-parse", "--git-path", "hooks/pre-push"])
            .is_ok_and(|hook| path.join(hook).is_file())
    };
    Err(io::Error::other(explain(args, ended, &text, cut, hook)))
}

/// Git finds no translations where there is no folder. That leaves hooks the language of the user,
/// as `LC_ALL` would not, which every other Git of Ruca gets.
fn speak_english(cmd: &mut Command, language: Option<OsString>) {
    cmd.env("GIT_TEXTDOMAINDIR", "/dev/null");
    match language {
        Some(language) => cmd.env("LC_ALL", language),
        None => cmd.env_remove("LC_ALL"),
    };
}

/// The end of what is in `said`, and whether there was more.
fn end_of(said: &mut File) -> io::Result<(String, bool)> {
    let start = said.seek(SeekFrom::End(0))?.saturating_sub(WINDOW);
    said.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    said.take(WINDOW).read_to_end(&mut bytes)?;
    Ok((redact::tidy(&String::from_utf8_lossy(&bytes)), start > 0))
}

fn explain(
    args: &[&str],
    ended: ExitStatus,
    text: &str,
    cut: bool,
    hook: impl FnOnce() -> bool,
) -> Failure {
    let reason = reason(args, text, hook);
    // Of a text that was cut already, half is only there to find credentials in the rest.
    let least = if cut { text.len() / 2 } else { 0 };
    let start = text.ceil_char_boundary(text.len().saturating_sub(LIMIT).max(least));
    let mut output = redact::redact_from(text, start);
    let sentence = match reason {
        Some(Reason::Refused) => match refusal(text) {
            Some((_, why)) => format!("The server refused the push ({}).", short(why)),
            None => Reason::Refused.sentence().to_owned(),
        },
        Some(reason) => reason.sentence().to_owned(),
        None => match telling(&output) {
            Some(line) => format!("Git {} failed: {}", args[0], short(line)),
            None => format!("Git {} failed ({ended}).", args[0]),
        },
    };
    if start > 0 {
        output.insert_str(0, &format!("{CUT}\n"));
    }
    Failure {
        reason,
        sentence,
        output,
    }
}

fn short(line: &str) -> String {
    const MOST: usize = 240;
    let line = redact::redact_from(line, 0);
    match line.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// The last line of a push in which Git or the server refuses a branch: which of them, and why.
fn refusal(text: &str) -> Option<(bool, &str)> {
    text.lines().rev().find_map(|line| {
        let by_server = line.starts_with(" ! [remote rejected] ");
        if !by_server && !line.starts_with(" ! [rejected] ") {
            return None;
        }
        let (_, why) = line.strip_suffix(')')?.split_once(" (")?;
        Some((by_server, why))
    })
}

/// Goes by Git's and SSH's own lines: Git puts `remote:` before those of a server. Over SSH a server
/// can print the same lines, and so choose one of the sentences, but no other words. Whether there
/// is a `hook` is only asked if Git says nothing else.
fn reason(args: &[&str], text: &str, hook: impl FnOnce() -> bool) -> Option<Reason> {
    if args[0] == "push" {
        match refusal(text) {
            Some((true, why)) => return Some(refused(text, why)),
            Some((false, "fetch first" | "non-fast-forward")) => return Some(Reason::Ahead),
            Some((false, "stale info" | "remote ref updated since checkout")) => {
                return Some(Reason::Moved);
            }
            Some(_) => return None,
            None if stopped_by_hook(text) && hook() => return Some(Reason::Hook),
            None => {}
        }
    }
    if args.contains(&"--ff-only")
        && let Some(
            "fatal: Not possible to fast-forward, aborting."
            | "fatal: Need to specify how to reconcile divergent branches.",
        ) = text.lines().rev().find(|line| !line.is_empty())
    {
        return Some(Reason::Diverged);
    }
    text.lines().rev().find_map(of_line)
}

/// Why a server did not take a branch, by the codes and words of GitHub, GitLab and Gitea.
fn refused(text: &str, why: &str) -> Reason {
    let says = |what: &[&str]| {
        text.lines()
            .any(|line| line.starts_with("remote:") && what.iter().all(|what| line.contains(what)))
    };
    if says(&["GH001:"])
        || says(&["exceeds GitHub's file size limit"])
        || says(&["blobs which exceed the", "limit"])
    {
        Reason::TooLarge
    } else if why == "protected branch hook declined"
        || says(&["GH006:"])
        || says(&["ot allowed to ", "protected branch"])
    {
        Reason::Protected
    } else if why.ends_with("repository rule violations") || says(&["GH013:"]) {
        Reason::Rules
    } else {
        Reason::Refused
    }
}

/// Git ends in this way, with nothing of its own before it, when a `pre-push` hook fails.
fn stopped_by_hook(text: &str) -> bool {
    let mut lines = text.lines().rev().filter(|line| !line.is_empty());
    lines
        .next()
        .is_some_and(|last| last.starts_with("error: failed to push some refs to "))
        && !lines.take(4).any(|line| {
            [
                "fatal: ",
                "error: RPC failed",
                "error: src refspec",
                "send-pack: ",
                "Everything up-to-date",
            ]
            .iter()
            .any(|git| line.starts_with(git))
        })
}

fn of_line(line: &str) -> Option<Reason> {
    // GitLab says it like this over SSH, where no server is quoted by Git.
    const NO_PROJECT: &str = "ERROR: The project you were looking for could not be found";
    if let Some(server) = line.strip_prefix("remote:") {
        let none = server.trim_start().starts_with(NO_PROJECT);
        return none.then_some(Reason::NoRepository);
    }
    let starts = |with: &[&str]| with.iter().any(|with| line.starts_with(with));
    let has = |any: &[&str]| any.iter().any(|any| line.contains(any));
    Some(
        if starts(&["ERROR: Repository not found", NO_PROJECT])
            || starts(&["fatal: repository '"]) && line.ends_with("' not found")
            || starts(&["fatal: '"]) && line.ends_with("does not appear to be a git repository")
        {
            Reason::NoRepository
        } else if starts(&[
            "fatal: couldn't find remote ref ",
            "fatal: Couldn't find remote ref ",
        ]) {
            Reason::NoBranch
        } else if starts(&[
            "fatal: Authentication failed for ",
            "fatal: could not read Username for ",
            "fatal: could not read Password for ",
            "ERROR: Permission to ",
        ]) || has(&[
            "Permission denied (publickey",
            "Permission denied (password",
            "Permission denied (keyboard-interactive",
        ]) || starts(&["fatal: unable to access "])
            && has(&[
                "The requested URL returned error: 401",
                "The requested URL returned error: 403",
            ])
        {
            Reason::Access
        } else if starts(&[
            "ssh: Could not resolve hostname ",
            "ssh: connect to host ",
            "fatal: unable to look up ",
            "fatal: unable to connect to ",
        ]) || starts(&["fatal: unable to access "])
            && has(&[
                "Could not resolve ",
                "Failed to connect to ",
                "Couldn't connect to server",
                "Connection refused",
                "timed out",
                "Network is unreachable",
            ])
        {
            Reason::Network
        } else if has(&["nable to create '"]) && has(&[".lock': File exists"]) {
            Reason::Locked
        } else if has(&[
            "would be overwritten by merge",
            "would be overwritten by checkout",
            "You have unstaged changes",
            "our index contains uncommitted changes",
        ]) {
            Reason::Changes
        } else if starts(&["CONFLICT (", "Automatic merge failed; fix conflicts"]) {
            Reason::Conflict
        } else if has(&[
            "You have not concluded your ",
            "Exiting because of an unresolved conflict",
            "It seems that there is already a rebase-",
        ]) {
            Reason::Unfinished
        } else {
            return None;
        },
    )
}

/// The line that says most: Git's last complaint that is not only that it failed, or else the
/// last thing anyone said.
fn telling(output: &str) -> Option<&str> {
    let mut lines = output.lines().rev().filter(|line| {
        !line.trim().is_empty()
            && ![
                "hint:",
                "To ",
                "From ",
                " * ",
                "   ",
                " - ",
                " + ",
                "fatal: Could not read from remote repository.",
                "fatal: the remote end hung up unexpectedly",
                "error: failed to push some refs to ",
                "Please make sure you have the correct access rights",
                "and the repository exists.",
                "Everything up-to-date",
            ]
            .iter()
            .any(|noise| line.starts_with(noise))
    });
    let last = lines.clone().next();
    lines
        .find(|line| {
            line.starts_with("fatal: ") || line.starts_with("error: ") || line.starts_with(" ! [")
        })
        .or(last)
        .map(str::trim)
}

#[cfg(test)]
mod tests;
