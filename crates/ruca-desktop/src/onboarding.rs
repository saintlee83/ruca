//! Orca's first-launch onboarding: where agents open, the default agent, the look, GitHub
//! tasks and notifications, a step at a time; and the Getting started row that reopens it.

use crate::Desktop;
use crate::controls;
use crate::icons;
use crate::job::Job;
use eframe::egui::{self, RichText};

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
        "Set up GitHub tasks",
        "Install the GitHub CLI to see your issues and pull requests as tasks.",
        "Integrations",
    ),
    (
        "Set up notifications",
        "Ruca will notify you when agents are done or need help.",
        "Notifications",
    ),
];

/// What `gh` says of itself.
#[derive(Clone, Copy, PartialEq)]
enum GitHub {
    Connected,
    NotInstalled,
    SignIn,
}

/// The onboarding while it is open: its step, and the GitHub check.
pub struct Onboarding {
    step: usize,
    github: Option<GitHub>,
    checking: Option<Job<GitHub>>,
}

impl Onboarding {
    pub fn new() -> Self {
        Self {
            step: 0,
            github: None,
            checking: None,
        }
    }

    fn check_github(&mut self, ctx: &egui::Context) {
        self.github = None;
        self.checking = Some(Job::start(ctx, || {
            let run = |args: &[&str]| {
                std::process::Command::new("gh")
                    .args(args)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
            };
            Ok(match run(&["--version"]) {
                Err(_) => GitHub::NotInstalled,
                Ok(_) if run(&["auth", "status"]).is_ok_and(|s| s.success()) => GitHub::Connected,
                Ok(_) => GitHub::SignIn,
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
        let Some(onboarding) = &mut self.onboarding else {
            return;
        };
        if let Some(found) = onboarding.checking.as_ref().and_then(Job::poll) {
            onboarding.checking = None;
            onboarding.github = found.ok();
        }
        let step = onboarding.step;
        let p = crate::theme::palette(ctx);
        let mut next = None::<Option<usize>>;
        let mut recheck = false;
        let mut default_agent = None;
        egui::Modal::new(egui::Id::new("onboarding")).show(ctx, |ui| {
            ui.set_width(620.0);
            ui.label(
                RichText::new("Welcome to Ruca")
                    .size(12.0)
                    .color(p.muted_foreground),
            );
            ui.add_space(8.0);
            ui.horizontal_top(|ui| {
                // The steps, the one open marked.
                ui.vertical(|ui| {
                    ui.set_width(150.0);
                    for (index, (.., name)) in STEPS.iter().enumerate() {
                        let ink = if index == step {
                            p.foreground
                        } else {
                            p.muted_foreground
                        };
                        let mark = if index < step { "✓ " } else { "" };
                        ui.label(RichText::new(format!("{mark}{name}")).size(13.0).color(ink));
                    }
                });
                // Space, not a separator: a vertical one would stretch the dialog to the window.
                ui.add_space(16.0);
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
                                ui.label(RichText::new("No agent CLI is installed yet.").weak());
                            }
                            let current = self.agent_preferences.default_tui_agent.clone();
                            for agent in &self.agents {
                                ui.horizontal(|ui| {
                                    let (mark, _) = ui.allocate_exact_size(
                                        egui::vec2(16.0, 16.0),
                                        egui::Sense::hover(),
                                    );
                                    icons::paint_agent(ui.painter(), mark, agent.id, p.foreground);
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
                        3 => {
                            if onboarding.github.is_none() && onboarding.checking.is_none() {
                                recheck = true;
                            }
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("GitHub").strong());
                                let said = match onboarding.github {
                                    Some(GitHub::Connected) => "Connected",
                                    Some(GitHub::NotInstalled) => "CLI not installed",
                                    Some(GitHub::SignIn) => "Sign in needed",
                                    None => "Checking…",
                                };
                                ui.label(RichText::new(said).color(p.muted_foreground));
                                if ui.small_button("Re-check").clicked() {
                                    recheck = true;
                                }
                            });
                            match onboarding.github {
                                Some(GitHub::NotInstalled) => {
                                    ui.hyperlink_to("Install gh", "https://cli.github.com");
                                }
                                Some(GitHub::SignIn) => {
                                    ui.label(
                                        RichText::new("Run gh auth login in a terminal.")
                                            .size(12.0)
                                            .weak(),
                                    );
                                }
                                _ => {}
                            }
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
                            if ui.button("Send test notification").clicked() {
                                let s = &self.settings;
                                crate::notify::send(
                                    "Ruca",
                                    "Notifications are on.",
                                    &s.notify_sound,
                                    s.notify_volume,
                                );
                            }
                        }
                    }
                });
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
            onboarding.check_github(ctx);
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
                if let Some(onboarding) = &mut self.onboarding {
                    onboarding.step = step;
                }
            }
            // Finished or put off: it does not open by itself again.
            Some(None) => {
                self.onboarding = None;
                self.settings.onboarded = true;
            }
            None => {}
        }
    }

    /// Orca's Getting started row: what is left to set up, and the onboarding again.
    pub(crate) fn getting_started(&mut self, ui: &mut egui::Ui) {
        if self.settings.checklist_hidden {
            return;
        }
        let done = [
            !self.projects.is_empty(),
            self.agent_preferences.default_tui_agent.is_some(),
            self.settings.notifications,
        ];
        let count = done.iter().filter(|d| **d).count();
        if count == done.len() {
            return;
        }
        let p = crate::theme::palette(ui.ctx());
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let row = ui.add(
                egui::Label::new(
                    RichText::new(format!("Getting started · {count} of {}", done.len()))
                        .size(12.5)
                        .color(p.foreground),
                )
                .sense(egui::Sense::click()),
            );
            let row = row.on_hover_ui(|ui| {
                for (item, done) in [
                    "Add your first project",
                    "Pick your default agent",
                    "Set up notifications",
                ]
                .into_iter()
                .zip(done)
                {
                    ui.label(format!("{} {item}", if done { "✓" } else { "○" }));
                }
            });
            if row.clicked() {
                self.onboarding = Some(Onboarding::new());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if controls::small_icon_button(ui, icons::Icon::Close, "Hide checklist").clicked() {
                    self.settings.checklist_hidden = true;
                }
            });
        });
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
        h.get_by_label("Notification sound volume");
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
    fn an_agent_is_named_by_its_id() {
        assert_eq!(named("claude"), "Claude");
        assert_eq!(named(""), "");
    }
}
