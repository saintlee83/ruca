//! Observe one local OpenSSH authentication outcome without exposing its diagnostics.
use std::{fmt, io, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, ChildStderr, Command},
    task::JoinHandle,
};

#[derive(Debug)]
pub struct AuthenticationFailed;

impl fmt::Display for AuthenticationFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SSH authentication failed")
    }
}

impl std::error::Error for AuthenticationFailed {}

pub(super) async fn configure(command: &mut Command) -> bool {
    // -V checks the local client's option parser without loading a host or making a connection.
    // Passing IgnoreUnknown here would override the operator's own SSH configuration.
    const SELECT: &str = "LogVerbose=sshconnect2.c:authmethod_get():*";
    use std::process::Stdio;
    let supported = tokio::time::timeout(
        Duration::from_secs(1),
        Command::new("ssh")
            .args(["-o", SELECT, "-V"])
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
    )
    .await
    .is_ok_and(|r| r.is_ok_and(|s| s.success()));
    if supported {
        // QUIET suppresses the server's login banner.
        command
            .env("LC_ALL", "C")
            .args(["-o", "LogLevel=QUIET", "-o", SELECT]);
    }
    supported
}

fn exhausted(line: &[u8]) -> bool {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let Some(location) = line
        .strip_prefix(b"debug1: sshconnect2.c:authmethod_get():")
        .and_then(|tail| tail.strip_suffix(b": No more authentication methods to try."))
    else {
        return false;
    };
    let Ok(location) = std::str::from_utf8(location) else {
        return false;
    };
    let Some((number, origin)) = location.split_once(" (") else {
        return false;
    };
    let Some(origin) = origin.strip_suffix(')') else {
        return false;
    };
    let pid = if let Some(pid) = origin.strip_prefix("pid=") {
        pid
    } else {
        let Some((path, pid)) = origin
            .strip_prefix("bin=")
            .and_then(|s| s.rsplit_once(", pid="))
        else {
            return false;
        };
        if path.is_empty() || path.chars().any(char::is_control) {
            return false;
        }
        pid
    };
    let decimal = |value: &str| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    decimal(number) && decimal(pid)
}

pub(crate) struct Diagnostic(JoinHandle<io::Result<bool>>);

impl Diagnostic {
    pub(crate) fn start(stderr: ChildStderr) -> Self {
        Self(tokio::spawn(async move {
            let mut stream = BufReader::new(stderr);
            let mut line = Vec::new();
            let mut seen = false;
            let mut continued = false;
            loop {
                line.clear();
                if (&mut stream)
                    .take(1024)
                    .read_until(b'\n', &mut line)
                    .await?
                    == 0
                {
                    return Ok(seen);
                }
                let complete = line.ends_with(b"\n");
                seen |= complete && !continued && exhausted(&line);
                continued = !complete;
            }
        }))
    }

    pub(crate) async fn rejected(&mut self, child: &mut Child) -> bool {
        // A failed websocket handshake can also leave a healthy SSH process running.
        tokio::time::timeout(Duration::from_millis(500), async {
            let (report, exit) = tokio::join!(&mut self.0, child.wait());
            matches!(report, Ok(Ok(true))) && exit.is_ok_and(|s| s.code() == Some(255))
        })
        .await
        .unwrap_or(false)
    }
}

impl Drop for Diagnostic {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::exhausted;
    #[test]
    fn accepts_only_the_local_openssh_auth_source_and_message() {
        let marker = "debug1: sshconnect2.c:authmethod_get():2510 (pid=321): No more authentication methods to try.";
        assert!(exhausted(format!("{marker}\r\n").as_bytes()));
        assert!(exhausted(
            marker
                .replace("(pid=", "(bin=/usr/bin/ssh, pid=")
                .as_bytes()
        ));
        for line in [
            "name@example: Permission denied (publickey).".into(),
            "No more authentication methods to try.".into(),
            marker.replace("authmethod_get()", "input_userauth_banner()"),
            marker.replace("2510", "x"),
            marker.replace("321", "abc"),
            format!("remote: {marker}"),
            format!("{marker} more output"),
        ] {
            assert!(!exhausted(line.as_bytes()));
        }
    }
}
