//! A preview may follow a newer profile seed until the user makes a
//! choice in this draft, including an explicit reset to the CLI default.
use super::{Chat, Provider, Store, Uuid, claude_choice, egui, io, model_lists::Source, models};
use ruca_sessions::chat::{
    codex::{Selection, efforts},
    model_list::Listed,
    options::validate_model,
};

/// Room for the levels, what stands below them, and models.
pub(super) const MENU_HEIGHT: f32 = 360.0;

/// Which effort menu a chat with `agent` has. Claude's is taller, and a menu keeps the height it
/// had when it was open before.
pub(super) fn effort_salt(agent: Provider) -> &'static str {
    match agent {
        Provider::Claude => "claude-effort",
        _ => "codex-reasoning-effort",
    }
}

#[derive(Default)]
pub(crate) struct Reasoning {
    pub effort: Option<String>,
    /// Claude's fast mode.
    pub fast: bool,
    pub explicit: bool,
}

impl Reasoning {
    pub(super) fn explicit(explicit: bool) -> Self {
        Self {
            explicit,
            ..Default::default()
        }
    }

    pub(super) fn selection(&self, model: &Option<String>) -> Selection {
        Selection {
            model: model.clone(),
            effort: self.effort.clone(),
            fast: self.fast,
        }
    }

    pub(super) fn pick(&self, model: &Option<String>) -> Option<Selection> {
        self.explicit.then(|| self.selection(model))
    }
}

/// The effort picker of a chat with `agent`: `now` with what was picked, if anything was.
pub(super) fn chat_effort(
    ui: &mut egui::Ui,
    sessions: &Store,
    (agent, bound): (Provider, Option<Uuid>),
    now: &Selection,
    inline: bool,
) -> Option<Selection> {
    let (model, effort) = (now.model.as_deref(), now.effort.as_deref());
    let effort = match agent {
        Provider::Claude => return claude_choice::picker(ui, sessions, bound, now, inline),
        Provider::Copilot => copilot_effort(ui, sessions, model, effort, inline),
        _ => effort_picker(ui, model, effort, inline),
    }?;
    Some(Selection {
        effort,
        ..now.clone()
    })
}

pub(crate) fn effort_picker(
    ui: &mut egui::Ui,
    model: Option<&str>,
    effort: Option<&str>,
    inline: bool,
) -> Option<Option<String>> {
    let choices = efforts(model);
    if choices.is_empty() {
        return None;
    }
    effort_menu(
        ui,
        Provider::Codex,
        choices,
        (effort, false),
        inline,
        |_| {},
    )
}

/// The effort picker of a Copilot chat. Only a session that runs the model tells its levels, so
/// Copilot is asked when the menu opens.
fn copilot_effort(
    ui: &mut egui::Ui,
    sessions: &Store,
    model: Option<&str>,
    effort: Option<&str>,
    inline: bool,
) -> Option<Option<String>> {
    let source = Source {
        provider: Provider::Copilot,
        program: None,
        bound: None,
        effort_of: Some(model?.to_owned()),
    };
    let listed = source.offer(ui.ctx()).models;
    let choices: Vec<_> = listed
        .iter()
        .map(|(id, label)| (id.as_str(), label.as_str()))
        .collect();
    effort_menu(
        ui,
        Provider::Copilot,
        &choices,
        (effort, false),
        inline,
        |ui| {
            source.ask(ui.ctx(), sessions);
            if choices.is_empty() {
                let asking = source.offer(ui.ctx()).asking;
                ui.weak(if asking {
                    "Asking Copilot for this model’s levels…"
                } else {
                    "Copilot named no levels for this model."
                });
            }
        },
    )
}

/// `below` draws what stands under the levels, once the menu is open.
pub(super) fn effort_menu(
    ui: &mut egui::Ui,
    agent: Provider,
    choices: &[(&str, &str)],
    (effort, fast): (Option<&str>, bool),
    inline: bool,
    below: impl FnOnce(&mut egui::Ui),
) -> Option<Option<String>> {
    let mut label = effort.map_or_else(
        || "Reasoning effort".to_owned(),
        |effort| {
            let known = choices.iter().find(|(id, _)| *id == effort);
            format!("Effort · {}", known.map_or(effort, |&(_, label)| label))
        },
    );
    if fast {
        label += " · Fast";
    }
    let mut chosen = None;
    let below = |ui: &mut egui::Ui| {
        ui.scope(|ui| {
            ui.set_max_width(260.0);
            below(ui);
        });
    };
    let mut rows = |ui: &mut egui::Ui| {
        if ui
            .selectable_label(effort.is_none(), "Default effort")
            .clicked()
        {
            chosen = Some(None);
        }
        for &(id, label) in choices {
            if ui.selectable_label(effort == Some(id), label).clicked() {
                chosen = Some(Some(id.to_owned()));
            }
        }
    };
    if inline {
        ui.label("Reasoning effort");
        ui.horizontal_wrapped(&mut rows);
        below(ui);
    } else {
        let response = egui::ComboBox::from_id_salt(effort_salt(agent))
            .selected_text(&label)
            .height(MENU_HEIGHT)
            .show_ui(ui, |ui| {
                if agent == Provider::Claude {
                    // Another model has more levels, or more to say.
                    ui.set_min_height(210.0);
                }
                rows(ui);
                below(ui);
            })
            .response
            .on_hover_text("Reasoning effort");
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_label("Reasoning effort");
            node.set_value(label);
        });
    }
    chosen
}

