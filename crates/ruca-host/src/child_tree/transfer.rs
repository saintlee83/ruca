//! A clone cannot release its staging directory until the entire command
//! has stopped. The blocking owner keeps that directory reserved throughout.
use std::{
    io,
    process::{Child, Stdio},
    thread,
    time::{Duration, Instant},
};
use tokio::process::Command;

const POLL: Duration = Duration::from_millis(20);
const TRANSFER: Duration = Duration::from_secs(120);
const REAP: Duration = Duration::from_secs(5);

#[cfg(unix)]
pub(crate) use super::command;

#[cfg(windows)]
pub(crate) fn command(program: &std::path::Path) -> io::Result<Command> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--ruca-clone-worker").arg(program);
    Ok(cmd)
}

/// False includes a failed launch and a confirmed stop. An error means
/// termination of an already-started tree could not be established.
pub(crate) fn run(
    command: Command,
    cancel: impl Fn() -> bool,
    seal_failure: impl FnOnce(),
) -> io::Result<bool> {
    let mut cmd = command.into_std();
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    cmd.stdin(Stdio::piped());
    if cancel() {
        return Ok(false);
    }
    let Ok(mut child) = cmd.spawn() else {
        seal_failure();
        return Ok(false);
    };
    let until = Instant::now() + TRANSFER;
    let mut tree = match Tree::attach(&mut child) {
        Ok(tree) => tree,
        Err(e) => {
            let _ = child.kill();
            let _ = reap(&mut child, Instant::now() + REAP);
            return Err(e);
        }
    };
    let success = loop {
        match tree.exited(&mut child) {
            Ok(Some(success)) => break success,
            // No further group signals without a still-owned leader.
            Err(e) => return Err(e),
            Ok(None) => (),
        }
        if cancel() || Instant::now() >= until {
            break false;
        }
        thread::sleep(POLL);
    };
    if !success {
        // Once Git has failed, a later cancel must not change its outcome
        // while helpers or the private staging directory are being retired.
        seal_failure();
    }
    tree.stop(&mut child, Instant::now() + REAP)?;
    Ok(success)
}

fn pause(until: Instant) -> io::Result<()> {
    if Instant::now() >= until {
        return Err(io::ErrorKind::TimedOut.into());
    }
    thread::sleep(POLL);
    Ok(())
}

fn reap(child: &mut Child, until: Instant) -> io::Result<()> {
    while child.try_wait()?.is_none() {
        pause(until)?;
    }
    Ok(())
}

#[cfg(unix)]
struct Tree(rustix::process::Pid);

#[cfg(unix)]
impl Tree {
    fn attach(child: &mut Child) -> io::Result<Self> {
        rustix::process::Pid::from_raw(child.id() as i32)
            .map(Self)
            .ok_or_else(|| io::Error::other("Missing process group"))
    }

    fn exited(&mut self, _child: &mut Child) -> io::Result<Option<bool>> {
        use rustix::process::{WaitId, WaitIdOptions as W, waitid};
        match waitid(WaitId::Pid(self.0), W::EXITED | W::NOHANG | W::NOWAIT) {
            Ok(status) => Ok(status.map(|s| s.exit_status() == Some(0))),
            Err(rustix::io::Errno::INTR) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn stop(mut self, child: &mut Child, until: Instant) -> io::Result<()> {
        use rustix::{
            io::Errno,
            process::{Signal, kill_process_group, test_kill_process_group},
        };
        // WNOWAIT pins the leader and its group until the last signal. A
        // group number observed after reap is used only for a liveness test.
        if self.exited(child)?.is_none() {
            // Let Git reap its helpers before escalation. Some hosts do
            // not immediately collect orphaned helper processes.
            let _ = kill_process_group(self.0, Signal::TERM);
            let grace = Instant::now() + Duration::from_millis(400);
            while Instant::now() < grace && self.exited(child)?.is_none() {
                pause(until)?;
            }
        }
        match kill_process_group(self.0, Signal::KILL) {
            Ok(()) | Err(Errno::SRCH) => (),
            // Darwin can return EPERM when only an unreaped leader
            // remains. Require proof that our child exited, then the
            // same post-reap ESRCH as for every other successful stop.
            #[cfg(target_vendor = "apple")]
            Err(Errno::PERM) if self.exited(child)?.is_some() => (),
            Err(e) => {
                let _ = child.kill();
                let _ = reap(child, until);
                return Err(e.into());
            }
        }
        reap(child, until)?;
        loop {
            match test_kill_process_group(self.0) {
                Err(Errno::SRCH) => return Ok(()),
                Err(e) if e != Errno::INTR => return Err(e.into()),
                _ => pause(until)?,
            }
        }
    }
}

#[cfg(windows)]
mod job;
#[cfg(windows)]
use job::Tree;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn completed_group_retains_the_exit_status_after_cleanup() -> io::Result<()> {
        for (script, expected) in [("exit 0", true), ("exit 1", false)] {
            let mut cmd = command(Path::new("/bin/sh"))?;
            cmd.args(["-c", script]);
            let mut sealed = false;
            let success = run(cmd, || false, || sealed = true)?;
            assert_eq!(success, expected);
            assert_eq!(sealed, !expected);
        }
        Ok(())
    }
}
