//! Orca's agent launch picker: an agent found by search, set up with a model, a permission
//! mode and a prompt, and launched in a terminal or as a chat.

mod handoff;
mod models;
use crate::pulls::actions::{Destination, Logs};
use crate::{Desktop, chat, controls, icons, icons::Icon};
use eframe::egui::{self, RichText};
use std::path::PathBuf;

pub(crate) struct AgentLaunch {
    workspace: PathBuf,
    prompt_id: egui::Id,
    recovery: bool,
    review_notes: Option<crate::review::Delivery>,
    pull_request: Option<Box<Destination>>,
    stale_checkout: bool,
    second: Option<bool>,
    query: String,
    /// The agent being set up; none while the list of agents shows.
    chosen: Option<&'static str>,
    model_picker: models::Picker,
    permission: &'static str,
    prompt: String,
    chat: bool,
    handoff: Option<Box<handoff::Flow>>,
    /// The prompt as Ruca filled it in.
    began: String,
    /// The logs of failed checks that the prompt quotes.
    logs: Logs,
}

impl AgentLaunch {
    pub(crate) fn new(workspace: PathBuf) -> Self {
        Self {
            workspace,
            prompt_id: egui::Id::new(("agent-prompt", ruca_sessions::Uuid::new_v4())),
            recovery: false,
            review_notes: None,
            pull_request: None,
            stale_checkout: false,
            second: None,
            query: String::new(),
            chosen: None,
            model_picker: Default::default(),
            permission: "full-access",
            prompt: String::new(),
            chat: false,
            handoff: None,
            began: String::new(),
            logs: Logs::default(),
        }
    }

    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        if !self.prompt.trim().is_empty() && self.prompt != self.began {
            places.push("Prompt of a new agent".into());
        }
    }
}

/// What the picker was asked to start.
enum Go {
    Blank,
    Agent(&'static str),
}

/// The prompt to read and change. A long one scrolls, so that the buttons stay in the window.
fn prompt_field(ui: &mut egui::Ui, launch: &mut AgentLaunch) {
    launch.logs.offer(ui, &mut launch.prompt, &mut launch.began);
    egui::ScrollArea::vertical()
        .id_salt("launch-prompt")
        .max_height((ui.ctx().screen_rect().height() * 0.4).max(60.0))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut launch.prompt)
                    .id(launch.prompt_id)
                    .hint_text("Add a prompt (optional)")
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
        });
}

/// The CLI arguments of a permission mode, as each agent takes them; none for one it lacks.
fn permission_arguments(agent: &str, mode: &str) -> &'static str {
    match (agent, mode) {
        (_, "full-access") => crate::full_access_arguments(agent),
        ("claude", "accept-edits") => "--permission-mode acceptEdits",
        ("codex", "accept-edits") => "--full-auto",
        _ => "",
    }
}

impl Desktop {
    /// Saved agent prompts do not identify an executable. Resolve the
    /// provider and surface in the originating group before sending.
    pub(crate) fn review_quick_prompt(&mut self, workspace: PathBuf, second: bool, prompt: String) {
        let mut launch = AgentLaunch::new(workspace);
        launch.second = Some(second);
        launch.permission = "ask";
        launch.prompt.clone_from(&prompt);
        launch.began = prompt;
        self.agent_launch = Some(launch);
    }

    /// Preserve the strip that opened the picker while the user configures an agent.
    pub(crate) fn open_agent_launch_in_group(&mut self, workspace: PathBuf, second: bool) {
        let mut launch = AgentLaunch::new(workspace);
        launch.second = Some(second);
        self.agent_launch = Some(launch);
    }

