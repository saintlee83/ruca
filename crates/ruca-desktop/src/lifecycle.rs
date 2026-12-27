//! macOS desktop events. The system log can retain these messages, so pass only
//! fixed labels and compiler source locations. Leave panic and error text out.

use objc2::{
    MainThreadMarker,
    ffi::class_addMethod,
    runtime::{AnyClass, AnyObject, Imp, Sel},
    sel,
};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSApplicationTerminateReply};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSUserDefaults, ns_string};
use std::ffi::{CStr, CString};
use std::panic;
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

/// Register the terminal-friendly fallback before AppKit creates any input
/// clients. Registration is process-local and lower priority than a user's
/// app, global, managed or command-line preference.
fn prefer_key_repeat(defaults: &NSUserDefaults, key: &NSString) {
    if defaults.objectForKey(key).is_none() {
        let off = NSNumber::new_bool(false);
        let values =
            NSDictionary::<NSString, objc2::runtime::AnyObject>::from_slices(&[key], &[&off]);
        // SAFETY: The dictionary contains one NSString key and a boolean
        // NSNumber. Both are property-list values accepted by NSUserDefaults.
        unsafe { defaults.registerDefaults(&values) };
    }
}

/// Closing the last window keeps a regular Mac app available from the Dock.
/// A helper without a Dock icon must still be able to exit.
#[derive(Default, PartialEq)]
pub(super) enum WindowClose {
    #[default]
    Exit,
    Dock,
    Hide,
}

impl WindowClose {
    pub(super) fn native() -> Self {
        if let Some(mtm) = MainThreadMarker::new()
            && NSApplication::sharedApplication(mtm).activationPolicy()
                == NSApplicationActivationPolicy::Regular
        {
            Self::Dock
        } else {
            Self::Exit
        }
    }

    pub(super) fn accept(&mut self, ctx: &eframe::egui::Context) {
        if *self == Self::Exit {
            record(c"window close accepted");
        } else {
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::CancelClose);
            *self = Self::Hide;
        }
    }

    /// Run after the last frame has saved its layout. AppKit restores the same
    /// window on Dock activation, including the selected tab and live panes.
    pub(super) fn finish_frame(&mut self) {
        if *self == Self::Hide {
            *self = Self::Dock;
            if let Some(mtm) = MainThreadMarker::new() {
                record(c"window hidden to Dock");
                NSApplication::sharedApplication(mtm).hide(None);
            }
        }
    }
}

/// Whether the window has something to ask before Ruca ends, and whether it was told to end.
static HOLDS: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicBool = AtomicBool::new(false);
static WINDOW: OnceLock<eframe::egui::Context> = OnceLock::new();

unsafe extern "C-unwind" fn should_terminate(
    _: &AnyObject,
    _: Sel,
    _: &NSApplication,
) -> NSApplicationTerminateReply {
    if !HOLDS.load(Ordering::Relaxed) {
        return NSApplicationTerminateReply::TerminateNow;
    }
    ASKED.store(true, Ordering::Relaxed);
    bring_forward();
    if let Some(ctx) = WINDOW.get() {
        ctx.request_repaint();
    }
    NSApplicationTerminateReply::TerminateCancel
}

/// Command-Q, Quit in the Dock and a logout end the process without a close request. winit's
/// delegate has no method to answer them: one is added to its class.
pub(super) fn answer_quit(class: &AnyClass) {
    type ShouldTerminate =
        unsafe extern "C-unwind" fn(&AnyObject, Sel, &NSApplication) -> NSApplicationTerminateReply;
    // SAFETY: AppKit calls the method with the arguments its type encoding names: the
    // receiver, the selector and an object. It returns an unsigned long.
    unsafe {
        let method = std::mem::transmute::<ShouldTerminate, Imp>(should_terminate);
        class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            sel!(applicationShouldTerminate:),
            method,
            c"Q@:@".as_ptr(),
        );
    }
}

/// Call in each frame. A quit is then answered with the window's question, or at once.
pub(super) fn hold_quit(ctx: &eframe::egui::Context, holds: bool) {
    WINDOW.get_or_init(|| ctx.clone());
    HOLDS.store(holds, Ordering::Relaxed);
}

/// Whether a quit waits for the window's question.
pub(super) fn quit_asked() -> bool {
    ASKED.swap(false, Ordering::Relaxed)
}

/// Show the app again after it was hidden to the Dock. winit focuses only a visible window.
pub(super) fn bring_forward() {
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        app.unhide(None);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }
}

