//! User-initiated status changes for the issue currently displayed in Tasks.
use super::{Card, Job, Ui, controls, egui, field, text, theme};
use ruca_workspace::{
    jira::Jira,
    linear::{Linear, TeamView},
};
use serde_json::Value;
use std::{io, path::Path};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Choice {
    id: String,
    name: String,
    destination: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    account: String,
    scope: String,
    issue: String,
    status: String,
    viewer: String,
}

pub(super) struct Options {
    target: Target,
    choices: Vec<Choice>,
    limited: bool,
}

fn changed() -> io::Error {
    io::Error::other(
        "The selected account, issue or workflow changed. Refresh the issue before making a change.",
    )
}

fn verify(expected: &Target, selected: &Choice, current: &Options) -> io::Result<()> {
    if expected != &current.target
        || current
            .choices
            .iter()
            .filter(|choice| choice.id == selected.id)
            .count()
            != 1
        || !current.choices.contains(selected)
    {
        return Err(changed());
    }
    Ok(())
}

fn viewer_name(response: &Value, id: &str) -> String {
    let name = text(&response["displayName"]);
    if name.is_empty() {
        id.to_owned()
    } else {
        name.to_owned()
    }
}

fn jira_options(card: &Card, viewer: &Value, issue: &Value, data: &Value) -> io::Result<Options> {
    let (site, key, id): (String, String, String) = serde_json::from_str(&card.id)?;
    if key != card.key
        || viewer["site"] != site
        || issue["id"] != id
        || issue["key"] != key
        || issue["fields"]["status"]["name"] != card.status
    {
        return Err(changed());
    }
    let account = field(&viewer["accountId"])?;
    let target = Target {
        viewer: viewer_name(viewer, &account),
        account,
        scope: site,
        issue: id,
        status: field(&issue["fields"]["status"]["id"])?,
    };
    let mut choices = Vec::new();
    let mut limited = false;
    let moves = data["transitions"]
        .as_array()
        .ok_or_else(|| io::Error::other("Missing Jira transitions."))?;
    for action in moves {
        if action["hasScreen"] == true || action["isAvailable"] == false {
            limited = true;
            continue;
        }
        let name = field(&action["name"])?;
        let state = field(&action["to"]["name"])?;
        choices.push(Choice {
            id: field(&action["id"])?,
            name: if name == state {
                name
            } else {
                format!("{name} → {state}")
            },
            destination: field(&action["to"]["id"])?,
        });
    }
    Ok(Options {
        choices,
        target,
        limited,
    })
}

fn linear_options(card: &Card, viewer: &Value, issue: &Value, data: &Value) -> io::Result<Options> {
    if issue["id"] != card.id
        || issue["identifier"] != card.key
        || issue["state"]["name"] != card.status
    {
        return Err(changed());
    }
    let account = field(&viewer["id"])?;
    let target = Target {
        viewer: viewer_name(viewer, &account),
        account,
        scope: format!(
            "{}:{}",
            field(&viewer["organization"]["id"])?,
            field(&issue["team"]["id"])?
        ),
        issue: card.id.clone(),
        status: field(&issue["state"]["id"])?,
    };
    let mut choices = Vec::new();
    let states = data["nodes"]
        .as_array()
        .ok_or_else(|| io::Error::other("Missing Linear workflow states."))?;
    for state in states {
        let id = field(&state["id"])?;
        if id != target.status {
            choices.push(Choice {
                id: id.clone(),
                destination: id,
                name: field(&state["name"])?,
            });
        }
    }
    Ok(Options {
        target,
        choices,
        limited: data["pageInfo"]["hasNextPage"] == true,
    })
}

enum Client {
    Jira(Jira),
    Linear(Linear),
}

