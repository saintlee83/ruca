//! Which GitHub sign-in Ruca uses, where it comes from and the choice of another one, in the
//! GitHub card of Integrations.
use super::{Desktop, RichText, controls, egui, end_row_before_combo, quiet, row, theme};
use crate::{Page, job::Job};
use eframe::egui::Ui;
use ruca_workspace::{
    Store,
    accounts::{Service, gh_sign_in},
};
use std::{io, path::Path};

const ALL: &str = "Sign-in for all projects";
const OPEN: &str = "open-github-sign-in";

/// A button that leads here, beside an error that a sign-in may solve.
pub(crate) fn way(ui: &mut Ui) {
    if controls::ghost_button(ui, true, "GitHub sign-in").clicked() {
        ui.ctx()
            .data_mut(|d| d.insert_temp(egui::Id::new(OPEN), true));
        ui.ctx().request_repaint();
    }
}

pub(crate) fn way_asked(ctx: &egui::Context) -> bool {
    let asked = ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::new(OPEN)));
    asked.is_some()
}

#[derive(Clone, Debug, PartialEq)]
enum Choice {
    Automatic,
    /// An account of the profile, by its name.
    Account(String),
    /// A login of the GitHub CLI that no account has yet.
    Login(String),
}

struct Account {
    name: String,
    label: String,
    /// A login of an Enterprise host is for the projects on it only.
    for_all: bool,
}

/// Read off the thread that draws: this asks the GitHub CLI.
pub(super) struct Found {
    /// What requests are signed in with, or why with nothing.
    used: Result<String, String>,
    accounts: Vec<Account>,
    logins: Vec<String>,
    of_all: Choice,
    of_project: Choice,
    /// What signs in. None without a GitHub CLI that Ruca may run.
    sign_in: Option<gh_sign_in::SignIn>,
}

pub(super) fn find(store: &Store, project: Option<&Path>) -> io::Result<Found> {
    let accounts = store.accounts()?.remove(&Service::Github);
    let accounts = accounts.unwrap_or_default();
    let choice = |name: Option<&String>| {
        name.map_or(Choice::Automatic, |name| Choice::Account(name.clone()))
    };
    let github = |host: &str| host == "github.com";
    let known = |user: &str| {
        let logins = accounts.names.values();
        let mut logins = logins.filter_map(|refs| refs.github_login.as_ref());
        logins.any(|login| github(&login.host) && login.user.eq_ignore_ascii_case(user))
    };
    Ok(Found {
        used: gh_sign_in::describe(store, project).map_err(|e| e.to_string()),
        logins: gh_sign_in::logins()
            .into_iter()
            .filter(|user| !known(user))
            .collect(),
        of_all: choice(accounts.selected.as_ref()),
        of_project: choice(project.and_then(|path| accounts.repositories.get(path))),
        accounts: accounts
            .names
            .iter()
            .map(|(name, refs)| Account {
                name: name.clone(),
                label: gh_sign_in::label(name, refs),
                for_all: refs.github_login.as_ref().is_none_or(|l| github(&l.host)),
            })
            .collect(),
        sign_in: gh_sign_in::sign_in(store).ok(),
    })
}

#[derive(Default)]
pub(super) struct Choosing {
    job: Option<Job<()>>,
    /// From a choice until the page shows it.
    busy: bool,
    pub error: Option<String>,
}

impl Choosing {
    /// True once the profile may have another choice than the one shown.
    pub fn poll(&mut self) -> bool {
        let Some(result) = self.job.as_ref().and_then(Job::poll) else {
            return false;
        };
        self.job = None;
        self.error = result.err().map(|e| e.to_string());
        true
    }

    /// What the page shows was just read.
    pub fn read(&mut self) {
        self.busy = self.job.is_some();
    }

