//! Commands for the desktop window that is open on this profile.
use super::{print, resolve_workspace};
use clap::{Args, Subcommand};
use ruca_sessions::{
    Uuid,
    desktop::{self, ANSWER_LIMIT, Command, Done, Pane},
};
use ruca_workspace::{Store, canonical_path};
use serde_json::json;
use std::{
    env, io,
    path::{Component, Path, PathBuf},
    process,
    time::{Duration, Instant},
};

/// A first start can wait for the system to check a new program.
const START_LIMIT: Duration = Duration::from_secs(30);

#[derive(Args)]
pub struct Target {
    /// Relative to the workspace, or absolute inside it. ./ and ../ start at the current directory.
    #[arg(required_unless_present = "named")]
    path: Option<PathBuf>,
    #[arg(long = "path", value_name = "PATH", conflicts_with = "path")]
    named: Option<PathBuf>,
    /// Workspace path, or "active" for the workspace enclosing the current directory.
    #[arg(long, default_value = "active")]
    worktree: PathBuf,
    /// Bring the window and the tab to the front.
    #[arg(long)]
    focus: bool,
}

#[derive(Subcommand)]
pub enum FileAction {
    /// Open a file as a tab in its workspace without changing your view.
    Open {
        #[command(flatten)]
        target: Target,
        /// Line to go to, from 1. Without --focus, once you select the tab.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        line: Option<u32>,
        /// Column in that line, from 1.
        #[arg(long, requires = "line", value_parser = clap::value_parser!(u32).range(1..))]
        column: Option<u32>,
    },
    /// Open a changed file's diff as a tab in its workspace without changing your view.
    Diff {
        #[command(flatten)]
        target: Target,
        /// The staged changes instead of the unstaged ones.
        #[arg(long)]
        staged: bool,
    },
}

#[derive(Args)]
pub struct Selected {
    /// Terminal ID, as in RUCA_TERMINAL_HANDLE and `ruca-session list`. Omit for the pane last
    /// used in the workspace enclosing the current directory.
    #[arg(long)]
    terminal: Option<Uuid>,
}

