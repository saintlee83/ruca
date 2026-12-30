//! Variables of the user's login shell for chat agents: an app started from the Finder or a
//! launcher lacks what the shell profile exports. Only a process that calls `read` has them, and
//! their values stay in memory and in the environment of the turns and terminal runs it starts.
//! The window signs in to GitHub with one that names a token, as `gh` would.
use super::*;
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
};

/// Orca's baseline is these and PATH, which every agent gets from `agents::search_path`, and
/// `AGENT_SOCKET`. They say nothing private, so every turn gets them.
const OPEN: [&str; 3] = ["LANG", "LC_ALL", "LC_CTYPE"];
/// It gives access, as the variables the user names may.
const AGENT_SOCKET: &str = "SSH_AUTH_SOCK";
/// Goes before a variable that is only for the agent, so that it does not change the turn's worker.
const PREFIX: &str = "RUCA_CHAT_SHELL_";
/// As Orca, which measured 6 to 7 s for a usual shell with nvm, conda or a large prompt.
const LIMIT: Duration = Duration::from_secs(10);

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
    /// A reading has given a PATH that nobody has looked at yet.
    fresh: bool,
}

static SHELL: Mutex<Shell> = Mutex::new(Shell {
    names: Vec::new(),
    variables: BTreeMap::new(),
    status: Status::Unread,
    fresh: false,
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
    #[cfg(windows)]
    let upper = name.to_ascii_uppercase();
    #[cfg(windows)]
    let name = upper.as_str();
    #[cfg(windows)]
    if [
        "SYSTEMROOT",
        "COMSPEC",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "WINDIR",
        "PATHEXT",
    ]
    .contains(&name)
    {
        return true;
    }
    name.starts_with("RUCA_")
        || name.starts_with("ORCA_")
        || ["PATH", AGENT_SOCKET].contains(&name)
        || [&OPEN, SESSION, PLACE].iter().any(|l| l.contains(&name))
}

/// Only names are offered for review. An export added later never acquires access on its own.
pub fn exported_names() -> Vec<String> {
    shell()
        .variables
        .keys()
        .filter(|key| is_name(key) && !is_reserved(key))
        .cloned()
        .collect()
}

fn lookup<'a>(vars: &'a Variables, name: &str) -> Option<&'a OsString> {
    #[cfg(windows)]
    let name = name.to_ascii_uppercase();
    #[cfg(windows)]
    let name = name.as_str();
    vars.get(name)
}

/// The variables to pass besides the baseline, from the next turn on.
pub fn choose(names: &[String]) {
    shell().names = names.to_vec();
}

/// The shell's folders first, then this process's own.
fn joined(path: &OsStr, own: &OsStr) -> Option<OsString> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for path in env::split_paths(path).chain(env::split_paths(own)) {
        if path.is_absolute() && !paths.contains(&path) {
            paths.push(path);
        }
    }
    env::join_paths(paths).ok().filter(|path| !path.is_empty())
}

/// What there is to go on with while no login shell was read: this process's own PATH, and after it
/// the folders where programs usually are.
fn fallback(own: &OsStr) -> Variables {
    let usual = if cfg!(windows) { vec![] } else { usual() };
    let path = env::join_paths(env::split_paths(own).chain(usual));
    path.map(|path| ("PATH".to_owned(), path))
        .into_iter()
        .collect()
}

/// Orca's list, with Cargo's folder.
fn usual() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
    ]
    .map(PathBuf::from)
    .into();
    if cfg!(target_os = "linux") {
        paths.extend(["/snap/bin", "/home/linuxbrew/.linuxbrew/bin"].map(PathBuf::from));
    }
    paths.extend(["/nix/var/nix/profiles/default/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    let pnpm = if cfg!(target_os = "macos") {
        "Library/pnpm"
    } else {
        ".local/share/pnpm"
    };
    let home = dirs::home_dir().filter(|home| home.is_absolute());
    paths.extend(home.into_iter().flat_map(|home| {
        [
            "bin",
            ".local/bin",
            ".cargo/bin",
            ".nix-profile/bin",
            ".volta/bin",
            ".asdf/shims",
            ".local/share/mise/shims",
            pnpm,
            ".yarn/bin",
            ".bun/bin",
            ".opencode/bin",
            ".vite-plus/bin",
            ".grok/bin",
            ".minimax-code/bin",
        ]
        .map(|dir| home.join(dir))
    }));
    if cfg!(target_os = "macos") {
        paths.push("/opt/local/bin".into());
    }
    paths
}

