//! What the hooks Ruca puts into a terminal agent's own config say the agent is doing. A hook
//! writes one short line into the folder of the session it runs in, over the line before it,
//! and the window looks at that file. So nothing listens, and nothing piles up. A second file
//! names the conversation the agent has open.
//!
//! OpenCode writes the same line from a plugin, which it is told of in the session's
//! environment, and keeps the second file in step with the page the user has open. Codex says its
//! state to the terminal: see [`from_terminal`]. Its optional hooks supply the session ID. Neither
//! Codex nor Gemini always reports a change of session before the next prompt.

use crate::{Session, chat::Provider, owner_directory, private, resources};
use std::{
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::Path,
    process::Command,
    time::{Duration, SystemTime},
};
use uuid::Uuid;

/// The agents whose hooks report.
pub const AGENTS: &[&str] = &["claude", "copilot", "gemini", OPENCODE, TERMINAL_AGENT];
pub const OPENCODE: &str = "opencode";

const SCRIPTS: &str = "agent-hooks";
const SCRIPT: &str = "status.sh";
const REPORT: &str = "agent-report";
/// Apart from the report, whose line older workers read, and because `sh` on macOS writes two
/// lines in two steps, between which another hook can write.
const CONVERSATION: &str = "agent-conversation";
const PLUGIN: &str = "opencode.js";
const PLUGIN_CONFIG: &str = "opencode-tui.json";
/// Names a config OpenCode reads besides the user's own, whose settings stay in force.
pub(crate) const PLUGIN_VARIABLE: &str = "OPENCODE_TUI_CONFIG";
/// Far more than a report is.
const LIMIT: u64 = 128;

/// Run as `status.sh AGENT STATE PID`, with the hook's JSON on its input. Of that it only
/// looks whether the event is a subagent's: those say nothing about the agent itself, except
/// that the user has to answer one, and that the user did. And whether a subagent still runs
/// when the turn ends: its end starts the next turn, so that the agent is not done. And whether
/// an error ended the turn. Quotes in a text are escaped there, so that no text looks like it.
/// And the ID of the conversation, which a subagent's event shares: the first one, as a tool's
/// input after it can hold another. An error Copilot goes on after does not end its turn, and of
/// what it calls a notification or a tool only some ask the user. Its subagents name a session that
/// may be their own.
const STATUS: &str = r#"#!/bin/sh
# Written by Ruca. An agent in one of Ruca's terminals runs this to say that it works, waits
# for you or is done, and in which conversation. It keeps nothing else, prints nothing and
# always succeeds.
exec >/dev/null 2>&1
umask 077
found=$(LC_ALL=C command -p grep -oE '"session(_id|Id)": *"[0-9a-fA-F-]{36}"|"agent_id":|"agentId":|"hook_event_name":"StopFailure"|"type":"subagent","status":"running"|"recoverable": *(true|false)|"toolName": *"ask_user"|"notification_type": *"(permission_prompt|elicitation_dialog)"')
case $RUCA_TERMINAL_HANDLE in *[!0-9a-fA-F-]*) exit 0 ;; esac
file=$RUCA_HOME/sessions/$RUCA_TERMINAL_HANDLE
[ -d "$file" ] || exit 0
file=$file/agent-report
state=$2
case "$1 $state $found" in
  *'"toolName"'* | *'"notification_type"'*) ;;
  'copilot waiting '*) exit 0 ;;
esac
case $found in
  *'"agent_id":'*)
    if [ "$state" = waiting ]; then
      state=child-waiting
    else
      read -r before rest <"$file"
      [ "$before" = child-waiting ] || exit 0
    fi
    ;;
  *StopFailure*) [ "$state" = done ] && state=failed ;;
  *'"type":"subagent"'*) [ "$state" = done ] && state=working ;;
  *'"recoverable":'*false*) [ "$1 $state" = 'copilot done' ] && state=failed ;;
  *'"recoverable":'*true*) [ "$1 $state" = 'copilot done' ] && state=working ;;
