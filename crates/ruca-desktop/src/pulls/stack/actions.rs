use super::*;
use crate::{github_refresh, toast};
use ruca_workspace::github::pull_details::stack::{Change, Plan};

#[derive(Default)]
pub(in crate::pulls) struct Actions {
    parent: String,
    looking: Option<Job<Plan>>,
    asking: Option<Plan>,
    error: Option<String>,
    pub(in crate::pulls) confirmed: Option<Plan>,
}

impl Actions {
    pub(in crate::pulls) fn pending(&self) -> bool {
        self.looking.is_some() || self.asking.is_some() || self.confirmed.is_some()
    }

    pub(super) fn show(&mut self, ui: &mut Ui, path: &Path, header: &Header) {
        if header.item["state"] != "open" || header.access.is_none() {
            *self = Self::default();
            return;
        }
        if self
            .asking
            .as_ref()
            .is_some_and(|plan| plan.revision() != &header.revision || plan.workspace() != path)
        {
            self.asking = None;
            self.error = Some("The pull request changed. Review it again.".to_owned());
        }
        if let Some(result) = self.looking.as_ref().and_then(Job::poll) {
            self.looking = None;
            match result {
                Ok(plan) if plan.revision() == &header.revision && plan.workspace() == path => {
                    self.asking = Some(plan)
                }
                Ok(_) => self.error = Some("The pull request changed. Review it again.".to_owned()),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        let mut action = None;
        let free = !self.pending();
        ui.horizontal_wrapped(|ui| {
            let enabled = free && header.access.as_ref().is_some_and(|a| a.signed_in());
            if header.stacked() {
                if controls::ghost_button(
                    ui,
                    enabled && header.reviewed().is_some(),
                    "Merge through this PR…",
                )
                .clicked()
                {
                    action = Some(Change::MergeThrough);
                }
                if controls::ghost_button(ui, enabled, "Rebase local stack…").clicked() {
                    action = Some(Change::RebaseLocal);
                }
            } else {
                ui.label("Add to stack above");
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.parent)
                        .hint_text("PR number")
                        .desired_width(90.)
                        .char_limit(10),
                );
                controls::name(&field, "Parent pull request number");
                let parent = self
                    .parent
                    .trim()
                    .trim_start_matches('#')
                    .parse::<u64>()
                    .ok()
                    .filter(|n| *n > 0 && *n != header.revision.number);
                if controls::ghost_button(ui, enabled && parent.is_some(), "Review stack…")
                    .clicked()
                {
                    action = parent.map(Change::AttachAbove);
                }
            }
            if self.looking.is_some() {
                ui.spinner();
                ui.label("Checking branches…");
            }
        });
        if let Some(action) = action
            && let Some(account) = header.access.clone()
        {
            let (path, revision) = (path.to_owned(), header.revision.clone());
            self.error = None;
            self.looking = Some(Job::start(ui.ctx(), move || {
                Plan::prepare(&path, revision, account, action)
            }));
        }
        if let Some(text) = &self.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, text);
        }
        let Some(plan) = &self.asking else { return };
        let (title, details, button) = match plan.change() {
            Change::MergeThrough => (
                "Merge these pull requests?",
                "GitHub will merge all of these together or add them to the repository’s merge queue. Branch rules still apply.",
                "Merge stack",
            ),
            Change::AttachAbove(_) => (
                "Stack these pull requests?",
                "Their branches stay as they are. The upper pull request will depend on the one below it.",
                "Add to stack",
            ),
            Change::RebaseLocal => (
                "Rebase these local branches?",
                "Runs gh stack rebase in this workspace. Git may fetch the branch, rewrite local commits and run hooks. Nothing is pushed.",
                "Rebase local stack",
            ),
        };
        let mut send = false;
        let mut cancel = false;
        let modal = egui::Modal::new("review-stack-change".into())
            .frame(controls::dialog_frame(ui.ctx()))
            .show(ui.ctx(), |ui| {
                controls::dialog_width(ui, 480.);
                ui.heading(title);
                ui.label(&plan.revision().repo);
                ui.label(details);
                controls::dialog_body(ui, 190., |ui| {
                    if plan.change() == Change::RebaseLocal {
                        ui.monospace(plan.workspace().display().to_string());
                    }
                    for layer in plan.layers().iter().rev() {
                        ui.separator();
                        ui.strong(crate::chat::hidden::reveal(&format!(
                            "#{} {}",
                            layer.number, layer.title
                        )));
                        ui.monospace(crate::chat::hidden::reveal(&format!(
                            "{} → {}",
                            layer.head, layer.base
                        )));
                        ui.monospace(&layer.commit);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    cancel = controls::ghost_button(ui, true, "Cancel").clicked();
                    send = controls::primary_button(ui, true, button).clicked();
                });
            });
        if cancel || modal.should_close() {
            self.asking = None;
        } else if send {
            self.confirmed = self.asking.take();
        }
    }
}

impl super::super::Pulls {
    pub(in crate::pulls) fn submit_stack(&mut self, ctx: &egui::Context, plan: Plan) {
        if plan.workspace() != self.path {
            return;
        }
        let ctx = ctx.clone();
        self.error = None;
        self.read = None;
        self.quiet = false;
        self.pending = Some(Job::start(&ctx.clone(), move || {
            let workspace = plan.workspace().to_owned();
            let result = plan.confirm();
            match &result {
                Ok(line) => toast::info(&ctx, line.clone()),
                Err(_) => toast::warning(
                    &ctx,
                    "Stack change not confirmed. Review the current state before retrying.",
                ),
            }
            github_refresh::merged(&ctx, &workspace, None);
            Ok(super::super::Reply::Merge(result.map(drop)))
        }));
    }
}
