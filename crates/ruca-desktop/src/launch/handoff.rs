//! Choose the source range before creating a snapshot. Keep the regular launch
//! configuration and editable prompt as the last step before a handoff.
use super::{AgentLaunch, Desktop, PathBuf, RichText, chat, controls, egui};
use crate::job::Job;
use ruca_sessions::{
    Uuid,
    chat::vault::{Handoff, HandoffScope},
};

/// The job owns a newly generated private snapshot until its prompt is
/// handed to a composer or a terminal. Cancelled requests clean up too.
struct Preview {
    snapshot: Handoff,
    file: Option<same_file::Handle>,
}

impl Preview {
    fn new(snapshot: Handoff) -> Self {
        let file = same_file::Handle::from_path(&snapshot.snapshot).ok();
        Self { snapshot, file }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        if let Some(file) = self.file.take()
            && same_file::Handle::from_path(&self.snapshot.snapshot).is_ok_and(|now| now == file)
        {
            drop(file);
            let _ = std::fs::remove_file(&self.snapshot.snapshot);
        }
    }
}

pub(super) struct Flow {
    chat: Uuid,
    source: String,
    name: String,
    destination: Option<&'static str>,
    full: bool,
    turns: u16,
    pending: Option<Job<Preview>>,
    preview: Option<Preview>,
    error: Option<String>,
}

impl Flow {
    fn accepts(&self, id: &str) -> bool {
        self.source != id
            && !(chat::provider_of(id).is_some()
                && chat::provider_of(id) == chat::provider_of(&self.source))
    }

    pub(super) fn keep(&mut self) {
        if let Some(preview) = &mut self.preview {
            preview.file = None;
        }
    }

    pub(super) fn summary(&self) -> String {
        let Some(preview) = &self.preview else {
            return String::new();
        };
        let snapshot = &preview.snapshot;
        let omitted = snapshot.omitted_older_turns + snapshot.omitted_unfinished_turns;
        let count = snapshot.included_turns;
        let noun = if count == 1 { "turn" } else { "turns" };
        format!("{count} {noun} included · {omitted} omitted")
    }
}

/// Keep the destination visible at both steps, even when the parent path
/// alone is longer than the dialog. The full path is available on hover.
pub(super) fn destination(ui: &mut egui::Ui, workspace: &std::path::Path) {
    let name = workspace.file_name().unwrap_or(workspace.as_os_str());
    let label = format!("Destination · {}", name.to_string_lossy());
    let full = workspace.display().to_string();
    let response = ui.add(egui::Label::new(RichText::new(label).weak()).truncate());
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_description(full.as_str()));
    response.on_hover_text(full);
}

impl Desktop {
    pub(crate) fn open_handoff(
        &mut self,
        workspace: PathBuf,
        chat: Uuid,
        source: String,
        name: String,
    ) {
        let mut launch = AgentLaunch::new(workspace);
        launch.second = Some(self.active_group(&launch.workspace));
        launch.permission = "ask";
        launch.handoff = Some(Box::new(Flow {
            chat,
            source,
            name,
            destination: None,
            full: false,
            turns: 8,
            pending: None,
            preview: None,
            error: None,
        }));
        self.agent_launch = Some(launch);
    }

