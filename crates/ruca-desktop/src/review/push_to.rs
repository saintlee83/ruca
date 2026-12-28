//! A push to another place than the usual one is asked about first, by the names of the remote and
//! of the branch there.
use super::*;
use force_push::{Answer, Asked, question};
use ruca_workspace::index::remote::Destination;

/// What waits for the answer: the whole task, of which nothing was done yet.
pub(super) type Asking = (Op, Asked<Destination>);

/// Where the push of `op` goes, if it has one that shows no plan of its own.
pub(super) fn of(path: &Path, op: &Op) -> Option<Destination> {
    let (Op::Remote(then) | Op::CommitThen(then)) = op else {
        return None;
    };
    // What cannot be read now fails as it is pushed.
    then.contains(&remote_actions::PUSH)
        .then(|| remote::push_destination(path).ok())
        .flatten()
}

/// Pushes, unless that would go to another place by now than the one agreed to.
pub(super) fn push(
    path: &Path,
    operation: Operation,
    agreed: Option<&Destination>,
    online: &Online,
) -> io::Result<remote::Target> {
    let to = remote::push_destination(path)?;
    if agreed != Some(&to) && (to.elsewhere || agreed.is_some_and(|to| to.elsewhere)) {
        return Err(io::Error::other(format!(
            "{} is pushed to {} on {} now, which is not what it was before. Nothing was pushed. Push again.",
            to.branch, to.target, to.remote
        )));
    }
    let (remote, target) = (Some(&*to.remote), Some(&*to.target));
    transfer_online(path, operation, remote, target, Some(online))
}

/// Where the checked-out branch is pushed to, shown if that is not the usual place.
#[derive(Default)]
pub(super) struct Place {
    known: Option<Destination>,
    looking: Option<Job<Destination>>,
    /// The checkout and the status it was last read for.
    looked: Option<(PathBuf, u64)>,
}

impl Place {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        worktree: &Path,
        (generation, status): (u64, &Status),
    ) {
        if self.looked.as_ref().is_some_and(|(at, _)| at != worktree) {
            *self = Self::default();
        }
        // A branch without an upstream, or with its own in origin, has no other place.
        let upstream = status.tracking.split(" [").next().unwrap_or_default();
        if upstream.is_empty() || upstream.strip_prefix("origin/") == Some(&*status.branch) {
            *self = Self::default();
            return;
        }
        if let Some(result) = self.looking.as_ref().and_then(Job::poll) {
            (self.looking, self.known) = (None, result.ok());
        }
        let now = Some((worktree.to_owned(), generation));
        if self.looked != now && self.looking.is_none() {
            self.looked = now;
            let path = worktree.to_owned();
            let read = move || remote::push_destination(&path);
            self.looking = Some(Job::on(ui.ctx(), worktree, read));
        }
        let shown = |to: &&Destination| to.elsewhere && to.branch == status.branch;
        if let Some(to) = self.known.as_ref().filter(shown) {
            let text = match &to.repository {
                Some(name) => format!("Pushes to {name}, branch {}", to.target),
                None => format!("Pushes to {}/{}", to.remote, to.target),
            };
            let label = egui::Label::new(egui::RichText::new(text).size(12.0).weak()).truncate();
            let label = ui.add(label);
            if let Some(pull) = &to.pull {
                label.on_hover_text(format!("Pull request {pull} comes from there"));
            }
        }
    }

    #[cfg(test)]
    pub(super) fn busy(&self) -> bool {
        self.looking.is_some()
    }
}

impl Review {
    pub(super) fn push_to_dialog(
        &mut self,
        ctx: &egui::Context,
        target: PanelTarget<'_>,
        store: &Store,
    ) {
        let Some((op, asked)) = &mut self.pushing else {
            return;
        };
        let commits = matches!(op, Op::CommitThen(_));
        let (Op::Remote(then) | Op::CommitThen(then)) = &*op else {
            return;
        };
        let syncs = then.len() > 1;
        let title = match asked.known() {
            Some(Destination { pull: Some(_), .. }) => "Push to the branch of a pull request?",
            _ => "Push to another place than usual?",
        };
        let words = (title, "Push anyway", "");
        let answer = question(ctx, target, words, asked, |ui, to: &Destination| {
            let first = match (commits, syncs) {
                (true, true) => {
                    "What is staged is committed and the remote's commits are pulled first. Then the"
                }
                (true, false) => "What is staged is committed first. Then the",
                (false, true) => "The remote's commits are pulled first. Then the",
                (false, false) => "The",
            };
            ui.label(format!(
                "{first} branch {} is pushed to {}/{}.",
                to.branch, to.remote, to.target
            ));
            let name = to
                .repository
                .iter()
                .map(|name| format!(" ({name} on GitHub)"));
            ui.strong(format!(
                "Remote: {}{}. Branch there: {}.",
                to.remote,
                name.collect::<String>(),
                to.target
            ));
            if let Some(pull) = &to.pull {
                ui.label(format!(
                    "Pull request {pull} comes from there and gets your commits."
                ));
            }
            if to.target != to.branch {
                ui.label("The branch there has another name.");
            }
            if to.once {
                let text = "Ruca does not ask again for this branch, unless the place changes.";
                ui.label(egui::RichText::new(text).size(13.0).weak());
            }
        });
        match answer {
            Some(Answer::Confirmed(to)) => {
                if let Some((op, _)) = self.pushing.take() {
                    self.start_agreed(ctx, target, store, op, Some(to));
                }
            }
            Some(Answer::Closed) => self.pushing = None,
            None => {}
        }
    }
}
