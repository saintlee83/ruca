//! What the commits and branches of the history and of the graph can be used for, and the question
//! before it. That names what is checked out, and nothing is done once this changed.
use super::Job;
use crate::{
    controls, focus,
    review::{SwitchTo, at_work, branches},
};
use eframe::egui::{self, Key, Ui};
use ruca_workspace::{
    comparison::history::{Head, head},
    index::{BranchAction, change_branch_online, online::Online},
};
use std::{io, path::Path};

/// Orca's commit actions in the Git Graph.
#[derive(Clone)]
pub(super) enum GraphAction {
    Checkout(String),
    /// A branch by its whole name, and the commit it was shown at.
    Switch(String, String),
    Branch(String, String),
    CherryPick(String),
    Revert(String),
}

/// Why a merge has neither a Cherry-pick nor a Revert.
pub(super) const MERGE: &str =
    "This is a merge commit. Git has to be told which side of it to go by: use a terminal.";

fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// The name of a branch as it is shown, and whether it is one of a remote.
fn branch(name: &str) -> (&str, bool) {
    match name.strip_prefix("refs/remotes/") {
        Some(name) => (name, true),
        None => (name.strip_prefix("refs/heads/").unwrap_or(name), false),
    }
}

fn changed(what: &str) -> io::Error {
    io::Error::other(format!(
        "{what} changed since this was asked, so nothing was done. Look at it again."
    ))
}

impl GraphAction {
    /// Does it, if the checkout is still `on` what the question said.
    /// `online` can stop it.
    pub fn run(self, path: &Path, on: &Head, online: &Online) -> io::Result<String> {
        let change = |action| change_branch_online(path, action, Some(online));
        if head(path)? != *on {
            return Err(changed("What is checked out"));
        }
        match self {
            Self::Checkout(commit) => {
                change(BranchAction::Detach { commit: &commit })?;
                Ok(format!("Checked out {}.", short(&commit)))
            }
            Self::Switch(name, commit) => {
                let (name, remote) = branch(&name);
                let all = branches(path)?;
                let found = all.iter().find(|b| b.remote == remote && b.name == name);
                let found = found.filter(|b| b.head == commit);
                match found.ok_or_else(|| changed(name))?.target(&all) {
                    SwitchTo::Local(local) if remote => Err(io::Error::other(format!(
                        "There is a local branch {local} already. Check that one out."
                    ))),
                    target => target.switch(path, Some(online)),
                }
            }
            Self::Branch(name, commit) => {
                let (name, start) = (&*name, &*commit);
                change(BranchAction::CreateAndSwitch { name, start })?;
                Ok(format!("Created {name}."))
            }
            Self::CherryPick(commit) => {
                change(BranchAction::CherryPick { commit: &commit })?;
                Ok(format!("Cherry-picked {}.", short(&commit)))
            }
            Self::Revert(commit) => {
                change(BranchAction::Revert { commit: &commit })?;
                Ok(format!("Reverted {}.", short(&commit)))
            }
        }
    }
}

/// An action that waits for its answer.
pub(super) struct Asking {
    action: GraphAction,
    subject: String,
    reading: Option<Job<Head>>,
    on: Option<Result<Head, String>>,
}

pub(super) enum Answer {
    Confirmed(Job<String>),
    Cancelled,
}

impl Asking {
    pub fn new(ctx: &egui::Context, path: &Path, action: GraphAction, subject: &str) -> Self {
        let (disk, path) = (path, path.to_owned());
        Self {
            action,
            subject: subject.to_owned(),
            reading: Some(Job::on(ctx, disk, move || head(&path))),
            on: None,
        }
    }

    pub fn show(&mut self, ui: &mut Ui, path: &Path) -> Option<Answer> {
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.on = Some(result.map_err(|error| error.to_string()));
        }
        let on = match &self.on {
            Some(Ok(Head {
                branch: Some(name), ..
            })) => name.clone(),
            Some(Ok(Head {
                commit: Some(id), ..
            })) => format!("{}, without a branch", short(id)),
            _ => "what is checked out".into(),
        };
        let subject = &self.subject;
        let mut named = true;
        let (text, confirm) = match &mut self.action {
            GraphAction::Checkout(id) => (
                format!(
                    "Checkout {}? {subject}. No branch is checked out then.",
                    short(id)
                ),
                "Confirm Checkout",
            ),
            GraphAction::Switch(name, _) => {
                let (name, remote) = branch(name);
                let how = if remote { " as a new local branch" } else { "" };
                (
                    format!("Check out {name}{how}? Now it is {on}."),
                    "Confirm Check out",
                )
            }
            GraphAction::Branch(name, id) => {
                named = !name.trim().is_empty();
                (format!("New branch at {}", short(id)), "Create")
            }
            GraphAction::CherryPick(id) => (
                format!("Cherry-pick {} onto {on}? {subject}", short(id)),
                "Confirm Cherry-pick",
            ),
            GraphAction::Revert(id) => (
                format!("Revert {} on {on}? {subject}", short(id)),
                "Confirm Revert",
            ),
        };
        let mut answer = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(text);
            if let GraphAction::Branch(name, _) = &mut self.action {
                ui.add(
                    egui::TextEdit::singleline(name)
                        .desired_width(155.0)
                        .hint_text("Branch name"),
                );
            }
            let ready = named && matches!(self.on, Some(Ok(_)));
            if controls::primary_button(ui, ready, confirm).clicked()
                && let Some(Ok(on)) = self.on.clone()
            {
                let mut action = self.action.clone();
                if let GraphAction::Branch(name, _) = &mut action {
                    *name = name.trim().to_owned();
                }
                let online = at_work(ui.ctx(), path);
                let (disk, path) = (path, path.to_owned());
                let job = Job::on(ui.ctx(), disk, move || action.run(&path, &on, &online));
                answer = Some(Answer::Confirmed(job));
            }
            if controls::ghost_button(ui, true, "Cancel").clicked()
                || !focus::elsewhere(ui.ctx(), ui.clip_rect())
                    && ui.input(|i| i.key_pressed(Key::Escape))
            {
                answer = Some(Answer::Cancelled);
            }
        });
        if let Some(Err(error)) = &self.on {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        answer
    }
}

/// The entries of a commit's menu that change the checkout.
pub(super) fn menu(ui: &mut Ui, id: &str, merge: bool, busy: bool) -> Option<GraphAction> {
    let mut chosen = None;
    let create = |id| GraphAction::Branch(String::new(), id);
    for (label, make, whole) in [
        ("Checkout", GraphAction::Checkout as fn(_) -> _, true),
        ("Cherry-pick", GraphAction::CherryPick, !merge),
        ("Revert", GraphAction::Revert, !merge),
        ("Create branch here…", create, true),
    ] {
        let mut button = ui.add_enabled(!busy && whole, egui::Button::new(label));
        if !whole {
            button = button.on_disabled_hover_text(MERGE);
            ui.ctx()
                .accesskit_node_builder(button.id, |node| node.set_description(MERGE));
        }
        if button.clicked() {
            chosen = Some(make(id.to_owned()));
            ui.close();
        }
    }
    chosen
}
