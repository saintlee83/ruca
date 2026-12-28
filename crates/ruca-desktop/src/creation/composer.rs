//! A first prompt remains a draft until Queue is chosen. Before checkout
//! there is no chat directory, so this buffer belongs only to this request.
use crate::{Desktop, chat, controls, egui, theme, toast};
use ruca_sessions::chat::Provider;
use std::path::{Path, PathBuf};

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

    pub(crate) fn written(&self) -> bool {
        !self.restore().trim().is_empty()
    }

    pub(super) fn keep_draft(&mut self) {
        self.text = self.restore();
        self.queued.clear();
    }

    /// Files dropped here are named by their place in `root`; the open workspace's Explorer
    /// rows can be too. `waiting` is the message of a workspace whose setup is running.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        open: Option<&Path>,
        waiting: bool,
    ) {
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
        if let Some(open) = open {
            crate::workbench::file_drop::new_workspace(ui, field.rect, open, waiting);
        }
        // The system may report no pointer during a drag from another app. The message takes such
        // a drop unless a dialog is open, and any drop on the panel around it.
        let unplaced =
            ui.ctx().pointer_latest_pos().is_none() && ui.memory(|m| m.top_modal_layer().is_none());
        if unplaced || ui.rect_contains_pointer(ui.max_rect().union(field.interact_rect)) {
            let dropped = ui.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
            let paths: Vec<PathBuf> = dropped.into_iter().filter_map(|f| f.path).collect();
            if let Err(error) = super::file_drop::append(&mut self.text, root, paths) {
                toast::info(ui.ctx(), format!("Could not add the files. {error}"));
            }
        }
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
