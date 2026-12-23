//! The launcher's terminal choice is independent from an interactive
//! Codex chat seed. A cancelled configuration never writes to the profile.
use crate::chat::{
    model_choice::{effort_picker, unlisted},
    models,
};
use eframe::egui::{self, RichText};
use ruca_sessions::{
    Store,
    chat::{Provider, codex::Selection},
};
use std::io;

#[derive(Default)]
pub(super) struct Picker {
    query: String,
    /// Only explicitly chosen models become terminal arguments.
    pub(super) model: Option<String>,
    picked: bool,
    chat: Option<Selection>,
    chat_picked: bool,
}

impl Picker {
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        sessions: &Store,
        id: &str,
        provider: Provider,
        as_chat: bool,
    ) -> io::Result<()> {
        let models = models(provider);
        if models.is_empty() {
            return Ok(());
        }
        let codex = as_chat && provider == Provider::Codex;
        if codex && self.chat.is_none() {
            let chats = sessions.chats()?;
            self.chat = Some(if self.picked {
                chats.codex_model_pick(None, self.model.clone())?
            } else {
                chats.interactive_codex(None)?
            });
            self.chat_picked = self.picked;
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text(format!("Search {id} models…"))
                .desired_width(f32::INFINITY),
        );
        let wanted = self.query.trim().to_lowercase();
        let selected = if codex {
            self.chat.as_ref().and_then(|s| s.model.as_deref())
        } else {
            self.model.as_deref()
        };
        let mut pick = None;
        let mut found = false;
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(selected.is_none(), "Default").clicked() {
                pick = Some(None);
            }
            for &(name, label) in models {
                if name.contains(&wanted) || label.to_lowercase().contains(&wanted) {
                    found = true;
                    if ui.selectable_label(selected == Some(name), label).clicked() {
                        pick = Some(Some(name.to_owned()));
                    }
                }
            }
            if let Some(name) = unlisted(ui, provider, selected, &self.query) {
                pick = Some(Some(name));
            }
        });
        if !found {
            ui.label(RichText::new("No models match your search.").weak());
        }
        if let Some(model) = pick {
            if codex {
                if self.chat.as_ref().is_none_or(|pick| pick.model != model) {
                    self.chat = Some(sessions.chats()?.codex_model_pick(None, model)?);
                }
                self.chat_picked = true;
            } else {
                self.model = model;
                self.picked = true;
                self.chat = None;
                self.chat_picked = false;
            }
        }
        // Keep the complete level list inside the launch modal. Long
        // dropdowns can extend into its dismissible backdrop.
        if codex
            && let Some(pick) = &mut self.chat
            && let Some(effort) =
                effort_picker(ui, pick.model.as_deref(), pick.effort.as_deref(), true)
        {
            pick.effort = effort;
            self.chat_picked = true;
        }
        Ok(())
    }

    pub(super) fn accept_codex(&self, sessions: &Store) -> io::Result<Option<Selection>> {
        let Some(pick) = self.chat.as_ref().filter(|_| self.chat_picked) else {
            return Ok(None);
        };
        sessions.chats()?.pick_codex(None, pick)?;
        Ok(Some(pick.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Desktop,
        launch::AgentLaunch,
        tabs::{Tab, Tabs},
    };
    use egui::accesskit::Role;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use ruca_sessions::chat::codex::efforts;
    use std::{fs, path::Path};
    type Window = Harness<'static, Desktop>;

    fn window(path: &Path) -> io::Result<Window> {
        let mut h = crate::tests::window(path)?;
        let bin = path.join("bin");
        fs::create_dir(&bin)?;
        let fake = bin.join(format!("codex{}", std::env::consts::EXE_SUFFIX));
        fs::write(&fake, "synthetic agent for picker discovery only")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o700))?;
        }
        let app = h.state_mut();
        app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        app.agents = app.installed_agents.clone();
        app.settings.agents_open_as = "chat".into();
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        let path = app.workspace.clone().unwrap();
        app.benches
            .insert(path.clone(), Tabs::new(vec![Tab::Browser], 0));
        let mut launch = AgentLaunch::new(path);
        launch.chosen = Some("codex");
        launch.chat = true;
        launch.prompt = "Not yet sent".into();
        app.agent_launch = Some(launch);
        app.sessions.chats()?.pick_codex(
            None,
            &Selection {
                model: Some("gpt-5.6-sol".into()),
                effort: Some("ultra".into()),
            },
        )?;
        h.run_steps(4);
        Ok(h)
    }

    fn click(h: &mut Window, label: &str) {
        h.get_all_by_label(label)
            .find(|n| !n.accesskit_node().is_disabled())
            .unwrap()
            .click();
        h.run_steps(4);
    }
    fn staged(h: &Window) -> Option<String> {
        let picker = &h.state().agent_launch.as_ref().unwrap().model_picker;
        let selected = picker.chat.as_ref().unwrap();
        let label = efforts(selected.model.as_deref())
            .iter()
            .find(|(id, _)| Some(*id) == selected.effort.as_deref())
            .map_or("Default effort", |(_, label)| *label);
        h.get_by_label(label);
        selected.effort.clone()
    }

    fn effort(h: &Window) -> String {
        h.get_by_role_and_label(Role::ComboBox, "Reasoning effort")
            .value()
            .unwrap()
    }

    #[test]
    fn picker_settles_the_new_models_effort_and_never_sends_a_chat_seed_to_a_terminal()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut h = window(tmp.path())?;
        let chats = h.state().sessions.chats()?;
        assert_eq!(staged(&h).as_deref(), Some("ultra"));
        click(&mut h, "GPT-5.5");
        assert!(h.query_by_label("Max").is_none() && h.query_by_label("Ultra").is_none());
        click(&mut h, "High");
        click(&mut h, "GPT-5.5");
        assert_eq!(staged(&h).as_deref(), Some("high"));
        click(&mut h, "Open as terminal");
        assert!(h.query_by_label("Reasoning effort").is_none());
        assert!(
            h.state()
                .agent_launch
                .as_ref()
                .unwrap()
                .model_picker
                .model
                .is_none()
        );
        click(&mut h, "Open as chat");
        assert_eq!(staged(&h).as_deref(), Some("high"));
        click(&mut h, "Back");
        assert_eq!(
            chats.interactive_codex(None)?.effort.as_deref(),
            Some("ultra")
        );
        click(&mut h, "Configure codex");
        assert_eq!(staged(&h).as_deref(), Some("ultra"));
        click(&mut h, "Open as terminal");
        click(&mut h, "GPT-5.6 Luna");
        click(&mut h, "Open as chat");
        assert_eq!(staged(&h), None);
        click(&mut h, "Max");
        assert!(h.state().agent_launch.is_some());
        assert_eq!(staged(&h).as_deref(), Some("max"));
        click(&mut h, "Launch chat");
        assert_eq!(
            chats.interactive_codex(None)?,
            Selection {
                model: Some("gpt-5.6-luna".into()),
                effort: Some("max".into())
            }
        );
        assert_eq!(effort(&h), "Effort · Max");
        assert_eq!(
            h.get_by_role_and_label(Role::ComboBox, "Chat model")
                .value()
                .as_deref(),
            Some("GPT-5.6 Luna")
        );
        assert!(h.state().agent_launch.is_none());
        assert!(h.state().session_starts.is_empty());
        assert!(chats.list()?.is_empty());
        Ok(())
    }

    #[test]
    fn a_typed_model_goes_to_the_terminal_or_the_chat() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut h = window(tmp.path())?;
        click(&mut h, "Open as terminal");
        let launch = |h: &mut Window, query: &str| {
            let launch = h.state_mut().agent_launch.as_mut().unwrap();
            launch.model_picker.query = query.into();
            h.run_steps(3);
        };
        launch(&mut h, "gpt-next");
        click(&mut h, "Use “gpt-next”");
        let model = |h: &Window| {
            let launch = h.state().agent_launch.as_ref().unwrap();
            launch.model_picker.model.clone()
        };
        assert_eq!(model(&h).as_deref(), Some("gpt-next"));
        // It stays in view once the search is cleared.
        launch(&mut h, "");
        h.get_by_label("gpt-next");
        click(&mut h, "Open as chat");
        click(&mut h, "Launch chat");
        assert_eq!(
            h.get_by_role_and_label(Role::ComboBox, "Chat model")
                .value()
                .as_deref(),
            Some("gpt-next")
        );
        Ok(())
    }

    #[test]
    fn an_untouched_launch_does_not_overwrite_a_newer_profile_selection() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut h = window(tmp.path())?;
        assert_eq!(staged(&h).as_deref(), Some("ultra"));
        let chats = h.state().sessions.chats()?;
        let desired = Selection {
            model: Some("gpt-5.5".into()),
            effort: Some("low".into()),
        };
        chats.pick_codex(None, &desired)?;
        click(&mut h, "Launch chat");
        assert_eq!(effort(&h), "Effort · Low");
        assert_eq!(chats.interactive_codex(None)?, desired);
        Ok(())
    }
}
