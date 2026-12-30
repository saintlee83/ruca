//! Owner-approved GitHub CLI credential resolution. Only the selected login reaches the
//! selected instance. Persist the identity of the program, never its output.
use super::gh_sign_in;
#[cfg(unix)]
use crate::file_snapshots::access::{kept, opened_by_rules};
use crate::{Store, canonical_path, invalid};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    env,
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Clone, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GhLogin {
    pub host: String,
    pub user: String,
    path: PathBuf,
    sha256: String,
}

pub(super) const GITHUB: &str = "github.com";
/// How long `gh` may take. It can have to unlock a keychain.
pub(super) const WAIT: Duration = Duration::from_secs(10);

fn identity(path: &Path) -> io::Result<String> {
    if !path.is_absolute()
        || canonical_path(path)? != path
        || path
            .file_stem()
            .is_none_or(|n| !n.eq_ignore_ascii_case("gh"))
    {
        return Err(invalid(
            "Choose the installed absolute GitHub CLI executable",
        ));
    }
    let mut f = open(path)?;
    let mut sha = Sha256::new();
    io::copy(&mut f, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}

/// Opens a program that only its owner can change.
fn open(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    if path
        .extension()
        .is_none_or(|e| !e.eq_ignore_ascii_case("exe"))
    {
        return Err(invalid("Choose gh.exe"));
    }
    let f = File::open(path)?;
    let m = f.metadata()?;
    if !m.is_file() || m.len() > 256 * 1024 * 1024 {
        return Err(invalid("Choose a regular GitHub CLI executable"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = m.permissions().mode();
        if mode & 0o111 == 0 || mode & 0o6022 != 0 {
            return Err(invalid(
                "The selected GitHub CLI executable must not be set-ID or group/world writable",
            ));
        }
    }
    Ok(f)
}

/// Whether Ruca may run the program at `path` though nobody has approved it: it is in no project,
/// and other users of the computer can change neither it nor any link that leads to it.
pub(super) fn trusted(path: &Path, projects: &[PathBuf]) -> bool {
    let mut at = path.to_owned();
    // As many links as Linux follows.
    for _ in 0..40 {
        let steps: Vec<_> = at.ancestors().collect();
        let mut steps = steps.into_iter().rev();
        let Some((link, to)) = steps.find_map(|step| Some((step, fs::read_link(step).ok()?)))
        else {
            return canonical_path(&at)
                .is_ok_and(|program| out_of_reach(&program, projects) && open_kept(&program));
        };
        let (Some(dir), Some(name), Ok(rest)) = (
            link.parent().and_then(|dir| canonical_path(dir).ok()),
            link.file_name(),
            at.strip_prefix(link),
        ) else {
            return false;
        };
        if !out_of_reach(&dir.join(name), projects) {
            return false;
        }
        let mut next = dir.join(to);
        next.extend(rest);
        at = next;
    }
    false
}

/// Whether it is a program of this user or an administrator.
fn open_kept(path: &Path) -> bool {
    let meta = open(path).and_then(|file| file.metadata());
    #[cfg(unix)]
    let meta = meta.map(|meta| {
        use std::os::unix::fs::MetadataExt;
        kept(&meta, meta.mode(), Instant::now() + SOON) && !opened_by_rules(path, meta.mode())
    });
    #[cfg(not(unix))]
    let meta = meta.map(|_| true);
    meta.is_ok_and(|kept| kept)
}

/// Whether `path` is in no project, and no other user can put something else in its place. It need
/// not exist, but has no links.
pub(super) fn out_of_reach(path: &Path, projects: &[PathBuf]) -> bool {
    !in_project(path, projects) && guarded(path)
}

/// Whether `path` is in a registered project, or in any linked worktree or submodule. A folder with
/// a repository of its own is none by itself: Homebrew's is one.
fn in_project(path: &Path, projects: &[PathBuf]) -> bool {
    path.ancestors()
        .skip(1)
        .any(|dir| projects.iter().any(|project| project == dir) || dir.join(".git").is_file())
}

/// How long to wait for who is in the user's group.
#[cfg(unix)]
const SOON: Duration = Duration::from_secs(5);

/// Whether no other user of the computer can put something else in the place of `path`. The
/// administrators can do that anyway.
#[cfg(unix)]
fn guarded(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let until = Instant::now() + SOON;
    let parents = path.ancestors().skip(1);
    path.ancestors().zip(parents).all(|(entry, folder)| {
        let Ok(dir) = fs::metadata(folder) else {
            return false;
        };
        // In a sticky folder others can replace only what is theirs.
        let sticky = dir.mode() & 0o1000 != 0 && dir.mode() & 0o022 != 0;
        kept(&dir, dir.mode() & if sticky { !0o022 } else { !0 }, until)
            && (!sticky || fs::symlink_metadata(entry).is_ok_and(|entry| kept(&entry, 0, until)))
            && !opened_by_rules(folder, dir.mode())
    })
}
#[cfg(windows)]
use super::others::guarded;

/// A path without the version that package managers put into the names of folders, such as
/// `Cellar/gh/2.60.1/bin`.
fn place(path: &Path) -> Vec<String> {
    path.components()
        .map(|part| {
            let name = part.as_os_str().to_string_lossy();
            let versioned = name.contains('.') && name.contains(|c: char| c.is_ascii_digit());
            let version = |c: char| versioned && (c.is_ascii_digit() || matches!(c, '.' | '_'));
            name.replace(version, "")
        })
        .collect()
}

pub(super) fn is_user(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && !name.starts_with('-')
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub(super) fn home() -> Option<PathBuf> {
    env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

pub(super) fn user_url(host: &str) -> String {
    if host == GITHUB {
        "https://api.github.com/user".to_owned()
    } else {
        format!("https://{host}/api/v3/user")
    }
}

impl GhLogin {
    pub fn new(host: &str, user: &str, program: &Path) -> io::Result<Self> {
        if !program.is_absolute() {
            return Err(invalid("Choose the absolute GitHub CLI executable"));
        }
        let path = canonical_path(program)?;
        let binding = Self {
            host: host.trim().to_ascii_lowercase(),
            user: user.trim().to_owned(),
            sha256: identity(&path)?,
            path,
        };
        binding.validate()?;
        Ok(binding)
    }
    pub(super) fn validate(&self) -> io::Result<()> {
        if self.host.is_empty()
            || !crate::github::valid_account_host(&self.host)
            || !is_user(&self.user)
            || !self.path.is_absolute()
            || self.sha256.len() != 64
            || !self.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid(
                "Choose a valid GitHub host, login and installed gh executable",
            ));
        }
        Ok(())
    }
    /// Only GitHub.com stands for every project. Another host belongs to the projects on it.
    pub(super) fn for_profile(&self) -> io::Result<()> {
        if self.host != GITHUB {
            return Err(invalid(
                "Select a GitHub CLI login of another host than github.com for an explicit registered project using --repo",
            ));
        }
        Ok(())
    }
    pub(super) fn outside(&self, root: &Path) -> io::Result<()> {
        if self.path.starts_with(root) {
            return Err(invalid("Select an installed gh outside the shared project"));
        }
        Ok(())
    }
    pub(super) fn for_project(&self, root: &Path) -> io::Result<()> {
        self.outside(root)?;
        let mut bound = Err(invalid("Choose a checkout with a direct GitHub origin"));
        for origin in crate::github::addresses(root, "origin")? {
            bound = crate::github::binding_repository(&self.host, &origin);
            if bound.is_ok() {
                break;
            }
        }
        bound.map(drop)
    }
    pub(super) fn confirm(&self) -> io::Result<()> {
        let help = self.run(&["auth", "token", "--help"], 64 * 1024)?;
        if !help
            .split(|b| b.is_ascii_whitespace())
            .any(|arg| arg == b"--user")
        {
            return Err(invalid(
                "The approved GitHub CLI does not support named logins",
            ));
        }
        self.verify_user(&self.raw_token()?, true)
    }
    pub(crate) fn token(&self) -> io::Result<String> {
        let token = gh_sign_in::remembered(Some(self), || self.raw_token())?;
        self.verify_user(&token, false)?;
        Ok(token)
    }
    fn verify_user(&self, token: &str, fresh: bool) -> io::Result<()> {
        // Only credential fingerprints are cached. A changed token must establish its own
        // identity before it can reach any repository API.
        type Confirmations = VecDeque<([u8; 32], Instant)>;
        static CONFIRMED: OnceLock<Mutex<Confirmations>> = OnceLock::new();
        let confirmed = CONFIRMED.get_or_init(Default::default);
        let mut sha = Sha256::new();
        sha.update(self.host.as_bytes());
        sha.update([0]);
        sha.update(self.user.as_bytes());
        sha.update([0]);
        sha.update(token.as_bytes());
        let key = sha.finalize().into();
        let now = Instant::now();
        {
            let mut known = confirmed
                .lock()
                .map_err(|_| invalid("GitHub identity checks are unavailable"))?;
            known.retain(|(k, t)| t.elapsed() < Duration::from_secs(300) && !(fresh && k == &key));
            if known.iter().any(|(k, _)| k == &key) {
                return Ok(());
            }
        }
        let response = crate::api::client()?
            .get(user_url(&self.host))
            .bearer_auth(token)
            .header("Accept", "application/vnd.github+json")
            .send()
            .map_err(|_| invalid("Could not verify the selected GitHub login"))?;
        if !response.status().is_success() {
            if response.status() == reqwest::StatusCode::UNAUTHORIZED {
                gh_sign_in::refused(Some(token));
            }
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "GitHub did not validate the selected login",
            ));
        }
        let user: serde_json::Value = crate::api::read_json(response)?;
        if user["login"]
            .as_str()
            .is_none_or(|v| !v.eq_ignore_ascii_case(&self.user))
            || user["id"].as_u64().is_none_or(|v| v == 0)
        {
            return Err(invalid(
                "GitHub returned a different account for the selected login",
            ));
        }
        let mut known = confirmed
            .lock()
            .map_err(|_| invalid("GitHub identity checks are unavailable"))?;
        known.retain(|(k, _)| k != &key);
        if known.len() >= 128 {
            known.pop_front();
        }
        known.push_back((key, now));
        Ok(())
    }
    pub(super) fn raw_token(&self) -> io::Result<String> {
        self.run(
            &[
                "auth",
                "token",
                "--hostname",
                &self.host,
                "--user",
                &self.user,
            ],
            4096,
        )
        .and_then(token_in)
    }
    /// The approved program, or the one that an upgrade put in its place: at the same path or, in
    /// a folder named after the version, at one that differs in nothing else. As that one was not
    /// approved itself, it has to be `trusted`. Any other program needs a new approval.
    pub(super) fn program(&self) -> io::Result<PathBuf> {
        self.program_outside(|| gh_sign_in::projects(&Store::open_default()?))
    }
    fn program_outside(
        &self,
        projects: impl FnOnce() -> io::Result<Vec<PathBuf>>,
    ) -> io::Result<PathBuf> {
        self.validate()?;
        if identity(&self.path).is_ok_and(|now| now == self.sha256) {
            return Ok(self.path.clone());
        }
        let projects = projects()?;
        let name = self.path.file_name().unwrap_or_default();
        // A package manager's link to the version in use is in a `bin` above, or on the PATH.
        let links = self.path.ancestors().skip(1).map(|dir| dir.join("bin"));
        std::iter::once(self.path.clone())
            .chain(links.chain(gh_sign_in::folders()).map(|dir| dir.join(name)))
            .filter_map(|link| canonical_path(&link).ok())
            .find(|now| place(now) == place(&self.path) && trusted(now, &projects))
            .ok_or_else(|| {
                invalid(
                    "The approved GitHub CLI was moved, or replaced by a program that others can change. Choose this login again",
                )
            })
    }
    fn run(&self, args: &[&str], limit: usize) -> io::Result<Vec<u8>> {
        start(&self.program()?, args, None, limit, WAIT)
    }
}

/// The one line that `gh auth token` prints.
pub(super) fn token_in(output: Vec<u8>) -> io::Result<String> {
    let text =
        String::from_utf8(output).map_err(|_| invalid("Invalid response from GitHub CLI"))?;
    let text = text.trim_end_matches(['\r', '\n']);
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid("Invalid response from GitHub CLI"));
    }
    Ok(text.to_owned())
}

