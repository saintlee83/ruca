//! Whether what is typed into a terminal goes to the program it was opened for.
use super::{native, program, turn_tree::start_of_argv};
use crate::Session;
use std::{fs::File, io, mem::MaybeUninit, os::fd::AsRawFd};

/// Whether the program of this session reads the terminal now, key by key, as an agent's prompt
/// does. Not while a script runs before it, a program it started has the terminal, or one asks
/// for a line or a password. No also where that cannot be told.
pub fn reads_keys(session: &Session) -> bool {
    look(session).unwrap_or(false)
}

fn look(session: &Session) -> io::Result<bool> {
    let Some((pid, born)) = program(session)? else {
        return Ok(false);
    };
    let row = native::read(pid)?;
    let [called, first] = start_of_argv(pid)?;
    if row.born != born || runs_script(&called, &first) {
        return Ok(false);
    }
    let Some(terminal) = terminal(pid, row.group)? else {
        return Ok(false);
    };
    let mut mode = MaybeUninit::<libc::termios>::uninit();
    // SAFETY: the descriptor is open, and the settings are read only if they were written.
    if unsafe { libc::tcgetattr(terminal.as_raw_fd(), mode.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call above succeeded.
    let mode = unsafe { mode.assume_init() };
    Ok(mode.c_lflag & (libc::ICANON | libc::ECHO) == 0)
}

/// Whether it is the shell that runs a setup script before an agent. One that runs a file can be
/// the agent's own launcher, and an agent can have `-c` and a name that ends as a shell's does.
fn runs_script(called: &[u8], first: &[u8]) -> bool {
    called == b"/bin/sh" && first == b"-c"
}

fn open(path: &str) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    File::options()
        .read(true)
        .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
        .open(path)
}

/// The terminal of a process, if the process group `group` is in its foreground.
#[cfg(target_os = "linux")]
fn terminal(pid: u32, group: u32) -> io::Result<Option<File>> {
    let stat = std::fs::read(format!("/proc/{pid}/stat"))?;
    let stat = String::from_utf8_lossy(&stat);
    // Its name comes before the last bracket and can have any character.
    let fields = stat.rsplit(')').next().unwrap_or_default();
    let mut fields = fields.split_ascii_whitespace().skip(4);
    let device = fields.next().and_then(|n| n.parse::<u32>().ok());
    let Some(device) = device.filter(|_| fields.next() == Some(&group.to_string())) else {
        return Ok(None);
    };
    // Not its `fd/0`: Linux keeps that from others where a program is hardened or not readable.
    open(&format!("/dev/pts/{}", libc::minor(device.into()))).map(Some)
}

#[cfg(target_os = "macos")]
fn terminal(pid: u32, group: u32) -> io::Result<Option<File>> {
    // `libc` has it for the other BSDs only.
    unsafe extern "C" {
        fn devname_r(
            dev: libc::dev_t,
            kind: libc::mode_t,
            name: *mut libc::c_char,
            len: libc::c_int,
        ) -> *mut libc::c_char;
    }
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let len = size_of_val(&info) as i32;
    // SAFETY: the buffer is as long as said, and is read only if all of it was written.
    let info = unsafe {
        let kind = libc::PROC_PIDTBSDINFO;
        if libc::proc_pidinfo(pid as i32, kind, 0, info.as_mut_ptr().cast(), len) != len {
            return Err(io::Error::last_os_error());
        }
        info.assume_init()
    };
    if info.e_tpgid != group {
        return Ok(None);
    }
    let mut name = [0u8; 64];
    let (dev, len) = (info.e_tdev as libc::dev_t, name.len() as i32);
    // SAFETY: the buffer is as long as said.
    if unsafe { devname_r(dev, libc::S_IFCHR, name.as_mut_ptr().cast(), len) }.is_null() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let name = std::ffi::CStr::from_bytes_until_nul(&name).map_err(io::Error::other)?;
    open(&format!("/dev/{}", name.to_string_lossy())).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_before_the_agent_is_told_from_the_agent_s_launcher() {
        assert!(runs_script(b"/bin/sh", b"-c"));
        for (called, first) in [
            ("claude", "-c"),
            ("node", "/usr/bin/codex"),
            ("/bin/sh", "/usr/bin/goose"),
            // Its folder.
            ("/opt/bin/crush", "-c"),
        ] {
            assert!(
                !runs_script(called.as_bytes(), first.as_bytes()),
                "{called}"
            );
        }
    }
}