    /// The program to run in a terminal for a new login, once that is asked for.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        found: &Found,
        store: &Store,
        project: Option<&Path>,
        workspace: bool,
    ) -> Option<gh_sign_in::SignIn> {
        let used = match &found.used {
            Ok(label) => RichText::new(format!("Uses {label}")),
            Err(why) => RichText::new(format!("Not signed in: {}.", why.trim_end_matches('.')))
                .color(theme::palette(ui.ctx()).status_warning),
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(used.size(13.0));
            if self.busy {
                crate::motion::spinner(ui);
            }
        });
        let mut chosen = None;
        let name = project.map(|path| {
            let name = path.file_name().unwrap_or(path.as_os_str());
            format!("Sign-in for {}", name.to_string_lossy())
        });
        let of_project = name.map(|name| (name, "As for all projects", &found.of_project, project));
        let of_all = (ALL.to_owned(), "Automatic", &found.of_all, None);
        for (title, automatic, current, scope) in [of_all].into_iter().chain(of_project) {
            let picked = row(ui, &title, "", |ui| {
                end_row_before_combo(ui);
                let id = ("github-sign-in", scope.is_some());
                ui.add_enabled_ui(!self.busy, |ui| {
                    found.chooser(ui, id, current, automatic, scope.is_none())
                })
                .inner
            });
            chosen = picked.map(|choice| (choice, scope)).or(chosen);
        }
        if let Some((choice, scope)) = chosen {
            let (store, scope) = (store.clone(), scope.map(Path::to_owned));
            self.error = None;
            self.busy = true;
            let ctx = ui.ctx().clone();
            self.job = Some(Job::start(ui.ctx(), move || {
                let scope = scope.as_deref();
                match choice {
                    Choice::Automatic => store.select_account_for(Service::Github, None, scope),
                    Choice::Account(name) => store.choose_github_account(&name, scope),
                    Choice::Login(user) => store.choose_gh_login(&user, scope),
                }?;
                crate::github_refresh::signed_in(&ctx, scope);
                Ok(())
            }));
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
        }
        quiet(
            ui,
            "Automatic takes GH_TOKEN or GITHUB_TOKEN, else the active login of the GitHub CLI. The CLI keeps its tokens, and Ruca does not store them. The ruca command uses a chosen sign-in too, also when an agent runs it. A paired host uses a login of the CLI only if it is chosen for its project.",
        );
        let Some(sign_in) = &found.sign_in else {
            let install = RichText::new("Install the GitHub CLI").size(13.0);
            ui.hyperlink_to(install, "https://cli.github.com");
            return None;
        };
        let label = match found.used {
            Ok(_) => "Add a GitHub login",
            Err(_) => "Sign in to GitHub",
        };
        controls::ghost_button(ui, workspace, label)
            .on_hover_text("Runs gh auth login in a terminal")
            .on_disabled_hover_text(
                "Open a workspace first: gh auth login runs in one of its terminals",
            )
            .clicked()
            .then(|| sign_in.clone())
    }
}

impl Found {
    fn chooser(
        &self,
        ui: &mut Ui,
        id: impl std::hash::Hash,
        current: &Choice,
        automatic: &str,
        for_all: bool,
    ) -> Option<Choice> {
        let label = |choice: &Choice| match choice {
            Choice::Automatic => automatic.to_owned(),
            Choice::Account(name) => {
                let account = self.accounts.iter().find(|account| account.name == *name);
                account.map_or(name, |account| &account.label).clone()
            }
            Choice::Login(user) => format!("GitHub CLI · {user}"),
        };
        let accounts = self.accounts.iter();
        let accounts = accounts.filter(|account| account.for_all || !for_all);
        let accounts = accounts.map(|account| Choice::Account(account.name.clone()));
        let logins = self.logins.iter().cloned().map(Choice::Login);
        let mut picked = None;
        egui::ComboBox::from_id_salt(id)
            .selected_text(label(current))
            .truncate()
            .width(ui.available_size_before_wrap().x.clamp(120.0, 220.0))
            .show_ui(ui, |ui| {
                for choice in std::iter::once(Choice::Automatic)
                    .chain(accounts)
                    .chain(logins)
                {
                    let on = choice == *current;
                    // One that fails is chosen again, as its error says.
                    let new = !on || self.used.is_err() && choice != Choice::Automatic;
                    if ui.selectable_label(on, label(&choice)).clicked() && new {
                        picked = Some(choice);
                    }
                }
            });
        picked
    }
}

impl Desktop {
    /// Runs `gh auth login` in a terminal of the open workspace.
    pub(crate) fn sign_in_to_github(
        &mut self,
        ctx: &egui::Context,
        (argv, variables): gh_sign_in::SignIn,
    ) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        self.close_settings(ctx);
        self.page = Page::Workbench;
        self.start_with_variables(ctx, workspace, argv, variables);
    }
}

#[cfg(test)]
mod tests;
