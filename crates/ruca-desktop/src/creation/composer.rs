//! A first prompt remains a draft until Queue is chosen. Before checkout
//! there is no chat directory, so this buffer belongs only to this request.
use crate::{Desktop, chat, controls, egui, theme};
use ruca_sessions::chat::Provider;

pub(crate) struct Composer {
    pub provider: Provider,
    pub permission: &'static str,
    pub text: String,
    pub queued: Vec<String>,
    warning: Option<String>,
}

impl Composer {
    pub(crate) fn new(provider: Provider, full: bool, prompt: String) -> Self {
        let (text, removed) = chat::hidden::strip(&prompt, None, None);
        Self {
            provider,
            permission: if full { "full-access" } else { "ask" },
            text,
            queued: vec![],
            warning: removed.map(|r| r.notice()),
        }
    }

    pub(super) fn restore(&self) -> String {
        self.queued
            .iter()
            .chain(std::iter::once(&self.text))
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub(super) fn keep_draft(&mut self) {
        self.text = self.restore();
        self.queued.clear();
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(format!("{:?} · Chat", self.provider)).strong());
            ui.weak(if self.permission == "ask" {
                "Ask for approval"
            } else {
                "Full access"
            });
            if !self.queued.is_empty() {
                ui.label(format!("{} queued", self.queued.len()));
            }
        });
        let mut remove = None;
        if !self.queued.is_empty() {
            egui::ScrollArea::vertical()
                .id_salt("workspace-waiting-messages")
                .max_height(92.)
                .show(ui, |ui| {
                    for (index, prompt) in self.queued.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                [(ui.available_width() - 86.).max(50.), 20.],
                                egui::Label::new(prompt.as_str()).truncate(),
                            )
                            .on_hover_text(prompt);
                            if ui.small_button("Remove").clicked() {
                                remove = Some(index);
                            }
                        });
                    }
                });
        }
        if let Some(index) = remove {
            self.queued.remove(index);
        }
        let field = egui::ScrollArea::vertical()
            .id_salt("creation-draft")
            .max_height(110.)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.text)
                        .id_salt("workspace-creation-message")
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .hint_text("Message the agent when the workspace is ready…"),
                )
            })
            .inner;
        field.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "New workspace message")
        });
        if field.changed() {
            let (text, removed) = chat::hidden::strip(&self.text, None, None);
            self.text = text;
            self.warning = removed.map(|r| r.notice());
        }
        if let Some(warning) = &self.warning {
            ui.colored_label(p.status_warning, warning);
        }
        if self.text.len() > 128 * 1024 {
            ui.colored_label(p.status_warning, "Messages can be up to 128 KiB.");
        }
        ui.horizontal_wrapped(|ui| {
            let ready = !self.text.trim().is_empty()
                && self.text.len() <= 128 * 1024
                && self.queued.len() < 128;
            if controls::primary_button(ui, ready, "Queue message").clicked() {
                self.queued.push(std::mem::take(&mut self.text));
                self.warning = None;
                field.request_focus();
            }
            ui.weak("Queued messages run in order. Other text stays in the draft.");
        });
    }

    pub(super) fn open(self, app: &mut Desktop, ctx: &egui::Context, target: super::Target) {
        let sessions = app.sessions.clone();
        let draft = app.open_chat_draft_in_group(target.workspace.path.clone(), false);
        draft.start_with(
            self.provider,
            None,
            Some(self.permission.to_owned()),
            self.text,
        );
        if !self.queued.is_empty() {
            draft.accept_workspace_queue(ctx, sessions, target, self.queued);
        }
        ctx.request_repaint();
    }
}