/// What a picker calls the chosen model: a built-in one keeps its label when the agent does not
/// list it.
pub(super) fn label<'a>(provider: Provider, listed: &'a [Listed], model: &'a str) -> &'a str {
    let listed = listed.iter().find(|(id, _)| id == model);
    let built_in = || models(provider).iter().find(|(id, _)| *id == model);
    match listed {
        Some((_, label)) => label,
        None => built_in().map_or(model, |(_, label)| label),
    }
}

/// The rows after the listed models: the chosen model when it is not one of them, and the name
/// typed in the search, for a model newer than the list. The one clicked.
pub(crate) fn unlisted(
    ui: &mut egui::Ui,
    provider: Provider,
    models: &[Listed],
    selected: Option<&str>,
    query: &str,
) -> Option<String> {
    let listed = |name: &str| models.iter().any(|(id, _)| id == name);
    if let Some(name) = selected.filter(|name| !listed(name)) {
        let _ = ui.selectable_label(true, label(provider, models, name));
    }
    let typed = query.trim();
    let offered =
        !listed(typed) && selected != Some(typed) && validate_model(provider, typed).is_ok();
    (offered
        && ui
            .selectable_label(false, format!("Use “{typed}”"))
            .clicked())
    .then(|| typed.to_owned())
}

impl Chat {
    pub(crate) fn apply_codex_choice(&mut self, selection: Selection) {
        self.model = selection.model;
        self.reasoning = Reasoning {
            explicit: true,
            effort: selection.effort,
            fast: selection.fast,
        };
    }

    pub(super) fn change_model(
        &mut self,
        sessions: &Store,
        agent: Provider,
        model: Option<Option<String>>,
        effort: Option<Selection>,
    ) -> io::Result<()> {
        if agent == Provider::Codex && self.bot.is_none() {
            let chats = sessions.chats()?;
            let effort_only = model.is_none();
            let pick = match (model, effort) {
                (Some(next), _) if next == self.model && next.is_some() => {
                    self.reasoning.selection(&next)
                }
                (Some(next), _) => chats.codex_model_pick(self.current, next)?,
                (None, Some(pick)) => pick,
                (None, None) => return Ok(()),
            };
            if effort_only && let Some(id) = self.current {
                chats.pick_effort(id, &pick)?;
            } else {
                chats.pick_codex(self.current, &pick)?;
            }
            self.apply_codex_choice(pick);
        } else if let Some(model) = model {
            if let Some(id) = self.current {
                sessions.chats()?.options(id, Some(model.clone()), None)?;
            }
            if self.model != model {
                self.reasoning = Reasoning::default();
            }
            self.model = model;
        } else if let Some(pick) = effort {
            if let Some(id) = self.current {
                sessions.chats()?.pick_effort(id, &pick)?;
            }
            self.apply_codex_choice(pick);
        }
        self.restarts = self.current.is_some();
        self.picks();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::{Harness, kittest::Queryable};
    use std::path::Path;

    type Window = Harness<'static, Chat>;
    fn render(sessions: &Store, path: &Path, mut chat: Chat) -> Window {
        let (store, cwd) = (sessions.clone(), path.to_owned());
        let mut width = "comfortable".to_owned();
        chat.providers = Some(vec![Provider::Codex, Provider::Claude]);
        let mut h = Harness::builder()
            .with_size(egui::vec2(1040., 680.))
            .build_ui_state(
                move |ui, pane: &mut Chat| pane.show(ui, &store, &cwd, &mut width, None),
                chat,
            );
        h.run_steps(3);
        h
    }

    fn fresh(sessions: &Store, path: &Path) -> Window {
        render(
            sessions,
            path,
            Chat {
                pinned: true,
                loaded: true,
                ..Default::default()
            },
        )
    }
    fn choose(h: &mut Window, picker: &str, value: &str) {
        h.get_by_role_and_label(Role::ComboBox, picker).click();
        h.run_steps(3);
        h.get_by_label(value).click();
        h.run_steps(4);
    }

    #[test]
    fn a_new_chat_remembers_only_user_picks_and_resets_to_the_cli_default() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let sessions = Store::at(&root.join("state"))?;
        let mut h = fresh(&sessions, root);
        assert!(
            h.query_by_role_and_label(Role::ComboBox, "Reasoning effort")
                .is_none()
        );
        choose(&mut h, "Chat model", "GPT-5.6 Sol");
        choose(&mut h, "Reasoning effort", "Ultra");
        assert_eq!(h.state().reasoning.effort.as_deref(), Some("ultra"));
        drop(h);
        let mut h = fresh(&sessions, root);
        assert_eq!(h.state().model.as_deref(), Some("gpt-5.6-sol"));
        assert!(!h.state().reasoning.explicit);
        assert_eq!(
            h.get_by_role_and_label(Role::ComboBox, "Reasoning effort")
                .value()
                .as_deref(),
            Some("Effort · Ultra")
        );
        choose(&mut h, "Chat model", "GPT-5.6 Luna");
        assert!(h.state().reasoning.effort.is_none());
        h.get_by_role_and_label(Role::ComboBox, "Reasoning effort")
            .click();
        h.run_steps(3);
        assert!(h.query_by_label("Ultra").is_none());
        h.get_by_label("Max").click();
        h.run_steps(3);
        choose(&mut h, "Chat model", "GPT-5.6 Sol");
        assert_eq!(h.state().reasoning.effort.as_deref(), Some("ultra"));
        choose(&mut h, "Reasoning effort", "Default effort");
        assert_eq!(sessions.chats()?.interactive_codex(None)?.effort, None);
        choose(&mut h, "Chat model", "Default model");
        assert!(h.state().reasoning.explicit);
        assert_eq!(
            sessions.chats()?.interactive_codex(None)?,
            Selection::default()
        );
        assert!(sessions.chats()?.list()?.is_empty());
        Ok(())
    }