/// Show the app again after it was hidden, and leave the keyboard where it is.
pub(super) fn show_behind() {
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        if app.isHidden() {
            app.unhideWithoutActivation();
        }
    }
}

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
    objc2::rc::autoreleasepool(|_| {
        prefer_key_repeat(
            &NSUserDefaults::standardUserDefaults(),
            ns_string!("ApplePressAndHoldEnabled"),
        );
    });
    let result = desktop();
    record(outcome(&result));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Desktop, Navigation, Tab, egui};
    use egui_kittest::{Harness, kittest::Queryable};
    use std::io;

    #[test]
    fn press_and_hold_is_a_process_fallback_and_respects_existing_choices() {
        use objc2::AnyThread;
        objc2::rc::autoreleasepool(|_| {
            let suite = ns_string!("app.ruca.tests.key-repeat");
            let defaults =
                NSUserDefaults::initWithSuiteName(NSUserDefaults::alloc(), Some(suite)).unwrap();
            let before = defaults.persistentDomainForName(suite);
            let missing = ns_string!("RucaTestPressAndHoldUnset");
            let enabled = ns_string!("RucaTestPressAndHoldOn");
            let disabled = ns_string!("RucaTestPressAndHoldOff");
            let initial = NSDictionary::<NSString, objc2::runtime::AnyObject>::from_slices(
                &[enabled, disabled],
                &[&NSNumber::new_bool(true), &NSNumber::new_bool(false)],
            );
            // SAFETY: Test-only registration uses boolean values and string keys.
            unsafe { defaults.registerDefaults(&initial) };
            assert!(defaults.objectForKey(missing).is_none());
            for key in [missing, enabled, disabled] {
                prefer_key_repeat(&defaults, key);
                prefer_key_repeat(&defaults, key);
            }
            assert!(defaults.objectForKey(missing).is_some());
            assert!(!defaults.boolForKey(missing));
            assert!(defaults.boolForKey(enabled));
            assert!(!defaults.boolForKey(disabled));
            assert_eq!(before, defaults.persistentDomainForName(suite));
        })
    }

    #[test]
    fn quitting_waits_for_the_question_of_the_window() {
        use objc2::{AnyThread, ClassType, define_class, msg_send, rc::Retained};
        use objc2_foundation::NSObject;
        define_class!(
            // SAFETY: NSObject has no subclassing requirements, and this type has no state.
            #[unsafe(super = NSObject)]
            struct RucaQuitTestDelegate;
        );
        answer_quit(RucaQuitTestDelegate::class());
        // SAFETY: The method takes an application, which it does not use.
        let quit = || unsafe {
            let delegate: Retained<RucaQuitTestDelegate> =
                msg_send![RucaQuitTestDelegate::alloc(), init];
            let reply: NSApplicationTerminateReply =
                msg_send![&delegate, applicationShouldTerminate: &*delegate];
            reply
        };
        let ctx = egui::Context::default();
        assert_eq!(quit(), NSApplicationTerminateReply::TerminateNow);
        assert!(!quit_asked());
        hold_quit(&ctx, true);
        assert_eq!(quit(), NSApplicationTerminateReply::TerminateCancel);
        assert!(quit_asked() && !quit_asked());
        hold_quit(&ctx, false);
        assert_eq!(quit(), NSApplicationTerminateReply::TerminateNow);
    }

    fn request_close(h: &mut Harness<'_, Desktop>) -> bool {
        h.input_mut()
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        h.run_steps(1);
        h.output().viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    }

    #[test]
    fn closing_a_regular_window_keeps_the_workspace_and_restart_releases_it() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        h.state_mut().window_close = WindowClose::Dock;
        let workspace = h.state().workspace.clone().unwrap();
        let layout = h.state().benches[&workspace]
            .list
            .iter()
            .map(Tab::key)
            .collect::<Vec<_>>();
        assert!(request_close(&mut h));
        assert!(h.state().window_close == WindowClose::Hide);
        assert_eq!(h.state().workspace.as_ref(), Some(&workspace));
        assert!(
            h.state().benches[&workspace]
                .list
                .iter()
                .map(Tab::key)
                .eq(layout)
        );
        h.state_mut().next = Some(Navigation::Restart);
        h.run_steps(1);
        assert!(h.state().window_close == WindowClose::Exit);
        assert!(!request_close(&mut h));
        Ok(())
    }

    #[test]
    fn cancelling_dirty_window_close_restart_or_quit_keeps_the_editor_visible() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let app = h.state_mut();
        app.window_close = WindowClose::Dock;
        app.explorer.as_mut().unwrap().preview("notes".into())?;
        app.benches
            .get_mut(app.workspace.as_ref().unwrap())
            .unwrap()
            .reveal(Tab::File("notes".into()));
        app.explorer.as_mut().unwrap().documents[0].text = "unfinished".into();
        assert!(request_close(&mut h));
        for next in [None, Some(Navigation::Restart), Some(Navigation::Quit)] {
            if next.is_some() {
                h.state_mut().next = next;
            }
            h.run_steps(3);
            h.get_by_label("Unsaved Changes");
            h.get_by_label("Cancel").click();
            h.run_steps(4);
            assert!(h.state().window_close == WindowClose::Dock);
            assert!(h.state().next.is_none());
            assert_eq!(
                h.state().explorer.as_ref().unwrap().documents[0].text,
                "unfinished"
            );
            assert_eq!(
                std::fs::read(temp.path().join("project/notes"))?,
                b"local-only"
            );
        }
        h.state_mut().explorer.as_mut().unwrap().documents[0].discard();
        h.state_mut().next = Some(Navigation::Quit);
        h.run_steps(1);
        assert!(h.state().window_close == WindowClose::Exit);
        assert!(!request_close(&mut h));
        Ok(())
    }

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
