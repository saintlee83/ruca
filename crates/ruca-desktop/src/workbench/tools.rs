//! Why Git or the GitHub CLI does not run, and what helps. Ruca runs none of these commands itself.
use crate::{controls, theme, toast};
use eframe::egui::{self, RichText, Ui};
use std::{
    io,
    process::{Command, Stdio},
    time::Duration,
};

/// How long a program may take to say its version. macOS checks a new one when it first runs.
const LIMIT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Trouble {
    /// It is not where the login shell looks.
    Missing,
    /// macOS has a stand-in for Git, which waits for the license of Xcode.
    License,
    /// The same, without Apple's command line tools behind it.
    DeveloperTools,
    /// It is there and fails, with what it says.
    Fails(String),
}

/// What keeps Git and the GitHub CLI from running.
pub(super) fn both() -> [Option<Trouble>; 2] {
    ["git", "gh"].map(trouble)
}

/// What keeps a program from running, which is looked for where the login shell looks.
pub(crate) fn trouble(program: &str) -> Option<Trouble> {
    let Some(path) = crate::settings::tool(program) else {
        return Some(Trouble::Missing);
    };
    let mut asked = Command::new(path);
    asked.arg("--version").stdin(Stdio::null());
    match ruca_workspace::output_within(&mut asked, LIMIT) {
        Ok(out) if out.status.success() => None,
        Ok(out) => {
            let said = [out.stderr, out.stdout].map(|b| String::from_utf8_lossy(&b).into_owned());
            let said = said.iter().map(|text| text.trim());
            let said = said.into_iter().find(|text| !text.is_empty());
            Some(said.map_or_else(|| Trouble::Fails(out.status.to_string()), of))
        }
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            let none = format!("(no answer within {} seconds)", LIMIT.as_secs());
            Some(Trouble::Fails(none))
        }
        Err(e) => Some(Trouble::Fails(e.to_string())),
    }
}

/// The same once more after the user did something about it: what was installed since can be in a
/// folder that only a shell started now names.
pub(super) fn look_again() -> [Option<Trouble>; 2] {
    // A test does not run the user's shell.
    #[cfg(all(unix, not(test)))]
    {
        use ruca_sessions::chat::shell_env;
        shell_env::read(|| ());
        shell_env::settle();
    }
    both()
}

fn of(said: &str) -> Trouble {
    let words = said.to_lowercase();
    if words.contains("xcode") && words.contains("license") {
        Trouble::License
    } else if [
        "no developer tools were found",
        "invalid active developer path",
    ]
    .iter()
    .any(|known| words.contains(known))
    {
        Trouble::DeveloperTools
    } else {
        // A few lines are enough to look it up.
        let lines: Vec<_> = said.lines().take(6).collect();
        Trouble::Fails(lines.join("\n").chars().take(600).collect())
    }
}

impl Trouble {
    /// What is wrong with `tool`, what that means, and the command that helps.
    fn told(&self, tool: &Tool) -> (String, String, Option<&'static str>) {
        let Tool { name, needed, .. } = tool;
        let then = "Run this in Terminal, then choose Check again.";
        match self {
            Self::Missing => (format!("{name} is not installed"), needed.to_string(), None),
            Self::License => (
                format!("Accept the Xcode license to use {name}"),
                format!("macOS blocks {name} until you accept it. {then}"),
                Some("sudo xcodebuild -license"),
            ),
            Self::DeveloperTools => (
                "Install Apple's command line tools".to_owned(),
                format!("{name} needs Apple's developer tools. {then}"),
                Some("xcode-select --install"),
            ),
            Self::Fails(said) => (
                format!("{name} is installed but does not run"),
                format!("{needed} It says:\n{said}"),
                None,
            ),
        }
    }
}

/// A program that Ruca needs, and where it comes from.
pub(super) struct Tool {
    pub name: &'static str,
    /// What does not work without it.
    pub needed: &'static str,
    pub url: &'static str,
}

pub(super) const GIT: Tool = Tool {
    name: "Git",
    needed: "Worktrees, changes and branches need Git on the PATH.",
    url: "https://git-scm.com/downloads",
};
pub(super) const GH: Tool = Tool {
    name: "GitHub CLI",
    needed: "Ruca uses the GitHub CLI (gh) to show pull requests, issues, and checks.",
    url: "https://cli.github.com",
};

pub(super) enum Answer {
    Dismiss,
    CheckAgain,
}

/// Orca's warning on the empty main area that a tool does not run. It stays while Ruca is `checking`
/// again.
pub(super) fn card(ui: &mut Ui, tool: &Tool, trouble: &Trouble, checking: bool) -> Option<Answer> {
    let p = theme::palette(ui.ctx());
    let Tool { name, url, .. } = tool;
    let (title, body, command) = trouble.told(tool);
    let mut answer = None;
    ui.add_space(20.0);
    egui::Frame::new()
        .stroke((1.0, theme::mix(p.status_warning, 0.5, p.background)))
        .corner_radius(8)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_max_width(420.0);
            ui.label(RichText::new(title).strong());
            ui.label(RichText::new(body).size(12.5).weak());
            if let Some(command) = command {
                ui.label(RichText::new(command).monospace().size(12.5));
            }
            ui.horizontal(|ui| {
                if *trouble == Trouble::Missing && ui.button(format!("Install {name}")).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
                if let Some(command) = command
                    && ui.button("Copy command").clicked()
                {
                    toast::copy(ui.ctx(), command, "command");
                }
                // Not disabled meanwhile, as it would lose the focus.
                let (text, spoken) = if checking {
                    ("Checking…", format!("Checking {name}…"))
                } else {
                    ("Check again", format!("Check {name} again"))
                };
                let again = ui.button(text);
                controls::name(&again, &spoken);
                if again.clicked() && !checking {
                    answer = Some(Answer::CheckAgain);
                }
                let dismiss = ui.button("Dismiss");
                if dismiss.clicked() {
                    answer = Some(Answer::Dismiss);
                }
            });
        });
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_program_says_when_it_fails_tells_what_helps() {
        for (said, trouble) in [
            (
                "You have not agreed to the Xcode license agreements. Please run 'sudo xcodebuild \
                 -license' from within a Terminal window to review and agree to the Xcode and \
                 Apple SDKs license.",
                Trouble::License,
            ),
            (
                "Agreeing to the Xcode/iOS license requires admin privileges, please run “sudo \
                 xcodebuild -license” and then retry this command.",
                Trouble::License,
            ),
            (
                "xcode-select: note: No developer tools were found, requesting install.",
                Trouble::DeveloperTools,
            ),
            (
                "xcrun: error: invalid active developer path \
                 (/Library/Developer/CommandLineTools), missing xcrun at: \
                 /Library/Developer/CommandLineTools/usr/bin/xcrun",
                Trouble::DeveloperTools,
            ),
            (
                "dyld: Library not loaded: libpcre2.dylib",
                Trouble::Fails("dyld: Library not loaded: libpcre2.dylib".into()),
            ),
        ] {
            assert_eq!(of(said), trouble);
        }
        let Trouble::Fails(long) = of(&"line\n".repeat(100)) else {
            panic!("it was taken for something known")
        };
        assert_eq!(long.lines().count(), 6);
    }
}
