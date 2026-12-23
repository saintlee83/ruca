//! What the hooks Ruca puts into a terminal agent's own config say the agent is doing. A hook
//! writes one short line into the folder of the session it runs in, over the line before it,
//! and the window looks at that file. So nothing listens, and nothing piles up.

use crate::{Session, owner_directory, private, resources};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    time::{Duration, SystemTime},
};

/// The agents whose hooks report.
pub const AGENTS: &[&str] = &["claude"];

const SCRIPTS: &str = "agent-hooks";
const SCRIPT: &str = "status.sh";
const REPORT: &str = "agent-report";
/// Far more than a report is.
const LIMIT: u64 = 128;

/// Run as `status.sh AGENT STATE PID`, with the hook's JSON on its input. Of that it only
/// looks whether the event is a subagent's: those say nothing about the agent itself, except
/// that the user has to answer one, and that the user did. And whether a subagent still runs
/// when the turn ends: its end starts the next turn, so that the agent is not done. Quotes in
/// a text are escaped there, so that no text looks like either.
const STATUS: &str = r#"#!/bin/sh
# Written by Ruca. An agent in one of Ruca's terminals runs this to say that it works, waits
# for you or is done. It keeps nothing else, prints nothing and always succeeds.
exec >/dev/null 2>&1
umask 077
found=$(LC_ALL=C command -p grep -oE '"agent_id":|"type":"subagent","status":"running"')
case $RUCA_TERMINAL_HANDLE in *[!0-9a-fA-F-]*) exit 0 ;; esac
file=$RUCA_HOME/sessions/$RUCA_TERMINAL_HANDLE
[ -d "$file" ] || exit 0
file=$file/agent-report
state=$2
case $found in
  *'"agent_id":'*)
    if [ "$state" = waiting ]; then
      state=child-waiting
    else
      read -r before rest <"$file"
      [ "$before" = child-waiting ] || exit 0
    fi
    ;;
  ?*) [ "$state" = done ] && state=working ;;
esac
printf '%s %s %s\n' "$state" "$3" "$1" >"$file"
exit 0
"#;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    /// It was started and has nothing to do yet.
    Idle,
    Working,
    /// It asks the user for permission or an answer.
    Waiting,
    Done,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Done => "done",
        }
    }
}

// The same for every profile, as they share the agent's config: each terminal names its own.
// Changing these words orphans the hooks already installed: keep the old form in `is_command`.
const BEFORE: &str = r#"if [ -n "${RUCA_TERMINAL_HANDLE-}" ] && [ -r "${RUCA_HOME-}/agent-hooks/status.sh" ]; then /bin/sh "$RUCA_HOME/agent-hooks/status.sh" "#;
const AFTER: &str = r#" "$PPID"; else cat >/dev/null 2>&1 || :; fi"#;

/// The shell command an agent's hook runs. Outside a Ruca terminal, or without the script, it
/// only empties its input: an agent may take a closed one for a failure.
pub fn command(agent: &str, state: State) -> String {
    format!("{BEFORE}{agent} {}{AFTER}", state.word())
}

/// Whether Ruca wrote this command. One the user made out of it is the user's.
pub fn is_command(text: &str) -> bool {
    text.strip_prefix(BEFORE)
        .and_then(|rest| rest.strip_suffix(AFTER))
        .is_some_and(|words| {
            words
                .bytes()
                .all(|b| b.is_ascii_lowercase() || matches!(b, b' ' | b'-'))
        })
}

/// Whether the hooks have a script to run in this profile.
pub fn has_script(profile: &Path) -> bool {
    profile.join(SCRIPTS).join(SCRIPT).exists()
}

/// Puts the script the hooks run into the profile, or takes it away, which silences them.
pub fn set_script(profile: &Path, on: bool) -> io::Result<()> {
    let folder = profile.join(SCRIPTS);
    let script = folder.join(SCRIPT);
    if !on {
        return match fs::remove_file(script) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let folder = owner_directory(&folder)?;
    if fs::read(&script).is_ok_and(|old| old == STATUS.as_bytes()) {
        return Ok(());
    }
    // Replaced whole: a hook may be reading it.
    let mut partial = tempfile::NamedTempFile::new_in(folder)?;
    partial.write_all(STATUS.as_bytes())?;
    partial.persist(script)?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Report {
    pub agent: &'static str,
    pub state: State,
    pid: u32,
}

fn parse(text: &str) -> Option<Report> {
    // Two hooks can write at once and leave more behind the line.
    let mut words = text.split_once('\n')?.0.split(' ');
    let state = match words.next()? {
        "idle" => State::Idle,
        "working" => State::Working,
        "waiting" | "child-waiting" => State::Waiting,
        "done" => State::Done,
        _ => return None,
    };
    let pid = words.next()?.parse().ok()?;
    let name = words.next()?;
    let agent = AGENTS.iter().find(|agent| **agent == name)?;
    words
        .next()
        .is_none()
        .then_some(Report { agent, state, pid })
}

/// Follows the reports of one session.
pub struct Reports {
    opened: SystemTime,
    /// The program the session started, once it runs.
    root: Option<(u32, u64)>,
    seen: Option<SystemTime>,
    current: Option<Report>,
}

impl Default for Reports {
    fn default() -> Self {
        Self {
            opened: SystemTime::now(),
            root: None,
            seen: None,
            current: None,
        }
    }
}

impl Reports {
    /// The last report of an agent that still runs in this session.
    pub fn current(&self) -> Option<Report> {
        self.current
    }

    /// How long ago the last report was written, which can be well before it was looked at.
    pub fn age(&self) -> Duration {
        self.seen
            .and_then(|at| at.elapsed().ok())
            .unwrap_or_default()
    }

    /// Looks for a report of `session`. When one came in, tells whether it is news, and not
    /// from before this window followed the session.
    pub fn poll(&mut self, session: &Session) -> Option<bool> {
        let fresh = self.take(session);
        // Killed, or gone without a word.
        if let Some(report) = self.current
            && self.above(report.pid).is_none()
        {
            self.current = None;
            return None;
        }
        fresh
    }

    fn take(&mut self, session: &Session) -> Option<bool> {
        // Refuses a link, a pipe and a file others can write.
        let file = private::ownership_file(&session.directory.join(REPORT), false).ok()?;
        let at = file.metadata().and_then(|meta| meta.modified()).ok()?;
        if self.seen == Some(at) {
            return None;
        }
        let mut text = String::new();
        file.take(LIMIT).read_to_string(&mut text).ok()?;
        // Read between the two steps of a write: whole at the next look.
        let report = parse(&text)?;
        if self.root.is_none() {
            self.root = resources::program(session).ok().flatten();
        }
        // Any program can write here, but only for an agent that runs in this terminal.
        let above = self.above(report.pid);
        self.seen = Some(at);
        let above = above?;
        // An agent that another one started does not speak for it.
        if self.current.is_some_and(|c| {
            c.pid != report.pid && above.contains(&c.pid) && self.above(c.pid).is_some()
        }) {
            return None;
        }
        self.current = Some(report);
        Some(at >= self.opened)
    }

    /// The processes from `pid` up to the session's program, or nothing when it is not below it.
    fn above(&self, pid: u32) -> Option<Vec<u32>> {
        resources::ancestry(self.root?, pid)
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests;
