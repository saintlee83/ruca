//! Variables of the user's login shell for chat agents: an app started from the Finder or a
//! launcher lacks what the shell profile exports. Only a process that calls `read` has them, and
//! their values stay in memory and in the environment of the turns it starts.
use super::*;
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
};

/// Orca's baseline. These say nothing private, so every turn gets them.
const OPEN: [&str; 4] = ["PATH", "LANG", "LC_ALL", "LC_CTYPE"];
/// The rest of Orca's baseline. It gives access, as the variables the user names may.
const AGENT_SOCKET: &str = "SSH_AUTH_SOCK";
/// Goes before a variable that is only for the agent, so that it does not change the turn's worker.
const PREFIX: &str = "RUCA_CHAT_SHELL_";
const LIMIT: Duration = Duration::from_secs(5);

/// What Orca never takes over, because it belongs to the agent session that started the app.
const SESSION: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDE_CODE_HOST_SESSION_ID",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_DESKTOP_APP_VERSION",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
    "CLAUDE_AGENT_SDK_VERSION",
    "CODEX_THREAD_ID",
    "CODEX_SESSION_ID",
    "CODEX_TOOL_CALL_ID",
    "CODEX_VERSION",
    "CODEX_CI",
    "CODEX_PERMISSION_PROFILE",
    "CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS",
    "CODEX_PLUGIN_METRICS_OUTPUT",
    "CODEX_WINDOWS_REGISTERED_CORE",
];
/// Where Ruca runs an agent and which account and session files it uses.
const PLACE: &[&str] = &["HOME", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "PWD", "OLDPWD"];

type Variables = BTreeMap<String, OsString>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Unread,
    Reading,
    Read,
    /// Why the last reading gave nothing. An earlier one is still used.
    Failed(&'static str),
}

struct Shell {
    names: Vec<String>,
    variables: Variables,
    status: Status,
}

static SHELL: Mutex<Shell> = Mutex::new(Shell {
    names: Vec::new(),
    variables: BTreeMap::new(),
    status: Status::Unread,
});
static DONE: Condvar = Condvar::new();

fn shell() -> MutexGuard<'static, Shell> {
    SHELL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One whole variable name, as a shell would accept it.
pub fn is_name(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_ascii_digit())
        && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Whether Ruca passes or sets this variable itself, so that naming it does nothing.
pub fn is_reserved(name: &str) -> bool {
    name.starts_with("RUCA_")
        || name.starts_with("ORCA_")
        || name == AGENT_SOCKET
        || [&OPEN, SESSION, PLACE].iter().any(|l| l.contains(&name))
}

/// The variables to pass besides the baseline, from the next turn on.
pub fn choose(names: &[String]) {
    shell().names = names.to_vec();
}

/// Starts the login shell once in the background. A later call reads a changed profile.
pub fn read() {
    let mut shell_now = shell();
    if shell_now.status == Status::Reading {
        return;
    }
    shell_now.status = Status::Reading;
    drop(shell_now);
    thread::spawn(|| {
        let found = capture(&ruca_terminal::default_shell(), LIMIT);
        let mut shell = shell();
        shell.status = match found {
            Ok(variables) => {
                shell.variables = variables;
                Status::Read
            }
            Err(why) => Status::Failed(why),
        };
        drop(shell);
        DONE.notify_all();
    });
}

pub fn status() -> Status {
    shell().status
}

/// Whether the shell sets this variable. Its value is not for display.
pub fn is_set(name: &str) -> bool {
    shell().variables.contains_key(name)
}

/// What a turn's worker is started with. `shared` is false for a chat with an account of its own
/// and for a handed-over task, which get nothing that could give access.
fn select(
    variables: &Variables,
    names: &[String],
    own_path: &OsStr,
    shared: bool,
) -> Vec<(OsString, OsString)> {
    let mut chosen = Vec::new();
    for name in OPEN {
        let Some(value) = variables.get(name) else {
            continue;
        };
        let mut value = value.clone();
        if name == "PATH" {
            let mut paths: Vec<PathBuf> = Vec::new();
            for path in env::split_paths(&value).chain(env::split_paths(own_path)) {
                if path.is_absolute() && !paths.contains(&path) {
                    paths.push(path);
                }
            }
            match env::join_paths(paths) {
                Ok(joined) if !joined.is_empty() => value = joined,
                _ => continue,
            }
        }
        chosen.push((name.into(), value));
    }
    if shared {
        let names = names.iter().map(String::as_str);
        for name in names.filter(|n| is_name(n) && !is_reserved(n)) {
            if let Some(value) = variables.get(name) {
                chosen.push((format!("{PREFIX}{name}").into(), value.clone()));
            }
        }
        if let Some(value) = variables.get(AGENT_SOCKET) {
            chosen.push((format!("{PREFIX}{AGENT_SOCKET}").into(), value.clone()));
        }
    }
    chosen
}