esac
# First, so that whoever reads the report finds the conversation it is of.
case $found in
  *'"agentId":'*) ;;
  *)
    id=${found#*'"session'}
    id=${id#*:}
    id=${id#*'"'}
    printf '%s %s\n' "$3" "${id%%'"'*}" >"${file%report}conversation"
    ;;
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
    pub(crate) fn word(self) -> &'static str {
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

/// Why Ruca cannot follow this agent in a terminal.
pub(crate) const UNTOLD: &str = "This agent does not report terminal runs to Ruca.";

/// Whether this agent says its state in a terminal reliably enough for an automation to wait
/// for its end. Tried live with Claude Code 2.1.358, Codex 0.180.0 and OpenCode 1.19.6. OpenCode 2
/// has the same name here. Copilot and Gemini use their status hooks. A run whose
/// agent never reports asks for the user and is given up after six hours.
pub(crate) fn tells(agent: &str) -> bool {
    AGENTS.contains(&agent)
}

/// Why nobody would hear in this profile that the agent is done in a terminal, if so.
pub fn unavailable(profile: &Path, provider: Provider) -> Option<&'static str> {
    let agent = provider.name();
    let silent = match agent {
        "claude" | "copilot" | "gemini" => !has_script(profile),
        "opencode" => !profile.join(SCRIPTS).join(PLUGIN_CONFIG).exists(),
        _ => false,
    };
    if !tells(agent) {
        Some(UNTOLD)
    } else if cfg!(windows) {
        Some("On Windows, Ruca cannot tell when an agent is done in a terminal.")
    } else if silent {
        Some(
            "Turn on Agent status hooks in Settings: they tell Ruca when this agent is done in a terminal.",
        )
    } else {
        None
    }
}

/// Puts the script the hooks run into the profile, or takes it away, which silences them.
pub fn set_script(profile: &Path, on: bool) -> io::Result<()> {
    set_file(profile, SCRIPT, STATUS, on)
}

/// The same for the plugin of OpenCode, which needs no change to the user's own config.
pub fn set_plugin(profile: &Path, on: bool) -> io::Result<()> {
    let config = format!("{{\"plugin\":[\"./{PLUGIN}\"]}}\n");
    set_file(profile, PLUGIN_CONFIG, &config, on)?;
    let plugin = include_str!("agent_report/opencode.js");
    set_file(profile, PLUGIN, plugin, on)
}

fn set_file(profile: &Path, name: &str, text: &str, on: bool) -> io::Result<()> {
    let folder = profile.join(SCRIPTS);
    let file = folder.join(name);
    if !on {
        return match fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let folder = owner_directory(&folder)?;
    if fs::read(&file).is_ok_and(|old| old == text.as_bytes()) {
        return Ok(());
    }
    // Replaced whole: an agent may be reading it.
    let mut partial = tempfile::NamedTempFile::new_in(folder)?;
    partial.write_all(text.as_bytes())?;
    partial.persist(file)?;
    Ok(())
}

/// Tells OpenCode in a new terminal of the plugin. A config the user named there wins.
pub(crate) fn offer_plugin(command: &mut Command, profile: &Path, named: Option<OsString>) {
    // Ruca itself can run in a terminal of another profile.
    let ours = Path::new(SCRIPTS).join(PLUGIN_CONFIG);
    if named.is_some_and(|path| !Path::new(&path).ends_with(&ours)) {
        return;
    }
    let config = profile.join(ours);
    if config.exists() {
        command.env(PLUGIN_VARIABLE, config);
    } else {
        command.env_remove(PLUGIN_VARIABLE);
    }
}

/// The agent that says its state to the terminal, unasked and by itself.
pub const TERMINAL_AGENT: &str = "codex";

/// What [`TERMINAL_AGENT`] says in `OSC 7501`, whose body is `state=blocked:app=codex` and the
/// like: its state, or nothing any more when it leaves. `None` when this says nothing of it.
/// Any program can print one, so no text of it is passed on.
pub fn from_terminal(body: &[u8]) -> Option<Option<State>> {
    said_in_terminal(body).map(|said| said.map(|(state, _)| state))
}

/// The same, and whether it is done because of an error.
pub(crate) fn said_in_terminal(body: &[u8]) -> Option<Option<(State, bool)>> {
    let pairs = || {
        body.split(|b| *b == b':').filter_map(|pair| {
            let at = pair.iter().position(|b| *b == b'=')?;
            Some((&pair[..at], &pair[at + 1..]))
        })
    };
    let find = |name: &[u8]| {
        pairs()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    };
    // One with an ID is of something below the agent. It asks for that itself.
    if find(b"id").is_some() {
        return None;
    }
    let word = find(b"state")?;
    let state = match word {
        b"clear" => return Some(None),
        b"idle" => State::Idle,
        b"working" => State::Working,
        b"blocked" => State::Waiting,
        b"done" | b"error" => State::Done,
        _ => return None,
    };
    (find(b"app")? == TERMINAL_AGENT.as_bytes()).then_some(Some((state, word == b"error")))
}

/// Whether an agent in this session says that it works or asks something. After a run's end that
/// is a turn it began by itself, when a command it left in the background ended.
pub(crate) fn at_work(session: &Session) -> bool {
    let mut reports = Reports::default();
    reports.poll(session);
    let state = reports.current().map(|report| report.state);
    // Codex says it only to the terminal, where the session's worker notes it.
    matches!(state, Some(State::Working | State::Waiting)) || session.agent_works().unwrap_or(false)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub agent: &'static str,
    pub state: State,
    /// It is done because of an error.
    pub failed: bool,
    /// The user's conversation it has open, where it says so: a UUID, or an ID of OpenCode's.
    pub conversation: Option<String>,
    pub(crate) pid: u32,
}

fn parse(text: &str) -> Option<Report> {
    // Two hooks can write at once and leave more behind the line.
    let mut words = text.split_once('\n')?.0.split(' ');
    let word = words.next()?;
    let state = match word {
        "idle" => State::Idle,
        "working" => State::Working,
        "waiting" | "child-waiting" => State::Waiting,
        "done" | "failed" => State::Done,
        _ => return None,
    };
    let failed = word == "failed";
    let pid = words.next()?.parse().ok()?;
    let name = words.next()?;
    let agent = AGENTS.iter().find(|agent| **agent == name)?;
    words.next().is_none().then_some(Report {
        agent,
        state,
        failed,
        conversation: None,
        pid,
    })
}

/// Whether what is typed now would not be a message to the agent in the session kept in this
/// folder: it asked something, its last word is just being written, or OpenCode has no
/// conversation's prompt open.
pub(crate) fn takes_no_message(directory: &Path) -> bool {
    let mut text = String::new();
    private::ownership_file(&directory.join(REPORT), false)
        .and_then(|file| file.take(LIMIT).read_to_string(&mut text))
        .is_err()
        || parse(&text).is_none_or(|report| {
            report.state == State::Waiting
                || report.agent == OPENCODE && conversation(directory, &report).is_none()
        })
}

/// The conversation the agent of this report has open.
fn conversation(directory: &Path, report: &Report) -> Option<String> {
    let file = private::ownership_file(&directory.join(CONVERSATION), false).ok()?;
    let mut text = String::new();
    file.take(LIMIT).read_to_string(&mut text).ok()?;
    let (named, id) = text.split_once('\n')?.0.split_once(' ')?;
    if named.parse() != Ok(report.pid) {
        None
    } else if report.agent == OPENCODE {
        let rest = id.strip_prefix("ses_")?;
        rest.bytes()
            .all(|b| b.is_ascii_alphanumeric())
            .then(|| id.into())
    } else {
        id.parse().ok().map(|id: Uuid| id.to_string())
    }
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
        self.current.clone()
    }

    /// When the last report was written.
    pub(crate) fn written(&self) -> Option<SystemTime> {
        self.seen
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
        self.poll_with_codex_threads(session, false)
    }

    /// A Codex hook can be shared by several profiles. Only open its ID
    /// file on behalf of a profile that asked to follow Codex conversations.
    pub fn poll_with_codex_threads(&mut self, session: &Session, codex: bool) -> Option<bool> {
        if !codex
            && let Some(report) = &mut self.current
            && report.agent == TERMINAL_AGENT
        {
            report.conversation = None;
        }
        let fresh = self.take(session, codex);
        // Killed, or gone without a word.
        if let Some(report) = &self.current
            && self.above(report.pid).is_none()
        {
            self.current = None;
            return None;
        }
        // Its state stays the same when the user goes to another page.
        if let Some(report) = &mut self.current
            && (report.agent == OPENCODE
                || (codex && report.agent == TERMINAL_AGENT && report.conversation.is_none()))
        {
            report.conversation = conversation(&session.directory, report);
        }
        fresh
    }

    fn take(&mut self, session: &Session, codex: bool) -> Option<bool> {
        // Refuses a link, a pipe and a file others can write.
        let file = private::ownership_file(&session.directory.join(REPORT), false).ok()?;
        let at = file.metadata().and_then(|meta| meta.modified()).ok()?;
        if self.seen == Some(at) {
            return None;
        }
        let mut text = String::new();
        file.take(LIMIT).read_to_string(&mut text).ok()?;
        // Read between the two steps of a write: whole at the next look.
        let mut report = parse(&text)?;
        if self.root.is_none() {
            self.root = resources::program(session).ok().flatten();
        }
        // While the session starts nobody can tell whose report it is: it is read again.
        self.root?;
        // Any program can write here, but only for an agent that runs in this terminal.
        let above = self.above(report.pid);
        self.seen = Some(at);
        let above = above?;
        // An agent that another one started does not speak for it.
        if self.current.as_ref().is_some_and(|c| {
            c.pid != report.pid && above.contains(&c.pid) && self.above(c.pid).is_some()
        }) {
            return None;
        }
        // Another agent, or the next hook, can be writing there right now.
        let known = self
            .current
            .take()
            .filter(|c| c.pid == report.pid && c.agent == report.agent);
        if report.agent != TERMINAL_AGENT || codex {
            report.conversation = conversation(&session.directory, &report)
                .or_else(|| known.and_then(|c| c.conversation));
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
