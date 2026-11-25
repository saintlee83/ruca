//! Owner-approved GitHub CLI credential resolution. Only the selected login reaches the
//! selected instance. Persist the identity of the program, never its output.
use crate::{canonical_path, invalid};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    env,
    fs::File,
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
    #[cfg(windows)]
    if path
        .extension()
        .is_none_or(|e| !e.eq_ignore_ascii_case("exe"))
    {
        return Err(invalid("Choose gh.exe"));
    }
    let mut f = File::open(path)?;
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
    let mut sha = Sha256::new();
    io::copy(&mut f, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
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
            || self.user.is_empty()
            || self.user.len() > 255
            || self.user.starts_with('-')
            || self
                .user
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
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
    pub(super) fn for_project(&self, root: &Path) -> io::Result<()> {
        if self.path.starts_with(root) {
            return Err(invalid("Select an installed gh outside the shared project"));
        }
        let git = crate::git::git(root)
            .args([
                "config",
                "--local",
                "--no-includes",
                "--get-all",
                "remote.origin.url",
            ])
            .output()?;
        let origin = std::str::from_utf8(&git.stdout)
            .ok()
            .filter(|_| git.status.success())
            .ok_or_else(|| invalid("Choose a checkout with a direct GitHub origin"))?
            .trim_end_matches(['\r', '\n']);
        crate::github::binding_repository(&self.host, origin)?;
        Ok(())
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
        let token = self.raw_token()?;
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
        let url = if self.host == "github.com" {
            "https://api.github.com/user".to_owned()
        } else {
            format!("https://{}/api/v3/user", self.host)
        };
        let response = crate::api::client()?
            .get(url)
            .bearer_auth(token)
            .header("Accept", "application/vnd.github+json")
            .send()
            .map_err(|_| invalid("Could not verify the selected GitHub login"))?;
        if !response.status().is_success() {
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
    fn raw_token(&self) -> io::Result<String> {
        let output = self.run(
            &[
                "auth",
                "token",
                "--hostname",
                &self.host,
                "--user",
                &self.user,
            ],
            4096,
        )?;
        let text =
            String::from_utf8(output).map_err(|_| invalid("Invalid response from GitHub CLI"))?;
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid("Invalid response from GitHub CLI"));
        }
        Ok(text.to_owned())
    }
    fn run(&self, args: &[&str], limit: usize) -> io::Result<Vec<u8>> {
        self.validate()?;
        if identity(&self.path)? != self.sha256 {
            return Err(invalid(
                "The approved GitHub CLI changed. Verify and bind it again",
            ));
        }
        let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| invalid("Owner home unavailable"))?;
        let mut cmd = Command::new(&self.path);
        cmd.env_clear()
            .current_dir(home)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .args(args);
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
            if let Some(v) = env::var_os(k) {
                cmd.env(k, v);
            }
        }
        cmd.env("LC_ALL", "C")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0)
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        }
        #[cfg(windows)]
        if let Some(root) = env::var_os("SystemRoot") {
            cmd.env("PATH", Path::new(&root).join("System32"));
        }
        let mut child = cmd
            .spawn()
            .map_err(|_| invalid("Could not start the approved GitHub CLI"))?;
        let output = capture(&mut child, limit);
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
}
fn capture(child: &mut Child, limit: usize) -> io::Result<Vec<u8>> {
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
    let deadline = Instant::now() + Duration::from_secs(10);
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
    use std::{fs, os::unix::fs::PermissionsExt};
    #[test]
    fn named_lookup_bounds_output_and_rejects_executable_replacement() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let gh = temp.path().join("gh");
        let install = |source: &str| -> io::Result<()> {
            fs::write(&gh, source)?;
            fs::set_permissions(&gh, fs::Permissions::from_mode(0o700))
        };
        install(
            "#!/bin/sh\n[ \"$*\" = 'auth token --hostname github.com --user CaseSensitive' ] || exit 2\n[ -z \"$GH_TOKEN$GITHUB_TOKEN$GH_ENTERPRISE_TOKEN$GITHUB_ENTERPRISE_TOKEN\" ] || exit 3\nprintf 'fixture-key\\n'\n",
        )?;
        let bound = GhLogin::new("GitHub.COM", "CaseSensitive", &gh)?;
        assert_eq!(bound.raw_token()?, "fixture-key");
        install("#!/bin/sh\nprintf 'other'\n")?;
        assert!(bound.raw_token().is_err());
        install("#!/bin/sh\nprintf '%05000d' 0\n")?;
        assert!(
            GhLogin::new("github.com", "Alice", &gh)?
                .raw_token()
                .is_err()
        );
        install("#!/bin/sh\nprintf 'stderr-only\\n' >&2\n")?;
        assert!(
            GhLogin::new("github.com", "Alice", &gh)?
                .raw_token()
                .is_err()
        );
        Ok(())
    }
}