/// The SSH agent for Ruca's own Git, if it is not the one this process has. That one wins, except
/// for the one that macOS gives to every app: nobody chose it, and a profile that names another,
/// as for 1Password or gpg-agent, would never have an effect in an app from the Dock.
fn agent_socket(shell: Option<&OsString>, own: Option<OsString>) -> Option<OsString> {
    let system = |own: &OsString| own.to_string_lossy().contains("/com.apple.launchd.");
    let chosen = own.is_some_and(|own| !own.is_empty() && !system(&own));
    shell.filter(|set| !set.is_empty() && !chosen).cloned()
}

/// Starts the login shell once in the background, and calls `done` after it. A later call reads
/// a changed profile.
pub fn read(done: impl FnOnce() + Send + 'static) {
    let mut shell_now = shell();
    if shell_now.status == Status::Reading {
        return;
    }
    shell_now.status = Status::Reading;
    drop(shell_now);
    thread::spawn(move || {
        #[cfg(windows)]
        let cli = PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        #[cfg(unix)]
        let cli = ruca_terminal::default_shell();
        let found = capture(&cli, LIMIT);
        let mut shell = shell();
        let own = env::var_os("PATH").unwrap_or_default();
        let (variables, status) = match found {
            Ok(variables) => (Some(variables), Status::Read),
            Err(why) => {
                let none = shell.variables.is_empty();
                (none.then(|| fallback(&own)), Status::Failed(why))
            }
        };
        shell.status = status;
        if let Some(variables) = variables {
            if let Some(path) = variables.get("PATH").and_then(|path| joined(path, &own)) {
                ruca_workspace::set_git_search_path(path.clone());
                ruca_terminal::agents::set_search_path(path);
            }
            let agent = agent_socket(variables.get(AGENT_SOCKET), env::var_os(AGENT_SOCKET));
            ruca_workspace::set_git_ssh_agent(agent);
            shell.variables = variables;
            shell.fresh = true;
        }
        drop(shell);
        DONE.notify_all();
        done();
    });
}

/// Whether agents, editors and helpers of Git may be found that were not before. True once after each reading.
pub fn take_fresh() -> bool {
    std::mem::take(&mut shell().fresh)
}

/// A reading that still runs ends at its time limit.
fn settled() -> MutexGuard<'static, Shell> {
    DONE.wait_timeout_while(shell(), LIMIT + Duration::from_secs(1), |shell| {
        shell.status == Status::Reading
    })
    .unwrap_or_else(PoisonError::into_inner)
    .0
}

/// Waits for a reading that still runs, so not on the thread that draws. Whether there was one:
/// a failed one adds folders to the PATH too.
pub fn settle() -> bool {
    settled().status != Status::Unread
}

pub fn status() -> Status {
    shell().status
}

/// Whether the shell sets this variable. Its value is not for display.
pub fn is_set(name: &str) -> bool {
    lookup(&shell().variables, name).is_some()
}

/// The value of one variable, for this process itself. Waits for a reading that still runs, so not
/// on the thread that draws. None in a process that never read the shell.
pub fn variable(name: &str) -> Option<OsString> {
    lookup(&settled().variables, name).cloned()
}

/// What an agent gets besides PATH. `shared` is false for a chat with an account of its own and
/// for a handed-over task, which get nothing that could give access.
fn select(variables: &Variables, names: &[String], shared: bool) -> Vec<(String, OsString)> {
    let named = names.iter().map(String::as_str);
    let named = named.filter(|name| is_name(name) && !is_reserved(name));
    let private = named.chain([AGENT_SOCKET]).filter(|_| shared);
    OPEN.into_iter()
        .chain(private)
        .filter_map(|name| Some((name.to_owned(), lookup(variables, name)?.clone())))
        .collect()
}

/// The value of one variable, if the agents of chats get it from the shell. Waits for nothing.
pub fn lent(name: &str) -> Option<OsString> {
    let shell = shell();
    let mut lent = select(&shell.variables, &shell.names, true).into_iter();
    lent.find(|(lent, _)| {
        if cfg!(windows) {
            lent.eq_ignore_ascii_case(name)
        } else {
            lent == name
        }
    })
    .map(|(_, value)| value)
}

/// For an agent that this process starts without a worker.
pub(super) fn lend(cmd: &mut Command, shared: bool) {
    let shell = shell();
    cmd.envs(select(&shell.variables, &shell.names, shared));
    if let Some(path) = ruca_terminal::agents::search_path() {
        cmd.env("PATH", path);
    }
}