/// Gives the agent what its worker was started with for it.
pub(super) fn apply(cmd: &mut Command) {
    for (key, value) in env::vars_os() {
        if let Some(name) = key.to_str().and_then(|key| key.strip_prefix(PREFIX)) {
            cmd.env(name, value).env_remove(&key);
        }
    }
}

impl Chats {
    /// Waits for a reading that still runs, which ends at its time limit.
    pub(super) fn shell_environment(&self, turn: Uuid) -> io::Result<Vec<(OsString, OsString)>> {
        // The host and the command line never read the shell.
        if status() == Status::Unread {
            return Ok(Vec::new());
        }
        let shared = self
            .db
            .query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM chat_provider_accounts a WHERE a.chat=t.chat)
                    AND NOT EXISTS(SELECT 1 FROM bot_handoffs h WHERE h.turn=t.number)
                 FROM turns t WHERE t.session=?",
                [turn.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let own_path = env::var_os("PATH").unwrap_or_default();
        let shell = DONE
            .wait_timeout_while(shell(), LIMIT + Duration::from_secs(1), |shell| {
                shell.status == Status::Reading
            })
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        Ok(select(&shell.variables, &shell.names, &own_path, shared))
    }
}

#[cfg(windows)]
fn capture(_: &Path, _: Duration) -> Result<Variables, &'static str> {
    Err("Ruca does not read a shell profile on Windows.")
}

/// What `shell` exports after its profile, read without a terminal. Whatever the profile started
/// is stopped with the shell.
#[cfg(unix)]
fn capture(shell: &Path, limit: Duration) -> Result<Variables, &'static str> {
    use std::sync::mpsc;
    let mut command = Command::new(shell);
    command
        .args([
            "-ilc",
            r"printf '\000RUCA_ENV_START\000'; /usr/bin/env -0; printf '\000RUCA_ENV_END\000'",
        ])
        // A folder of the user's can change the environment through a directory hook.
        .current_dir(
            dirs::home_dir()
                .filter(|home| home.is_dir())
                .unwrap_or_else(|| "/".into()),
        )
        .env("RUCA_SHELL_PATH_PROBE", "1")
        .env("ORCA_SHELL_PATH_PROBE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::detach(&mut command);
    let mut child = command
        .spawn()
        .map_err(|_| "Your login shell could not be started.")?;
    let pipe = child.stdout.take().expect("the output is piped");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(parse(pipe)));
    let found = rx.recv_timeout(limit);
    // SAFETY: the shell leads this group and is not reaped yet.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.wait();
    found.unwrap_or(Err("Your login shell did not finish in 5 seconds."))
}

#[cfg(unix)]
fn parse(mut output: impl Read) -> Result<Variables, &'static str> {
    use std::os::unix::ffi::OsStrExt;
    const START: &[u8] = b"\0RUCA_ENV_START\0";
    const END: &[u8] = b"\0RUCA_ENV_END\0";
    const BYTES: usize = 2 * 1024 * 1024;
    let position = |all: &[u8], mark: &[u8]| all.windows(mark.len()).position(|w| w == mark);
    let mut all = Vec::new();
    let mut chunk = [0; 8192];
    // The end is awaited rather than the pipe's: a program the profile left behind can hold that.
    let end = loop {
        let read = match output.read(&mut chunk) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            read => read.unwrap_or(0),
        };
        if read == 0 {
            return Err("Your login shell ended before it listed its variables.");
        }
        let from = all.len().saturating_sub(END.len());
        all.extend_from_slice(&chunk[..read]);
        if let Some(at) = position(&all[from..], END) {
            break from + at;
        }
        if all.len() > BYTES {
            return Err("Your login shell printed too much.");
        }
    };
    let start = position(&all[..end], START)
        .ok_or("Your login shell ended before it listed its variables.")?
        + START.len();
    Ok(all[start..end]
        .split(|byte| *byte == 0)
        .filter_map(|entry| {
            let at = entry.iter().position(|byte| *byte == b'=')?;
            let name = std::str::from_utf8(&entry[..at]).ok()?;
            is_name(name).then(|| (name.to_owned(), OsStr::from_bytes(&entry[at + 1..]).into()))
        })
        .collect())
}

#[cfg(test)]
mod tests;