fn load(path: &Path, provider: &str, card: &Card) -> io::Result<(Options, Client)> {
    match provider {
        "Jira" => {
            let (site, key, _): (String, String, String) = serde_json::from_str(&card.id)?;
            let api = Jira::for_path(path, Some(&site))?;
            let viewer = api.test_connection()?;
            let issue = api.issue(&key)?;
            let data = api.transitions(&key)?;
            Ok((
                jira_options(card, &viewer, &issue, &data)?,
                Client::Jira(api),
            ))
        }
        "Linear" => {
            let api = Linear::for_path(path)?;
            let viewer = api.test_connection()?;
            let issue = api.issue(&card.id, false)?;
            let data = api.team_view(&field(&issue["team"]["id"])?, TeamView::States, 100, None)?;
            Ok((
                linear_options(card, &viewer, &issue, &data)?,
                Client::Linear(api),
            ))
        }
        _ => Err(io::Error::other("No workflow for this provider.")),
    }
}

fn apply(
    path: &Path,
    provider: &str,
    card: &Card,
    expected: &Target,
    choice: &Choice,
) -> io::Result<()> {
    let (fresh, client) = load(path, provider, card)?;
    verify(expected, choice, &fresh)?;
    match client {
        Client::Jira(api) => api.transition(&card.key, None, Some(&choice.id))?,
        Client::Linear(api) => api.set_status(&card.id, &choice.id)?,
    };
    Ok(())
}

#[derive(Default)]
pub(super) enum Editor {
    #[default]
    Closed,
    Loading(Job<Options>),
    Choosing(Options, Option<usize>),
    Saving(Job<()>),
    Error(String),
}

impl Editor {
    pub fn saving(&self) -> bool {
        matches!(self, Self::Saving(_))
    }

    pub fn show(&mut self, ui: &mut Ui, path: &Path, provider: &'static str, card: &Card) -> bool {
        let mut reload = false;
        match self {
            Self::Closed => {
                if controls::ghost_button(ui, true, "Change status").clicked() {
                    let (path, card) = (path.to_owned(), card.clone());
                    *self = Self::Loading(Job::start(ui.ctx(), move || {
                        load(&path, provider, &card).map(|r| r.0)
                    }));
                }
            }
            Self::Loading(job) => {
                if let Some(result) = job.poll() {
                    *self = match result {
                        Ok(options) => Self::Choosing(options, None),
                        Err(e) => Self::Error(e.to_string()),
                    };
                    ui.ctx().request_repaint();
                } else {
                    crate::motion::spinner(ui);
                    if controls::ghost_button(ui, true, "Cancel").clicked() {
                        *self = Self::Closed;
                    }
                }
            }
            Self::Choosing(options, selected) => {
                ui.label(format!(
                    "{} · {} · {}",
                    card.key, card.status, options.target.viewer
                ));
                if options.choices.is_empty() {
                    ui.weak("No available status changes.");
                } else {
                    let chooser = egui::ComboBox::from_id_salt(("status-choice", &card.id))
                        .selected_text(
                            selected
                                .map_or("Choose a status", |i| options.choices[i].name.as_str()),
                        )
                        .width(215.0)
                        .show_ui(ui, |ui| {
                            for (index, choice) in options.choices.iter().enumerate() {
                                ui.push_id(&choice.id, |ui| {
                                    ui.selectable_value(selected, Some(index), &choice.name)
                                });
                            }
                        });
                    controls::name(&chooser.response, "New status");
                }
                if options.limited {
                    ui.weak(format!("Open in {provider} to see all available actions."));
                }
                if let Some(i) = *selected {
                    let label = format!("Apply to {} · {}", card.key, options.choices[i].name);
                    if controls::primary_button(ui, true, &label).clicked() {
                        let (path, card, target, choice) = (
                            path.to_owned(),
                            card.clone(),
                            options.target.clone(),
                            options.choices[i].clone(),
                        );
                        *self = Self::Saving(Job::start(ui.ctx(), move || {
                            apply(&path, provider, &card, &target, &choice)
                        }));
                        return false;
                    }
                }
                if controls::ghost_button(ui, true, "Cancel").clicked() {
                    *self = Self::Closed;
                }
            }
            Self::Saving(job) => {
                if let Some(result) = job.poll() {
                    match result {
                        Ok(()) => {
                            *self = Self::Closed;
                            reload = true;
                        }
                        Err(e) => {
                            *self = Self::Error(format!(
                                "{e} · Check the issue before submitting again."
                            ))
                        }
                    }
                    ui.ctx().request_repaint();
                } else {
                    crate::motion::spinner(ui);
                    ui.label("Updating status…");
                }
            }
            Self::Error(message) => {
                ui.colored_label(theme::palette(ui.ctx()).destructive, message.as_str());
                if controls::ghost_button(ui, true, "Refresh issue").clicked() {
                    *self = Self::Closed;
                    reload = true;
                }
            }
        }
        reload
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn item() -> Card {
        Card {
            id: serde_json::to_string(&("https://site.example", "DEV-28", "33")).unwrap(),
            key: "DEV-28".into(),
            title: "Summary".into(),
            assignee: "Ada".into(),
            status: "Open".into(),
            finished: false,
            due: None,
            url: None,
        }
    }

    #[test]
    fn selecting_a_transition_needs_confirmation_and_cancel_drops_it() {
        use egui_kittest::kittest::Queryable;
        let card = item();
        let options = Options {
            target: Target {
                account: "one".into(),
                scope: "fixture".into(),
                issue: "id".into(),
                status: "a".into(),
                viewer: "Sage".into(),
            },
            choices: vec![Choice {
                id: "13".into(),
                name: "Start → Active".into(),
                destination: "3".into(),
            }],
            limited: false,
        };
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            move |ui, editor: &mut Editor| {
                editor.show(ui, Path::new("fixture"), "Jira", &card);
            },
            Editor::Choosing(options, None),
        );
        assert!(
            h.query_by_label("Apply to DEV-28 · Start → Active")
                .is_none()
        );
        h.get_by_role(egui::accesskit::Role::ComboBox).click();
        h.run_steps(3);
        h.get_by_label("Start → Active").click();
        h.run_steps(3);
        h.get_by_label("Apply to DEV-28 · Start → Active");
        assert!(matches!(h.state(), Editor::Choosing(_, Some(0))));
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert!(matches!(h.state(), Editor::Closed));
        h.get_by_label("Change status");
    }

