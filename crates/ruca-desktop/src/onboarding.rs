//! Orca's first-launch onboarding: where agents open, the default agent, the look,
//! task sources and notifications. Getting started can revisit setup.

mod checklist;
mod task_sources;

use crate::Desktop;
use crate::controls;
use crate::icons;
use crate::job::Job;
use eframe::egui::{self, RichText};
use ruca_workspace::{Store, accounts::gh_sign_in};
use std::{io, path::Path};

/// The one for task sources.
const SOURCES: usize = 3;
/// Each step: what its page asks, the line under it, and its name in the step list.
const STEPS: [(&str, &str, &str); 5] = [
    (
        "How do you want to work with agents?",
        "Pick where new agents open.",
        "Chat or Terminal",
    ),
    (
        "Pick your default agent",
        "Agents without chat support open in a terminal instead.",
        "Default Agent",
    ),
    (
        "Make it feel like home",
        "Change any time in Settings.",
        "Appearance",
    ),
    (
        "Set up task sources",
        "Review GitHub and Linear for Tasks. You can finish setup later.",
        "Integrations",
    ),
    (
        "Set up notifications",
        "Ruca will notify you when agents are done or need help.",
        "Notifications",
    ),
];

/// Whether Ruca can use GitHub with a sign-in.
#[derive(Clone, Copy, Debug, PartialEq)]
enum GitHub {
    Connected,
    NotInstalled,
    SignIn,
    Unavailable,
}

struct Checked {
    github: GitHub,
    /// What is used, or what to do for a sign-in.
    said: String,
    sign_in: Option<gh_sign_in::SignIn>,
}

/// Of what GitHub said to the sign-in that requests have.
fn told(checked: io::Result<String>) -> (GitHub, String) {
    match checked {
        Ok(label) => (GitHub::Connected, format!("Signed in with {label}")),
        Err(e) => {
            let github = match e.kind() {
                io::ErrorKind::NotFound => GitHub::NotInstalled,
                io::ErrorKind::PermissionDenied => GitHub::SignIn,
                _ => GitHub::Unavailable,
            };
            let why = e.to_string();
            let mut why = why.trim_end_matches('.').chars();
            let first = why.next().into_iter().flat_map(char::to_uppercase);
            (github, format!("{}.", first.chain(why).collect::<String>()))
        }
    }
}

/// Keep local task source checks scoped to this visit.
pub struct Onboarding {
    guide: Option<checklist::Guide>,
    step: usize,
    github: Option<GitHub>,
    said: String,
    sign_in: Option<gh_sign_in::SignIn>,
    checking: Option<Job<Checked>>,
    linear: task_sources::LinearSetup,
}

impl Onboarding {
    pub fn new() -> Self {
        Self {
            step: 0,
            guide: None,
            github: None,
            said: String::new(),
            sign_in: None,
            checking: None,
            linear: Default::default(),
        }
    }

    /// The one that opens by itself, until it was finished or put off. A step can ask for a
    /// relaunch, so it goes on where it was.
    pub fn first(settings: &crate::state::Settings) -> Option<Self> {
        (!settings.onboarded).then(|| Self {
            step: settings.onboarding_step.min(STEPS.len() - 1),
            ..Self::new()
        })
    }

    fn check_github(&mut self, ctx: &egui::Context, store: &Store, project: Option<&Path>) {
        self.github = None;
        let (store, project) = (store.clone(), project.map(Path::to_owned));
        self.checking = Some(Job::start(ctx, move || {
            // A test must not ask GitHub with the developer's own.
            if cfg!(test) {
                return Err(io::ErrorKind::Unsupported.into());
            }
            gh_sign_in::try_again();
            let (github, said) = told(gh_sign_in::check(&store, project.as_deref()));
            Ok(Checked {
                github,
                said,
                sign_in: gh_sign_in::sign_in(&store).ok(),
            })
        }));
    }
}

