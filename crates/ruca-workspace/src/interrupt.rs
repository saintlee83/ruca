//! Lets a command that is asked to end clean up first.
use crate::INTERRUPTED;
use std::sync::atomic::Ordering;

/// Whether there is a terminal, at which a program can ask the user something.
pub(crate) fn at_terminal() -> bool {
    cfg!(unix) && std::fs::File::open("/dev/tty").is_ok()
}

#[cfg(unix)]
static FIRST_SIGNAL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

#[cfg(unix)]
pub(crate) fn was_sigint() -> bool {
    FIRST_SIGNAL.load(Ordering::Relaxed) == libc::SIGINT
}

#[cfg(unix)]
pub fn watch() {
    extern "C" fn note(signal: libc::c_int) {
        // Let the checkout distinguish Ctrl+C from a termination request.
        // A second signal cannot change how we handle the first.
        let _ = FIRST_SIGNAL.compare_exchange(0, signal, Ordering::Relaxed, Ordering::Relaxed);
        INTERRUPTED.store(true, Ordering::Release);
    }
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe {
            // Started to ignore it, as by nohup.
            if libc::signal(signal, note as *const () as libc::sighandler_t) == libc::SIG_IGN {
                libc::signal(signal, libc::SIG_IGN);
            }
        }
    }
}

#[cfg(windows)]
pub fn watch() {
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };
    unsafe extern "system" fn note(event: u32) -> i32 {
        let ours = matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT);
        if ours {
            INTERRUPTED.store(true, Ordering::Relaxed);
        }
        i32::from(ours)
    }
    unsafe { SetConsoleCtrlHandler(Some(note), 1) };
}
