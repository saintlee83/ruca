//! The sign-in of requests to github.com while no account is chosen: a variable or, in the window,
//! the login of the user's own GitHub CLI. `gh` keeps the token. Ruca holds it in memory only, and
//! gives it to no program that it starts.
use super::{
    GhLogin, References, Service,
    gh_login::{self, GITHUB, WAIT},
};
use crate::{ProjectKind, Store, invalid};
use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, Instant, SystemTime},
};

const KEYS: [&str; 2] = ["GH_TOKEN", "GITHUB_TOKEN"];

type Shell = fn(&str) -> Option<OsString>;

/// Reads a variable of the login shell. Set in the window only, where the user decides about each
/// request. The host, the command line and workers go on with what they were given.
static WINDOW: OnceLock<Shell> = OnceLock::new();

/// Lets this process use the login of the GitHub CLI. `shell` reads a variable of the user's login
/// shell, and may wait for it: so no sign-in is looked up on the thread that draws.
pub fn use_in_window(shell: Shell) {
    let _ = WINDOW.set(shell);
}

fn shell(name: &str) -> Option<OsString> {
    WINDOW.get()?(name).filter(|value| !value.is_empty())
}

/// Returns once the login shell was read, if this is the window and it is being read.
pub(crate) fn await_shell() {
    shell("SSH_AUTH_SOCK");
}

/// A variable of this process, else the login shell's: an app started from the Dock has few.
pub(crate) fn variable(name: &str) -> Option<OsString> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .or_else(|| shell(name))
}

enum Source {
    Environment(&'static str),
    Shell(&'static str),
    Gh,
}

/// The sign-in without a chosen account. The error says what to do for one.
fn own() -> io::Result<(Source, String)> {
    // `gh` takes GH_TOKEN for a company on ghe.com too, where GH_HOST then leads.
    let company = |host: Option<OsString>| {
        host.is_some_and(|host| {
            let host = host.to_string_lossy().to_ascii_lowercase();
            host.trim_end().ends_with(".ghe.com")
        })
    };
    let here = company(env::var_os("GH_HOST"));
    let set = |value: &String| !value.is_empty();
    for key in KEYS.into_iter().filter(|_| !here) {
        if let Some(token) = env::var(key).ok().filter(set) {
            return Ok((Source::Environment(key), token));
        }
    }
    if WINDOW.get().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "choose an account with ruca account, or set GH_TOKEN or GITHUB_TOKEN",
        ));
    }
    // The profile can have the company's token without its host, which came from a folder's own.
    let theirs =
        |token: &String| here && KEYS.iter().any(|key| env::var(key).as_ref() == Ok(token));
    let there = company(shell("GH_HOST"));
    for key in KEYS.into_iter().filter(|_| !there) {
        let token = shell(key).and_then(|value| value.into_string().ok());
        if let Some(token) = token.filter(|token| !theirs(token)) {
            return Ok((Source::Shell(key), token));
        }
    }
    let token = remembered(None, || {
        ask_gh(&folders(), &projects(&Store::open_default()?)?, WAIT)
    })?;
    Ok((Source::Gh, token))
}

pub(crate) fn token() -> Option<String> {
    own().ok().map(|(_, token)| token)
}

/// What to do for a sign-in, as the end of a sentence without its full stop.
pub(crate) fn way() -> String {
    match own() {
        Ok(_) => "one was found meanwhile, try again".into(),
        Err(why) => why.to_string(),
    }
}

/// Why nothing was sent or read: GitHub takes it from a signed-in account only.
#[derive(Debug)]
pub(crate) struct Needed(String);
impl std::fmt::Display for Needed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Needed {}

/// The error of what needs a sign-in, such as "merge pull requests".
pub(crate) fn needed(what: &str) -> io::Error {
    let text = format!("Sign in to GitHub to {what}: {}.", way());
    io::Error::new(io::ErrorKind::PermissionDenied, Needed(text))
}

type Said = Result<String, (io::ErrorKind, String)>;
/// The modification time and size of the file in which `gh` lists its logins.
type Stamp = Option<(SystemTime, u64)>;

