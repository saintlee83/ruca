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
        let words = ("Push to another place than usual?", "Push anyway", "");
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
            ui.strong(format!(
                "Remote: {}. Branch there: {}.",
                to.remote, to.target
            ));
            if to.target != to.branch {
                ui.label("The branch there has another name.");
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