    #[test]
    fn workflows_recheck_account_issue_state_and_transition_destination_before_submit()
    -> io::Result<()> {
        let user = json!({"accountId":"a","site":"https://site.example","displayName":"Ada"});
        let issue = json!({"id":"33","key":"DEV-28","fields":{"status":{"id":"1","name":"Open"}}});
        let moves = json!({"transitions":[{"id":"11","name":"Resolve","to":{"id":"3","name":"Done"}},{"id":"12","hasScreen":true}]});
        let mut options = jira_options(&item(), &user, &issue, &moves)?;
        assert!(options.limited);
        assert_eq!(options.choices.len(), 1);
        let choice = options.choices[0].clone();
        assert_eq!(choice.name, "Resolve → Done");
        let approved = options.target.clone();
        verify(&approved, &choice, &options)?;
        options.choices[0].destination = "4".into();
        assert!(verify(&approved, &choice, &options).is_err());
        options.choices[0] = choice.clone();
        options.target.account = "other".into();
        assert!(verify(&approved, &choice, &options).is_err());
        options.target = approved.clone();
        options.target.status = "5".into();
        assert!(verify(&approved, &choice, &options).is_err());
        let mut different = issue.clone();
        different["id"] = json!("36");
        assert!(jira_options(&item(), &user, &different, &moves).is_err());
        Ok(())
    }

    #[test]
    fn linear_workflow_rejects_team_changes_and_omits_the_current_state() -> io::Result<()> {
        let mut card = item();
        card.id = "issue".into();
        let viewer = json!({"id":"u","organization":{"id":"org"}});
        let mut issue = json!({"id":"issue","identifier":card.key,"state":{"name":"Open","id":"s1"},"team":{"id":"team-a"}});
        let states = json!({"nodes":[{"id":"s1","name":"Open"},{"id":"s2","name":"Done"}]});
        let before = linear_options(&card, &viewer, &issue, &states)?;
        assert_eq!(before.choices.len(), 1);
        issue["team"]["id"] = json!("team-b");
        let other = linear_options(&card, &viewer, &issue, &states)?;
        assert!(verify(&before.target, &before.choices[0], &other).is_err());
        Ok(())
    }
}