/// Without `Debug`: it holds a token.
struct Answer {
    /// None for the active login.
    login: Option<GhLogin>,
    stamp: Stamp,
    at: Instant,
    said: Said,
}
impl Answer {
    fn lasts(&self) -> Duration {
        match &self.said {
            Err((kind, _)) if *kind != io::ErrorKind::TimedOut => Duration::from_secs(30),
            _ => Duration::from_secs(300),
        }
    }
}

struct Answers(Vec<Answer>);
static ANSWERS: Mutex<Answers> = Mutex::new(Answers(Vec::new()));

fn answers() -> MutexGuard<'static, Answers> {
    ANSWERS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Answers {
    fn get(
        &mut self,
        login: Option<&GhLogin>,
        stamp: Stamp,
        now: Instant,
        ask: impl FnOnce() -> io::Result<String>,
    ) -> Said {
        // A token from before a change is of no use, and may be of a login that is signed out.
        self.0.retain(|a| a.stamp == stamp);
        let old = self.0.iter().position(|a| a.login.as_ref() == login);
        let old = old.map(|at| self.0.swap_remove(at));
        let answer = match old {
            Some(old) if now.saturating_duration_since(old.at) < old.lasts() => old,
            old => {
                let mut said = ask().map_err(|e| (e.kind(), e.to_string()));
                // A busy computer does not sign the user out.
                if let Err((io::ErrorKind::TimedOut, _)) = said
                    && let Some(old) = old
                    && old.said.is_ok()
                {
                    said = old.said;
                }
                Answer {
                    login: login.cloned(),
                    stamp,
                    at: now,
                    said,
                }
            }
        };
        let said = answer.said.clone();
        self.0.push(answer);
        said
    }

    /// Not one that `gh` just gave: it would give the same again, for each request.
    fn refused(&mut self, token: &str, now: Instant) {
        self.0.retain(|a| {
            a.said.as_deref() != Ok(token)
                || now.saturating_duration_since(a.at) < Duration::from_secs(30)
        });
    }
}

/// The token of one of `gh`'s logins, asked for once in a while. The window alone keeps it.
/// Requests that need it at the same time wait for one answer.
pub(super) fn remembered(
    login: Option<&GhLogin>,
    ask: impl FnOnce() -> io::Result<String>,
) -> io::Result<String> {
    if WINDOW.get().is_none() {
        return ask();
    }
    // From before the question: a change meanwhile leads to another one.
    let stamp = config().and_then(|dir| {
        let file = fs::metadata(dir.join("hosts.yml")).ok()?;
        Some((file.modified().ok()?, file.len()))
    });
    answers()
        .get(login, stamp, Instant::now(), ask)
        .map_err(|(kind, text)| io::Error::new(kind, text))
}

/// GitHub answered 401 to this token, so `gh` is asked again for the next request.
pub(crate) fn refused(token: Option<&str>) {
    if let Some(token) = token {
        answers().refused(token, Instant::now());
    }
}

/// Asks `gh` again where it gave no token, as after something was changed by hand.
pub fn try_again() {
    answers().0.retain(|a| a.said.is_ok());
}

/// The folder in which `gh` keeps its settings and logins.
fn config() -> Option<PathBuf> {
    let dir = |name: &str| variable(name).map(PathBuf::from);
    let dir = dir("GH_CONFIG_DIR")
        .or_else(|| Some(dir("XDG_CONFIG_HOME")?.join("gh")))
        .or_else(|| Some(dir("APPDATA").filter(|_| cfg!(windows))?.join("GitHub CLI")))
        .or_else(|| Some(gh_login::home()?.join(".config/gh")))?;
    dir.is_absolute().then_some(dir)
}

/// The logins that `gh` has for github.com, the active one first. Only their names are used of its
/// file, and it is only read in the window.
pub fn logins() -> Vec<String> {
    let dir = WINDOW.get().and_then(|_| config());
    let text = dir.and_then(|dir| fs::read_to_string(dir.join("hosts.yml")).ok());
    text.map_or_else(Vec::new, |text| logins_in(&text))
}

