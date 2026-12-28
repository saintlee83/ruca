//! One in-memory draft per workspace and selected GitHub issue source. Scope verification and metadata
//! reads are independent of submission. Only Create issue can start a write.

use crate::{controls, job::Job, theme, toast};
use eframe::egui::{self, RichText, Ui};
use egui_commonmark::CommonMarkCache;
use ruca_workspace::github::{
    MAX_REVIEW_BODY,
    issues::{
        Remote,
        create::{ASSIGNEE_LIMIT, Destination, Draft, Options, Receipt, Submission},
    },
};
use std::{collections::BTreeSet, io, path::Path};

#[derive(Default)]
pub(super) struct Dialog {
    remote: Remote,
    // A new issue in the same workspace must start with a fresh undo stack.
    editor_id: Option<ruca_sessions::Uuid>,
    visible: bool,
    focus_title: bool,
    preview: bool,
    discarding: bool,
    draft: Draft,
    destination: Option<Destination>,
    checking: Option<Job<Destination>>,
    check_error: Option<String>,
    changed: bool,
    labels: Picker,
    assignees: Picker,
    pending: Option<Job<Submission>>,
    error: Option<String>,
    /// A lost or ambiguous response may mean the issue was created.
    /// Keep this guard across Cancel, rechecking access and changing the draft.
    uncertain: Option<String>,
    checked_for_duplicates: bool,
    receipt: Option<Receipt>,
}

#[derive(Default)]
struct Picker {
    query: String,
    pending: Option<Job<Vec<String>>>,
    choices: Option<io::Result<Vec<String>>>,
}

impl Picker {
    fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        dest: &Destination,
        kind: Options,
        selected: &mut BTreeSet<String>,
    ) {
        let (name, limit) = match kind {
            Options::Labels => ("Labels", usize::MAX),
            Options::Assignees => ("Assignees", ASSIGNEE_LIMIT),
        };
        if let Some(choices) = self.pending.as_ref().and_then(Job::poll) {
            self.choices = Some(choices);
            self.pending = None;
        }
        egui::CollapsingHeader::new(format!("{name} ({})", selected.len()))
            .id_salt(name)
            .show(ui, |ui| match &self.choices {
                None => {
                    if self.pending.is_none() {
                        let (path, dest) = (path.to_owned(), dest.clone());
                        self.pending =
                            Some(Job::start(ui.ctx(), move || dest.options(&path, kind)));
                    }
                    crate::motion::spinner(ui);
                }
                Some(Err(error)) => {
                    ui.colored_label(theme::palette(ui.ctx()).destructive, error.to_string());
                    if controls::ghost_button(ui, true, &format!("Retry {name}")).clicked() {
                        self.choices = None;
                        ui.ctx().request_repaint();
                    }
                }
                Some(Ok(choices)) => {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .id_salt(name)
                            .hint_text(format!("Find {}", name.to_lowercase())),
                    );
                    let wanted = self.query.trim().to_lowercase();
                    let shown = choices.iter().filter(|value| {
                        wanted.is_empty() || value.to_lowercase().contains(&wanted)
                    });
                    let mut count = 0;
                    egui::ScrollArea::vertical()
                        .id_salt(("choices", name))
                        .max_height(112.0)
                        .show(ui, |ui| {
                            for value in shown {
                                count += 1;
                                let mut on = selected.contains(value);
                                if ui
                                    .add_enabled(
                                        on || selected.len() < limit,
                                        egui::Checkbox::new(&mut on, value),
                                    )
                                    .changed()
                                {
                                    if on {
                                        selected.insert(value.clone());
                                    } else {
                                        selected.remove(value);
                                    }
                                }
                            }
                        });
                    if count == 0 {
                        ui.weak("No matches.");
                    }
                }
            });
        if !selected.is_empty() {
            ui.horizontal_wrapped(|ui| {
                selected.retain(|value| !ui.small_button(format!("{value} ×")).clicked());
            });
        }
    }
}