    /// Orca's launch dialog for a Source Control AI action: the picker on the default agent's
    /// setup, with Orca's prompt passed through the action's recipe, to read and change.
    pub(crate) fn open_agent_action(&mut self, workspace: PathBuf, action: &str, prompt: &str) {
        let template = self.settings.recipe(self.rules_in(&workspace), action);
        let mut launch = AgentLaunch::new(workspace);
        launch.prompt = crate::recipes::render(template, prompt);
        launch.began.clone_from(&launch.prompt);
        launch.recovery = matches!(action, "fixCommitFailure" | "fixPushFailure");
        let default = self.agent_preferences.default_tui_agent.as_deref();
        let agent = self
            .agents
            .iter()
            .find(|a| Some(a.id) == default)
            .or_else(|| self.agents.first());
        if let Some(agent) = agent {
            launch.chosen = Some(agent.id);
            launch.chat = self.surface_is_chat(agent.id);
        }
        self.agent_launch = Some(launch);
    }

    pub(crate) fn open_review_notes(&mut self, workspace: PathBuf, batch: crate::review::Delivery) {
        self.open_agent_action(workspace, "reviewNotes", &batch.message());
        if let Some(launch) = &mut self.agent_launch {
            launch.review_notes = Some(batch);
        }
    }

    pub(crate) fn review_agent_action(
        &mut self,
        workspace: PathBuf,
        destination: Destination,
        recipe: &str,
        prompt: &str,
        logs: Logs,
    ) {
        self.open_agent_action(workspace, recipe, prompt);
        if let Some(launch) = &mut self.agent_launch {
            launch.permission = "ask";
            launch.pull_request = Some(Box::new(destination));
            launch.logs = logs;
        }
    }

    /// The prompt the launch dialog holds, when it is open.
    #[cfg(test)]
    pub(crate) fn agent_launch_prompt(&self) -> Option<&str> {
        self.agent_launch.as_ref().map(|l| l.prompt.as_str())
    }

    /// Whether an agent opens as a chat by the settings' Open agents as.
    fn surface_is_chat(&self, id: &str) -> bool {
        crate::creation::chat_by_default(&self.settings, id)
    }

