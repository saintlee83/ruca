//! A force push asks each time, in a dialog of its own that names the branch, the remote and the
//! commits there that it replaces.
use super::*;
use ruca_workspace::index::{
    remote::{
        Online,
        force::{self, Counterpart, NAMED, Plan},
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

/// What a dialog is to name before it can be confirmed, which a worker reads.
pub(super) struct Asked<T> {
    reading: Option<Job<T>>,
    plan: Option<Result<T, String>>,
    /// Cancel takes the focus as the dialog opens, so that Enter does not confirm by accident.
    focus: bool,
}

impl<T> Asked<T> {
    pub(super) fn new(reading: Job<T>) -> Self {
        Self {
            reading: Some(reading),
            plan: None,
            focus: true,
        }
    }

    /// The same where it is known already.
    pub(super) fn of(plan: T) -> Self {
        Self {
            reading: None,
            plan: Some(Ok(plan)),
            focus: true,
        }
    }

    pub(super) fn known(&self) -> Option<&T> {
        self.plan.as_ref()?.as_ref().ok()
    }
}

pub(super) enum Answer<T> {
    Confirmed(T),
    Closed,
}

/// The dialog for something that is lost if it is done: the `title`, what the button that does it
/// is called and what is said while the plan is read. Then `describe` shows the plan.
pub(super) fn question<T: Send + 'static>(
    ctx: &egui::Context,
    target: PanelTarget<'_>,
    (title, confirm, waiting): (&str, &str, &str),
    asked: &mut Asked<T>,
    describe: impl FnOnce(&mut Ui, &T),
) -> Option<Answer<T>> {
    if let Some(result) = asked.reading.as_ref().and_then(Job::poll) {
        asked.reading = None;
        asked.plan = Some(result.map_err(|error| error.to_string()));
    }
    let mut confirmed = false;
    let id = egui::Id::new(("question", confirm, target.path()));
    let modal = egui::Modal::new(id)
        .frame(controls::dialog_frame(ctx))
        .show(ctx, |ui| {
            controls::dialog_width(ui, 440.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.heading(title);
            if let PanelTarget::Section(_, item) = target {
                ui.label(sections::title(item));
            }
            controls::dialog_body(ui, 150.0, |ui| match &asked.plan {
                None => {
                    ui.horizontal(|ui| {
                        crate::motion::spinner(ui);
                        ui.label(waiting);
                    });
                }
                Some(Err(error)) => said(ui, error),
                Some(Ok(plan)) => describe(ui, plan),
            });
            ui.add_space(8.0);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 28.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    // There from the start, so that it never appears under a pointer that is on
                    // its way to Cancel.
                    let ready = matches!(asked.plan, Some(Ok(_)));
                    confirmed = controls::destructive_button(ui, ready, confirm).clicked();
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
    if confirmed && let Some(Ok(plan)) = asked.plan.take() {
        return Some(Answer::Confirmed(plan));
    }
    modal.should_close().then_some(Answer::Closed)
}

/// The force push asked for, with a commit before it or on its own.
struct Push {
    _waiting: Waiting,
    commits: bool,
    asked: Asked<Planned>,
}

#[derive(Default)]
pub(super) struct ForcePush {
    asked: Option<Push>,
    /// What the remote has, and the read in flight with the status it is for.
    there: Counterpart,
    looking: Option<Job<Counterpart>>,
    looked: Option<u64>,
}

impl ForcePush {
    pub(super) fn asks(&self) -> bool {
        self.asked.is_some()
    }

    #[cfg(test)]
    pub(super) fn busy(&self) -> bool {
        self.looking.is_some()
    }

    /// What the remote has under the branch's name. It is read anew after each status, and stays
    /// as it was until then.
    pub(super) fn there(
        &mut self,
        ctx: &egui::Context,
        worktree: &Path,
        generation: u64,
    ) -> Counterpart {
        if let Some(result) = self.looking.as_ref().and_then(Job::poll) {
            self.looking = None;
            self.there = result.unwrap_or_default();
        }
        if self.looked != Some(generation) && self.looking.is_none() {
            self.looked = Some(generation);
            let path = worktree.to_owned();
            self.looking = Some(Job::on(ctx, worktree, move || force::counterpart(&path)));
        }
        self.there
    }

    /// Drops what was found, and the read in flight, where it does not matter.
    pub(super) fn forget(&mut self) {
        (self.there, self.looking, self.looked) = Default::default();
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
    // The question for a force push names the place too.
    if let Ok(to) = remote::push_destination(path)
        && (&to.remote, &to.target) == (&plan.remote, &plan.target)
    {
        to.agree(path);
    }
    let commit = |staged| {
        if staged_changes(path)? != staged {
            return Err(shared_commit::changed());
        }
        commit_staged_online(path, message, Some(online))
    };
    let committed = staged.map(commit).transpose()?;
    Ok(match plan.send(path, online) {
        Ok(()) => {
            let done = format!("Force-pushed {}/{}.", plan.remote, plan.target);
            let said: Vec<_> = committed.into_iter().chain([done]).collect();
            recovery::Outcome::Done(said.join(" "))
        }
        Err(error) if error.kind() == io::ErrorKind::Interrupted => {
            recovery::Outcome::Stopped(error.to_string())
        }
        Err(error) => recovery::Outcome::RemoteError(remote_actions::FORCE, error),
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
        self.force_push.asked = Some(Push {
            _waiting: waiting,
            commits,
            asked: Asked::new(job),
        });
    }

    pub(super) fn force_push_dialog(
        &mut self,
        ctx: &egui::Context,
        target: PanelTarget<'_>,
        store: &Store,
    ) {
        let Some(Push { commits, asked, .. }) = &mut self.force_push.asked else {
            return;
        };
        let commits = *commits;
        let title = if commits {
            "Commit & Force Push"
        } else {
            "Force Push"
        };
        let words = (
            &*format!("{title}?"),
            title,
            "Asking the remote where the branch is…",
        );
        let shown = |ui: &mut Ui, (plan, _): &Planned| describe(ui, plan, commits);
        match question(ctx, target, words, asked, shown) {
            Some(Answer::Confirmed((plan, staged))) => {
                self.force_push.asked = None;
                let op = Op::ForcePush(Box::new(plan), staged);
                self.start(ctx, target, store, op);
            }
            Some(Answer::Closed) => self.force_push.asked = None,
            None => {}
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
    if let Some(name) = &plan.repository {
        ui.label(format!("{} is {name} on GitHub.", plan.remote));
    }
    if let Some(pull) = &plan.pull {
        ui.label(format!("Pull request {pull} comes from there."));
    }
    if plan.default {
        ui.label(format!(
            "{} is the default branch of {}.",
            plan.target, plan.remote
        ));
    }
    ui.strong(match plan.replaced {
        0 => format!("It replaces no commit on {there}."),
        1 => format!("It replaces 1 commit on {there}:"),
        n => format!("It replaces {n} commits on {there}:"),
    });
    for commit in &plan.latest {
        ui.add(egui::Label::new(egui::RichText::new(commit).monospace()).truncate());
    }
    if plan.replaced > NAMED && !plan.latest.is_empty() {
        ui.label(format!("and {} more", plan.replaced - plan.latest.len()));
    }
    let gone = if plan.replaced > 0 {
        format!("They are then gone from {there}. ")
    } else {
        String::new()
    };
    let kept = format!("{gone}Nothing is pushed if {there} moves in the meantime.");
    ui.label(egui::RichText::new(kept).size(13.0).weak());
}
