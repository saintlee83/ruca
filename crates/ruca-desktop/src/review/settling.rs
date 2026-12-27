//! A file that may still have conflict markers in it is only marked as resolved after a question
//! that shows them, by the rule of the Conflict Review.
use super::*;
use force_push::{Answer, Asked, question};
use ruca_workspace::index::conflict::{
    markers::{self, Left},
    resolve, resolve_with, unmerged,
};

/// A file to be marked as resolved, and what is left in it.
pub(super) type Settling = (Resolution, Asked<Left>);

/// Settles the conflict of `file`, whose user has `seen` what is left in it if it needed asking.
pub(super) fn run(
    store: &Store,
    worktree: &Path,
    file: &Path,
    resolution: Resolution,
    seen: Option<&Left>,
) -> io::Result<recovery::Outcome> {
    let done = match seen {
        Some(left) => resolve_with(store, worktree, resolution, left),
        None => resolve(store, worktree, file, resolution),
    };
    if let Some(left) = done.as_ref().err().and_then(markers::why) {
        return Ok(recovery::Outcome::Asks(resolution, Box::new(left.clone())));
    }
    done.map(|()| recovery::Outcome::Done(String::new()))
}

/// Refuses files that came into conflict since they were listed. Git would take a stage for the
/// conflict's end, and an unstage would drop the other side of it.
pub(super) fn still_whole(worktree: &Path, files: &[PathBuf]) -> io::Result<()> {
    let now = unmerged(worktree)?;
    let conflicted = |file: &&PathBuf| now.contains_key(&*file.to_string_lossy());
    files.iter().find(conflicted).map_or(Ok(()), |file| {
        Err(io::Error::other(format!(
            "{} is in conflict now, so nothing was done. Settle it under Conflicts first.",
            file.display()
        )))
    })
}

impl Review {
    pub(super) fn settling_dialog(
        &mut self,
        ctx: &egui::Context,
        target: PanelTarget<'_>,
        store: &Store,
    ) -> Option<Activation> {
        let (resolution, asked) = self.settling.as_mut()?;
        let resolution = *resolution;
        let mut review = false;
        let words = ("Mark as resolved?", "Mark as resolved", "");
        let answer = question(ctx, target, words, asked, |ui, left: &Left| {
            ui.add(egui::Label::new(egui::RichText::new(&left.path).monospace()).wrap());
            if left.lines.is_empty() {
                ui.label("This file is too large to search. It may still have conflict markers.");
            } else {
                ui.label("These lines in it look like the conflict markers that Git wrote:");
                controls::line_list(ui, "markers", &left.lines, |(at, line)| {
                    format!("{at}: {line}")
                });
            }
            ui.strong("Git takes the file as it is, with everything that is in it now.");
            review = controls::ghost_button(ui, true, "Review conflicts").clicked();
        });
        match answer {
            _ if review => self.settling = None,
            Some(Answer::Confirmed(left)) => {
                self.settling = None;
                let op = Op::Resolve(left.path.clone().into(), resolution, Some(Box::new(left)));
                self.start(ctx, target, store, op);
            }
            Some(Answer::Closed) => self.settling = None,
            None => {}
        }
        review.then_some(Activation::Conflicts)
    }
}

#[cfg(test)]
mod tests;