    pub(crate) fn agent_launch_dialog(&mut self, ctx: &egui::Context) {
        if self.agent_launch.as_ref().is_some_and(|launch| {
            (launch.recovery || launch.review_notes.is_some() || launch.pull_request.is_some())
                && self.workspace.as_ref() != Some(&launch.workspace)
        }) {
            self.agent_launch = None;
            return;
        }
        if self.choose_handoff(ctx) {
            return;
        }
        let agents: Vec<&'static str> = self.agents.iter().map(|a| a.id).collect();
        let chat_by_default: Vec<bool> = agents.iter().map(|id| self.surface_is_chat(id)).collect();
        let custom: Vec<bool> = agents
            .iter()
            .map(|id| self.settings.agent_arguments.contains_key(*id))
            .collect();
        let Some(launch) = &mut self.agent_launch else {
            return;
        };
        // An agent uninstalled or turned off meanwhile cannot be set up any more.
        if launch.chosen.is_some_and(|id| !agents.contains(&id)) {
            launch.chosen = None;
            launch.model_picker = Default::default();
        }
        let mut go = None;
        let modal = egui::Modal::new("agent-launch".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 460.0);
                controls::dialog_page(ui, launch.chosen);
                let ink = ui.visuals().widgets.inactive.fg_stroke.color;
                // What stands above the part that scrolls in a low window.
                let mut above = 0.0;
                if let Some(target) = &launch.pull_request {
                    handoff::destination(ui, &launch.workspace);
                    ui.weak(format!(
                        "Review the GitHub content from PR #{} before launching.",
                        target.number
                    ));
                    above += if launch.stale_checkout { 120.0 } else { 60.0 };
                    if launch.stale_checkout {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            "The checkout or origin changed. Copy your prompt and reopen the PR.",
                        );
                        if ui.small_button("Copy prompt").clicked() {
                            crate::toast::copy(ctx, &launch.prompt, "prompt");
                        }
                    }
                }
                if launch.chosen.is_none() && !launch.prompt.is_empty() {
                    ui.label(RichText::new("Prompt").weak());
                    prompt_field(ui, launch);
                    above += 40.0 + ctx.screen_rect().height() * 0.4;
                }
                let Some(id) = launch.chosen else {
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut launch.query)
                            .hint_text("Search agents…")
                            .desired_width(f32::INFINITY),
                    );
                    if ui.memory(|m| m.focused().is_none()) {
                        field.request_focus();
                    }
                    // The prompt above and the rows' buttons have an Enter of their own.
                    let enter = (field.has_focus() || field.lost_focus())
                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let wanted = launch.query.trim().to_lowercase();
                    let shown: Vec<(usize, &'static str)> = agents
                        .iter()
                        .copied()
                        .enumerate()
                        .filter(|(_, id)| id.contains(&wanted))
                        .collect();
                    ui.add_space(4.0);
                    let blank = launch.pull_request.is_none() && "blank terminal".contains(&wanted);
                    controls::dialog_body(ui, above + 110.0, |ui| {
                        for (at, id) in &shown {
                            ui.horizontal(|ui| {
                                let mark = icons::agent_widget(id, 14.0, ink)
                                    .unwrap_or_else(|| icons::widget(Icon::Terminal, 14.0, ink));
                                let label = if chat_by_default[*at] {
                                    format!("{id} (Chat)")
                                } else {
                                    (*id).to_owned()
                                };
                                if ui
                                    .add(egui::Button::image_and_text(mark, label).frame(false))
                                    .clicked()
                                {
                                    launch.chat = chat_by_default[*at];
                                    go = Some(Go::Agent(id));
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let configure = format!("Configure {id}");
                                        if controls::small_icon_button(
                                            ui,
                                            Icon::Settings,
                                            &configure,
                                        )
                                        .clicked()
                                        {
                                            launch.chosen = Some(id);
                                            launch.chat = chat_by_default[*at];
                                        }
                                    },
                                );
                            });
                        }
                        if blank {
                            let mark = icons::widget(Icon::Terminal, 14.0, ink);
                            if ui
                                .add(
                                    egui::Button::image_and_text(mark, "Blank Terminal")
                                        .frame(false),
                                )
                                .clicked()
                            {
                                go = Some(Go::Blank);
                            }
                        }
                        if shown.is_empty() && !blank {
                            ui.label(RichText::new("No agents match your search.").weak());
                        }
                    });
                    // Enter takes the first row.
                    if enter && go.is_none() {
                        go = match shown.first() {
                            Some((at, id)) => {
                                launch.chat = chat_by_default[*at];
                                Some(Go::Agent(id))
                            }
                            None if blank => Some(Go::Blank),
                            None => None,
                        };
                    }
                    return;
                };
                // Orca's setup panel: the model, the permission mode, a prompt, and how it opens.
                let at = agents.iter().position(|a| *a == id).unwrap_or_default();
                ui.horizontal(|ui| {
                    if controls::small_icon_button(ui, Icon::ArrowLeft, "Back").clicked() {
                        launch.chosen = None;
                        launch.model_picker = Default::default();
                    }
                    ui.label(RichText::new(format!("Configure {id}")).size(15.0).strong());
                });
                if launch.chosen.is_none() {
                    return;
                }
                let provider = chat::provider_of(id);
                let ready = controls::dialog_body(ui, above + 125.0, |ui| {
                    if let Some(handoff) = &launch.handoff {
                        handoff::destination(ui, &launch.workspace);
                        ui.label(RichText::new(handoff.summary()).weak());
                    }
                    if let Some(provider) = provider
                        && let Err(error) = launch.model_picker.show(
                            ui,
                            &self.sessions,
                            (id, provider),
                            (!launch.chat)
                                .then(|| models::program(&self.agents[at], &self.settings)),
                        )
                    {
                        ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                        return false;
                    }
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Permissions");
                        // A terminal started with the user's own arguments keeps them.
                        if custom[at] && !launch.chat {
                            ui.label(RichText::new("Set by your Arguments").weak());
                        } else {
                            let modes = provider
                                .filter(|_| launch.chat)
                                .map(ruca_sessions::chat::options::permissions);
                            let modes = modes.unwrap_or(&ruca_sessions::chat::options::PERMISSIONS);
                            if !modes.contains(&launch.permission) {
                                launch.permission = "ask";
                            }
                            for (mode, label, about) in chat::PERMISSIONS {
                                if !modes.contains(&mode) {
                                    continue;
                                }
                                ui.selectable_value(&mut launch.permission, mode, label)
                                    .on_hover_text(about);
                            }
                        }
                    });
                    prompt_field(ui, launch);
                    true
                });
                if !ready {
                    return;
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if provider.is_some() {
                        let surfaces = [(false, "Open as terminal"), (true, "Open as chat")];
                        if let Some(chat) = controls::segmented(ui, launch.chat, &surfaces) {
                            launch.chat = chat;
                        }
                    }
                    let label = if launch.chat {
                        "Launch chat"
                    } else {
                        "Launch terminal"
                    };
                    controls::row_for(ui, controls::button_width(ui, label));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if controls::primary_button(ui, !launch.stale_checkout, label).clicked() {
                            go = Some(Go::Agent(id));
                        }
                    });
                });
            });
        if modal.should_close() && go.is_none() {
            self.agent_launch = None;
        }
        let Some(go) = go else { return };
        let Some(mut launch) = self.agent_launch.take() else {
            return;
        };
        if launch.stale_checkout
            || launch
                .pull_request
                .as_ref()
                .is_some_and(|target| !target.current(self))
        {
            launch.stale_checkout = true;
            self.agent_launch = Some(launch);
            return;
        }
        let workspace = launch.workspace.clone();
        let second = launch
            .second
            .unwrap_or_else(|| self.active_group(&workspace));
        match go {
            Go::Blank => self.new_terminal_in_group(ctx, workspace, second),
            Go::Agent(id) if launch.chat => {
                let Some(provider) = chat::provider_of(id) else {
                    self.error = Some(format!("No chat for {id}"));
                    return;
                };
                let codex = provider == ruca_sessions::chat::Provider::Codex;
                let choice = if codex {
                    match launch.model_picker.accept_codex(&self.sessions) {
                        Ok(choice) => choice,
                        Err(error) => {
                            self.error = Some(error.to_string());
                            self.agent_launch = Some(launch);
                            return;
                        }
                    }
                } else {
                    (provider == ruca_sessions::chat::Provider::Claude)
                        .then(|| launch.model_picker.claude_choice())
                };
                if let Some(flow) = &mut launch.handoff {
                    flow.keep();
                }
                // Review notes are the user's, and count as sent from now on.
                let own = launch.prompt != launch.began || launch.review_notes.is_some();
                let draft = self.open_chat_draft_in_group(workspace.clone(), second);
                draft.start_with(
                    provider,
                    if codex {
                        None
                    } else {
                        launch.model_picker.model
                    },
                    Some(launch.permission.to_owned()),
                    launch.prompt.trim().to_owned(),
                );
                if !own {
                    draft.generated(launch.prompt.trim());
                }
                if let Some(choice) = choice {
                    draft.apply_codex_choice(choice);
                }
                if let Some(batch) = launch.review_notes {
                    self.review
                        .delivered(&workspace, batch.included(&launch.prompt));
                }
                // An emptied prompt tells nobody of them.
                if let Some(taken) = launch.pull_request.and_then(|target| target.taken)
                    && !launch.prompt.trim().is_empty()
                {
                    taken.done();
                }
            }
            Go::Agent(id) => {
                let Some(agent) = self.agents.iter().find(|a| a.id == id) else {
                    return;
                };
                // The settings as they are, with the model and the mode chosen here added.
                let mut settings = self.settings.clone();
                let mut words: Vec<String> = match settings.agent_arguments.get(id) {
                    Some(own) => vec![own.clone()],
                    None => vec![permission_arguments(id, launch.permission).to_owned()],
                };
                if let Some(model) = &launch.model_picker.model {
                    words.push(format!("--model {model}"));
                }
                settings
                    .agent_arguments
                    .insert(id.to_owned(), words.join(" "));
                let prompt = launch.prompt.trim();
                match crate::agent_argv(agent, &settings, (!prompt.is_empty()).then_some(prompt)) {
                    Ok(argv) => {
                        if let Some(flow) = &mut launch.handoff {
                            flow.keep();
                        }
                        let next = self.session_starts.len();
                        self.start_terminal_in_group(
                            ctx,
                            workspace.clone(),
                            argv,
                            None,
                            second,
                            None,
                        );
                        if let Some(start) = self
                            .session_starts
                            .get_mut(next)
                            .filter(|s| s.workspace == workspace)
                        {
                            start.review_notes =
                                launch.review_notes.map(|batch| batch.included(prompt));
                            start.taken = launch
                                .pull_request
                                .and_then(|target| target.taken)
                                .filter(|_| !prompt.is_empty());
                        }
                    }
                    Err(e) => {
                        // The prompt stays to be changed or copied.
                        self.error = Some(e.to_string());
                        self.agent_launch = Some(launch);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use egui_kittest::kittest::Queryable;
    #[cfg(unix)]
    type Window = egui_kittest::Harness<'static, Desktop>;

    #[test]
    fn a_permission_mode_is_each_agent_s_own_arguments() {
        assert_eq!(
            permission_arguments("claude", "full-access"),
            "--dangerously-skip-permissions"
        );
        assert_eq!(
            permission_arguments("claude", "accept-edits"),
            "--permission-mode acceptEdits"
        );
        assert_eq!(permission_arguments("gemini", "full-access"), "--yolo");
        assert_eq!(permission_arguments("claude", "ask"), "");
        assert_eq!(permission_arguments("aider", "accept-edits"), "");
    }
    /// The dialog over an agent that takes no prompt on its command line: a launch with one is
    /// refused before anything starts.
    #[cfg(unix)]
    fn dialog(root: &std::path::Path) -> std::io::Result<Window> {
        let mut h = crate::tests::window(root)?;
        let bin = root.join("bin");
        std::fs::create_dir(&bin)?;
        std::os::unix::fs::symlink("/usr/bin/false", bin.join("aider"))?;
        h.state_mut().agents = ruca_terminal::agents::installed_on(bin.as_os_str());
        let workspace = h.state().workspace.clone().unwrap();
        h.state_mut()
            .review_quick_prompt(workspace, false, "Look at this".into());
        h.run_steps(3);
        Ok(h)
    }

    #[cfg(unix)]
    #[test]
    fn enter_in_the_prompt_writes_a_line_and_a_refused_launch_keeps_the_prompt()
    -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = dialog(root.path())?;
        let prompt = h.state().agent_launch.as_ref().unwrap().prompt_id;
        h.ctx.memory_mut(|m| m.request_focus(prompt));
        h.run_steps(2);
        let asked = crate::unsent::tests::asked;
        assert!(asked(&h).is_empty(), "as Ruca filled it in");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(asked(&h), ["Prompt of a new agent"]);
        assert_eq!(h.state().error, None);
        let written = h.state().agent_launch_prompt().unwrap().to_owned();
        assert!(written.contains('\n'), "{written:?}");

        // Enter in the search takes the first agent, which refuses the prompt: it stays.
        h.get_by_role(egui::accesskit::Role::TextInput).focus();
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(h.state().error.as_ref().unwrap().contains("aider"));
        assert_eq!(h.state().agent_launch_prompt(), Some(written.as_str()));
        assert!(h.state().session_starts.is_empty());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_that_goes_away_while_it_is_set_up_leaves_the_list() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = dialog(root.path())?;
        let launch = h.state_mut().agent_launch.as_mut().unwrap();
        launch.chosen = Some("aider");
        launch.model_picker.model = Some("its own".into());
        h.run_steps(2);
        h.get_by_label("Configure aider");
        h.state_mut().agents.clear();
        h.run_steps(2);
        h.get_by_label("Blank Terminal");
        // The next agent does not start with the model of the one that is gone.
        let launch = h.state().agent_launch.as_ref().unwrap();
        assert_eq!(launch.model_picker.model, None);
        assert_eq!(h.state().agent_launch_prompt(), Some("Look at this"));
        Ok(())
    }
}
