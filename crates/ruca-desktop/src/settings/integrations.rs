//! Local profile and tool discovery. The two provider requests require a separate click.
use super::{
    Desktop, Icon, RichText, Ui, card, controls, egui, github_sign_in, group, icons, quiet, theme,
};
use crate::{github_refresh::OnReturn, job::Job};
use ruca_workspace::{
    Store,
    accounts::{Accounts, Service, gh_sign_in},
    github::{
        checks::refresh::{Cadence, Policy},
        lookup::{self, Lookup},
    },
    gitlab::GitLab,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(crate) struct Integrations {
    scope: Option<(Option<PathBuf>, Option<PathBuf>)>,
    loading: Option<Job<Snapshot>>,
    snapshot: Option<io::Result<Snapshot>>,
    /// The last frame that had the page, to read it again when it comes back.
    drawn: u64,
    on_return: OnReturn,
    sign_in: github_sign_in::Choosing,
    github: Quota,
    gitlab: Quota,
    saving: Option<Job<Policy>>,
    save_error: Option<io::Error>,
    webhooks: super::webhook_keys::Webhooks,
}

impl Integrations {
    pub(crate) fn returned(&mut self) {
        self.scope = None;
        self.snapshot = None;
        self.loading = None;
        ruca_workspace::accounts::gh_sign_in::try_again();
    }
}

struct Snapshot {
    accounts: BTreeMap<Service, String>,
    github: github_sign_in::Found,
    gh: Option<PathBuf>,
    glab: Option<PathBuf>,
    policy: Policy,
}

const PROVIDERS: [(Service, &str, &str); 4] = [
    (Service::Github, "GitHub", ""),
    (Service::Gitlab, "GitLab", "GITLAB_TOKEN"),
    (Service::Linear, "Linear", "LINEAR_API_KEY"),
    (
        Service::Jira,
        "Jira",
        "JIRA_SITE, JIRA_EMAIL and JIRA_API_TOKEN",
    ),
];

fn account_label(accounts: &Accounts, project: Option<&Path>) -> Option<String> {
    if let Some(name) = project.and_then(|p| accounts.repositories.get(p)) {
        return Some(format!("Repository account · {name}"));
    }
    accounts
        .selected
        .as_ref()
        .map(|name| format!("Profile account · {name}"))
}

fn snapshot(store: &Store, project: Option<&Path>) -> io::Result<Snapshot> {
    gh_sign_in::try_again();
    let accounts = store
        .accounts()?
        .into_iter()
        .filter_map(|(service, a)| account_label(&a, project).map(|s| (service, s)))
        .collect();
    Ok(Snapshot {
        accounts,
        github: github_sign_in::find(store, project)?,
        gh: super::tool("gh"),
        glab: super::tool("glab"),
        policy: store.github_check_policy()?,
    })
}

#[derive(Default)]
struct Quota {
    reading: Option<Job<String>>,
    result: Option<io::Result<String>>,
}

fn quota(values: &Value) -> io::Result<String> {
    let (Some(remaining), Some(limit)) = (values["remaining"].as_u64(), values["limit"].as_u64())
    else {
        return Err(io::Error::other(
            "The provider did not report the REST API limit.",
        ));
    };
    Ok(format!("{remaining} of {limit} REST requests left"))
}

impl Quota {
    fn show(&mut self, ui: &mut Ui, path: Option<&Path>, service: Service) {
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.result = Some(result);
        }
        ui.horizontal_wrapped(|ui| {
            if controls::ghost_button(
                ui,
                path.is_some() && self.reading.is_none(),
                "Check API limit",
            )
            .on_hover_text("Request the current limit for this workspace from the provider")
            .clicked()
                && let Some(path) = path.map(Path::to_owned)
            {
                self.result = None;
                self.reading = Some(Job::start(ui.ctx(), move || match service {
                    Service::Github => {
                        quota(&lookup::run(&path, Lookup::Rate)?["resources"]["core"])
                    }
                    Service::Gitlab => quota(&GitLab::account_rate_limit(&path, None)?["rest"]),
                    _ => unreachable!(),
                }));
            }
            if self.reading.is_some() {
                crate::motion::spinner(ui);
            }
            if let Some(result) = &self.result {
                match result {
                    Ok(label) => ui.label(label),
                    Err(error) => {
                        ui.colored_label(theme::palette(ui.ctx()).destructive, error.to_string())
                    }
                };
            }
        });
    }
}

fn cadence_name(value: Option<Cadence>) -> &'static str {
    match value {
        None => "Use host setting",
        Some(Cadence::Default) => "Default",
        Some(Cadence::Reduced) => "Reduced",
        Some(Cadence::Minimal) => "Minimal",
        Some(Cadence::Off) => "Off",
    }
}

