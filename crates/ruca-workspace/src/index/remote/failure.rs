//! Why Git could not push, pull or fetch: one plain sentence, and what Git, the server and hooks
//! said, without credentials.
use super::{PULL_DIVERGED, lines};
use crate::redact;
use std::{
    ffi::OsString,
    fmt,
    fs::File,
    io::{self, Read},
    path::Path,
    process::{Command, ExitStatus},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

/// How much of the output is kept, from its end.
const LIMIT: usize = 16 * 1024;
/// How much is read for that. A credential is looked for in more than what is kept, so that one
/// the cut goes through is found.
const WINDOW: usize = 4 * LIMIT;
const CUT: &str = "[The output was longer. This is its end.]";
/// How Git ends a push that failed, apart from its hints.
const NOT_PUSHED: &str = "error: failed to push some refs to ";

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
    OtherKey,
    HostKey,
    Access,
    Network,
    NoRepository,
    NoBranch,
    Locked,
    Changes,
    Untracked,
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
            Self::OtherKey => {
                "The server's SSH key is not the one known for it. Someone could be posing as the server. Ask whoever runs it whether the key was changed before you trust the new one."
            }
            Self::HostKey => {
                "SSH could not make sure that this is the right server, so it did not connect. Connect once in a terminal, and compare the key it shows with the one the owner of the server publishes."
            }
            Self::Access => {
                "No access. Git has no sign-in that the server accepts for this repository, or could not ask you for a password or passphrase."
            }
            Self::Network => {
                "The server could not be reached. Check the network, the proxy if you use one, and the address of the remote."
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
            Self::Untracked => {
                "Files that Git does not track are in the way of new ones with the same names. Move or rename them first."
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

    /// The repository or its branch is not there, at least not for this user.
    pub(crate) fn missing(&self) -> bool {
        use Reason::*;
        matches!(self.reason, Some(Access | NoRepository | NoBranch))
    }

    /// The server does not let this user push.
    pub(crate) fn refused(&self) -> bool {
        use Reason::*;
        matches!(self.reason, Some(Access | NoRepository | Refused))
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
    finish: impl FnOnce(Command, &Arc<Mutex<Said>>) -> io::Result<ExitStatus>,
) -> io::Result<()> {
    crate::git::lend_what_the_shell_says(&mut cmd, path);
    // Not a file: on Linux a hook that writes to `/dev/stderr` would empty it.
    let (said, pipe) = io::pipe()?;
    match answer {
        Some(file) => cmd.stdout(file.try_clone()?),
        None => cmd.stdout(pipe.try_clone()?),
    };
    cmd.stderr(pipe).env("GIT_TERMINAL_PROMPT", "0").args(args);
    speak_english(&mut cmd, std::env::var_os("LC_ALL"));
    let said = listen(said);
    let ended = finish(cmd, &said)?;
    if ended.success() {
        return Ok(());
    }
    let (text, cut) = heard(&said);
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

/// The end of what was said, and whether there was more.
#[derive(Default)]
pub(crate) struct Said {
    pub end: Vec<u8>,
    /// How much was said, also of what is not kept.
    pub heard: usize,
    cut: bool,
    all: bool,
}

/// Listens to `pipe` until nobody can write to it any more. That is not when Git ends if it left a
/// program running, such as a shared SSH connection, which has to be able to go on.
pub(crate) fn listen(mut pipe: impl Read + Send + 'static) -> Arc<Mutex<Said>> {
    let said = Arc::new(Mutex::new(Said::default()));
    let ours = said.clone();
    std::thread::spawn(move || {
        let mut bytes = [0; 8 * 1024];
        loop {
            let read = pipe.read(&mut bytes);
            let mut said = ours.lock().unwrap_or_else(PoisonError::into_inner);
            match read {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Ok(0) | Err(_) => {
                    said.all = true;
                    break;
                }
                Ok(read) => {
                    said.end.extend_from_slice(&bytes[..read]);
                    said.heard += read;
                    let more = said.end.len().saturating_sub(WINDOW);
                    said.cut |= more > 0;
                    // Not for every few bytes.
                    if more > WINDOW {
                        said.end.drain(..more);
                    }
                }
            }
        }
    });
    said
}

/// What Git said, which has ended.
fn heard(said: &Mutex<Said>) -> (String, bool) {
    let (end, cut) = rest(said);
    let end = crate::provision::progress::without(&end);
    (redact::tidy(&String::from_utf8_lossy(&end)), cut)
}

/// The same as it came, and whether there was more.
pub(crate) fn rest(said: &Mutex<Said>) -> (Vec<u8>, bool) {
    // All of it is in the pipe by now, and is read in no time.
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let said = said.lock().unwrap_or_else(PoisonError::into_inner);
        if said.all || Instant::now() >= until {
            let end = &said.end[said.end.len().saturating_sub(WINDOW)..];
            return (end.to_vec(), said.cut);
        }
        drop(said);
        std::thread::sleep(Duration::from_millis(5));
    }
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

/// The lines from the last one on, without Git's hints.
fn from_end(text: &str) -> impl Iterator<Item = &str> {
    let lines = text.lines().rev();
    lines.filter(|line| !line.is_empty() && !line.starts_with("hint:"))
}

/// Whether the server or Git itself refuses the branch of a push, and why. Git ends with these three
/// lines then. A hook can have printed such lines too, of another push or fetch, but not as the last.
fn refusal(text: &str) -> Option<(bool, &str)> {
    let mut lines = from_end(text);
    lines.next().filter(|line| line.starts_with(NOT_PUSHED))?;
    let line = lines.next()?;
    lines.next().filter(|line| line.starts_with("To "))?;
    let by_server = line.starts_with(" ! [remote rejected] ");
    if !by_server && !line.starts_with(" ! [rejected] ") {
        return None;
    }
    let (_, why) = line.strip_suffix(')')?.split_once(" (")?;
    Some((by_server, why))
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
            None => {}
        }
        // It got as far as the hook, which can have said anything.
        let last = from_end(text).next().unwrap_or_default();
        if last.starts_with(NOT_PUSHED) || last == "fatal: the remote end hung up unexpectedly" {
            return (stopped_by_hook(text) && hook()).then_some(Reason::Hook);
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
    // SSH says at its end only that it did not connect, or not even that where the user let it.
    let other_key = |line: &str| {
        line.contains("WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!")
            && !line.starts_with("remote:")
    };
    if text.lines().any(other_key) {
        return Some(Reason::OtherKey);
    }
    text.lines().rev().find_map(of_line)
}

/// Why a server did not take a branch, by the codes and words of GitHub, GitLab and Gitea.
fn refused(text: &str, why: &str) -> Reason {
    let says = |what: &[&str]| {
        text.lines()
            .any(|line| line.starts_with("remote:") && what.iter().all(|what| line.contains(what)))
    };
    // It also warns of large files that it does take.
    if says(&["error: GH001:"])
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
    let mut lines = from_end(text);
    lines
        .next()
        .is_some_and(|last| last.starts_with(NOT_PUSHED))
        && !lines.take(4).any(|line| {
            [
                "fatal: ",
                "error: RPC failed",
                "error: src refspec",
                "send-pack: ",
                "Everything up-to-date",
                " ! [remote failure] ",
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
        } else if line == "Host key verification failed." {
            Reason::HostKey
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
        } else if has(&["untracked working tree files would be overwritten by "]) {
            Reason::Untracked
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
                "fatal: early EOF",
                "error: some local refs could not be updated",
                "fatal: fetch-pack: invalid index-pack output",
                "fatal: index-pack failed",
                "fatal: unpack-objects failed",
                NOT_PUSHED,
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
