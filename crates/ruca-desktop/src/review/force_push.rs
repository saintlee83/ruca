//! A force push asks each time, in a dialog of its own that names the branch, the remote and the
//! commits there that it replaces.
use super::*;
use ruca_workspace::index::{
    remote::{
        Online,
        force::{self, NAMED, Plan},
    },
    staged_changes,
};

/// The plan, and what is staged where that is committed first.
type Planned = (Plan, Option<Vec<u8>>);

/// Ends the question to the server once nobody waits for the answer.
#[derive(Default)]
struct Waiting(Arc<Online>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// The force push asked for, with a commit before it or on its own.
struct Asked {
    _waiting: Waiting,
    commits: bool,
    reading: Option<Job<Planned>>,
    plan: Option<Result<Planned, String>>,
    /// Cancel takes the focus as the dialog opens, so that Enter does not confirm by accident.
    focus: bool,
}

#[derive(Default)]
pub(super) struct ForcePush {
    asked: Option<Asked>,
    /// Whether the menu can offer one, and the status it was found for.
    offered: bool,
    offering: Option<(u64, Option<Job<bool>>)>,
}

impl ForcePush {
    pub(super) fn asks(&self) -> bool {
        self.asked.is_some()
    }

    /// Whether the branch is one whose remote counterpart may be replaced. Found on a worker
    /// while the menu is open, so not at once.
    pub(super) fn offered(
        &mut self,
        ctx: &egui::Context,
        worktree: &Path,
        generation: u64,
    ) -> bool {
        if self
            .offering
            .as_ref()
            .is_none_or(|(of, _)| *of != generation)
        {
            let path = worktree.to_owned();
            let job = Job::start(ctx, move || force::offered(&path));
            self.offered = false;
            self.offering = Some((generation, Some(job)));
        }
        if let Some((_, job)) = &mut self.offering
            && let Some(result) = job.as_ref().and_then(Job::poll)
        {
            *job = None;
            self.offered = result.unwrap_or(false);
        }
        self.offered
    }
}

/// Commits what is still `staged` with `message`, if it was to be, and then pushes as planned.
pub(super) fn run(
    path: &Path,
    plan: &Plan,
    staged: Option<&[u8]>,
    message: &str,
    online: &Online,
) -> io::Result<recovery::Outcome> {
    plan.check(path)?;
    let commit = |staged| {
        if staged_changes(path)? != staged {
            return Err(shared_commit::changed());
        }
        commit_staged(path, message)
    };
    let committed = staged.map(commit).transpose()?;
    let force = Operation::Push {
        force_with_lease: true,
    };
    Ok(match plan.send(path, online) {
        Ok(()) => {
            let done = format!("Force-pushed {}/{}.", plan.remote, plan.target);
            let said: Vec<_> = committed.into_iter().chain([done]).collect();
            recovery::Outcome::Done(said.join(" "))
        }
        Err(error) if error.kind() == io::ErrorKind::Interrupted => {
            recovery::Outcome::Stopped(error.to_string())
        }
        Err(error) => recovery::Outcome::RemoteError(force, error.to_string()),
    })
}

impl Review {
    /// Opens the question. What it says is read from the remote first.
    pub(super) fn ask_force_push(
        &mut self,
        ctx: &egui::Context,
        target: PanelTarget<'_>,
        store: &Store,
        commits: bool,
    ) {
        let resolve = target.for_action();
        let store = store.clone();
        let waiting = Waiting::default();
        let online = waiting.0.clone();
        let job = Job::start(ctx, move || {
            let path = resolve(&store)?;
            let staged = commits.then(|| staged_changes(&path)).transpose()?;
            let plan = force::plan(&path, &online)?;
            // The menu knows the default branch only as it was last fetched.
            if commits && plan.default {
                return Err(io::Error::other(format!(
                    "{} is the default branch of {}. Commit & Force Push does not replace its commits.",
                    plan.target, plan.remote
                )));
            }
            Ok((plan, staged))
        });
        self.force_push.asked = Some(Asked {
            _waiting: waiting,
            commits,
            reading: Some(job),
            plan: None,
            focus: true,
        });
    }

    pub(super) fn force_push_dialog(
        &mut self,
        ctx: &egui::Context,
        target: PanelTarget<'_>,
        store: &Store,
    ) {
        let Some(asked) = &mut self.force_push.asked else {
            return;
        };
        if let Some(result) = asked.reading.as_ref().and_then(Job::poll) {
            asked.reading = None;
            asked.plan = Some(result.map_err(|error| error.to_string()));
        }
        let title = if asked.commits {
            "Commit & Force Push"
        } else {
            "Force Push"
        };
        let mut confirmed = false;
        let id = egui::Id::new(("force-push", target.path()));
        let modal = egui::Modal::new(id)
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading(format!("{title}?"));
                if let PanelTarget::Section(_, item) = target {
                    ui.label(sections::title(item));
                }
                match &asked.plan {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Asking the remote where the branch is…");
                        });
                    }
                    Some(Err(error)) => {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    Some(Ok((plan, _))) => describe(ui, plan, asked.commits),
                }
                ui.add_space(8.0);
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 28.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        // There from the start, so that it never appears under a pointer that
                        // is on its way to Cancel.
                        let ready = matches!(asked.plan, Some(Ok(_)));
                        confirmed = controls::destructive_button(ui, ready, title).clicked();
                        let cancel = controls::ghost_button(ui, true, "Cancel");
                        if std::mem::take(&mut asked.focus) {
                            cancel.request_focus();
                        }
                        if cancel.clicked() {
                            ui.close();
                        }
                    },
                );
            });
        if confirmed
            && let Some(Asked {
                plan: Some(Ok((plan, staged))),
                ..
            }) = self.force_push.asked.take()
        {
            let op = Op::ForcePush(Box::new(plan), staged);
            self.start(ctx, target, store, op);
        } else if modal.should_close() {
            self.force_push.asked = None;
        }
    }
}

fn describe(ui: &mut Ui, plan: &Plan, commits: bool) {
    let there = format!("{}/{}", plan.remote, plan.target);
    let first = if commits {
        "What is staged is committed first. Then the"
    } else {
        "The"
    };
    ui.label(format!(
        "{first} branch {} is pushed to {there}.",
        plan.branch
    ));
    if plan.default {
        ui.label(format!(
            "{} is the default branch of {}.",
            plan.target, plan.remote
        ));
    }
    let at_least = if plan.at_least { "at least " } else { "" };
    ui.strong(match plan.replaced {
        0 => format!("It replaces no commit on {there}."),
        1 => format!("It replaces {at_least}1 commit on {there}:"),
        n => format!("It replaces {at_least}{n} commits on {there}:"),
    });
    for commit in &plan.latest {
        ui.add(egui::Label::new(egui::RichText::new(commit).monospace()).truncate());
    }
    if plan.replaced > NAMED && !plan.latest.is_empty() {
        ui.label(format!("and {} more", plan.replaced - plan.latest.len()));
    }
    if plan.at_least {
        ui.label("This is a shallow clone, so there can be older ones that it does not know.");
    }
    let gone = if plan.replaced > 0 {
        format!("They are then gone from {there}. ")
    } else {
        String::new()
    };
    let kept = format!("{gone}Nothing is pushed if {there} moves in the meantime.");
    ui.label(egui::RichText::new(kept).size(13.0).weak());
}