impl Dialog {
    pub(super) fn park(mut self) -> Option<Self> {
        if !self.has_draft() && self.pending.is_none() {
            return None;
        }
        // Keep the verified destination for comparison on resume, and keep
        // an in-flight submission until it reports. Never replay a write.
        self.visible = self.pending.is_some();
        self.discarding = false;
        self.checking = None;
        self.check_error = None;
        self.labels = Picker::default();
        self.assignees = Picker::default();
        self.receipt = None;
        Some(self)
    }

    pub(super) fn for_remote(remote: Remote) -> Self {
        Self {
            remote,
            ..Self::default()
        }
    }

    pub(super) fn idle(&self) -> bool {
        !self.visible && self.pending.is_none() && self.checking.is_none()
    }

    pub(super) fn unsent(&self, places: &mut Vec<String>) {
        if self.has_draft() {
            places.push(crate::unsent::titled("New issue", &self.draft.title));
        }
    }

    fn has_draft(&self) -> bool {
        !self.draft.title.is_empty()
            || !self.draft.body.is_empty()
            || !self.draft.labels.is_empty()
            || !self.draft.assignees.is_empty()
            || self.uncertain.is_some()
    }

    fn verify(&mut self, ctx: &egui::Context, path: &Path) {
        if self.pending.is_some() || self.checking.is_some() {
            return;
        }
        let path = path.to_owned();
        self.check_error = None;
        let remote = self.remote;
        self.checking = Some(Job::start(ctx, move || {
            Destination::read_from(&path, remote)
        }));
    }

    fn poll_destination(&mut self) {
        if let Some(result) = self.checking.as_ref().and_then(Job::poll) {
            self.checking = None;
            match result {
                Ok(dest) => self.accept_destination(dest),
                Err(error) => self.check_error = Some(error.to_string()),
            }
        }
    }

    fn accept_destination(&mut self, next: Destination) {
        if self.destination.as_ref().is_some_and(|old| *old != next) {
            self.editor_id = None;
            self.changed = self.has_draft();
            self.draft.labels.clear();
            self.draft.assignees.clear();
            self.labels = Picker::default();
            self.assignees = Picker::default();
        }
        self.destination = Some(next);
        self.check_error = None;
    }

    fn ready(&self) -> bool {
        let title = self.draft.title.trim();
        self.visible
            && !self.discarding
            && self.pending.is_none()
            && self.checking.is_none()
            && self.destination.is_some()
            && self.check_error.is_none()
            && !self.changed
            && (self.uncertain.is_none() || self.checked_for_duplicates)
            && !title.is_empty()
            && title.len() <= 1024
            && !title.chars().any(char::is_control)
            && self.draft.body.len() <= MAX_REVIEW_BODY
            && !self.draft.body.contains('\0')
    }

    fn submit(&mut self, ctx: &egui::Context, path: &Path) {
        if !self.ready() {
            return;
        }
        let Some(dest) = self.destination.clone() else {
            return;
        };
        let path = path.to_owned();
        let draft = self.draft.clone();
        self.error = None;
        self.checked_for_duplicates = false;
        self.pending = Some(Job::start(ctx, move || Ok(dest.submit(&path, &draft))));
    }

    fn finish(&mut self, ctx: &egui::Context, result: Submission) -> bool {
        self.pending = None;
        match result {
            Submission::Created(receipt) => {
                toast::info(ctx, format!("Created GitHub issue #{}", receipt.number));
                *self = Self {
                    remote: self.remote,
                    receipt: Some(receipt),
                    ..Self::default()
                };
                true
            }
            Submission::Blocked(message) => {
                self.check_error = Some(message);
                false
            }
            Submission::Unconfirmed(message) => {
                self.error = Some(message);
                self.uncertain = self
                    .destination
                    .as_ref()
                    .map(|d| format!("https://github.com/{}/issues", d.repository()));
                self.checked_for_duplicates = false;
                false
            }
        }
    }

