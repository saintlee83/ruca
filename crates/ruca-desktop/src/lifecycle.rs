//! macOS desktop events. The system log can retain these messages, so pass only
//! fixed labels and compiler source locations. Leave panic and error text out.

use std::ffi::{CStr, CString};
use std::panic;

pub(super) fn record(event: &CStr) {
    // SAFETY: the fixed format has one %s and both C strings live through the call.
    unsafe {
        libc::syslog(
            libc::LOG_NOTICE,
            c"Ruca lifecycle %s".as_ptr(),
            event.as_ptr(),
        );
    }
}

fn panic_site(file: &str, line: u32) -> Option<CString> {
    let name = file.rsplit(['/', '\\']).next()?;
    if !name.ends_with(".rs")
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
    {
        return None;
    }
    CString::new(format!("main thread panic at {name}:{line}")).ok()
}

fn outcome(result: &eframe::Result) -> &'static CStr {
    use eframe::Error;
    match result {
        Ok(()) => c"returned normally",
        Err(Error::AppCreation(_)) => c"backend error AppCreation",
        Err(Error::Winit(_)) => c"backend error Winit",
        Err(Error::WinitEventLoop(_)) => c"backend error WinitEventLoop",
        Err(Error::Glutin(_)) => c"backend error Glutin",
        Err(Error::NoGlutinConfigs(..)) => c"backend error NoGlutinConfigs",
        Err(Error::OpenGL(_)) => c"backend error OpenGL",
    }
}

pub(super) fn run(desktop: impl FnOnce() -> eframe::Result) -> eframe::Result {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        // A pane can still catch this panic. Shutdown has its own callback.
        if objc2::MainThreadMarker::new().is_some() {
            let site = info
                .location()
                .and_then(|at| panic_site(at.file(), at.line()));
            record(site.as_deref().unwrap_or(c"main thread panic"));
        }
        previous(info);
    }));
    record(c"startup");
    let result = desktop();
    record(outcome(&result));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_locations_exclude_directories_and_unexpected_text() {
        for file in [
            "/private/build/src/terminal.rs",
            r"C:\private\src\terminal.rs",
        ] {
            assert_eq!(
                panic_site(file, 42).as_deref(),
                Some(c"main thread panic at terminal.rs:42")
            );
        }
        assert!(panic_site("src/bad\nname.rs", 42).is_none());
        assert!(panic_site("private data", 42).is_none());
    }

    #[test]
    fn only_the_error_class_is_reported() {
        let error = std::io::Error::other("private detail");
        let failed = Err(eframe::Error::AppCreation(Box::new(error)));
        assert_eq!(outcome(&failed), c"backend error AppCreation");
        assert_eq!(outcome(&Ok(())), c"returned normally");
    }
}