#[derive(Subcommand)]
pub enum TerminalAction {
    /// Type into a terminal pane.
    Send {
        #[command(flatten)]
        pane: Selected,
        /// Sent as it is. With --enter, an agent gets it pasted as one prompt.
        #[arg(long, allow_hyphen_values = true, required_unless_present_any = ["enter", "interrupt"])]
        text: Option<String>,
        /// Press Enter after the text.
        #[arg(long)]
        enter: bool,
        /// Press Ctrl+C last.
        #[arg(long)]
        interrupt: bool,
    },
    /// Close a terminal pane, its whole tab, or every terminal of a workspace. Refuses while
    /// one is working or its tab is pinned.
    Close {
        #[command(flatten)]
        pane: Selected,
        /// Close the whole tab with every pane of its split.
        #[arg(long)]
        tab: bool,
        #[arg(long, requires = "all")]
        worktree: Option<PathBuf>,
        /// Close every terminal of --worktree.
        #[arg(long, requires = "worktree", conflicts_with_all = ["terminal", "tab"])]
        all: bool,
    },
    /// Set the title of one terminal pane, or clear it with an empty --title.
    SetPaneTitle {
        #[command(flatten)]
        pane: Selected,
        #[arg(long, allow_hyphen_values = true)]
        title: String,
    },
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn ask(store: &Store, command: &Command) -> io::Result<Done> {
    desktop::ask(store.profile_dir(), command, ANSWER_LIMIT)
}

impl Target {
    /// The workspace, and the path in it.
    fn find(&self, store: &Store) -> io::Result<(PathBuf, PathBuf)> {
        let workspace = resolve_workspace(store, &self.worktree)?.1.path;
        let typed = self.path.as_ref().or(self.named.as_ref());
        let typed = typed.ok_or_else(|| invalid("Choose a file."))?;
        let path = inside(&workspace, &env::current_dir()?, typed)?;
        Ok((workspace, path))
    }
}

/// `typed` relative to the workspace. Its last part is kept as named: it may be a deleted
/// file, or a link that Git tracks under its own name.
fn inside(workspace: &Path, cwd: &Path, typed: &Path) -> io::Result<PathBuf> {
    let from = match typed.components().next() {
        Some(Component::CurDir | Component::ParentDir) => cwd,
        _ => workspace,
    };
    let full = from.join(typed);
    let real = match (full.parent().map(canonical_path), full.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        // Its folder was deleted too, or it ends in `..`.
        _ => canonical_path(&full).unwrap_or(full),
    };
    let path = real.strip_prefix(workspace).map_err(|_| {
        invalid(format!(
            "{} is not in the workspace {}.",
            typed.display(),
            workspace.display()
        ))
    })?;
    if path.as_os_str().is_empty() {
        return Err(invalid(
            "The selected workspace is a directory. Choose a file in it.",
        ));
    }
    Ok(path.to_owned())
}

impl Selected {
    fn pane(&self, store: &Store) -> io::Result<Pane> {
        Ok(match self.terminal {
            Some(id) => Pane::Terminal(id),
            None => Pane::ActiveIn(resolve_workspace(store, Path::new("active"))?.1.path),
        })
    }
}

pub fn file(store: &Store, action: FileAction, json: bool) -> io::Result<()> {
    let (target, staged, line, column) = match action {
        FileAction::Open {
            target,
            line,
            column,
        } => (target, None, line, column),
        FileAction::Diff { target, staged } => (target, Some(staged), None, None),
    };
    let (worktree, path) = target.find(store)?;
    let mut opened = json!({
        "worktree": worktree.to_string_lossy(),
        "relativePath": path.to_string_lossy(),
        "opened": true,
    });
    let focus = target.focus;
    let done = ask(
        store,
        &match staged {
            Some(staged) => Command::OpenDiff {
                worktree,
                path,
                staged,
                focus,
            },
            None => Command::OpenFile {
                worktree,
                path,
                line,
                column,
                focus,
            },
        },
    )?;
    opened["kind"] = if staged.is_some() { "diff" } else { "file" }.into();
    opened["message"] = done.message.as_str().into();
    print(json, "file", &opened, [done.message])
}

pub fn terminal(store: &Store, action: TerminalAction, json: bool) -> io::Result<()> {
    let (field, command) = match action {
        TerminalAction::Send {
            pane,
            text,
            enter,
            interrupt,
        } => {
            // From an unset variable: a bare Enter would submit whatever the terminal holds.
            if text.as_ref().is_some_and(String::is_empty) {
                return Err(invalid("Missing value for --text."));
            }
            let pane = pane.pane(store)?;
            let text = text.unwrap_or_default();
            (
                "send",
                Command::Send {
                    pane,
                    text,
                    enter,
                    interrupt,
                },
            )
        }
        TerminalAction::Close {
            worktree: Some(worktree),
            ..
        } => {
            let worktree = resolve_workspace(store, &worktree)?.1.path;
            ("close", Command::CloseAll { worktree })
        }
        TerminalAction::Close { pane, tab, .. } => {
            let pane = pane.pane(store)?;
            ("close", Command::Close { pane, tab })
        }
        TerminalAction::SetPaneTitle { pane, title } => {
            let pane = pane.pane(store)?;
            ("paneTitle", Command::SetPaneTitle { pane, title })
        }
    };
    let done = ask(store, &command)?;
    print(
        json,
        field,
        &json!({"handle": done.terminal, "message": done.message}),
        [done.message],
    )
}

/// Start the app on this profile without taking the focus, or show the one that runs.
pub fn open(store: &Store, json: bool) -> io::Result<()> {
    let profile = store.profile_dir();
    let started = !desktop::running(profile)?;
    if started {
        let own = ["RUCA_HOME", "ORCA_RUST_HOME"]
            .iter()
            .any(|key| env::var_os(key).is_some());
        start(launch(&env::current_exe()?, own.then_some(profile))?)?;
        let until = Instant::now() + START_LIMIT;
        while !desktop::running(profile)? {
            if Instant::now() >= until {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Ruca did not open a window. Start it by hand to see why.",
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    desktop::ask(profile, &Command::Show, START_LIMIT)?;
    print(
        json,
        "app",
        &json!({"running": true, "started": started}),
        [if started {
            "Started Ruca."
        } else {
            "Ruca is running."
        }],
    )
}

/// How to start the app installed with this command: every package keeps the two together.
fn launch(cli: &Path, profile: Option<&Path>) -> io::Result<process::Command> {
    // Installers link to the command from a directory on PATH.
    let app =
        canonical_path(cli)?.with_file_name(format!("ruca-desktop{}", env::consts::EXE_SUFFIX));
    if !app.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "The Ruca app is not at {}. Start Ruca yourself and try again.",
                app.display()
            ),
        ));
    }
    let bundle = app.ancestors().nth(3).filter(|bundle| {
        cfg!(target_os = "macos")
            && app.parent().is_some_and(|p| p.ends_with("Contents/MacOS"))
            && bundle.extension().is_some_and(|e| e == "app")
    });
    let mut command;
    if let Some(bundle) = bundle {
        // Launch Services gives it a Dock icon and keeps it apart from this terminal. A new
        // instance, since one on another profile may be running, and it drops the environment.
        command = process::Command::new("/usr/bin/open");
        command.arg("-g").arg("-n");
        if let Some(profile) = profile {
            let mut home = std::ffi::OsString::from("RUCA_HOME=");
            home.push(profile);
            command.arg("--env").arg(home);
        }
        command.arg(bundle).args(["--args", "--background"]);
    } else {
        command = process::Command::new(app);
        command.arg("--background");
        // Of the pane this command may run in, not of the app.
        for key in [
            "RUCA_TERMINAL_HANDLE",
            "RUCA_WORKSPACE_ID",
            "RUCA_WORKTREE_ID",
        ] {
            command.env_remove(key);
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::{
                CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
            };
            std::os::windows::process::CommandExt::creation_flags(
                &mut command,
                CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS,
            );
        }
    }
    command
        .stdin(process::Stdio::null())
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null());
    Ok(command)
}