impl Integrations {
    fn load(
        &mut self,
        ctx: &egui::Context,
        store: &Store,
        workspace: Option<&Path>,
        project: Option<&Path>,
    ) {
        self.scope = Some((workspace.map(Path::to_owned), project.map(Path::to_owned)));
        self.github = Quota::default();
        self.gitlab = Quota::default();
        self.sign_in.error = None;
        self.snapshot = None;
        self.read(ctx, store, project);
    }

    /// What is shown stays until the answer.
    fn read(&mut self, ctx: &egui::Context, store: &Store, project: Option<&Path>) {
        let store = store.clone();
        let project = project.map(Path::to_owned);
        self.on_return.started(ctx);
        self.loading = Some(Job::start(ctx, move || {
            snapshot(&store, project.as_deref())
        }));
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        workspace: Option<&Path>,
        project: Option<&Path>,
    ) -> Option<gh_sign_in::SignIn> {
        let p = theme::palette(ui.ctx());
        let frame = ui.ctx().cumulative_frame_nr();
        let back = std::mem::replace(&mut self.drawn, frame) + 1 < frame;
        if self
            .scope
            .as_ref()
            .is_none_or(|(w, r)| w.as_deref() != workspace || r.as_deref() != project)
        {
            self.load(ui.ctx(), store, workspace, project);
        } else if self.sign_in.poll() {
            // The limit read before was the other sign-in's.
            self.github = Quota::default();
            self.read(ui.ctx(), store, project);
        } else if self.on_return.due(ui.ctx()) || back {
            // Someone may have signed in or out in a terminal meanwhile.
            self.read(ui.ctx(), store, project);
        }
        if let Some(result) = self.saving.as_ref().and_then(Job::poll) {
            self.saving = None;
            match (result, &mut self.snapshot) {
                // Only the policy changed: the API limits read before stay.
                (Ok(policy), Some(Ok(shown))) => {
                    shown.policy = policy;
                    // One on its way may still have the old one.
                    if self.loading.is_some() {
                        self.read(ui.ctx(), store, project);
                    }
                }
                (Ok(_), _) => self.load(ui.ctx(), store, workspace, project),
                (Err(e), _) => self.save_error = Some(e),
            }
        }
        if let Some(result) = self.loading.as_ref().and_then(Job::poll) {
            self.loading = None;
            self.snapshot = Some(result);
            self.sign_in.read();
        }
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Task sources").size(15.0));
            if controls::icon_button(ui, Icon::Refresh, "Refresh integrations").clicked() {
                self.load(ui.ctx(), store, workspace, project);
            }
        });
        quiet(
            ui,
            "Ruca uses the workspace’s account settings, and looks for command-line tools on the local search path.",
        );
        let snapshot = match &self.snapshot {
            Some(Ok(snapshot)) => snapshot,
            Some(Err(e)) => {
                ui.colored_label(p.destructive, e.to_string());
                return None;
            }
            None => {
                crate::motion::spinner(ui);
                return None;
            }
        };
        let mut sign_in = None;
        for (provider, name, vars) in PROVIDERS {
            card(ui, name, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    if provider == Service::Gitlab {
                        icons::paint(ui.painter(), rect, Icon::Gitlab, p.foreground);
                    } else {
                        icons::paint_brand(
                            ui.painter(),
                            rect,
                            &name.to_ascii_lowercase(),
                            p.foreground,
                        );
                    }
                    ui.strong(name);
                });
                if provider == Service::Github {
                    let (found, open) = (&snapshot.github, workspace.is_some());
                    sign_in = self.sign_in.show(ui, found, store, project, open);
                } else if let Some(label) = snapshot.accounts.get(&provider) {
                    ui.label(label);
                } else {
                    ui.weak(format!("Environment · {vars}"));
                }
                let command = match provider {
                    Service::Github => Some(("gh", &snapshot.gh, &mut self.github)),
                    Service::Gitlab => Some(("glab", &snapshot.glab, &mut self.gitlab)),
                    _ => None,
                };
                if let Some((tool, location, quota)) = command {
                    if let Some(path) = location {
                        ui.add(
                            egui::Label::new(format!("{name} CLI · {}", path.display())).truncate(),
                        )
                        .on_hover_text(path.display().to_string());
                    } else {
                        ui.weak(format!("{name} CLI · {tool} not found on PATH"));
                    }
                    quota.show(ui, workspace, provider);
                }
            });
        }
        if workspace.is_none() {
            ui.weak("Choose a workspace to check API limits.");
        }
        group(ui, "PR check frequency", |ui| {
            quiet(
                ui,
                "Choose how often the paired host refreshes GitHub pull request checks. Manual refresh stays available.",
            );
            let current = snapshot.policy.cadence;
            let mut selected = current;
            ui.add_enabled_ui(self.saving.is_none(), |ui| {
                egui::ComboBox::from_id_salt("checks-cadence")
                    .selected_text(cadence_name(current))
                    .show_ui(ui, |ui| {
                        for item in [
                            None,
                            Some(Cadence::Default),
                            Some(Cadence::Reduced),
                            Some(Cadence::Minimal),
                            Some(Cadence::Off),
                        ] {
                            ui.selectable_value(&mut selected, item, cadence_name(item));
                        }
                    })
                    .response
                    .widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::ComboBox,
                            true,
                            "PR check frequency",
                        )
                    });
            });
            if selected != current {
                let store = store.clone();
                self.save_error = None;
                self.saving = Some(Job::start(ui.ctx(), move || {
                    store.set_github_check_policy(Some(selected), None)
                }));
            }
            if self.saving.is_some() {
                crate::motion::spinner(ui);
            }
            if let Some(error) = &self.save_error {
                ui.colored_label(p.destructive, error.to_string());
            }
        });
        sign_in
    }
}

