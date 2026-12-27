//! Orca's operation row: what Git stopped in the middle of, where that stands and the ways on. A
//! way on that throws something away names it in a dialog of its own first.
use super::*;
use force_push::{Answer, Asked, question};
use ruca_workspace::index::paused::{self, Leave, Paused, Plan, State};

/// How many files a dialog names.
const NAMED: usize = 8;

pub(super) enum Ask {
    Continue(SequenceOperation),
    Leave(Leave),
    Agent(String),
    Conflicts,
}

pub(super) fn name(kind: SequenceOperation) -> &'static str {
    match kind {
        SequenceOperation::Merge => "Merge",
        SequenceOperation::Rebase => "Rebase",
        SequenceOperation::CherryPick => "Cherry-pick",
        SequenceOperation::Revert => "Revert",
        SequenceOperation::Am => "Git am",
    }
}

fn doing(kind: SequenceOperation) -> &'static str {
    match kind {
        SequenceOperation::Merge => "Merging",
        SequenceOperation::Rebase => "Rebasing",
        SequenceOperation::CherryPick => "Cherry-picking",
        SequenceOperation::Revert => "Reverting",
        SequenceOperation::Am => "Applying patches",
    }
}

fn hint(paused: &Paused) -> Option<&'static str> {
    Some(match (paused.state, paused.kind) {
        (State::Conflict | State::Ready, _) => return None,
        (State::Empty, _) => "This changes nothing here any more. Skip it to go on.",
        (State::Failed, _) => {
            "Git could not do this step. See to what was in the way, and then try it again."
        }
        (State::Unapplied, SequenceOperation::Am) => {
            "This patch does not apply here. Make its changes yourself and stage them, or skip it."
        }
        (State::Unapplied, _) => {
            "Git did not do this step, and would go on without it. Skip it, or do it in a terminal."
        }
        (State::Command, _) => "This command failed. Git does not run it again when you continue.",
    })
}

/// The files that lose changes, and how many more there are.
fn list(ui: &mut Ui, files: &[String]) {
    for file in files.iter().take(NAMED) {
        ui.add(egui::Label::new(egui::RichText::new(file).monospace()).truncate());
    }
    if files.len() > NAMED {
        ui.label(format!("and {} more", files.len() - NAMED));
    }
}

fn describe(ui: &mut Ui, plan: &Plan) {
    let Plan { paused, files, .. } = plan;
    let branch = paused.branch.as_deref().unwrap_or("this checkout");
    if plan.leave == Leave::Skip {
        ui.label(match paused.kind {
            SequenceOperation::Rebase => format!("This is then not in {branch} any more:"),
            _ => "This is then left out here:".into(),
        });
        let what = paused.what.as_deref().unwrap_or("The step it stopped at");
        ui.add(egui::Label::new(egui::RichText::new(what).monospace()).wrap());
    } else {
        ui.label(match paused.kind {
            SequenceOperation::Rebase => format!("{branch} goes back to where it was before."),
            _ if plan.stays => {
                "It ends here. The commits it made stay, because you committed on them meanwhile."
                    .into()
            }
            _ => "What it did here so far is taken back.".into(),
        });
        if let Some(last) = &plan.undone {
            ui.label("The commits made since it began are taken off again. The last of them is:");
            ui.add(egui::Label::new(egui::RichText::new(last).monospace()).wrap());
        }
    }
    if !files.is_empty() {
        ui.strong("Uncommitted changes to these files are lost, also what you resolved there:");
        list(ui, files);
    }
    if paused.autostash {
        ui.label("The uncommitted changes that Git set aside are not among them.");
    }
}

