//! A macOS terminal application owns its own window and shell. Only explicit
//! new-shell commands reach this module; Ruca's PTY sessions stay in Ruca.

use super::{Desktop, Path, PathBuf, egui};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::NSString;
use std::process::{Command, Stdio};
use std::{ffi::OsString, io};

pub(crate) const LABEL: &str = "Terminal application";
const BUILT_IN: &str = "Ruca (built-in)";

#[derive(Clone, Copy)]
struct App {
    name: &'static str,
    bundle: &'static str,
    launch: Launch,
}

#[derive(Clone, Copy)]
enum Launch {
    Folder,
    Ghostty,
    WezTerm,
    Kitty,
    Alacritty,
}

const APPS: [App; 7] = [
    App {
        name: "Terminal.app",
        bundle: "com.apple.Terminal",
        launch: Launch::Folder,
    },
    App {
        name: "iTerm2",
        bundle: "com.googlecode.iterm2",
        launch: Launch::Folder,
    },
    App {
        name: "Ghostty",
        bundle: "com.mitchellh.ghostty",
        launch: Launch::Ghostty,
    },
    App {
        name: "WezTerm",
        bundle: "com.github.wez.wezterm",
        launch: Launch::WezTerm,
    },
    App {
        name: "Warp",
        bundle: "dev.warp.Warp-Stable",
        launch: Launch::Folder,
    },
    App {
        name: "kitty",
        bundle: "net.kovidgoyal.kitty",
        launch: Launch::Kitty,
    },
    App {
        name: "Alacritty",
        bundle: "org.alacritty",
        launch: Launch::Alacritty,
    },
];

fn app(bundle: &str) -> Option<App> {
    APPS.into_iter().find(|a| a.bundle == bundle)
}

pub(crate) fn matches(query: &str) -> bool {
    "external terminal app".contains(query)
        || APPS.iter().any(|a| a.name.to_lowercase().contains(query))
}

pub(crate) fn name(bundle: &str) -> Option<&'static str> {
    app(bundle).map(|a| a.name)
}

impl App {
    /// Launch Services knows about system, user and nonstandard installations.
    fn installed(self) -> Option<PathBuf> {
        let url = NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(self.bundle))?;
        if !url.isFileURL() {
            return None;
        }
        url.to_file_path()
            .filter(|path| path.is_absolute() && path.is_dir())
    }

    /// Never compose shell source from a workspace path. Folder handlers get a
    /// directory, CLI-based apps get their own explicit working-directory flag.
    fn command(self, application: &Path, cwd: &Path) -> io::Result<Command> {
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err(io::Error::other("The terminal folder is unavailable."));
        }
        let mut open = Command::new("/usr/bin/open");
        open.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        open.arg("-a").arg(application);
        match self.launch {
            Launch::Folder => {
                // Keep the trailing separator so a file cannot be opened as a script.
                open.arg(cwd.join(""));
            }
            // macOS passes --args only to a newly launched application.
            Launch::Ghostty => {
                let mut directory = OsString::from("--working-directory=");
                directory.push(cwd);
                // A restored window can override the requested directory.
                // Always create the first window even if initial-window is off.
                open.args([
                    "-n",
                    "--args",
                    "--window-save-state=never",
                    "--initial-window=true",
                ])
                .arg(directory);
            }
            Launch::WezTerm => {
                open.args(["-n", "--args", "start", "--cwd"]).arg(cwd);
            }
            Launch::Kitty => {
                // A startup session can specify a different cwd or program.
                open.args(["-n", "--args", "--session", "none", "--working-directory"])
                    .arg(cwd);
            }
            Launch::Alacritty => {
                open.args(["-n", "--args", "--working-directory"]).arg(cwd);
            }
        }
        Ok(open)
    }
}

pub(crate) fn picker(ui: &mut egui::Ui, choice: &mut String) {
    let current = if choice.is_empty() {
        BUILT_IN
    } else {
        name(choice).unwrap_or("Unavailable")
    };
    crate::controls::rule(ui);
    ui.horizontal_wrapped(|ui| {
        let label = ui.label(egui::RichText::new(LABEL).size(14.0));
        if ui.available_size_before_wrap().x < 195. {
            ui.end_row();
        }
        let combo = egui::ComboBox::from_id_salt("terminal-application")
            .width(195.)
            .selected_text(current)
            .show_ui(ui, |ui| {
                ui.selectable_value(choice, String::new(), BUILT_IN);
                for app in APPS {
                    if app.installed().is_some() {
                        ui.selectable_value(choice, app.bundle.to_owned(), app.name);
                    } else {
                        ui.add_enabled(
                            false,
                            egui::Button::new(format!("{} (not installed)", app.name)),
                        );
                    }
                }
            })
            .response;
        crate::controls::label_combo(&combo, label.id);
    });
    ui.label(egui::RichText::new(
        "New Terminal and Open in Terminal use this app. External apps use their own windows and shell settings. Startup, split panes, agents and restored sessions stay in Ruca."
    ).size(12.5).weak());
}

impl Desktop {
    /// True means the user selected an external app, even if it could not open.
    /// Do not silently fall through to a different shell after a launch error.
    pub(crate) fn open_external_terminal(&mut self, ctx: &egui::Context, cwd: &Path) -> bool {
        let choice = &self.settings.terminal_application;
        if choice.is_empty() {
            return false;
        }
        let Some(app) = app(choice) else {
            self.error = Some("Choose an available app in Settings → Terminal.".to_owned());
            return true;
        };
        let Some(path) = app.installed() else {
            self.error = Some(format!(
                "{} is unavailable. Choose another app in Settings → Terminal.",
                app.name
            ));
            return true;
        };
        if let Err(error) = ruca_workspace::reach::answers(cwd)
            .and_then(|()| app.command(&path, cwd))
            .and_then(|command| dispatch(ctx, app.name, command))
        {
            self.error = Some(format!("Could not open {}. {error}", app.name));
        }
        true
    }
}

#[cfg(not(test))]
fn dispatch(ctx: &egui::Context, app: &'static str, mut command: Command) -> io::Result<()> {
    let ctx = ctx.clone();
    // Reap the short-lived launcher off the UI thread.
    std::thread::Builder::new()
        .name("terminal-app".into())
        .spawn(move || {
            if !command.status().is_ok_and(|status| status.success()) {
                crate::toast::info(
                    &ctx,
                    format!("Could not open {app}. Check the app and folder or select Ruca in Settings → Terminal."),
                );
            }
        })?;
    Ok(())
}

#[cfg(test)]
fn dispatch(ctx: &egui::Context, app: &'static str, command: Command) -> io::Result<()> {
    let arguments: Vec<OsString> = command.get_args().map(OsString::from).collect();
    ctx.data_mut(|data| {
        let key = egui::Id::new("test-terminal-app");
        assert!(
            data.get_temp::<(&'static str, Vec<OsString>)>(key)
                .is_none(),
            "duplicate terminal launch"
        );
        data.insert_temp(key, (app, arguments));
    });
    Ok(())
}

#[cfg(test)]
mod tests;
