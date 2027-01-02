//! Review a clone on the selected host. The review sends no folder names,
//! and cancelling a transfer keeps its socket open until the host replies.
use super::{Action, Display, Reply, egui};
use ruca_remote::{
    Offer, Query, RuntimeRequest,
    repo_clone::{self, Options, Outcome},
    terminal_follow::{Route, screen_binding},
};
use ruca_sessions::Uuid;
use std::time::{Instant, SystemTime};
use tokio::sync::oneshot;

const UNAVAILABLE: &str =
    "The host must approve this source, parent folder and name for cancellable cloning.";
const CHANGED: &str = "The access link or route changed. Select the host and review again.";
const UNCERTAIN: &str = "The host did not confirm the outcome. Check Projects and the destination on the host before trying again.";

#[derive(Clone)]
pub(super) struct Review {
    binding: [u8; 32],
    runtime: String,
    route: String,
    checked: (Instant, SystemTime),
}

pub(super) enum Task {
    Review,
    Start(Box<Transfer>),
}

pub(super) struct Transfer {
    review: Review,
    options: Options,
    cancel: oneshot::Receiver<()>,
}

pub(super) enum Receipt {
    Approved(Review),
    Finished(Outcome),
}

#[derive(Default)]
enum Step {
    #[default]
    Edit,
    Checking,
    Confirm(Review),
    Running(Option<oneshot::Sender<()>>),
    Done(Outcome),
    Failed(&'static str),
}

#[derive(Default)]
pub(super) struct Dialog {
    source: String,
    parent: String,
    name: String,
    step: Step,
}

pub(super) enum Change {
    Stay,
    StopReview,
    Back,
    Request(Action),
}

fn field(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str) {
    let text = ui.label(label);
    ui.add(
        egui::TextEdit::singleline(value)
            .id_salt(label)
            .hint_text(hint)
            .char_limit(4096)
            .desired_width(f32::INFINITY),
    )
    .labelled_by(text.id);
}

fn safe(value: &str) -> bool {
    !value.is_empty()
        && ruca_workspace::redact::shown(value) == value
        && !value
            .chars()
            .any(|ch| matches!(ch,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

impl Dialog {
    pub(super) fn running(&self) -> bool {
        matches!(self.step, Step::Running(_))
    }

    fn options(&self) -> Option<Options> {
        let opts = Options {
            url: self.source.clone(),
            destination: self.parent.clone(),
            folder_name: Some(self.name.clone()),
            operation_id: None,
        };
        (safe(&self.source) && safe(&self.parent) && safe(&self.name) && opts.valid())
            .then_some(opts)
    }

    pub(super) fn receive(&mut self, reply: Reply) {
        self.step = match (&self.step, reply) {
            (Step::Checking, Ok(Display::Clone(Receipt::Approved(review)))) => {
                Step::Confirm(review)
            }
            (Step::Checking | Step::Running(_), Err(error)) => Step::Failed(error),
            (Step::Running(_), Ok(Display::Clone(Receipt::Finished(outcome)))) => {
                Step::Done(outcome)
            }
            _ => Step::Failed(UNCERTAIN),
        }
    }

    fn selection(&self, ui: &mut egui::Ui) {
        for (name, text) in [
            ("Source", &self.source),
            ("Parent on host", &self.parent),
            ("Project folder", &self.name),
        ] {
            ui.weak(name);
            ui.add(
                egui::Label::new(egui::RichText::new(text).monospace())
                    .wrap()
                    .selectable(true),
            );
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, host: &str) -> Change {
        ui.separator();
        ui.strong("Clone on host");
        ui.add(egui::Label::new(host).wrap());
        let mut edit = false;
        let mut change = Change::Stay;
        match &mut self.step {
            Step::Edit => {
                ui.weak("Use the exact source and destination approved by the host owner. Leave out credentials.");
                field(
                    ui,
                    "Repository source",
                    &mut self.source,
                    "Public HTTPS URL or absolute path on host",
                );
                field(
                    ui,
                    "Destination parent",
                    &mut self.parent,
                    "Absolute folder path on host",
                );
                field(ui, "New folder name", &mut self.name, "One folder name");
                let valid = self.options().is_some();
                if !valid && !self.name.is_empty() {
                    ui.weak("Check the source, full parent path and single folder name.");
                }
                if ui
                    .add_enabled(valid, egui::Button::new("Review clone"))
                    .clicked()
                    && valid
                {
                    self.step = Step::Checking;
                    return Change::Request(Action::Clone(Task::Review));
                }
            }
            Step::Checking => {
                ui.horizontal_wrapped(|ui| {
                    crate::motion::spinner(ui);
                    ui.label("Checking host support…");
                    if ui.button("Stop checking").clicked() {
                        change = Change::StopReview;
                        edit = true;
                    }
                });
            }
            Step::Confirm(approval) => {
                let review = approval.clone();
                self.selection(ui);
                let current = super::current_snapshot(review.checked, ui.ctx());
                if current {
                    ui.weak("This will ask the host to clone and register the project. A matching registered project may be returned. Existing folders are never overwritten.");
                    if ui.button("Clone on this host").clicked()
                        && let Some(mut options) = self.options()
                    {
                        let (tx, cancel) = oneshot::channel();
                        self.step = Step::Running(Some(tx));
                        options.operation_id = Some(Uuid::new_v4());
                        return Change::Request(Action::Clone(Task::Start(Box::new(Transfer {
                            review,
                            options,
                            cancel,
                        }))));
                    }
                } else {
                    ui.label("This review expired. Check the details again.");
                }
                edit = ui.button("Edit details").clicked();
            }
            Step::Running(cancel) => {
                ui.horizontal_wrapped(|ui| {
                    crate::motion::spinner(ui);
                    if cancel.is_some() {
                        ui.label("Cloning on the host…");
                        if ui.button("Cancel clone").clicked()
                            && let Some(stop) = cancel.take()
                        {
                            let _ = stop.send(());
                        }
                    } else {
                        ui.label("Waiting for the host to confirm cancellation…");
                    }
                });
                ui.weak("Keep this window open for the result. A clone may already have finished when the host receives cancellation.");
                self.selection(ui);
                return Change::Stay;
            }
            Step::Done(outcome) => {
                match outcome {
                    Outcome::Cloned { .. } => {
                        ui.strong("Project registered on host");
                        if ui.button("Check projects").clicked() {
                            return Change::Request(Action::Catalog(Query::Repositories));
                        }
                    }
                    Outcome::Cancelled => {
                        ui.label("Clone cancelled. No project was published by this request.");
                    }
                    Outcome::Unconfirmed => {
                        ui.colored_label(ui.visuals().error_fg_color, UNCERTAIN);
                        if ui.button("Check projects").clicked() {
                            return Change::Request(Action::Catalog(Query::Repositories));
                        }
                    }
                }
                self.selection(ui);
            }
            Step::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, *error);
                edit = ui.button("Edit details").clicked();
            }
        }
        if !matches!(self.step, Step::Checking | Step::Running(_)) && ui.button("Back").clicked() {
            return Change::Back;
        }
        if edit {
            self.step = Step::Edit;
        }
        change
    }
}

pub(super) async fn execute<F>(
    task: Task,
    offer: Offer,
    route: &str,
    query: impl FnOnce(Offer, RuntimeRequest) -> F,
) -> Reply
where
    F: std::future::Future<Output = Result<serde_json::Value, &'static str>>,
{
    let receipt = match task {
        Task::Review => {
            let binding = screen_binding(&offer);
            let checked = (Instant::now(), SystemTime::now());
            let data = query(offer, Query::Status.into()).await?;
            let runtime = repo_clone::approved_runtime(&data)
                .map_err(|_| UNAVAILABLE)?
                .to_owned();
            Receipt::Approved(Review {
                binding,
                runtime,
                route: route.to_owned(),
                checked,
            })
        }
        Task::Start(transfer) => {
            let Transfer {
                review,
                options,
                cancel,
            } = *transfer;
            if screen_binding(&offer) != review.binding || route != review.route {
                return Err(CHANGED);
            }
            let transport = if route.is_empty() {
                Route::Direct
            } else {
                Route::Ssh(route)
            };
            let result =
                repo_clone::run_reviewed(offer, transport, options, &review.runtime, async move {
                    let _ = cancel.await;
                })
                .await;
            Receipt::Finished(result.map_err(|error| {
                error.downcast_ref::<repo_clone::Refused>().map_or(
                    "Could not confirm the selected host and its clone permission. Review the destination again.",
                    repo_clone::Refused::message)
            })?)
        }
    };
    Ok(Display::Clone(receipt))
}

#[cfg(test)]
mod tests;
