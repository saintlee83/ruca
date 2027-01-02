//! Contain a host-selected command and stop all of its descendants on timeout.
pub(crate) mod transfer;
#[cfg(unix)]
use std::time::Duration;
use std::{io, path::Path};
pub(super) fn command(program: &Path) -> io::Result<tokio::process::Command> {
    #[cfg(windows)]
    {
        let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
        cmd.arg("--ruca-job-worker").arg(program);
        Ok(cmd)
    }
    #[cfg(unix)]
    {
        let mut cmd = tokio::process::Command::new(program);
        cmd.process_group(0);
        Ok(cmd)
    }
}

#[cfg(unix)]
pub(super) struct Group(rustix::process::Pid, bool);
#[cfg(unix)]
impl Group {
    pub(super) fn of(child: &tokio::process::Child) -> io::Result<Self> {
        child
            .id()
            .and_then(|id| rustix::process::Pid::from_raw(id as i32))
            .map(|pid| Self(pid, true))
            .ok_or_else(|| io::Error::other("Child has no process ID"))
    }
    pub(super) fn stop(mut self) {
        self.signal();
        self.1 = false;
    }
    fn signal(&self) {
        let _ = rustix::process::kill_process_group(self.0, rustix::process::Signal::KILL);
    }
    pub(super) async fn exit(&self) -> io::Result<bool> {
        use rustix::process::{WaitId, WaitIdOptions as W, waitid};
        loop {
            // Leave the leader unreaped until its descendants have been terminated: the PGID stays pinned.
            match waitid(WaitId::Pid(self.0), W::EXITED | W::NOHANG | W::NOWAIT) {
                Ok(Some(status)) => {
                    self.signal();
                    return Ok(status.exit_status() == Some(0));
                }
                Ok(None) | Err(rustix::io::Errno::INTR) => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        if self.1 {
            self.signal();
        }
    }
}

/// Collect bounded diagnostics and terminate the contained process tree on timeout or overflow.
pub(super) async fn capture(
    mut cmd: tokio::process::Command,
    capture: bool,
    limit: u64,
    timeout: std::time::Duration,
) -> io::Result<(Vec<u8>, Vec<u8>, bool)> {
    use std::process::Stdio;
    use tokio::io::{AsyncRead, AsyncReadExt};
    async fn read(pipe: Option<impl AsyncRead + Unpin>, limit: u64) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        if let Some(pipe) = pipe {
            pipe.take(limit + 1).read_to_end(&mut bytes).await?;
        }
        if bytes.len() as u64 > limit {
            return Err(io::Error::other("Command output limit exceeded"));
        }
        Ok(bytes)
    }
    let output = || {
        if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        }
    };
    let mut child = cmd
        .stdout(output())
        .stderr(output())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    #[cfg(unix)]
    let group = Group::of(&child)?;
    #[cfg(unix)]
    let exit = group.exit();
    #[cfg(windows)]
    let exit = async { child.wait().await.map(|s| s.success()) };
    let out = tokio::time::timeout(timeout, async {
        tokio::try_join!(read(stdout, limit), read(stderr, limit), exit)
    })
    .await;
    #[cfg(unix)]
    group.stop();
    #[cfg(windows)]
    let _ = child.start_kill();
    let _ = child.wait().await;
    out.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Command timed out"))?
}

// The supervisor joins its own kill-on-close job *before* starting the approved executable.
// Terminating this process on timeout terminates the command and its descendants.
#[cfg(windows)]
pub(crate) fn run_worker() -> anyhow::Result<bool> {
    let mut args = std::env::args_os().skip(1);
    let Some(mode) = args.next() else {
        return Ok(false);
    };
    if mode == "--ruca-clone-worker" {
        // The host owns this job and checks its active process count.
        // No child can start before the host has assigned the supervisor.
        use std::io::Read;
        let mut gate = [0];
        std::io::stdin().read_exact(&mut gate)?;
        anyhow::ensure!(gate == [1], "Invalid supervisor handshake");
    } else if mode == "--ruca-job-worker" || mode == "--ruca-format-worker" {
        ruca_sessions::bind_process_tree()?;
    } else {
        return Ok(false);
    }
    let program = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("Missing child executable"))?;
    let mut command = std::process::Command::new(program);
    if mode == "--ruca-clone-worker" {
        command.stdin(std::process::Stdio::null());
    }
    let status = command.args(args).status()?;
    std::process::exit(if status.success() { 0 } else { 1 })
}