/// Gives the agent what its worker was started with for it.
pub(super) fn apply(cmd: &mut Command) {
    bots::own_tools::launch::without_another_bots(cmd);
    for (key, value) in env::vars_os() {
        if let Some(name) = key.to_str().and_then(|key| key.strip_prefix(PREFIX)) {
            cmd.env(name, value).env_remove(&key);
        }
        // The turn reads these itself, for its bot's tools.
        if key
            .to_string_lossy()
            .starts_with(bots::own_tools::launch::PREFIX)
        {
            cmd.env_remove(&key);
        }
    }
}

/// What the terminal of an automation's run is started with, which has nothing between it and its
/// agent. As for a turn, the host and the command line give none.
pub(super) fn of_terminal() -> Vec<(OsString, OsString)> {
    if status() == Status::Unread {
        return Vec::new();
    }
    let shell = settled();
    select(&shell.variables, &shell.names, true)
        .into_iter()
        .map(|(name, value)| (name.into(), value))
        .collect()
}

impl Chats {
    /// What the worker of `turn` is started with, for `apply`.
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
        let shell = settled();
        let tools = self.lent_to_tools(turn, |name| lookup(&shell.variables, name).cloned())?;
        let tools = tools.into_iter().map(|(name, value)| (name.into(), value));
        Ok(select(&shell.variables, &shell.names, shared)
            .into_iter()
            .map(|(name, value)| match OPEN.contains(&name.as_str()) {
                // An account's agent takes these from the worker.
                true => (name.into(), value),
                false => (format!("{PREFIX}{name}").into(), value),
            })
            .chain(tools)
            .collect())
    }
}

/// On Windows the user explicitly requests a reading from Settings. Use the system's own
/// PowerShell even if the terminal is set to a different program. No command is built from
/// variable names or values. Writing the bytes ourselves avoids the console's code page.
#[cfg(windows)]
const POWERSHELL: &str = r#"
$nul = [string][char]0
$stream = [Console]::OpenStandardOutput()
$utf8 = [Text.Encoding]::UTF8
function Write-RucaVariable([string] $record) {
    $chunk = $utf8.GetBytes($record)
    $stream.Write($chunk, 0, $chunk.Length)
}
Write-RucaVariable ($nul + 'RUCA_ENV_START' + [char]0)
foreach ($v in [Environment]::GetEnvironmentVariables().GetEnumerator()) {
    Write-RucaVariable ($v.Key + '=' + $v.Value + [char]0)
}
Write-RucaVariable ($nul + 'RUCA_ENV_END' + [char]0)
$stream.Flush()
"#;

/// What the shell exports after its profile, read without a terminal. A program left running
/// by a profile may keep the pipe open. Read only as far as the end marker.
fn capture(shell: &Path, limit: Duration) -> Result<Variables, &'static str> {
    use std::sync::mpsc;
    #[cfg(windows)]
    if !shell.is_absolute() {
        return Err("Windows PowerShell could not be found.");
    }
    let mut command = Command::new(shell);
    #[cfg(windows)]
    command.args(["-NoLogo", "-NonInteractive", "-Command", POWERSHELL]);
    #[cfg(unix)]
    command.args([
        "-ilc",
        r"printf '\000RUCA_ENV_START\000'; /usr/bin/env -0; printf '\000RUCA_ENV_END\000'",
    ]);
    command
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
    #[cfg(windows)]
    let job = {
        use std::os::windows::io::AsRawHandle;
        crate::worker::process_tree(child.as_raw_handle()).ok()
    };
    let pipe = child.stdout.take().expect("the output is piped");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(parse(pipe)));
    let found = rx.recv_timeout(limit);
    #[cfg(windows)]
    {
        drop(job);
        let _ = child.kill();
    }
    #[cfg(unix)]
    // SAFETY: the shell leads this group and is not reaped yet.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.wait();
    found.unwrap_or(Err("Your login shell did not finish in 10 seconds."))
}

fn parse(mut output: impl Read) -> Result<Variables, &'static str> {
    #[cfg(unix)]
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
            if !is_name(name) {
                return None;
            }
            #[cfg(unix)]
            let pair = (name.to_owned(), OsStr::from_bytes(&entry[at + 1..]).into());
            #[cfg(windows)]
            let pair = (
                name.to_ascii_uppercase(),
                std::str::from_utf8(&entry[at + 1..]).ok()?.into(),
            );
            Some(pair)
        })
        .collect())
}

#[cfg(test)]
mod tests;
