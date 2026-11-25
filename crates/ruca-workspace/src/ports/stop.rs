//! Signal the process object captured before checking its listener and workspace.
use std::io;

#[cfg(target_os = "linux")]
type Identity = std::os::fd::OwnedFd;
#[cfg(target_os = "macos")]
type Identity = [u32; 8];
#[cfg(windows)]
type Identity = std::os::windows::io::OwnedHandle;

pub struct StopTarget {
    pid: u32,
    identity: Identity,
}
impl StopTarget {
    pub fn open(pid: u32) -> io::Result<Self> {
        if pid <= 1 || pid == std::process::id() {
            return Err(io::Error::other("Select a development server process"));
        }
        #[cfg(target_os = "linux")]
        let identity = {
            use rustix::process::{Pid, PidfdFlags, pidfd_open};
            let id = i32::try_from(pid)
                .ok()
                .and_then(Pid::from_raw)
                .ok_or_else(|| io::Error::other("Invalid listener PID"))?;
            pidfd_open(id, PidfdFlags::empty()).map_err(|error| {
                if error == rustix::io::Errno::NOSYS {
                    io::Error::new(
                        io::ErrorKind::Unsupported,
                        "This Linux runtime does not support pidfd_open for stopping listeners",
                    )
                } else {
                    io::Error::from(error)
                }
            })?
        };
        #[cfg(target_os = "macos")]
        let identity = super::audit_token(i32::try_from(pid).map_err(io::Error::other)?)?;
        #[cfg(windows)]
        let identity = {
            use std::os::windows::io::{FromRawHandle, OwnedHandle};
            use windows_sys::Win32::{
                Storage::FileSystem::SYNCHRONIZE,
                System::Threading::{OpenProcess, PROCESS_TERMINATE},
            };
            let handle = unsafe { OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, 0, pid) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            unsafe { OwnedHandle::from_raw_handle(handle) }
        };
        Ok(Self { pid, identity })
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn active(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let mut fd = libc::pollfd {
                fd: self.identity.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            unsafe { libc::poll(&mut fd, 1, 0) == 0 }
        }
        #[cfg(target_os = "macos")]
        {
            super::audit_token(self.pid as i32).ok() == Some(self.identity)
        }
        #[cfg(windows)]
        {
            super::windows::alive(&self.identity)
        }
    }
    pub fn terminate(&self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            Ok(rustix::process::pidfd_send_signal(
                &self.identity,
                rustix::process::Signal::TERM,
            )?)
        }
        #[cfg(target_os = "macos")]
        {
            #[link(name = "proc")]
            unsafe extern "C" {
                fn proc_signal_with_audittoken(
                    token: *mut [u32; 8],
                    signal: libc::c_int,
                ) -> libc::c_int;
            }
            let mut token = self.identity;
            let error = unsafe { proc_signal_with_audittoken(&mut token, libc::SIGTERM) };
            if error == 0 {
                Ok(())
            } else {
                Err(io::Error::from_raw_os_error(error))
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::Threading::TerminateProcess;
            if unsafe { TerminateProcess(self.identity.as_raw_handle(), 1) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
    }
}
