//! Hold the OS process identity while lsof rechecks the listener and worktree.
use std::io;

#[cfg(target_os = "linux")]
pub(super) struct Target(std::os::fd::OwnedFd);
#[cfg(target_os = "linux")]
impl Target {
    pub fn open(pid: i32) -> io::Result<Self> {
        use rustix::process::{Pid, PidfdFlags, pidfd_open};
        let pid = Pid::from_raw(pid).ok_or_else(|| io::Error::other("Invalid listener PID"))?;
        Ok(Self(pidfd_open(pid, PidfdFlags::empty())?))
    }

    pub fn terminate(&mut self) -> io::Result<()> {
        Ok(rustix::process::pidfd_send_signal(
            &self.0,
            rustix::process::Signal::TERM,
        )?)
    }
}

#[cfg(target_os = "macos")]
pub(super) struct Target([u32; 8]);
#[cfg(target_os = "macos")]
impl Target {
    pub fn open(pid: i32) -> io::Result<Self> {
        orca_workspace::ports::audit_token(pid).map(Self)
    }

    pub fn terminate(&mut self) -> io::Result<()> {
        #[link(name = "proc")]
        unsafe extern "C" {
            fn proc_signal_with_audittoken(
                token: *mut [u32; 8],
                signal: libc::c_int,
            ) -> libc::c_int;
        }
        let error = unsafe { proc_signal_with_audittoken(&mut self.0, libc::SIGTERM) };
        if error == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(error))
        }
    }
}

pub(super) fn pin(pid: u32) -> io::Result<Target> {
    let pid = i32::try_from(pid).map_err(|_| io::Error::other("Invalid listener PID"))?;
    if pid <= 1 || pid as u32 == std::process::id() {
        return Err(io::Error::other("Select a development server process"));
    }
    Target::open(pid)
}
