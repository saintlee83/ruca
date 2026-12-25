//! Revisit setup without restarting first launch or changing the active tab.
use super::{Desktop, Onboarding, RichText, controls, egui, icons};
use crate::{Page, ProjectKind, settings::Pane, shortcuts::Command, tabs::Tab, theme};
use egui::{Context, Ui};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Project,
    Workspace,
    Browser,
    Notifications,
    Agent,
    SecondProject,
}

const STEPS: [Step; 6] = [
    Step::Project,
    Step::Workspace,
    Step::Browser,
    Step::Notifications,
    Step::Agent,
    Step::SecondProject,
];

impl Step {
    fn title(self) -> &'static str {
        match self {
            Self::Project => "Add your first project",
            Self::Workspace => "Work on two tasks at once",
            Self::Browser => "Open a browser tab",
            Self::Notifications => "Turn on notifications",
            Self::Agent => "Choose your default agent",
            Self::SecondProject => "Work across projects",
        }
    }
    fn description(self) -> &'static str {
        match self {
            Self::Project => {
                "Open a folder, clone a repository or start a new one. Your project appears in the sidebar."
            }
            Self::Workspace => {
                "Create a second workspace in a Git project to work on a separate branch without changing your current files."
            }
            Self::Browser => {
                "Keep a page beside your code. Open a blank browser tab in the active group, then enter an address."
            }
            Self::Notifications => {
                "Choose when Ruca should tell you about agent activity and which sound to play."
            }
            Self::Agent => "Pick the agent offered first when you start work in a new workspace.",
            Self::SecondProject => {
                "Add another project to the sidebar. Switch between projects to return to each workspace’s open tabs."
            }
        }
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Guide {
    selected: Option<Step>,
}

#[derive(Clone, Copy)]
enum Action {
    Select(Step),
    Project,
    Workspace,
    Browser,
    Settings(Pane),
    ToggleSidebar,
    Review,
    Close,
}

impl Desktop {
    fn setup_progress(&self) -> [(Step, bool); STEPS.len()] {
        let done = |step| match step {
            Step::Project => !self.projects.is_empty(),
            Step::Workspace => self
                .projects
                .iter()
                .any(|p| p.kind == ProjectKind::Git && self.listed(p).0.len() > 1),
            Step::Browser => self.benches.values().any(|tabs| {
                tabs.list
                    .iter()
                    .any(|tab| matches!(tab, Tab::Browser | Tab::BrowserPage(_)))
            }),
            Step::Notifications => self.settings.notifications,
            Step::Agent => self.agent_preferences.default_tui_agent.is_some(),
            Step::SecondProject => self.projects.len() >= 2,
        };
        STEPS.map(|step| (step, done(step)))
    }