    /// Return true when this frame is being handled by the range picker.
    pub(super) fn choose_handoff(&mut self, ctx: &egui::Context) -> bool {
        let Some(launch) = self.agent_launch.as_mut() else {
            return false;
        };
        let Some(flow) = launch.handoff.as_mut() else {
            return false;
        };
        if self.workspace.as_ref() != Some(&launch.workspace) {
            self.agent_launch = None;
            return true;
        }

        let available: Vec<_> = self
            .agents
            .iter()
            .filter(|agent| agent.accepts_prompt_argument && flow.accepts(agent.id))
            .map(|agent| agent.id)
            .collect();
        if launch.chosen.is_some_and(|id| available.contains(&id)) && flow.preview.is_some() {
            return false;
        }
        // Back from prompt review has abandoned that copy. Opening another
        // review must use the scope and messages selected at that point.
        flow.preview = None;
        launch.chosen = None;
        if flow.destination.is_some_and(|id| !available.contains(&id)) {
            flow.pending = None;
            flow.destination = None;
            flow.error = Some("The chosen agent is no longer available.".into());
        }
        if flow.destination.is_none() {
            let default = self.agent_preferences.default_tui_agent.as_deref();
            flow.destination = available
                .iter()
                .copied()
                .find(|id| Some(*id) == default)
                .or_else(|| available.first().copied());
        }
        let busy = flow.pending.is_some();
        let mut prepare = false;
        let mut cancel = false;
        let modal = egui::Modal::new("agent-handoff".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 426.);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading("Hand off to another agent");
                controls::dialog_body(ui, 120., |ui| {
                    let source = format!("From {} · {}", flow.source, flow.name);
                    ui.add(egui::Label::new(RichText::new(&source).weak()).truncate())
                        .on_hover_text(&source);
                    ui.label("The original session stays unchanged.");
                    destination(ui, &launch.workspace);
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.horizontal(|ui| {
                            let label = ui.label("Agent");
                            let combo = egui::ComboBox::from_id_salt("handoff-agent")
                                .selected_text(flow.destination.unwrap_or("Unavailable"))
                                .width(185.)
                                .show_ui(ui, |ui| {
                                    for &id in &available {
                                        ui.selectable_value(&mut flow.destination, Some(id), id);
                                    }
                                }).response;
                            controls::label_combo(&combo, label.id);
                        });
                        if available.is_empty() {
                            ui.label(RichText::new("No other enabled agent can receive a prompt.").weak());
                        }
                        ui.horizontal(|ui| {
                            ui.label("Context");
                            let choices = [(false,"Latest status"),(true,"Full transcript")];
                            if let Some(full) = controls::segmented(ui, flow.full, &choices) {
                                flow.full = full;
                                flow.error = None;
                            }
                        });
                        if flow.full {
                            ui.label("Includes unfinished turns and complete messages. Large transcripts can take longer and use more credits.");
                        } else {
                            ui.horizontal(|ui| {
                                let label=ui.label("Recent turns");
                                let input=ui.add(egui::DragValue::new(&mut flow.turns).range(1..=32));
                                if input.changed() { flow.error = None; }
                                input.labelled_by(label.id);
                            });
                            ui.label("Up to 32 completed turns, with the first 2,048 characters of each message.");
                        }
                    });
                });
                if let Some(error) = &flow.error {
                    controls::dialog_error(ui, error);
                }
                ui.horizontal(|ui| {
                    if controls::ghost_button(ui,true,"Cancel").clicked() { cancel = true; }
                    if busy {
                        crate::motion::spinner(ui);
                        ui.label("Preparing saved chat context…");
                    } else if controls::primary_button(ui,flow.destination.is_some(),"Review prompt").clicked() {
                        prepare = true;
                    }
                });
            });
        if cancel || modal.should_close() {
            self.agent_launch = None;
            return true;
        }
        if prepare {
            let source = flow.chat;
            let scope = if flow.full {
                HandoffScope::Full
            } else {
                HandoffScope::Recent(flow.turns)
            };
            let sessions = self.sessions.clone();
            flow.error = None;
            flow.pending = Some(Job::start(ctx, move || {
                sessions
                    .chats()?
                    .handoff_snapshot(source, scope)
                    .map(Preview::new)
            }));
        }
        if let Some(result) = flow.pending.as_ref().and_then(Job::poll) {
            flow.pending = None;
            match result {
                Ok(preview) => {
                    // The dialog is for the open workspace.
                    let project = self.project.as_ref().map(|p| &*p.path);
                    let template = self.settings.recipe(project, "handoff");
                    launch.prompt = crate::recipes::render(template, &preview.snapshot.prompt);
                    launch.began.clone_from(&launch.prompt);
                    let agent = flow.destination;
                    launch.chosen = agent;
                    launch.model_picker = Default::default();
                    flow.preview = Some(preview);
                    let chat = agent.is_some_and(|id| self.surface_is_chat(id));
                    if let Some(launch) = self.agent_launch.as_mut() {
                        launch.chat = chat;
                    }
                }
                Err(error) => flow.error = Some(error.to_string()),
            }
            ctx.request_repaint();
        }
        true
    }
}

#[cfg(test)]
mod tests;