/// Use the same profile for checking a login and running a reviewed gh operation.
/// Tokens in the caller's environment must never reach an extension or Git hook.
pub(super) fn login_environment(cmd: &mut Command) {
    cmd.env_clear();
    for k in [
        "HOME",
        "USERPROFILE",
        "SystemRoot",
        "WINDIR",
        "LOCALAPPDATA",
        "APPDATA",
        "TMPDIR",
        "TMP",
        "TEMP",
        "GH_CONFIG_DIR",
        "XDG_CONFIG_HOME",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ] {
        if let Some(v) = gh_sign_in::variable(k) {
            cmd.env(k, v);
        }
    }
    cmd.env("LC_ALL", "C")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_TELEMETRY", "false")
        .env("NO_COLOR", "1");
}

/// Runs `gh` without questions and without this process's variables, but for those that lead to
/// its settings and to the keychain. `search` is its PATH, by default the system's.
pub(super) fn start(
    program: &Path,
    args: &[&str],
    search: Option<&OsStr>,
    limit: usize,
    wait: Duration,
) -> io::Result<Vec<u8>> {
    let home = home().ok_or_else(|| invalid("Owner home unavailable"))?;
    let mut cmd = Command::new(program);
    cmd.current_dir(home)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .args(args);
    login_environment(&mut cmd);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
        if let Some(root) = env::var_os("SystemRoot") {
            cmd.env("PATH", Path::new(&root).join("System32"));
        }
    }
    if let Some(search) = search {
        cmd.env("PATH", search);
    }
    let mut child = cmd
        .spawn()
        .map_err(|_| invalid("Could not start the approved GitHub CLI"))?;
    let output = capture(&mut child, limit, wait);
    if output.is_err() {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    output
}
fn capture(child: &mut Child, limit: usize, wait: Duration) -> io::Result<Vec<u8>> {
    let mut pipe = child
        .stdout
        .take()
        .ok_or_else(|| invalid("Could not read GitHub CLI response"))?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let fd = pipe.as_raw_fd();
        // SAFETY: fd is the owned child stdout pipe. Only change its nonblocking flag.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let deadline = Instant::now() + wait;
    let mut data = Vec::new();
    let mut buf = [0u8; 1024];
    let mut done = false;
    loop {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The selected GitHub login timed out",
            ));
        }
        if !done {
            #[cfg(windows)]
            let size = available(&pipe)?;
            #[cfg(not(windows))]
            let size = Some(buf.len());
            match size {
                Some(0) => done = true,
                Some(n) => {
                    let n = n.min(buf.len());
                    match pipe.read(&mut buf[..n]) {
                        Ok(0) => done = true,
                        Ok(n) => {
                            if data.len() + n > limit {
                                return Err(invalid("Invalid response from GitHub CLI"));
                            }
                            data.extend_from_slice(&buf[..n]);
                            continue;
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                            ) => {}
                        Err(e) => return Err(e),
                    }
                }
                None => {}
            }
        }
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "The selected GitHub login is unavailable",
                ));
            }
            if done {
                return Ok(data);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[cfg(windows)]
fn available(pipe: &std::process::ChildStdout) -> io::Result<Option<usize>> {
    use std::{os::windows::io::AsRawHandle, ptr};
    use windows_sys::Win32::{Foundation::ERROR_BROKEN_PIPE, System::Pipes::PeekNamedPipe};
    let mut count = 0;
    if unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            &mut count,
            ptr::null_mut(),
        )
    } == 0
    {
        let e = io::Error::last_os_error();
        return if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
            Ok(Some(0))
        } else {
            Err(e)
        };
    }
    Ok((count > 0).then_some(count as usize))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    fn install(path: &Path, source: &str) -> io::Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, source)?;
        crate::test_program::executable(path)
    }

    #[test]
    fn a_named_lookup_bounds_its_output_and_asks_without_ambient_tokens() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let gh = temp.path().join("gh");
        let ask =
            |user: &str| GhLogin::new("GitHub.COM", user, &gh).and_then(|login| login.raw_token());
        install(
            &gh,
            "#!/bin/sh\n[ \"$*\" = 'auth token --hostname github.com --user CaseSensitive' ] || exit 2\n[ -z \"$GH_TOKEN$GITHUB_TOKEN$GH_ENTERPRISE_TOKEN$GITHUB_ENTERPRISE_TOKEN\" ] || exit 3\nprintf 'fixture-key\\n'\n",
        )?;
        assert_eq!(ask("CaseSensitive")?, "fixture-key");
        install(&gh, "#!/bin/sh\nprintf '%05000d' 0\n")?;
        assert!(ask("Alice").is_err());
        install(&gh, "#!/bin/sh\nprintf 'stderr-only\\n' >&2\n")?;
        assert!(ask("Alice").is_err());
        Ok(())
    }

    #[test]
    fn each_link_on_the_way_to_a_program_counts() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let at = |name: &str| root.join(name);
        install(&at("real/bin/gh"), "")?;
        for dir in ["own", "open", "project"] {
            fs::create_dir(at(dir))?;
        }
        fs::set_permissions(at("open"), fs::Permissions::from_mode(0o777))?;
        // The program, and a folder on its path, by way of each of them.
        for by in ["own", "open", "project"] {
            symlink(at("real/bin/gh"), at(by).join("gh"))?;
            symlink("../real", at(by).join("dir"))?;
            fs::create_dir(at(by).join("way"))?;
            symlink(at(by).join("gh"), at("own/way").join(format!("{by}-gh")))?;
            symlink(at(by).join("dir"), at("own/way").join(format!("{by}-dir")))?;
        }
        for by in ["own", "open", "project"] {
            for path in [
                format!("own/way/{by}-gh"),
                format!("own/way/{by}-dir/bin/gh"),
            ] {
                assert!(at(&path).is_file());
                assert_eq!(trusted(&at(&path), &[at("project")]), by == "own", "{path}");
            }
        }
        symlink(at("own/loop"), at("own/loop"))?;
        assert!(!trusted(&at("own/loop"), &[]) && !trusted(&at("none/gh"), &[]));
        Ok(())
    }

    #[test]
    fn access_rules_that_let_another_account_write_count() -> io::Result<()> {
        use crate::file_snapshots::access::tests::{admit, admit_to};
        for at in ["bin/gh", "bin", ""] {
            let temp = tempfile::tempdir()?;
            let root = temp.path().canonicalize()?;
            let gh = root.join("bin/gh");
            install(&gh, "")?;
            assert!(trusted(&gh, &[]));
            if cfg!(target_os = "linux") {
                // One that only reads. On macOS each rule that allows something counts.
                admit(&root.join(at));
                assert!(trusted(&gh, &[]), "{at}");
            }
            admit_to(&root.join(at), true);
            assert!(!trusted(&gh, &[]), "{at}");
        }
        Ok(())
    }

    #[test]
    fn an_upgrade_in_place_keeps_a_login_and_another_program_does_not() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let link = root.join("brew/bin/gh");
        let version = |name: &str| root.join("brew/Cellar/gh").join(name).join("bin/gh");
        fs::create_dir_all(link.parent().unwrap())?;
        let point_to = |program: &Path| {
            let _ = fs::remove_file(&link);
            symlink(program, &link)
        };
        install(&version("2.60.1"), "old")?;
        point_to(&version("2.60.1"))?;
        let login = GhLogin::new("github.com", "alice", &link)?;
        let now = |projects: &[&Path]| {
            login.program_outside(|| Ok(projects.iter().map(|p| p.to_path_buf()).collect()))
        };
        assert_eq!(now(&[])?, version("2.60.1"));

        // Homebrew puts the next version beside it, and may name a rebuilt one with an underscore.
        for (old, new) in [("2.60.1", "2.61.0"), ("2.61.0", "2.61.0_1")] {
            install(&version(new), "new")?;
            point_to(&version(new))?;
            fs::remove_dir_all(root.join("brew/Cellar/gh").join(old))?;
            assert_eq!(now(&[])?, version(new));
        }
        // Not once it is in a project, by its folder or by what a linked worktree has in its own.
        assert!(now(&[&root.join("brew")]).is_err());
        fs::write(root.join("brew/.git"), "gitdir: elsewhere")?;
        assert!(now(&[]).is_err());
        fs::remove_file(root.join("brew/.git"))?;
        // A repository's own folder is no project by itself, as Homebrew's.
        fs::create_dir(root.join("brew/.git"))?;
        assert!(now(&[]).is_ok());

        // Not one that others may write, or may put another in the place of.
        let mode = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode));
        for (path, open, closed) in [
            (version("2.61.0_1"), 0o722, 0o700),
            (version("2.61.0_1"), 0o4700, 0o700),
            (root.join("brew"), 0o777, 0o755),
        ] {
            mode(&path, open)?;
            assert!(now(&[]).is_err(), "{path:?}");
            mode(&path, closed)?;
            assert!(now(&[]).is_ok());
        }
        // Homebrew's folders are open to the administrators, others to a group with more people.
        mode(&root.join("brew"), 0o775)?;
        let folder = fs::metadata(root.join("brew"))?;
        assert_eq!(
            now(&[]).is_ok(),
            kept(&folder, folder.mode(), Instant::now() + SOON)
        );
        mode(&root.join("brew"), 0o755)?;

        // Nor another program with that name.
        for other in ["tools/gh", "brew/Cellar/gh-fork/2.61.0/bin/gh"] {
            install(&root.join(other), "other")?;
            point_to(&root.join(other))?;
            assert!(now(&[]).is_err(), "{other}");
        }

        // One that is replaced where it is.
        let fixed = root.join("usr/bin/gh");
        install(&fixed, "old")?;
        let login = GhLogin::new("github.com", "alice", &fixed)?;
        install(&fixed, "new")?;
        assert_eq!(login.program_outside(|| Ok(vec![]))?, fixed);
        mode(&fixed, 0o777)?;
        assert!(login.program_outside(|| Ok(vec![])).is_err());
        Ok(())
    }
}