    pub(crate) fn getting_started(&mut self, ui: &mut Ui) {
        if self.settings.checklist_hidden {
            return;
        }
        let progress = self.setup_progress();
        let count = progress.iter().filter(|(_, done)| *done).count();
        if count == progress.len() {
            return;
        }
        ui.horizontal(|ui| {
            ui.add_space(8.);
            let row = ui.add(
                egui::Label::new(
                    RichText::new(format!("Getting started · {count} of {}", progress.len()))
                        .size(12.5)
                        .color(theme::palette(ui.ctx()).foreground),
                )
                .truncate()
                .sense(egui::Sense::click()),
            );
            let name = format!("Getting started · {count} of {}", progress.len());
            crate::controls::name_button(&row, &name, "");
            if row
                .on_hover_ui(|ui| {
                    for (step, done) in progress {
                        ui.label(format!("{} {}", if done { "✓" } else { "○" }, step.title()));
                    }
                })
                .clicked()
            {
                self.open_checklist(ui.ctx());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if controls::small_icon_button(ui, icons::Icon::Close, "Hide checklist").clicked() {
                    self.settings.checklist_hidden = true;
                }
            });
        });
    }

    pub(crate) fn open_checklist(&mut self, ctx: &Context) {
        if self.onboarding.is_some()
            || self.form.is_some()
            || self.prompt.is_some()
            || self.next.is_some()
        {
            return;
        }
        self.onboarding = Some(Onboarding {
            guide: Some(Guide::default()),
            ..Onboarding::new()
        });
        ctx.request_repaint();
    }

    pub(super) fn setup_checklist(&mut self, ctx: &Context, guide: Guide) {
        let progress = self.setup_progress();
        let count = progress.iter().filter(|(_, done)| *done).count();
        // An explicit selection is stable if the background worktree list arrives.
        let selected = guide
            .selected
            .or_else(|| {
                progress
                    .iter()
                    .find(|(_, done)| !*done)
                    .map(|(step, _)| *step)
            })
            .unwrap_or(Step::Project);
        let project = self
            .project
            .as_ref()
            .filter(|p| p.kind == ProjectKind::Git)
            .or_else(|| self.projects.iter().find(|p| p.kind == ProjectKind::Git))
            .cloned();
        let (label, action) = match selected {
            Step::Project | Step::SecondProject => ("Add a project…", Action::Project),
            Step::Workspace if project.is_some() => ("New workspace", Action::Workspace),
            Step::Workspace => ("Add Git project", Action::Project),
            Step::Browser if self.workspace.is_some() => ("New browser tab", Action::Browser),
            Step::Browser => ("Add a project…", Action::Project),
            Step::Agent => ("Agent settings", Action::Settings(Pane::Agents)),
            Step::Notifications => (
                "Notification settings",
                Action::Settings(Pane::Notifications),
            ),
        };
        let mut picked = None;
        let area = ctx.screen_rect();
        let modal = egui::Modal::new("setup-checklist".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                let width = (area.width() - 64.).clamp(184., 680.);
                ui.set_width(width);
                ui.horizontal_wrapped(|ui| {
                    ui.heading("Getting started");
                    ui.weak(format!("{count} of {} complete", progress.len()));
                });
                ui.add_space(8.);
                ui.separator();
                let mut entries = |ui: &mut Ui| {
                    for (step, done) in progress {
                        let title = format!("{} {}", if done { "✓" } else { "○" }, step.title());
                        if ui.selectable_label(step == selected, title).clicked() {
                            picked = Some(Action::Select(step));
                        }
                    }
                };
                let mut detail = None;
                let mut description = |ui: &mut Ui| {
                    ui.strong(selected.title());
                    ui.label(selected.description());
                    ui.add_space(10.);
                    let enabled = !matches!(action, Action::Workspace) || self.creation.is_none();
                    if let Some(p) = project
                        .as_ref()
                        .filter(|_| matches!(action, Action::Workspace))
                    {
                        ui.weak(format!("Project · {}", p.name));
                    }
                    if controls::primary_button(ui, enabled, label).clicked() {
                        detail = Some(action);
                    }
                    if !enabled {
                        ui.weak("Wait for workspace creation to finish.");
                    }
                };
                egui::ScrollArea::vertical()
                    .max_height((area.height() - 180.).max(100.))
                    .show(ui, |ui| {
                        if width < 555. {
                            entries(ui);
                            ui.separator();
                            description(ui);
                        } else {
                            ui.horizontal_top(|ui| {
                                ui.vertical(|ui| {
                                    ui.set_width(254.);
                                    entries(ui);
                                });
                                ui.add_space(12.);
                                ui.vertical(|ui| {
                                    ui.set_width(ui.available_width());
                                    description(ui);
                                });
                            });
                        }
                    });
                if detail.is_some() {
                    picked = detail;
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Review setup").clicked() {
                        picked = Some(Action::Review);
                    }
                    if ui
                        .button(if self.settings.checklist_hidden {
                            "Show in sidebar"
                        } else {
                            "Hide from sidebar"
                        })
                        .clicked()
                    {
                        picked = Some(Action::ToggleSidebar);
                    }
                    if ui.button("Done").clicked() {
                        picked = Some(Action::Close);
                    }
                });
            });
        if modal.should_close() {
            picked = Some(Action::Close);
        }
        let Some(picked) = picked else {
            return;
        };
        if let Action::Select(step) = picked {
            if let Some(guide) = self.onboarding.as_mut().and_then(|o| o.guide.as_mut()) {
                guide.selected = Some(step);
            }
            ctx.request_repaint();
            return;
        }
        self.onboarding = None;
        match picked {
            Action::Review => self.onboarding = Some(Onboarding::new()),
            Action::Project => self.open_project_form(),
            Action::Workspace => self.open_worktree_form_in(project),
            Action::Browser => {
                if self.page == Page::Settings {
                    self.close_settings(ctx);
                }
                self.page = Page::Workbench;
                self.run_command(ctx, Command::NewBrowser);
            }
            Action::Settings(pane) => self.open_settings(ctx, Some(pane)),
            Action::ToggleSidebar | Action::Close => {
                if matches!(picked, Action::ToggleSidebar) {
                    self.settings.checklist_hidden ^= true;
                }
                if self.page != Page::Settings {
                    self.settings_visit.restore_after_modal();
                }
            }
            Action::Select(_) => unreachable!(),
        }
        ctx.request_repaint();
    }
}
