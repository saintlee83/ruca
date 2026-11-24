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

pub(super) fn configure(command: &mut Command) {
    // QUIET also suppresses the server's login banner. Older clients can still connect.
    command.env("LC_ALL", "C").args([
        "-o",
        "IgnoreUnknown=LogVerbose",
        "-o",
        "LogLevel=QUIET",
        "-o",
        "LogVerbose=sshconnect2.c:authmethod_get():*",
    ]);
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
    let Some(space) = location.iter().position(|&b| b == b' ') else {
        return false;
    };
    let (number, pid) = location.split_at(space);
    let decimal = |v: &[u8]| !v.is_empty() && v.iter().all(u8::is_ascii_digit);
    decimal(number)
        && pid
            .strip_prefix(b" (pid=")
            .and_then(|p| p.strip_suffix(b")"))
            .is_some_and(decimal)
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
