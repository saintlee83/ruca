//! Hand off a workspace's pre-checkout queue through the normal draft
//! promotion path. Keep the local copy until the whole queue is committed.
use super::*;

impl Chat {
    pub(crate) fn accept_workspace_queue(
        &mut self,
        ctx: &egui::Context,
        sessions: Store,
        target: crate::creation::Target,
        queued: Vec<String>,
    ) {
        let provider = self.provider;
        let permission = self.permission.clone().unwrap_or_else(|| "ask".to_owned());
        self.creation_queue = queued.clone();
        self.pending = Some(Pending {
            conversation: None,
            typed: false,
            reply: None,
            request: Job::start(ctx, move || {
                let workspace = target.delivery_path()?;
                sessions
                    .chats()?
                    .create_queued_workspace(&workspace, provider, &permission, queued)
            }),
        });
    }

    pub(super) fn settle_workspace_queue(&mut self, accepted: bool) {
        let mut queued = std::mem::take(&mut self.creation_queue);
        if !accepted && !queued.is_empty() {
            if !self.prompt.is_empty() {
                queued.push(std::mem::take(&mut self.prompt));
            }
            self.prompt = queued.join("\n\n");
            self.recovery.injected();
        }
    }
}