fn logins_in(hosts: &str) -> Vec<String> {
    let Ok(hosts) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(hosts) else {
        return Vec::new();
    };
    let host = &hosts[GITHUB];
    let active = host["user"].as_str();
    let users = host["users"].as_mapping().into_iter().flatten();
    let users = users.filter_map(|(user, _)| user.as_str());
    let mut names: Vec<String> = Vec::new();
    for user in active.into_iter().chain(users) {
        if gh_login::is_user(user) && names.iter().all(|known| known != user) {
            names.push(user.to_owned());
        }
    }
    names
}

/// The PATH of the login shell and of this process, without what depends on where Ruca started.
pub(super) fn folders() -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for path in [shell("PATH"), env::var_os("PATH")].into_iter().flatten() {
        for dir in env::split_paths(&path) {
            if dir.is_absolute() && !folders.contains(&dir) {
                folders.push(dir);
            }
        }
    }
    folders
}

pub(super) fn projects(store: &Store) -> io::Result<Vec<PathBuf>> {
    let projects = store.list()?.into_iter();
    let projects = projects.filter(|project| project.kind == ProjectKind::Git);
    Ok(projects.map(|project| project.path).collect())
}

/// The programs named `gh` that Ruca may run by itself, in the order of the PATH.
fn installed(folders: &[PathBuf], projects: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    let found: Vec<_> = folders
        .iter()
        .filter_map(|dir| crate::diagnostics::locate("gh", dir.as_os_str()))
        .collect();
    let missing = found.is_empty();
    let trusted = found.into_iter();
    let trusted: Vec<_> = trusted
        .filter(|gh| gh_login::trusted(gh, projects))
        .collect();
    if missing {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "install the GitHub CLI (cli.github.com) and run gh auth login in a terminal, or set GH_TOKEN or GITHUB_TOKEN",
        ));
    }
    if trusted.is_empty() {
        return Err(invalid(
            "the gh on your PATH is in a project or can be changed by others, so Ruca does not run it. Install the GitHub CLI from cli.github.com, or set GH_TOKEN or GITHUB_TOKEN",
        ));
    }
    Ok(trusted)
}

/// The runtime on the checked PATH is part of the review even on Unix,
/// where the package manager starts it via the executable's own shebang.
pub fn npm_installer(store: &Store) -> io::Result<(std::process::Command, PathBuf)> {
    let projects: Vec<_> = store.list()?.into_iter().map(|p| p.path).collect();
    npm_from(&folders(), &projects, cfg!(windows))
}