    pub fn actions(&mut self, ui: &mut Ui, path: &Path) -> Option<String> {
        let mut open = None;
        let caption = if self.has_draft() {
            "Resume issue draft"
        } else {
            "New issue"
        };
        if controls::ghost_button(ui, true, caption).clicked() {
            self.visible = true;
            self.focus_title = true;
            self.verify(ui.ctx(), path);
        }
        if let Some(receipt) = &self.receipt {
            if ui
                .link(format!("Created #{}", receipt.number))
                .on_hover_text(&receipt.url)
                .clicked()
            {
                open = Some(receipt.url.clone());
            }
            if !receipt.omitted.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "GitHub omitted some {}.",
                        receipt.omitted.join(" and ")
                    ))
                    .color(theme::palette(ui.ctx()).status_warning),
                );
            }
        }
        open
    }

    /// Returns true on confirmed creation so the current list can refresh.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        markdown: &mut CommonMarkCache,
    ) -> bool {
        if !self.visible {
            return false;
        }
        self.poll_destination();
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            let result = result.unwrap_or_else(|error| Submission::Unconfirmed(error.to_string()));
            if self.finish(ctx, result) {
                return true;
            }
        }
        let busy = self.pending.is_some();
        let mut cancel = false;
        let mut discard = false;
        let mut submit = false;
        let screen = ctx.screen_rect();
        self.editor_id
            .get_or_insert_with(ruca_sessions::Uuid::new_v4);
        let modal = egui::Modal::new(egui::Id::new(("new-github-issue", path, self.remote)))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((screen.width() - 80.0).clamp(280.0, 620.0));
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading("New GitHub issue");
                if self.discarding {
                    ui.label("Discard this local draft and its selected fields?");
                    ui.horizontal(|ui| {
                        if controls::ghost_button(ui, true, "Keep editing").clicked() {
                            self.discarding = false;
                        }
                        discard =
                            controls::destructive_button(ui, true, "Confirm discard").clicked();
                    });
                    return;
                }
                // The account lookup can finish between pointer down and up.
                // Keep the inputs, submission and Cancel in the same positions
                // while the destination label, error or retry control changes.
                let width = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 28.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        if self.checking.is_some() {
                            ui.add(crate::motion::Spinner::new().size(16.));
                            ui.weak("Checking GitHub account and repository…");
                        } else if let Some(error) = self.check_error.as_ref() {
                            let ink = theme::palette(ui.ctx()).destructive;
                            ui.add_sized(
                                [(width - 174.).max(72.), 22.],
                                egui::Label::new(RichText::new(error).color(ink)).truncate(),
                            )
                            .on_hover_text(error);
                            if controls::ghost_button(ui, true, "Recheck destination").clicked() {
                                self.verify(ui.ctx(), path);
                            }
                        } else if let Some(dest) = &self.destination {
                            let label =
                                format!("Filing in {} as @{}", dest.repository(), dest.login());
                            ui.add(egui::Label::new(&label).truncate())
                                .on_hover_text(label);
                        }
                    },
                );
                let height = (screen.height() - 215.).clamp(125., 500.);
                egui::ScrollArea::vertical()
                    .min_scrolled_height(height)
                    .max_height(height)
                    .auto_shrink([false, false])
                    .id_salt(("new-issue-form", path, self.remote))
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!busy, |ui| self.fields(ui, path, markdown));
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if busy {
                        crate::motion::spinner(ui);
                        ui.weak("Creating issue…");
                    } else if self.has_draft()
                        && controls::ghost_button(ui, true, "Discard draft").clicked()
                    {
                        self.discarding = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        submit =
                            controls::primary_button(ui, self.ready(), "Create issue").clicked();
                        cancel = controls::ghost_button(ui, !busy, "Cancel")
                            .on_hover_text("Keep this draft in the current workspace")
                            .clicked();
                    });
                });
            });
        if discard {
            *self = Self {
                remote: self.remote,
                receipt: self.receipt.take(),
                ..Self::default()
            };
        } else if submit {
            self.submit(ctx, path);
        } else if !busy && (cancel || modal.should_close()) {
            self.discarding = false;
            self.visible = false;
            self.checking = None;
        }
        false
    }

    fn fields(&mut self, ui: &mut Ui, path: &Path, markdown: &mut CommonMarkCache) {
        let p = theme::palette(ui.ctx());
        if self.changed {
            ui.colored_label(
                p.status_warning,
                "The repository or account changed. Labels and assignees have been cleared.",
            );
            if controls::ghost_button(ui, true, "Use this destination for my draft").clicked() {
                self.changed = false;
            }
        }
        if let Some(message) = &self.error {
            ui.colored_label(p.destructive, message);
        }
        if let Some(list) = &self.uncertain {
            ui.label("GitHub may have received this issue. Check for a duplicate before submitting again.");
            ui.hyperlink_to("Check issues on GitHub", list);
            ui.checkbox(
                &mut self.checked_for_duplicates,
                "I checked that the issue was not created",
            );
        }
        if let Some(preview) =
            controls::segmented(ui, self.preview, &[(false, "Write"), (true, "Preview")])
        {
            self.preview = preview;
        }
        if self.preview {
            ui.heading(if self.draft.title.trim().is_empty() {
                "Untitled issue"
            } else {
                self.draft.title.trim()
            });
            if self.draft.body.trim().is_empty() {
                ui.weak("No description.");
            } else {
                crate::markdown::text(ui, markdown, &self.draft.body);
            }
        } else {
            let label = ui.label("Title");
            let title = ui
                .add(
                    egui::TextEdit::singleline(&mut self.draft.title)
                        .id(egui::Id::new((
                            "issue-title",
                            path,
                            self.remote,
                            self.editor_id,
                        )))
                        .hint_text("What needs attention?")
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(label.id);
            if std::mem::take(&mut self.focus_title) {
                title.request_focus();
            }
            let label = ui.label("Description (optional, Markdown)");
            ui.add(
                egui::TextEdit::multiline(&mut self.draft.body)
                    .id(egui::Id::new((
                        "issue-body",
                        path,
                        self.remote,
                        self.editor_id,
                    )))
                    .desired_rows(7)
                    .hint_text("Add context or steps to reproduce")
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id);
        }
        if self.draft.title.trim().len() > 1024
            || self.draft.title.trim().chars().any(char::is_control)
        {
            ui.colored_label(
                p.destructive,
                "Use a single-line title of up to 1,024 bytes.",
            );
        }
        if self.draft.body.len() > MAX_REVIEW_BODY || self.draft.body.contains('\0') {
            ui.colored_label(
                p.destructive,
                "Use up to 64 KiB of Markdown without null characters.",
            );
        }
        if self.checking.is_none()
            && self.check_error.is_none()
            && !self.changed
            && let Some(dest) = &self.destination
        {
            ui.separator();
            if dest.can_assign() {
                self.labels
                    .show(ui, path, dest, Options::Labels, &mut self.draft.labels);
                self.assignees.show(
                    ui,
                    path,
                    dest,
                    Options::Assignees,
                    &mut self.draft.assignees,
                );
            } else {
                ui.weak("GitHub requires push access to set labels and assignees on a new issue.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;

    fn destination(login: &str, id: u64) -> Destination {
        Destination::from_responses(
            "owner/repo",
            &json!({"id":id,"login":login}),
            &json!({
                "id":7,"full_name":"owner/repo","has_issues":true,"permissions":{"push":true}
            }),
        )
        .unwrap()
    }

    fn dialog() -> Dialog {
        Dialog {
            visible: true,
            destination: Some(destination("ada", 3)),
            labels: Picker {
                choices: Some(Ok(vec!["bug".into(), "docs".into()])),
                ..Default::default()
            },
            assignees: Picker {
                choices: Some(Ok(vec!["sam".into(), "lin".into()])),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn window() -> Harness<'static, Dialog> {
        let mut markdown = CommonMarkCache::default();
        let mut h = Harness::builder()
            .with_size(egui::vec2(850.0, 870.0))
            .build_ui_state(
                move |ui, dialog: &mut Dialog| {
                    dialog.show(ui.ctx(), Path::new("offline"), &mut markdown);
                },
                dialog(),
            );
        h.run_steps(4);
        h
    }

    #[test]
    fn parking_a_new_issue_preserves_draft_fields_but_drops_lookup_state() {
        let mut state = dialog();
        state.draft.title = "My issue".into();
        state.draft.body = "Write offline".into();
        state.draft.labels.insert("bug".into());
        state.draft.assignees.insert("lin".into());
        state.uncertain = Some("https://github.com/owner/repo/issues".into());
        let mut resumed = state.park().unwrap();
        assert!(!resumed.visible && resumed.idle());
        assert!(resumed.uncertain.is_some());
        assert!(resumed.labels.choices.is_none() && resumed.assignees.choices.is_none());
        assert!(resumed.draft.labels.contains("bug") && resumed.draft.assignees.contains("lin"));
        resumed.accept_destination(destination("bob", 4));
        assert!(resumed.changed && !resumed.ready());
        assert!(resumed.draft.labels.is_empty() && resumed.draft.assignees.is_empty());
        assert_eq!(resumed.draft.body, "Write offline");
        assert!(dialog().park().is_none());
    }

    #[test]
    fn every_control_has_a_name() {
        assert_eq!(crate::focus::tests::nameless(&window()), [""; 0]);
    }

    #[test]
    fn title_and_description_preview_and_picker_changes_do_not_submit() {
        let mut h = window();
        h.get_by_label("New GitHub issue");
        h.get_by_label("Filing in owner/repo as @ada");
        assert!(!h.state().ready());
        h.get_by_role(egui::accesskit::Role::TextInput).click();
        h.run_steps(2);
        h.input_mut()
            .events
            .push(egui::Event::Text("File picker".into()));
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(h.state().ready());
        h.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        h.run_steps(2);
        h.input_mut()
            .events
            .push(egui::Event::Text("**Steps**".into()));
        h.run_steps(3);
        h.get_by_label("Labels (0)").click();
        h.run_steps(8);
        h.get_by_label("bug").click();
        h.run_steps(3);
        h.get_by_label("Assignees (0)").click();
        h.run_steps(8);
        h.get_by_label("sam").click();
        h.run_steps(3);
        h.get_by_label("Preview").click();
        h.run_steps(4);
        h.get_by_label("File picker");
        h.get_by_label("bug ×");
        h.get_by_label("sam ×");
        assert!(h.state().draft.assignees.contains("sam"));
        assert!(h.state().draft.labels.contains("bug"));
        assert_eq!(h.state().draft.body, "**Steps**");
        assert!(h.state().pending.is_none());
        h.get_by_label("Cancel").click();
        h.run_steps(2);
        assert!(!h.state().visible && h.state().has_draft());
    }

    #[test]
    fn unconfirmed_creation_retains_the_draft_and_prevents_automatic_or_duplicate_submission() {
        let mut h = window();
        let ctx = h.ctx.clone();
        let state = h.state_mut();
        state.draft.title = "Test issue".into();
        assert!(state.ready());
        state.pending = Some(Job::start(&ctx, || {
            Ok(Submission::Unconfirmed("Lost response".into()))
        }));
        assert!(!state.ready());
        for _ in 0..100 {
            h.run_steps(2);
            if h.state().pending.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // The modal recentres after the warning grows the form.
        h.run_steps(5);
        h.get_by_label("Lost response");
        assert!(!h.state().ready());
        assert_eq!(h.state().draft.title, "Test issue");
        h.get_by_label("I checked that the issue was not created")
            .click();
        h.run_steps(3);
        assert!(h.state().checked_for_duplicates);
        assert!(h.state().ready());
        assert!(h.state().pending.is_none());
        h.get_by_label("Discard draft").click();
        h.run_steps(3);
        assert!(!h.state().ready());
        h.get_by_label("Confirm discard").click();
        h.run_steps(2);
        assert!(!h.state().visible && !h.state().has_draft());
    }

    #[test]
    fn destination_changes_clear_scoped_options_and_require_confirmation() {
        let mut dialog = dialog();
        dialog.draft.title = "Test issue".into();
        dialog.draft.labels.insert("bug".into());
        dialog.draft.assignees.insert("sam".into());
        dialog.accept_destination(destination("lin", 4));
        assert!(dialog.changed && !dialog.ready());
        assert!(dialog.draft.labels.is_empty() && dialog.draft.assignees.is_empty());
        assert!(dialog.labels.choices.is_none() && dialog.assignees.choices.is_none());
        assert_eq!(dialog.draft.title, "Test issue");
        dialog.changed = false;
        assert!(dialog.ready());
        dialog.draft.body = "x".repeat(MAX_REVIEW_BODY + 1);
        assert!(!dialog.ready());
        dialog.draft.body.clear();
        dialog.destination = None;
        assert!(!dialog.ready());
    }

    #[test]
    fn only_a_confirmed_issue_clears_the_draft_and_returns_a_link() {
        let mut dialog = dialog();
        let ctx = egui::Context::default();
        dialog.draft.title = "Test issue".into();
        assert!(!dialog.finish(&ctx, Submission::Blocked("Changed origin".to_owned())));
        assert!(dialog.has_draft() && !dialog.ready());
        let receipt = Receipt {
            number: 11,
            url: "https://github.com/owner/repo/issues/11".into(),
            omitted: vec!["labels"],
        };
        assert!(dialog.finish(&ctx, Submission::Created(receipt)));
        assert!(!dialog.visible && !dialog.has_draft());
        assert_eq!(dialog.receipt.unwrap().number, 11);
    }
    #[test]
    fn a_late_account_error_between_press_and_release_keeps_cancel_and_the_draft_stable() {
        use std::{
            sync::mpsc,
            time::{Duration, Instant},
        };
        let mut h = window();
        let (tx, rx) = mpsc::channel();
        let job = Job::start(&h.ctx, move || {
            let _ = rx.recv_timeout(Duration::from_secs(5));
            Err(io::Error::other("Account is unavailable. ".repeat(16)))
        });
        h.state_mut().draft.body = "hold this draft".into();
        h.state_mut().checking = Some(job);
        h.run_steps(3);
        let cancel = h.get_by_label("Cancel").rect();
        let body = h
            .get_by_role(egui::accesskit::Role::MultilineTextInput)
            .rect();
        let point = cancel.center();
        let button = |pressed| egui::Event::PointerButton {
            pos: point,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        h.input_mut()
            .events
            .extend([egui::Event::PointerMoved(point), button(true)]);
        h.run_steps(1);
        tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        // The harness advances 250 ms per frame. Let the real worker
        // finish without turning a single pointer click into a long press.
        while h.state().checking.is_some() {
            h.state_mut().poll_destination();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        h.run_steps(1);
        assert_eq!(h.get_by_label("Cancel").rect(), cancel);
        assert_eq!(
            h.get_by_role(egui::accesskit::Role::MultilineTextInput)
                .rect(),
            body
        );
        h.input_mut().events.push(button(false));
        h.run_steps(3);
        assert!(h.state().idle());
        assert_eq!(h.state().draft.body, "hold this draft");
    }
}
