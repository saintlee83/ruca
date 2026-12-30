pub mod agents;

use std::env;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(feature = "pty")]
mod keyboard;
#[cfg(feature = "pty")]
pub use keyboard::KeyboardModes;
mod paste;
pub use paste::paste;
#[cfg(feature = "pty")]
mod pictures;
#[cfg(feature = "pty")]
pub use pictures::{Image, Picture, Pictures, Pixels};
#[cfg(feature = "pty")]
mod pty;
#[cfg(feature = "pty")]
pub use pty::{Change, PtySession, clear, reset_input_modes};
#[cfg(feature = "pty")]
mod view;
#[cfg(feature = "pty")]
pub use view::{View, ViewColors, fixed_color};
#[cfg(feature = "pty")]
pub use vt100::{
    Callbacks, Cell, Color, CursorStyle, MouseProtocolEncoding, MouseProtocolMode, Parser,
    PictureString, Screen, Strip, normalize_osc_terminators, picture_rest, printed_after,
};

/// Run a command (or the system shell for empty argv) on the caller's terminal.
/// On Unix a successful launch replaces the calling process, preserving job control.
pub fn run_foreground(cwd: &Path, argv: &[OsString]) -> io::Result<i32> {
    let mut command = foreground_command(cwd, argv)?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec())
    }
    #[cfg(windows)]
    {
        windows_console::run(&mut command)
    }
}

fn foreground_command(cwd: &Path, argv: &[OsString]) -> io::Result<Command> {
    let cwd = std::path::absolute(cwd)?;
    if !std::fs::metadata(&cwd)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "terminal requires a workspace directory",
        ));
    }
    let program = argv
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(default_shell);
    #[cfg(windows)]
    if program.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "batch files require a command interpreter; pass the native executable to preserve arguments",
        ));
    }
    // Resolve explicit relative paths against the workspace on every platform.
    let mut command = if program.components().count() > 1 {
        Command::new(cwd.join(program))
    } else {
        Command::new(program)
    };
    if let Some((_, args)) = argv.split_first() {
        command.args(args);
    } else {
        #[cfg(unix)]
        command.arg("-l");
    }
    command.current_dir(&cwd);
    #[cfg(unix)]
    command.env("PWD", &cwd);
    Ok(command)
}

/// The user's login shell.
#[cfg(unix)]
pub fn default_shell() -> PathBuf {
    env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "/bin/zsh".into()
            } else {
                "/bin/sh".into()
            }
        })
}

#[cfg(windows)]
pub fn default_shell() -> PathBuf {
    if let Some(shell) = ruca_env::var_os("RUCA_TERMINAL_WINDOWS_SHELL").filter(|s| !s.is_empty()) {
        return shell.into();
    }
    let root = env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let system = Path::new(&root).join("System32");
    let powershell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
    if powershell.is_file() {
        powershell
    } else {
        system.join("cmd.exe")
    }
}

#[cfg(windows)]
mod windows_console {
    use super::*;
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };

    unsafe extern "system" fn keep_waiting(event: u32) -> i32 {
        i32::from(matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT))
    }

    pub(super) fn run(command: &mut Command) -> io::Result<i32> {
        // Windows signals every process on the console. Only the child owns this prompt.
        let installed = unsafe { SetConsoleCtrlHandler(Some(keep_waiting), 1) } != 0;
        let result = command.status();
        if installed {
            unsafe { SetConsoleCtrlHandler(Some(keep_waiting), 0) };
        }
        result?
            .code()
            .ok_or_else(|| io::Error::other("child exit status unavailable"))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn command_preserves_argument_bytes_and_working_directory() {
        let literal = OsString::from_vec(b"two words; $PWD *\xff".to_vec());
        let output = foreground_command(
            Path::new("/"),
            &[
                "./bin/sh".into(),
                "-c".into(),
                r#"test "$(pwd)" = / && printf '%s' "$1" && exit 17"#.into(),
                "sh".into(),
                literal.clone(),
            ],
        )
        .unwrap()
        .output()
        .unwrap();
        assert_eq!(output.status.code(), Some(17));
        assert_eq!(output.stdout, literal.into_vec());
    }
}
