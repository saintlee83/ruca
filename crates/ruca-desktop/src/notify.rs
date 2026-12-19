//! Desktop notifications, through the tool each platform already has.

pub(crate) mod sound;
#[cfg(all(test, unix))]
mod tests;

/// Shows a notification. Best effort: on a machine without the platform's tool nothing
/// is shown, and the dot on the tab still says what happened.
// shortcut: macOS and Linux only, and macOS shows it as Script Editor's; use the platform
// notification APIs once the app ships with an identity of its own.
pub fn send(title: &str, body: &str, sound: &str, volume: u8) {
    #[cfg(not(test))]
    sound::play(sound, volume, None);
    #[cfg(all(unix, not(test)))]
    {
        // The texts go in as arguments: nothing in a pane's name is read as a script.
        #[cfg(target_os = "macos")]
        let (program, script): (_, &[&str]) = (
            "osascript",
            &[
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
            ],
        );
        #[cfg(not(target_os = "macos"))]
        let (program, script): (_, &[&str]) = if sound == "system" {
            ("notify-send", &["--app-name=Ruca", "--"])
        } else {
            (
                "notify-send",
                &[
                    "--app-name=Ruca",
                    "--hint=boolean:suppress-sound:true",
                    "--",
                ],
            )
        };
        let mut command = std::process::Command::new(program);
        command
            .args(script)
            .args([title, body])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // Waited for off the UI thread, so the tool leaves no zombie behind.
        std::thread::spawn(move || drop(command.status()));
    }
    #[cfg(not(all(unix, not(test))))]
    let _ = (title, body, sound, volume);
}
