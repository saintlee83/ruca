//! Check the lifetime of a selected process and the owning PID of an established local socket.
use std::{io, net::SocketAddr};

#[cfg(target_os = "linux")]
type Identity = std::fs::File;
#[cfg(target_os = "macos")]
type Identity = [u32; 8];
#[cfg(windows)]
type Identity = std::os::windows::io::OwnedHandle;

#[cfg(target_os = "macos")]
pub fn audit_token(pid: i32) -> io::Result<[u32; 8]> {
    unsafe extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn task_name_for_pid(
            task: libc::mach_port_t,
            pid: libc::pid_t,
            port: *mut libc::mach_port_t,
        ) -> libc::kern_return_t;
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            port: libc::mach_port_t,
        ) -> libc::kern_return_t;
    }
    let task = unsafe { mach_task_self_ };
    let mut port = 0;
    let result = unsafe { task_name_for_pid(task, pid, &mut port) };
    if result != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("Cannot identify process {pid} (Mach error {result})"),
        ));
    }
    const TASK_AUDIT_TOKEN: u32 = 15;
    let mut token = [0u32; 8];
    let mut count = token.len() as libc::mach_msg_type_number_t;
    let status = unsafe {
        libc::task_info(
            port,
            TASK_AUDIT_TOKEN,
            token.as_mut_ptr().cast(),
            &mut count,
        )
    };
    unsafe { mach_port_deallocate(task, port) };
    if status != 0 || count != token.len() as u32 {
        return Err(io::Error::other(format!(
            "Cannot read process identity (Mach error {status})"
        )));
    }
    Ok(token)
}

pub struct PinnedProcess {
    pid: u32,
    identity: Identity,
}
impl PinnedProcess {
    pub fn open(pid: u32) -> io::Result<Self> {
        if pid <= 1 || pid == std::process::id() {
            return Err(io::Error::other("Select a development server process"));
        }
        #[cfg(target_os = "linux")]
        let identity = std::fs::File::open(format!("/proc/{pid}"))?;
        #[cfg(target_os = "macos")]
        let identity = audit_token(i32::try_from(pid).map_err(io::Error::other)?)?;
        #[cfg(windows)]
        let identity = super::windows::pin(pid)
            .ok_or_else(|| io::Error::other("Cannot identify the process"))?;
        Ok(Self { pid, identity })
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn active(&self) -> bool {
        #[cfg(windows)]
        {
            super::windows::alive(&self.identity)
        }
        #[cfg(target_os = "macos")]
        {
            i32::try_from(self.pid)
                .ok()
                .and_then(|pid| audit_token(pid).ok())
                == Some(self.identity)
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            self.identity
                .metadata()
                .ok()
                .zip(std::fs::metadata(format!("/proc/{}", self.pid)).ok())
                .is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino())
        }
    }
    pub async fn confirm(&self, server: SocketAddr, client: SocketAddr) -> io::Result<bool> {
        if !server.ip().is_loopback() || !client.ip().is_loopback() || !self.active() {
            return Ok(false);
        }
        #[cfg(windows)]
        let owned = super::windows::owns_connection(self.pid, server, client)?;
        #[cfg(unix)]
        let owned = {
            // Kernel endpoints, UID and owning PID are returned by lsof for live connections.
            let uid = unsafe { libc::getuid() }.to_string();
            let pid = self.pid.to_string();
            let data = super::unix::lsof(&[
                "-u",
                &uid,
                "-p",
                &pid,
                "-iTCP",
                "-sTCP:ESTABLISHED",
                "-F0pn",
            ])
            .await?;
            let mut selected = false;
            super::unix::record(&data).any(|(key, value)| {
                if key == b'p' {
                    selected = value == pid.as_bytes();
                    return false;
                }
                if !selected || key != b'n' {
                    return false;
                }
                std::str::from_utf8(value)
                    .ok()
                    .and_then(|v| v.split_once("->"))
                    .is_some_and(|(a, b)| {
                        a.parse::<SocketAddr>() == Ok(server)
                            && b.parse::<SocketAddr>() == Ok(client)
                    })
            })
        };
        Ok(owned && self.active())
    }
}