fn npm_from(
    folders: &[PathBuf],
    projects: &[PathBuf],
    windows: bool,
) -> io::Result<(std::process::Command, PathBuf)> {
    let runtime = if windows { "node.exe" } else { "node" };
    let dirs: Vec<_> = folders
        .iter()
        .filter_map(|p| crate::canonical_path(p).ok())
        .filter(|p| gh_login::out_of_reach(&p.join(runtime), projects))
        .collect();
    let search = env::join_paths(&dirs).map_err(io::Error::other)?;
    let missing = || {
        invalid(
            "Could not find Node.js and npm outside the project folders. Install Node.js or use the agent’s own instructions.",
        )
    };
    // PATHEXT may prefer a node.cmd shim or another interpreter. Windows
    // installations need the actual node.exe beside their copy of npm.
    let node = if windows {
        dirs.iter()
            .map(|dir| dir.join(runtime))
            .find(|file| file.is_file())
    } else {
        crate::diagnostics::locate(runtime, &search)
    }
    .filter(|p| gh_login::trusted(p, projects))
    .ok_or_else(missing)?;
    let mut cmd = if windows {
        let npm = node
            .parent()
            .map(|parent| parent.join("node_modules/npm/bin/npm-cli.js"))
            .and_then(|p| crate::canonical_path(&p).ok())
            .filter(|p| p.is_file() && gh_login::out_of_reach(p, projects))
            .ok_or_else(missing)?;
        let mut cmd = std::process::Command::new(&node);
        cmd.arg(npm);
        cmd
    } else {
        // An npm executable can be a version manager's shell wrapper. Leave
        // its interpreter and original invocation name to the OS.
        let npm = crate::diagnostics::locate("npm", &search)
            .filter(|p| gh_login::trusted(p, projects))
            .ok_or_else(missing)?;
        std::process::Command::new(npm)
    };
    cmd.env_clear().env("PATH", search);
    for key in [
        "HOME",
        "USERPROFILE",
        "SystemRoot",
        "SystemDrive",
        "APPDATA",
        "LOCALAPPDATA",
        "LANG",
        "USER",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    Ok((cmd, node))
}

/// A user-configured temp directory can be inside a project. Check the
/// resolved parent before creating anything and the private child before
/// writing either npm configuration file.
pub fn npm_directory(store: &Store, base: &Path) -> io::Result<tempfile::TempDir> {
    let refused = || {
        invalid(
            "The temporary folder must be outside projects and Git worktrees. Choose another temporary folder or use the installation guide.",
        )
    };
    let base = crate::canonical_path(base).map_err(|_| refused())?;
    let projects: Vec<_> = store
        .list()?
        .into_iter()
        .map(|project| project.path)
        .collect();
    for dir in base.ancestors() {
        if projects.iter().any(|p| p == dir)
            || dir.join(".git").try_exists().map_err(|_| refused())?
        {
            return Err(refused());
        }
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix("ruca-agent-install-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let cwd = builder.tempdir_in(&base)?;
    if crate::canonical_path(cwd.path())? != cwd.path()
        || !gh_login::out_of_reach(&cwd.path().join("user.npmrc"), &projects)
    {
        return Err(refused());
    }
    Ok(cwd)
}

/// Prepare the CLI with the same environment used to check its active login. A selected
/// account may be different from gh's default, which needs an explicit switch by the owner.
pub(crate) fn stack_program(expected: &super::Access) -> io::Result<(PathBuf, OsString)> {
    let store = Store::open_default()?;
    let projects = projects(&store)?;
    let folders = folders();
    let gh = installed(&folders, &projects)?.swap_remove(0);
    let safe = folders
        .iter()
        .filter_map(|dir| crate::canonical_path(dir).ok())
        .filter(|dir| gh_login::out_of_reach(&dir.join("gh"), &projects));
    let search = env::join_paths(safe).map_err(io::Error::other)?;
    let active = gh_login::start(
        &gh,
        &["auth", "token", "--hostname", GITHUB],
        Some(&search),
        4096,
        WAIT,
    )
    .and_then(gh_login::token_in)?;
    same_stack_login(expected, &active)?;
    Ok((gh, search))
}

fn same_stack_login(expected: &super::Access, current: &str) -> io::Result<()> {
    if current.is_empty() || expected.token.as_deref() != Some(current) {
        return Err(invalid(
            "Use the same GitHub CLI login for this project and gh stack. Switch logins in gh, then review the stack again.",
        ));
    }
    Ok(())
}

pub(crate) fn stack_command(
    program: &Path,
    search: &std::ffi::OsStr,
    path: &Path,
) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    gh_login::login_environment(&mut cmd);
    cmd.current_dir(path)
        .env("PATH", search)
        .env("GH_HOST", GITHUB)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null());
    if let Some(socket) = variable("SSH_AUTH_SOCK") {
        cmd.env("SSH_AUTH_SOCK", socket);
    }
    cmd
}

fn ask_gh(folders: &[PathBuf], projects: &[PathBuf], wait: Duration) -> io::Result<String> {
    let gh = installed(folders, projects)?.swap_remove(0);
    // A version manager's stand-in for `gh` looks for the program itself here.
    let safe = folders
        .iter()
        .filter_map(|dir| crate::canonical_path(dir).ok())
        .filter(|dir| gh_login::out_of_reach(&dir.join("gh"), projects));
    let search = env::join_paths(safe).map_err(io::Error::other)?;
    let args = ["auth", "token", "--hostname", GITHUB];
    gh_login::start(&gh, &args, Some(&search), 4096, wait)
        .and_then(gh_login::token_in)
        .map_err(|e| {
            let why = match e.kind() {
                io::ErrorKind::PermissionDenied => "run gh auth login in a terminal",
                io::ErrorKind::TimedOut => {
                    "gh did not answer in time. Run gh auth status in a terminal to see why"
                }
                _ => {
                    "gh gave no answer that Ruca can use. Run gh auth status in a terminal to see why"
                }
            };
            io::Error::new(e.kind(), format!("{why}, or set GH_TOKEN or GITHUB_TOKEN"))
        })
}

/// The program that signs in, with its arguments, and its variables. They lead it to the settings
/// that Ruca reads, as a terminal does not get those of the login shell.
pub type SignIn = (Vec<OsString>, Vec<(OsString, OsString)>);

/// What the window runs in a terminal for a new login.
pub fn sign_in(store: &Store) -> io::Result<SignIn> {
    if WINDOW.get().is_none() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let gh = installed(&folders(), &projects(store)?)?.swap_remove(0);
    let args = ["auth", "login", "--hostname", GITHUB].map(OsString::from);
    let given = ["GH_CONFIG_DIR", "XDG_CONFIG_HOME"]
        .into_iter()
        .filter(|name| env::var_os(name).is_none())
        .filter_map(|name| Some((name.into(), shell(name)?)));
    // `gh` adds no login while one of these has a value.
    let set = KEYS.into_iter().filter(|name| env::var_os(name).is_some());
    let given = given.chain(set.map(|name| (name.into(), OsString::new())));
    let argv = std::iter::once(gh.into_os_string()).chain(args).collect();
    Ok((argv, given.collect()))
}

/// What requests for a project, or for none, are signed in with.
struct Used {
    /// Words to show.
    label: String,
    host: String,
    /// Whose sign-in it has to be, if a login was chosen.
    user: Option<String>,
    token: String,
}

/// The error is the end of a sentence, as `way`.
fn used(store: &Store, project: Option<&Path>) -> io::Result<Used> {
    let accounts = store.accounts()?.remove(&Service::Github);
    let accounts = accounts.unwrap_or_default();
    let bound = project.and_then(|path| accounts.repositories.get(path));
    let Some(name) = bound.or(accounts.selected.as_ref()) else {
        let (source, token) = own()?;
        let label = match source {
            Source::Environment(key) => format!("{key} of Ruca’s environment"),
            Source::Shell(key) => format!("{key} of your login shell"),
            Source::Gh => match logins().first() {
                Some(user) => format!("GitHub CLI · {user}"),
                None => "GitHub CLI".to_owned(),
            },
        };
        return Ok(Used {
            label,
            host: GITHUB.to_owned(),
            user: None,
            token,
        });
    };
    let refs = accounts.names.get(name);
    let refs = refs.ok_or_else(|| invalid("the selected account no longer exists"))?;
    refs.validate(Service::Github)?;
    let login = refs.github_login.as_ref();
    let token = match login {
        Some(login) => remembered(Some(login), || login.raw_token())?,
        None => super::required(&refs.token_env)?,
    };
    Ok(Used {
        label: label(name, refs),
        host: refs.github_host.clone().unwrap_or_else(|| GITHUB.into()),
        user: login.map(|login| login.user.clone()),
        token,
    })
}

/// An account in words: its name, and the login or variable behind it.
pub fn label(name: &str, refs: &References) -> String {
    let host = refs.github_host.as_deref().filter(|host| *host != GITHUB);
    let host = host.map_or_else(String::new, |host| format!(" on {host}"));
    match &refs.github_login {
        Some(login) if login.user == name => format!("GitHub CLI · {name}{host}"),
        Some(login) => format!("{name} · GitHub CLI, {}{host}", login.user),
        None => format!("{name} · {}{host}", refs.token_env),
    }
}

/// What requests for a project, or for none, are signed in with, in words. Asks `gh`, not GitHub.
pub fn describe(store: &Store, project: Option<&Path>) -> io::Result<String> {
    used(store, project).map(|used| used.label)
}

/// As `describe`, once GitHub has taken the sign-in. A failure of the kind `PermissionDenied`
/// needs a new one, and `NotFound` the GitHub CLI.
pub fn check(store: &Store, project: Option<&Path>) -> io::Result<String> {
    let used = used(store, project)?;
    check_at(&gh_login::user_url(&used.host), &used)?;
    Ok(used.label)
}

fn check_at(url: &str, used: &Used) -> io::Result<()> {
    let denied = |text: &str| Err(io::Error::new(io::ErrorKind::PermissionDenied, text));
    let reply = crate::api::client()?
        .get(url)
        .bearer_auth(&used.token)
        .send()
        .map_err(|_| io::Error::other("GitHub could not be reached"))?;
    let status = reply.status().as_u16();
    let said: serde_json::Value = crate::api::read_json(reply).unwrap_or_default();
    match status {
        200 if used.user.as_deref().is_none_or(|user| {
            let login = said["login"].as_str();
            login.is_some_and(|login| login.eq_ignore_ascii_case(user))
        }) =>
        {
            Ok(())
        }
        200 => denied(
            "the GitHub CLI has another account under the chosen login. Choose it again in Settings → Integrations",
        ),
        // The token of an app works, but belongs to nobody.
        403 if said["message"]
            .as_str()
            .is_some_and(|text| text.contains("not accessible by")) =>
        {
            Ok(())
        }
        401 => {
            refused(Some(&used.token));
            denied(
                "GitHub does not accept this sign-in any more. Run gh auth login in a terminal, or renew your token",
            )
        }
        _ => Err(io::Error::other(format!("GitHub returned HTTP {status}"))),
    }
}

impl Store {
    /// Uses a login of the installed `gh` for one project, or for all without a choice of their
    /// own, once GitHub has confirmed whose it is.
    pub fn choose_gh_login(&self, user: &str, repo: Option<&Path>) -> io::Result<()> {
        self.choose_gh_login_from(user, repo, &folders(), GhLogin::confirm)
    }

    fn choose_gh_login_from(
        &self,
        user: &str,
        repo: Option<&Path>,
        folders: &[PathBuf],
        confirm: impl Fn(&GhLogin) -> io::Result<()>,
    ) -> io::Result<()> {
        let accounts = self.accounts()?.remove(&Service::Github);
        let names = accounts.unwrap_or_default().names;
        let known = names.iter().find(|(_, refs)| {
            refs.github_login
                .as_ref()
                .is_some_and(|login| login.host == GITHUB && login.user.eq_ignore_ascii_case(user))
        });
        if let Some((name, _)) = known {
            return self.choose_github_account_from(name, repo, folders, confirm);
        }
        let free = |name: &String| !names.contains_key(name);
        let spare = (2..).map(|n| format!("{user}-{n}"));
        let mut all = std::iter::once(user.to_owned()).chain(spare);
        let name = all.find(free).expect("the numbers do not end");
        self.bind_installed(&name, user, folders)?;
        let selected = self.select_checked(Service::Github, Some(&name), repo, confirm);
        if selected.is_err() {
            // The reason counts, not whether the unused entry went.
            let _ = self.remove_account(Service::Github, &name);
        }
        selected
    }

    /// Uses an account of the profile for one project, or for all without a choice of their own.
    /// A login whose program is gone gets the installed `gh` first.
    pub fn choose_github_account(&self, name: &str, repo: Option<&Path>) -> io::Result<()> {
        self.choose_github_account_from(name, repo, &folders(), GhLogin::confirm)
    }

    fn choose_github_account_from(
        &self,
        name: &str,
        repo: Option<&Path>,
        folders: &[PathBuf],
        confirm: impl Fn(&GhLogin) -> io::Result<()>,
    ) -> io::Result<()> {
        let accounts = self.accounts()?.remove(&Service::Github);
        let refs = accounts.and_then(|mut accounts| accounts.names.remove(name));
        if let Some(login) = refs.and_then(|refs| refs.github_login)
            && login.host == GITHUB
            && login.program().is_err()
        {
            self.bind_installed(name, &login.user, folders)?;
        }
        self.select_checked(Service::Github, Some(name), repo, confirm)
    }

    /// Gives an account the login of `user` in the installed `gh`.
    fn bind_installed(&self, name: &str, user: &str, folders: &[PathBuf]) -> io::Result<()> {
        let programs = installed(folders, &projects(self)?)
            .map_err(|e| io::Error::new(e.kind(), format!("To use this login, {e}.")))?;
        let login = programs
            .iter()
            .find_map(|gh| GhLogin::new(GITHUB, user, gh).ok())
            .ok_or_else(|| {
                invalid("The gh on your PATH only starts another program, so Ruca cannot tell whether it stays the same. Install the GitHub CLI from cli.github.com to choose one of its logins, or switch the active login with gh auth switch.")
            })?;
        self.set_account(Service::Github, name, References::of_login(login))
    }
}

#[cfg(test)]
pub(crate) mod tests;