/// An agent's id as a name: `claude` reads Claude.
pub(crate) fn named(id: &str) -> String {
    let mut chars = id.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

impl Desktop {
    /// The onboarding dialog, while it is open.
    pub(crate) fn onboarding_dialog(&mut self, ctx: &egui::Context) {
        self.note_browser();
        let Some(onboarding) = &mut self.onboarding else {
            return;
        };
        if let Some(found) = onboarding.checking.as_ref().and_then(Job::poll) {
            onboarding.checking = None;
            let found = found.unwrap_or_else(|e| Checked {
                github: GitHub::Unavailable,
                said: e.to_string(),
                sign_in: None,
            });
            onboarding.github = Some(found.github);
            onboarding.said = found.said;
            onboarding.sign_in = found.sign_in;
        }
        if onboarding.github == Some(GitHub::Connected) || onboarding.linear.available() {
            self.settings.task_source_found = true;
        }
        if let Some(guide) = onboarding.guide {
            if !self.settings.task_source_found {
                let project = self.project.as_ref().map(|p| p.path.as_path());
                if onboarding.github.is_none() && onboarding.checking.is_none() {
                    onboarding.check_github(ctx, &self.store, project);
                }
                onboarding.linear.check(ctx, &self.store, project);
            }
            self.setup_checklist(ctx, guide);
            return;
        }
        let step = onboarding.step;
        let p = crate::theme::palette(ctx);
        let mut next = None::<Option<usize>>;
        let mut recheck = false;
        let mut sign_in = None;
        let mut default_agent = None;
        egui::Modal::new(egui::Id::new("onboarding")).show(ctx, |ui| {
            controls::dialog_width(ui, 620.0);
            controls::dialog_page(ui, step);
            ui.label(
                RichText::new("Welcome to Ruca")
                    .size(12.0)
                    .color(p.muted_foreground),
            );
            ui.add_space(8.0);
            // Continue and Set up later stay on screen under a long page.
            controls::dialog_body(ui, 130.0, |ui| {
                ui.horizontal_top(|ui| {
                    // The steps, the one open marked, where the page has room beside them.
                    if ui.available_width() >= 450.0 {
                        ui.vertical(|ui| {
                            ui.set_width(150.0);
                            for (index, (.., name)) in STEPS.iter().enumerate() {
                                let ink = if index == step {
                                    p.foreground
                                } else {
                                    p.muted_foreground
                                };
                                let mark = if index < step { "✓ " } else { "" };
                                ui.label(
                                    RichText::new(format!("{mark}{name}")).size(13.0).color(ink),
                                );
                            }
                        });
                        // Space, not a separator: a vertical one would stretch the dialog to the window.
                        ui.add_space(16.0);
                    }
                    ui.vertical(|ui| {
                        let (title, under, _) = STEPS[step];
                        ui.label(RichText::new(title).size(18.0).strong());
                        ui.label(RichText::new(under).size(13.0).color(p.muted_foreground));
                        ui.add_space(12.0);
                        match step {
                            0 => {
                                ui.label(RichText::new("Agents open in").size(12.0).weak());
                                let surfaces = [
                                    (
                                        "chat",
                                        "Chat UI",
                                        "Recommended · rich messages, visuals and images.",
                                    ),
                                    ("terminal", "Terminal UI", "Each agent's own CLI."),
                                ];
                                for (value, label, about) in surfaces {
                                    let on = self.settings.agents_open_as == value;
                                    if ui.radio(on, label).clicked() {
                                        self.settings.agents_open_as = value.to_owned();
                                    }
                                    ui.label(RichText::new(about).size(12.0).weak());
                                }
                            }
                            1 => {
                                if self.agents.is_empty() {
                                    ui.label(
                                        RichText::new("No agent CLI is installed yet.").weak(),
                                    );
                                }
                                let current = self.agent_preferences.default_tui_agent.clone();
                                for agent in &self.agents {
                                    ui.horizontal(|ui| {
                                        let (mark, _) = ui.allocate_exact_size(
                                            egui::vec2(16.0, 16.0),
                                            egui::Sense::hover(),
                                        );
                                        icons::paint_agent(
                                            ui.painter(),
                                            mark,
                                            agent.id,
                                            p.foreground,
                                        );
                                        let on = current.as_deref() == Some(agent.id);
                                        if ui.selectable_label(on, named(agent.id)).clicked() {
                                            default_agent = Some(agent.id);
                                        }
                                    });
                                }
                            }
                            2 => {
                                ui.label(RichText::new("Color mode").size(12.0).weak());
                                let modes =
                                    [("light", "Light"), ("dark", "Dark"), ("system", "Match OS")];
                                let current: &'static str = modes
                                    .iter()
                                    .find(|(m, _)| *m == self.settings.appearance)
                                    .map_or("system", |(m, _)| m);
                                if let Some(mode) = controls::segmented(ui, current, &modes) {
                                    self.settings.appearance = mode.to_owned();
                                }
                            }
                            SOURCES => {
                                if onboarding.github.is_none() && onboarding.checking.is_none() {
                                    recheck = true;
                                }
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new("GitHub").strong());
                                    let said = match onboarding.github {
                                        Some(GitHub::Connected) => "Connected",
                                        Some(GitHub::NotInstalled) => "CLI not installed",
                                        Some(GitHub::SignIn) => "Sign in needed",
                                        Some(GitHub::Unavailable) => "Could not be checked",
                                        None => "Checking…",
                                    };
                                    ui.label(RichText::new(said).color(p.muted_foreground));
                                    if ui
                                        .add_enabled(
                                            onboarding.checking.is_none(),
                                            egui::Button::new("Re-check GitHub").small(),
                                        )
                                        .clicked()
                                    {
                                        recheck = true;
                                    }
                                });
                                if onboarding.github.is_some() && !onboarding.said.is_empty() {
                                    ui.label(RichText::new(&onboarding.said).size(12.0).weak());
                                }
                                if onboarding.github == Some(GitHub::NotInstalled) {
                                    ui.hyperlink_to("Install gh", "https://cli.github.com");
                                }
                                if onboarding.github == Some(GitHub::SignIn)
                                    && self.workspace.is_some()
                                    && onboarding.sign_in.is_some()
                                    && ui
                                        .button("Sign in to GitHub")
                                        .on_hover_text(
                                            "Closes this and runs gh auth login in a terminal",
                                        )
                                        .clicked()
                                {
                                    sign_in = onboarding.sign_in.take();
                                    next = Some(None);
                                }
                                ui.add_space(6.);
                                onboarding.linear.show(
                                    ui,
                                    &self.store,
                                    self.project.as_ref().map(|p| p.path.as_path()),
                                );
                            }
                            _ => {
                                controls::switch_row(
                                    ui,
                                    &mut self.settings.notifications,
                                    "Notifications",
                                );
                                controls::switch_row(
                                    ui,
                                    &mut self.settings.notify_complete,
                                    "Agent task complete",
                                );
                                ui.add_space(6.0);
                                ui.add_enabled_ui(self.settings.notifications, |ui| {
                                    ui.label("Notification sound");
                                    crate::notify::sound::chooser(ui, &mut self.settings);
                                });
                                crate::notify::test_button(ui, &self.settings);
                            }
                        }
                    });
                })
            });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Set up later").clicked() {
                    next = Some(None);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if controls::primary_button(ui, true, "Continue").clicked() {
                        next = Some((step + 1 < STEPS.len()).then_some(step + 1));
                    }
                    if step > 0 && ui.button("Back").clicked() {
                        next = Some(Some(step - 1));
                    }
                });
            });
        });
        if recheck && let Some(onboarding) = &mut self.onboarding {
            let project = self.project.as_ref().map(|p| p.path.as_path());
            onboarding.check_github(ctx, &self.store, project);
        }
        if let Some(id) = default_agent {
            let known = ruca_terminal::agents::supported;
            match self
                .store
                .update_agent_preferences(Some(id), &[], &[], known)
            {
                Ok(saved) => {
                    self.agents = crate::offered(&self.installed_agents, &saved);
                    self.agent_preferences = saved;
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        match next {
            Some(Some(step)) => {
                self.settings.onboarding_step = step;
                if let Some(onboarding) = &mut self.onboarding {
                    onboarding.step = step;
                }
            }
            // Finished or put off: it does not open by itself again.
            Some(None) => {
                self.onboarding = None;
                self.settings.onboarded = true;
                if self.page != crate::Page::Settings {
                    self.settings_visit.restore_after_modal();
                }
            }
            None => {}
        }
        if let Some(sign_in) = sign_in {
            self.sign_in_to_github(ctx, sign_in);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::named;

    #[test]
    fn onboarding_and_notifications_share_a_sound_and_volume_without_playing_it()
    -> std::io::Result<()> {
        use super::{Desktop, Onboarding, STEPS, egui};
        use egui_kittest::{Harness, kittest::Queryable};
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(crate::Store::new(root.path().join("state")))?;
        app.onboarding = Some(Onboarding {
            step: STEPS.len() - 1,
            ..Onboarding::new()
        });
        let mut h = Harness::builder()
            .with_size(egui::vec2(1280., 850.))
            .build_state(|ctx, app: &mut Desktop| app.onboarding_dialog(ctx), app);
        crate::configure_style(&h.ctx);
        h.run_steps(4);
        h.get_by_label("Notification sound");
        h.get_by_label("Choose notification sound").click();
        h.run_steps(3);
        h.get_by_label("Two Tone").click();
        h.run_steps(4);
        assert_eq!(h.state().settings.notify_sound, "two-tone");
        h.get_by_role_and_label(egui::accesskit::Role::Slider, "Notification sound volume");
        h.get_by_label("Preview sound").click();
        h.run_steps(3);
        h.state_mut().settings.notify_volume = 37;
        h.get_by_label("Choose notification sound").click();
        h.run_steps(3);
        h.get_by_label("Silent").click();
        h.run_steps(4);
        assert_eq!(h.state().settings.notify_sound, "none");
        assert!(h.query_by_label("Preview sound").is_none());
        assert!(h.query_by_label("Notification sound volume").is_none());
        let state = serde_json::to_string(&h.state().settings)?;
        let restored: crate::state::Settings = serde_json::from_str(&state)?;
        assert_eq!(restored.notify_sound, "none");
        assert_eq!(restored.notify_volume, 37);
        Ok(())
    }

    #[test]
    fn onboarding_goes_on_after_a_relaunch_at_the_step_it_was_left_on() -> std::io::Result<()> {
        use super::{Desktop, Onboarding, STEPS, egui};
        use egui_kittest::{Harness, kittest::Queryable};
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(crate::Store::new(root.path().join("state")))?;
        app.onboarding = Onboarding::first(&app.settings);
        let mut h = Harness::builder()
            .with_size(egui::vec2(1280., 850.))
            .build_state(|ctx, app: &mut Desktop| app.onboarding_dialog(ctx), app);
        crate::configure_style(&h.ctx);
        h.run_steps(4);
        h.get_by_label(STEPS[0].0);
        for _ in 0..2 {
            h.get_by_label("Continue").click();
            h.run_steps(4);
        }
        let state = serde_json::to_string(&h.state().settings)?;
        let mut restored: crate::state::Settings = serde_json::from_str(&state)?;
        assert_eq!(Onboarding::first(&restored).unwrap().step, 2);
        restored.onboarding_step = 99;
        assert_eq!(Onboarding::first(&restored).unwrap().step, STEPS.len() - 1);
        h.get_by_label("Set up later").click();
        h.run_steps(4);
        assert!(Onboarding::first(&h.state().settings).is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_long_list_of_agents_leaves_the_buttons_on_a_small_window() -> std::io::Result<()> {
        use super::{Desktop, Onboarding, egui};
        use egui_kittest::{Harness, kittest::Queryable};
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin)?;
        for name in [
            "claude", "codex", "gemini", "copilot", "opencode", "aider", "goose", "amp", "kilo",
            "crush", "cline", "droid", "kimi", "hermes", "devin", "codebuff", "pi", "grok",
        ] {
            let program = bin.join(name);
            std::fs::write(&program, "")?;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))?;
        }
        let mut app = Desktop::new(crate::Store::new(root.path().join("state")))?;
        app.agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        assert!(app.agents.len() > 14, "{}", app.agents.len());
        app.onboarding = Some(Onboarding {
            step: 1,
            ..Onboarding::new()
        });
        // The smallest the window gets, at 200 %.
        let mut h = Harness::builder()
            .with_size(egui::vec2(380., 240.))
            .build_state(|ctx, app: &mut Desktop| app.onboarding_dialog(ctx), app);
        crate::configure_style(&h.ctx);
        h.run_steps(6);
        for label in ["Pick your default agent", "Set up later", "Continue"] {
            let rect = h.get_by_label(label).rect();
            assert!(
                h.ctx.screen_rect().contains_rect(rect),
                "{label} at {rect:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn github_is_connected_only_with_a_sign_in_that_github_takes() {
        use super::{GitHub, told};
        use std::io::{Error, ErrorKind};
        assert_eq!(
            told(Ok("GitHub CLI · alice".into())),
            (
                GitHub::Connected,
                "Signed in with GitHub CLI · alice".to_owned()
            )
        );
        for (kind, github) in [
            (ErrorKind::NotFound, GitHub::NotInstalled),
            (ErrorKind::PermissionDenied, GitHub::SignIn),
            (ErrorKind::TimedOut, GitHub::Unavailable),
            (ErrorKind::Other, GitHub::Unavailable),
        ] {
            let checked = Err(Error::new(kind, "run gh auth login"));
            assert_eq!(told(checked), (github, "Run gh auth login.".to_owned()));
        }
    }

    #[test]
    fn an_agent_is_named_by_its_id() {
        assert_eq!(named("claude"), "Claude");
        assert_eq!(named(""), "");
    }
}
