//! An onboarding check reports local configuration only. Authorization
//! stays with the user's environment and the existing Tasks client.
use super::{Job, RichText, egui};
use ruca_workspace::{
    Store,
    accounts::{Accounts, Service},
};
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Scope {
    Repository,
    Profile,
    Environment,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Status {
    Available(Scope),
    Missing(Scope),
    Unreadable,
}

fn configuration(
    accounts: Option<&Accounts>,
    project: Option<&Path>,
    present: impl FnOnce(&str) -> bool,
) -> Status {
    let selected = accounts.and_then(|a| {
        project
            .and_then(|path| a.repositories.get(path))
            .map(|name| (Scope::Repository, a.names.get(name)))
            .or_else(|| {
                a.selected
                    .as_ref()
                    .map(|name| (Scope::Profile, a.names.get(name)))
            })
    });
    let (scope, key) = match selected {
        Some((scope, Some(reference))) => (scope, reference.token_env.as_str()),
        Some((_, None)) => return Status::Unreadable,
        None => (Scope::Environment, "LINEAR_API_KEY"),
    };
    if key.is_empty() || key.contains(['\0', '=']) {
        return Status::Unreadable;
    }
    if present(key) {
        Status::Available(scope)
    } else {
        Status::Missing(scope)
    }
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Available(Scope::Repository) => "Repository key configured",
            Self::Available(Scope::Profile) => "Profile key configured",
            Self::Available(Scope::Environment) => "Default key configured",
            Self::Missing(Scope::Repository) => "Repository key missing",
            Self::Missing(Scope::Profile) => "Profile key missing",
            Self::Missing(Scope::Environment) => "Setup available",
            Self::Unreadable => "Could not check account settings",
        }
    }
}

#[derive(Default)]
pub(super) struct LinearSetup {
    project: Option<PathBuf>,
    checking: Option<Job<Status>>,
    status: Option<Status>,
    expanded: bool,
}

impl LinearSetup {
    fn start(&mut self, ctx: &egui::Context, store: &Store, project: Option<&Path>) {
        self.project = project.map(Path::to_owned);
        self.status = None;
        let project = self.project.clone();
        let store = store.clone();
        self.checking = Some(Job::start(ctx, move || {
            let accounts = store.accounts()?;
            Ok(configuration(
                accounts.get(&Service::Linear),
                project.as_deref(),
                |key| {
                    std::env::var(key).is_ok_and(|value| {
                        !value.trim().is_empty() && !value.chars().any(char::is_control)
                    })
                },
            ))
        }));
    }

    /// Whether a key is there.
    pub(super) fn available(&self) -> bool {
        matches!(self.status, Some(Status::Available(_)))
    }

    pub(super) fn check(&mut self, ctx: &egui::Context, store: &Store, project: Option<&Path>) {
        if self.project.as_deref() != project || (self.status.is_none() && self.checking.is_none())
        {
            self.start(ctx, store, project);
        }
        if let Some(status) = self.checking.as_ref().and_then(Job::poll) {
            self.checking = None;
            self.status = Some(status.unwrap_or(Status::Unreadable));
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, store: &Store, project: Option<&Path>) {
        self.check(ui.ctx(), store, project);
        let limit = (ui.ctx().screen_rect().height() - 308.).clamp(78., 230.);
        egui::ScrollArea::vertical()
            .id_salt("linear-setup")
            .max_height(limit)
            .auto_shrink([false, true])
            .show(ui, |ui| self.row(ui, store, project));
    }

    fn row(&mut self, ui: &mut egui::Ui, store: &Store, project: Option<&Path>) {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Linear");
            ui.weak(self.status.map_or("Checking…", Status::label));
            if ui
                .add_enabled(
                    self.checking.is_none(),
                    egui::Button::new("Re-check Linear").small(),
                )
                .clicked()
            {
                self.start(ui.ctx(), store, project);
            }
        });
        let hint = "Ruca checks for a local key. Open Linear in Tasks to verify access.";
        ui.label(RichText::new(hint).size(12.).weak());
        let action = if self.expanded {
            "Hide Linear setup"
        } else {
            "Set up Linear"
        };
        if ui.small_button(action).clicked() {
            self.expanded = !self.expanded;
        }
        if self.expanded {
            let text = match self.status {
                Some(Status::Available(Scope::Repository | Scope::Profile)) => {
                    "Ruca uses the selected account. Check Settings → Integrations to see the selection."
                }
                Some(Status::Missing(Scope::Repository | Scope::Profile)) => {
                    "Set the variable used by your selected account, then relaunch Ruca. The selected account takes priority over LINEAR_API_KEY."
                }
                Some(Status::Unreadable) => {
                    "Check Settings → Integrations and your local profile. Retry after correcting the account settings."
                }
                _ => {
                    "Set LINEAR_API_KEY in the environment that starts Ruca, then relaunch the app. For named accounts use the CLI account settings."
                }
            };
            ui.label(RichText::new(text).size(12.));
            ui.hyperlink_to(
                "Linear account setup",
                "https://github.com/saintlee83/ruca/blob/main/crates/ruca-cli/README.md#select-api-account",
            );
        }
    }
}
