//! Desktop notifications: the app's own on macOS once it runs from a bundle, otherwise
//! through the tool each platform already has.

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod mac;
pub(crate) mod routes;
pub(crate) mod sound;
#[cfg(test)]
mod test_button_tests;
#[cfg(all(test, unix))]
mod tests;
#[cfg(any(test, windows))]
pub(crate) mod windows;

use crate::{activity::ThreadKey, egui};
use std::{path::PathBuf, sync::Mutex};

/// A local destination. The operating system sees only an opaque ticket,
/// and a recent target is kept in the profile for clicks on a later launch.
pub(crate) type Target = (PathBuf, ThreadKey);

/// The last click not followed yet, with its target when the notification has one.
static CLICKED: Mutex<Option<Option<Target>>> = Mutex::new(None);

pub(crate) fn clicked() -> Option<Option<Target>> {
    CLICKED.lock().unwrap().take()
}

#[cfg(unix)]
#[cfg_attr(test, allow(dead_code))]
fn follow(ctx: &egui::Context, target: Option<Target>) {
    *CLICKED.lock().unwrap() = Some(target);
    ctx.request_repaint();
}

#[cfg(test)]
thread_local! {
    /// What a test would have shown, instead of showing it.
    pub(crate) static SENT: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(vec![]) };
}

/// Shows a notification, whose click leads to `target`. Best effort: on a machine without the
/// platform's tool nothing is shown, and the dot on the tab still says what happened.
pub(crate) fn send(
    ctx: &egui::Context,
    title: &str,
    body: &str,
    sound: &str,
    volume: u8,
    target: Option<Target>,
) {
    #[cfg(not(test))]
    sound::play(sound, volume, None);
    #[cfg(all(target_os = "macos", not(test)))]
    if mac::bundled() {
        mac::send(ctx, title, body, target);
    } else {
        // The texts go in as arguments: nothing in a pane's name is read as a script.
        let mut command = std::process::Command::new("osascript");
        command
            .args([
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
            ])
            .args([title, body])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // Waited for off the UI thread, so the tool leaves no zombie behind.
        std::thread::spawn(move || drop(command.status()));
    }
    #[cfg(all(unix, not(target_os = "macos"), not(test)))]
    {
        let (ctx, texts) = (ctx.clone(), [title.to_owned(), body.to_owned()]);
        let quiet = sound != "system";
        std::thread::spawn(move || {
            if notify_send("notify-send".as_ref(), &texts, quiet) {
                follow(&ctx, target);
            }
        });
    }
    #[cfg(all(windows, not(test)))]
    windows::send(ctx, title, body, target);
    #[cfg(test)]
    SENT.with_borrow_mut(|sent| sent.push(body.to_owned()));
    #[cfg(any(test, not(any(unix, windows))))]
    let _ = (ctx, title, body, sound, volume, target);
}

/// Orca's Send test notification. It is off with the notifications, and says so when macOS
/// would show nothing.
pub(crate) fn test_button(ui: &mut egui::Ui, settings: &crate::state::Settings) {
    let on = settings.notifications;
    // Asked before the click: the system answers later.
    #[cfg(target_os = "macos")]
    let refused = on && refused(ui.ctx());
    let button = egui::Button::new("Send test notification");
    if !ui.add_enabled(on, button).clicked() {
        return;
    }
    #[cfg(target_os = "macos")]
    if refused {
        crate::toast::info(ui.ctx(), REFUSED);
        return;
    }
    send(
        ui.ctx(),
        "Ruca",
        "This is a test notification from Ruca.",
        &settings.notify_sound,
        settings.notify_volume,
        None,
    );
}

/// Shows a notification with `notify-send` and waits until it is gone. True when it was clicked.
#[cfg(all(unix, any(test, not(target_os = "macos"))))]
fn notify_send(program: &std::ffi::OsStr, texts: &[String; 2], quiet: bool) -> bool {
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};
    // shortcut: a click on a notification past this many open ones does nothing; speak to the
    // desktop's D-Bus service directly to follow any number without a process each.
    const FOLLOWED: usize = 16;
    static WAITING: AtomicUsize = AtomicUsize::new(0);

    let run = |action: &[&str]| {
        let mut command = Command::new(program);
        command.arg("--app-name=Ruca").args(action);
        if quiet {
            command.arg("--hint=boolean:suppress-sound:true");
        }
        command
            .arg("--")
            .args(texts)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
    };
    let shown = (WAITING.fetch_add(1, Ordering::Relaxed) < FOLLOWED)
        // The action a click on the notification itself stands for.
        .then(|| run(&["--action=default=Open", "--wait"]).ok())
        .flatten()
        .filter(|out| out.status.success());
    WAITING.fetch_sub(1, Ordering::Relaxed);
    match shown {
        Some(out) => out.stdout.trim_ascii() == b"default",
        // Before libnotify 0.8 the tool refuses the options without showing anything.
        None => {
            let _ = run(&[]);
            false
        }
    }
}

/// Orca's first notification on macOS, sent once so that the system asks for permission then.
#[cfg(target_os = "macos")]
pub(crate) fn introduce(ctx: &egui::Context, settings: &mut crate::state::Settings) {
    #[cfg(not(test))]
    mac::listen(ctx);
    if !settings.notifications || settings.notify_introduced || !mac::bundled() {
        return;
    }
    settings.notify_introduced = true;
    send(
        ctx,
        "Ruca is ready to notify you",
        "Allow notifications so Ruca can alert you when agents finish or terminals need attention.",
        "none",
        0,
        None,
    );
}

#[cfg(target_os = "macos")]
pub(crate) const REFUSED: &str = "macOS is not showing Ruca's notifications. Turn on Allow notifications for ruca in System Settings.";

#[cfg(all(test, target_os = "macos"))]
thread_local! {
    pub(crate) static REFUSES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the user turned Ruca's notifications off in macOS, as last heard from the system.
#[cfg(target_os = "macos")]
pub(crate) fn refused(ctx: &egui::Context) -> bool {
    #[cfg(test)]
    if REFUSES.get() {
        return true;
    }
    mac::bundled() && mac::refused(ctx)
}
