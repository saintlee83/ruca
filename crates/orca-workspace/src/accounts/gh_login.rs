//! Owner-approved GitHub CLI credential resolution. Only the selected login reaches the
//! selected instance. Persist the identity of the program, never its output.
use crate::{canonical_path, invalid};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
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
    pub(crate) fn token(&self) -> io::Result<String> {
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
            .args([
                "auth",
                "token",
                "--hostname",
                &self.host,
                "--user",
                &self.user,
            ]);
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
        let output = capture(&mut child);
        if output.is_err() {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        let text =
            String::from_utf8(output?).map_err(|_| invalid("Invalid response from GitHub CLI"))?;
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid("Invalid response from GitHub CLI"));
        }
        Ok(text.to_owned())
    }
}
fn capture(child: &mut Child) -> io::Result<Vec<u8>> {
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
                            if data.len() + n > 4096 {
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