impl Desktop {
    pub(crate) fn finish_webhook_copy(&mut self) {
        self.integrations.webhooks.finish();
    }

    pub(super) fn integration_settings(&mut self, ui: &mut Ui) {
        let project = self
            .project
            .as_ref()
            .filter(|p| p.kind == ruca_workspace::ProjectKind::Git)
            .map(|p| p.path.as_path());
        let workspace = self.workspace.as_deref();
        let sign_in = self.integrations.show(ui, &self.store, workspace, project);
        self.integrations.webhooks.show(ui, &self.sessions);
        if let Some(sign_in) = sign_in {
            self.sign_in_to_github(ui.ctx(), sign_in);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use serde_json::json;
    #[test]
    fn repository_account_precedes_profile_without_rendering_credentials() {
        let mut accounts = Accounts {
            selected: Some("personal".into()),
            ..Default::default()
        };
        accounts.repositories.insert("/work".into(), "team".into());
        assert_eq!(
            account_label(&accounts, Some(Path::new("/work"))).as_deref(),
            Some("Repository account · team")
        );
        assert_eq!(
            account_label(&accounts, None).as_deref(),
            Some("Profile account · personal")
        );
        assert_eq!(
            quota(&json!({"limit":5000,"remaining":0})).unwrap(),
            "0 of 5000 REST requests left"
        );
        assert!(quota(&Value::Null).is_err());
    }

    #[test]
    fn integrations_do_not_read_remote_limits_on_open_and_keep_the_reuse_policy() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("profile"));
        store.set_github_check_policy(None, Some(22))?;
        let profile = store.clone();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(820.0, 840.0))
            .build_ui_state(
                move |ui, state: &mut Integrations| {
                    state.show(ui, &profile, None, None);
                },
                Integrations::default(),
            );
        for _ in 0..60 {
            h.run_steps(2);
            if h.state().snapshot.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for label in ["GitHub", "GitLab", "Linear", "Jira"] {
            h.get_by_label(label);
        }
        assert!(h.state().github.reading.is_none() && h.state().gitlab.reading.is_none());
        h.state_mut().github.result = Some(Ok("7 of 60 REST requests left".into()));
        for (choice, cadence) in [
            ("Reduced", Some(Cadence::Reduced)),
            ("Use host setting", None),
        ] {
            h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "PR check frequency")
                .click();
            h.run_steps(3);
            h.get_by_label(choice).click();
            for _ in 0..500 {
                h.run_steps(2);
                if h.state().saving.is_none() && h.state().loading.is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let policy = store.github_check_policy()?;
            assert!(policy.cadence == cadence, "{choice}");
            assert_eq!(policy.reuse_seconds, 22);
            h.get_by_label("7 of 60 REST requests left");
        }

        // Another sign-in has a limit of its own.
        let refs = json!({"tokenEnv":"RUCA_TEST_UNSET"});
        store.set_account(Service::Github, "work", serde_json::from_value(refs)?)?;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let settle = |h: &mut egui_kittest::Harness<'_, Integrations>, label: &str| {
            while h.query_by_label(label).is_none() || h.state().loading.is_some() {
                assert!(std::time::Instant::now() < until, "{label}");
                std::thread::sleep(std::time::Duration::from_millis(10));
                h.run_steps(2);
            }
        };
        h.get_by_label("Refresh integrations").click();
        h.run_steps(2);
        settle(&mut h, "Refresh integrations");
        h.state_mut().github.result = Some(Ok("7 of 60 REST requests left".into()));
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Sign-in for all projects")
            .click();
        h.run_steps(3);
        assert!(crate::github_refresh::take_signed_in(&h.ctx).is_none());
        h.get_by_label("work · RUCA_TEST_UNSET").click();
        h.run_steps(3);
        settle(
            &mut h,
            "Not signed in: Set RUCA_TEST_UNSET for the selected account.",
        );
        assert!(h.query_by_label("7 of 60 REST requests left").is_none());
        // The cards forget what the one before could read, in every project.
        assert_eq!(crate::github_refresh::take_signed_in(&h.ctx), Some(None));
        Ok(())
    }
}