fn start(mut command: process::Command) -> io::Result<()> {
    let mut child = command.spawn()?;
    // `open` ends once the app is on its way. The app itself keeps running.
    if command.get_program() == "/usr/bin/open" && !child.wait()?.success() {
        return Err(io::Error::other(
            "macOS did not start Ruca. Start it by hand to see why.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_path_is_read_from_the_workspace_or_the_current_directory() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let base = canonical_path(root.path())?;
        let workspace = base.join("work");
        fs::create_dir_all(workspace.join("src"))?;
        fs::write(workspace.join("src/a.rs"), "")?;
        let src = workspace.join("src");
        let find = |typed: &str| inside(&workspace, &src, Path::new(typed));
        let a = Path::new("src").join("a.rs");
        assert_eq!(find("src/a.rs")?, a);
        assert_eq!(find("./a.rs")?, a);
        assert_eq!(find("../src/a.rs")?, a);
        assert_eq!(find(workspace.join("src/a.rs").to_str().unwrap())?, a);
        // Deleted, alone and with its folder.
        assert_eq!(find("src/gone.rs")?, Path::new("src").join("gone.rs"));
        assert_eq!(find("old/gone.rs")?, Path::new("old").join("gone.rs"));
        for bad in [
            "..",
            "../..",
            "../../other",
            "/etc/hosts",
            "src/../../other",
        ] {
            assert!(find(bad).is_err(), "{bad}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&base, workspace.join("out"))?;
            assert!(find("out/other").is_err());
            // The same folder by another name, as /tmp is on macOS.
            std::os::unix::fs::symlink(&workspace, base.join("alias"))?;
            let alias = base.join("alias/src/a.rs");
            assert_eq!(find(alias.to_str().unwrap())?, a);
        }
        Ok(())
    }

    #[test]
    fn the_app_beside_the_command_starts_in_the_background() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let base = canonical_path(root.path())?;
        let bin = base.join("Ruca.app/Contents/MacOS");
        fs::create_dir_all(&bin)?;
        let cli = bin.join("ruca");
        fs::write(&cli, "")?;
        let missing = launch(&cli, None).unwrap_err().to_string();
        assert!(missing.contains("Start Ruca yourself"), "{missing}");
        let app = bin.join(format!("ruca-desktop{}", env::consts::EXE_SUFFIX));
        fs::write(&app, "")?;
        let profile = base.join("profile");
        let command = launch(&cli, Some(&profile))?;
        let args: Vec<_> = command.get_args().map(|a| a.to_string_lossy()).collect();
        if cfg!(target_os = "macos") {
            assert_eq!(command.get_program(), "/usr/bin/open");
            let home = format!("RUCA_HOME={}", profile.display());
            let bundle = base.join("Ruca.app").display().to_string();
            assert_eq!(
                args,
                [
                    "-g",
                    "-n",
                    "--env",
                    &home,
                    &bundle,
                    "--args",
                    "--background"
                ]
            );
        } else {
            assert_eq!(command.get_program(), app);
            assert_eq!(args, ["--background"]);
        }
        // Outside a bundle, as on Linux, and through the link an installer makes.
        #[cfg(unix)]
        {
            let lib = base.join("lib");
            fs::create_dir(&lib)?;
            fs::write(lib.join("ruca"), "")?;
            fs::write(lib.join("ruca-desktop"), "")?;
            let link = base.join("ruca");
            std::os::unix::fs::symlink(lib.join("ruca"), &link)?;
            let command = launch(&link, None)?;
            assert_eq!(command.get_program(), lib.join("ruca-desktop"));
        }
        Ok(())
    }
}