    #[test]
    fn a_model_that_is_not_listed_can_be_typed() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let sessions = Store::at(&dir.path().join("state"))?;
        let mut h = fresh(&sessions, dir.path());
        h.state_mut().model_query = "gpt-next --yolo".into();
        h.get_by_role_and_label(Role::ComboBox, "Chat model")
            .click();
        h.run_steps(3);
        assert!(h.query_by_label_contains("Use “").is_none());
        h.state_mut().model_query = "gpt-5.5".into();
        h.run_steps(3);
        assert!(h.query_by_label_contains("Use “").is_none());
        h.state_mut().model_query = " gpt-next ".into();
        h.run_steps(3);
        h.get_by_label("Use “gpt-next”").click();
        h.run_steps(4);
        assert_eq!(h.state().model.as_deref(), Some("gpt-next"));
        assert!(h.state().reasoning.explicit && h.state().error.is_none());
        assert_eq!(
            h.get_by_role_and_label(Role::ComboBox, "Chat model")
                .value()
                .as_deref(),
            Some("gpt-next")
        );
        Ok(())
    }

    #[test]
    fn explicit_drafts_and_existing_chats_do_not_inherit_a_later_pick() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let sessions = Store::at(&root.join("state"))?;
        let chats = sessions.chats()?;
        let id = chats.create(root, Provider::Codex)?;
        let saved = Selection {
            model: Some("gpt-5.6-sol".into()),
            effort: Some("ultra".into()),
            fast: false,
        };
        chats.pick_codex(None, &saved)?;
        let mut draft = Chat::default();
        draft.start_with(
            Provider::Codex,
            Some("gpt-5.5".into()),
            None,
            "keep me".into(),
        );
        draft.load(&sessions, root)?;
        assert_eq!(draft.model.as_deref(), Some("gpt-5.5"));
        assert!(draft.reasoning.effort.is_none());
        assert_eq!(draft.composer(), "keep me");
        let mut h = render(&sessions, root, Chat::of(id));
        assert!(h.state().model.is_none());
        choose(&mut h, "Chat model", "GPT-5.5");
        choose(&mut h, "Reasoning effort", "High");
        chats.pick_codex(None, &saved)?;
        h.state_mut().updated = None;
        h.run_steps(3);
        assert_eq!(h.state().model.as_deref(), Some("gpt-5.5"));
        assert_eq!(h.state().reasoning.effort.as_deref(), Some("high"));
        assert_eq!(chats.interactive_codex(None)?, saved);
        Ok(())
    }
    #[test]
    fn narrow_panes_keep_the_effort_in_the_model_menu_and_provider_changes_do_not_leak()
    -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let sessions = Store::at(&temp.path().join("profile"))?;
        let mut h = fresh(&sessions, temp.path());
        choose(&mut h, "Chat model", "GPT-5.6 Sol");
        h.set_size(egui::vec2(300., 680.));
        h.run_steps(3);
        assert!(
            h.query_by_role_and_label(Role::ComboBox, "Reasoning effort")
                .is_none()
        );
        choose(&mut h, "Chat model", "Ultra");
        assert_eq!(h.state().reasoning.effort.as_deref(), Some("ultra"));
        h.get_all_by_role(Role::ComboBox).next().unwrap().click();
        h.run_steps(3);
        h.get_by_label("Claude").click();
        h.run_steps(4);
        assert!(h.state().model.is_none() && h.state().reasoning.effort.is_none());
        choose(&mut h, "Chat model", "Sonnet");
        assert_eq!(h.state().model.as_deref(), Some("sonnet"));
        assert_eq!(
            sessions.chats()?.interactive_codex(None)?.effort.as_deref(),
            Some("ultra")
        );
        Ok(())
    }
}
