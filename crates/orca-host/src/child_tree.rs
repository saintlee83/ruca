//! Contain a host-selected command and stop all of its descendants on timeout.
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

// The supervisor joins its own kill-on-close job *before* starting the approved executable.
// Terminating this process on timeout terminates the command and its descendants.
#[cfg(windows)]
pub(crate) fn run_worker() -> anyhow::Result<bool> {
    let mut args = std::env::args_os().skip(1);
    if args
        .next()
        .is_none_or(|arg| arg != "--ruca-job-worker" && arg != "--ruca-format-worker")
    {
        return Ok(false);
    }
    let program = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("Missing child executable"))?;
    orca_sessions::bind_process_tree()?;
    let status = std::process::Command::new(program).args(args).status()?;
    std::process::exit(if status.success() { 0 } else { 1 })
}