impl Review {
    pub(super) fn operation_row(
        &mut self,
        ui: &mut Ui,
        worktree: &Path,
        working: bool,
    ) -> Option<Ask> {
        let paused = self.stopped.as_ref()?;
        let p = theme::palette(ui.ctx());
        let mut ask = None;
        let kind = paused.kind;
        let name = name(kind);
        let conflicted: Vec<(String, String)> = self
            .parsed
            .iter()
            .flat_map(|(_, s)| s.staged.iter().chain(&s.unstaged))
            .filter_map(|e| Some((e.path.clone(), e.conflict.clone()?)))
            .collect();
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(doing(kind)).size(13.0).strong());
            if let Some(branch) = &paused.branch {
                ui.label(egui::RichText::new(branch).size(12.0));
            }
            if let Some((step, of)) = paused.step {
                let step = format!("step {step} of {of}");
                ui.label(egui::RichText::new(step).size(12.0).weak());
            }
        });
        if let Some(what) = &paused.what {
            let what = egui::RichText::new(what).monospace().size(11.5);
            ui.add(egui::Label::new(what).truncate());
        }
        if !conflicted.is_empty() {
            egui::Frame::new()
                .stroke((1.0, p.status_warning))
                .corner_radius(6)
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.label(egui::RichText::new("Conflicts").size(12.5).strong());
                    let left = format!("{name}: {} unresolved", conflicted.len());
                    ui.label(egui::RichText::new(left).size(12.0));
                    ui.label(
                        egui::RichText::new(
                            "Resolved files move back to normal changes after they leave the live conflict state.",
                        )
                        .size(11.5)
                        .weak(),
                    );
                    ui.horizontal(|ui| {
                        if controls::ghost_button(ui, !working, "Resolve with AI").clicked() {
                            ask = Some(Ask::Agent(crate::recipes::resolve_conflicts(
                                &worktree.display().to_string(),
                                &name.to_lowercase(),
                                &conflicted,
                            )));
                        }
                        if controls::ghost_button(ui, true, "Review conflicts").clicked() {
                            ask = Some(Ask::Conflicts);
                        }
                    });
                });
        }
        if let Some(hint) = hint(paused) {
            ui.label(egui::RichText::new(hint).size(12.0));
        }
        if paused.autostash {
            let aside = "Git set your uncommitted changes aside. They come back when this ends.";
            ui.label(egui::RichText::new(aside).size(11.5).weak());
        }
        ui.add_enabled_ui(!working, |ui| {
            ui.horizontal(|ui| {
                let on = match paused.state {
                    _ if !conflicted.is_empty() => None,
                    State::Ready | State::Command => Some("Continue"),
                    State::Failed => Some("Retry"),
                    State::Conflict | State::Empty | State::Unapplied => None,
                };
                if let Some(label) = on
                    && controls::ghost_button(ui, true, label).clicked()
                {
                    ask = Some(Ask::Continue(kind));
                }
                if paused.skips && controls::ghost_button(ui, true, "Skip…").clicked() {
                    ask = Some(Ask::Leave(Leave::Skip));
                }
                let abort = format!("Abort {}…", name.to_lowercase());
                if controls::ghost_button(ui, true, &abort).clicked() {
                    ask = Some(Ask::Leave(Leave::Abort));
                }
            });
        });
        ask
    }

    /// Opens the question. What it names is read first.
    pub(super) fn ask_leave(
        &mut self,
        ctx: &egui::Context,
        target: PanelTarget<'_>,
        store: &Store,
        leave: Leave,
    ) {
        let (resolve, store) = (target.for_action(), store.clone());
        let job = Job::start(ctx, move || paused::plan(&resolve(&store)?, leave));
        self.leaving = Some((leave, Asked::new(job)));
    }

    pub(super) fn leave_dialog(
        &mut self,
        ctx: &egui::Context,
        target: PanelTarget<'_>,
        store: &Store,
    ) {
        let Some((leave, asked)) = &mut self.leaving else {
            return;
        };
        let of = self.stopped.as_ref().map(|paused| name(paused.kind));
        let of = of.unwrap_or("Operation").to_lowercase();
        let (title, confirm) = match leave {
            Leave::Skip => (format!("Skip this step of the {of}?"), "Skip step"),
            Leave::Abort => (format!("Abort the {of}?"), "Abort"),
        };
        let waiting = "Looking at what it takes away…";
        match question(ctx, target, (&title, confirm, waiting), asked, describe) {
            Some(Answer::Confirmed(plan)) => {
                self.leaving = None;
                self.start(ctx, target, store, Op::Leave(Box::new(plan)));
            }
            Some(Answer::Closed) => self.leaving = None,
            None => {}
        }
    }
}
