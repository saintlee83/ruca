//! The worktrees whose folder is not there: their rows under the project, and the question before
//! Git forgets one. They are no workspaces, so nothing else lists or opens them.
use super::{
    force_delete::{check_runs, loose, names, tell_rescue},
    *,
};
use ruca_workspace::{Missing, Place, lineage::registration::Registration};

enum Step {
    /// With what still runs there.
    Reading(Job<(Registration, Option<String>)>),
    Ready(Box<Registration>),
    /// Not offered, and why.
    Refused(String),
    Forgetting(Job<Option<String>>, Box<Registration>),
}

/// One worktree for Git to forget, bound to what the dialog shows.
pub(crate) struct Forget {
    store: Store,
    pub(super) project: Project,
    row: Missing,
    title: String,
    sessions: ruca_sessions::Store,
    /// The sessions of its terminal tabs, which stop with it.
    terminals: Vec<ruca_sessions::Uuid>,
    /// What runs there beside them. It goes on, but its Git does not know the folder any more.
    runs: Option<String>,
    step: Step,
    /// Why the last try dropped nothing.
    failed: Option<String>,
}

/// What is known of the folder, and what to do if it was not deleted.
fn whereabouts(path: &Path, place: &Place) -> String {
    match place {
        Place::Disk(disk) => format!(
            "Its disk does not seem to be connected: there is none at {}. The files can be safe on it. Connect the disk to get the workspace back.",
            disk.display()
        ),
        Place::Empty => "There is only an empty folder now. It was emptied, or it is where a disk is connected that is away: Ruca cannot tell which. Connect the disk to get the workspace back.".into(),
        Place::Taken => "What is at its path now is no worktree of this project, and stays as it is. If these are its files and only its .git file is gone, run git worktree repair in the project to get the workspace back. The workspace can also be on a disk that is connected here at other times: Ruca cannot tell.".into(),
        Place::Gone(first) => {
            let first = if first == path {
                "Its folder is not there.".to_owned()
            } else {
                format!("There is no folder {}.", first.display())
            };
            format!("{first} It was deleted or moved, or it is on a disk that is not connected: Ruca cannot tell which. If it was moved, run git worktree repair in its new place to get the workspace back.")
        }
    }
}

/// The lines that say what goes with Git's registration.
fn goes(plan: &Registration) -> Vec<String> {
    let mut lines = vec!["Git's registration of this worktree".to_owned()];
    if !plan.staged.is_empty() {
        lines.push(format!(
            "The staged changes in {}: {}",
            plural(plan.staged.len(), "file", "files"),
            names(&plan.staged)
        ));
    }
    if let Some(operation) = plan.unfinished {
        lines.push(format!("An unfinished {operation}"));
    }
    if plan.only_logged > 0 {
        lines.push(format!(
            "{} only in its own log. Run git log -g in {} to see them",
            plural(plan.only_logged as usize, "commit is", "commits are"),
            plan.missing.admin.display()
        ));
    }
    lines
}

/// Makes a branch of the commits that only its detached HEAD holds.
fn rescue(plan: &Registration) -> Option<String> {
    let head = plan.head.as_ref().filter(|_| plan.only_here > 0)?;
    Some(format!("git branch rescued {head}"))
}

impl Forget {
    fn read(&mut self, ctx: &egui::Context) {
        let (store, project, row) = (self.store.clone(), self.project.clone(), self.row.clone());
        let (sessions, shown) = (self.sessions.clone(), self.terminals.clone());
        self.step = Step::Reading(Job::start(ctx, move || {
            let plan = store.preview_drop(&project, &row)?;
            let runs = check_runs(&sessions, &row.workspace.path, &shown).err();
            Ok((plan, runs.map(|why| why.to_string())))
        }));
    }

    pub(super) fn path(&self) -> &Path {
        &self.row.workspace.path
    }

    pub(super) fn forgetting(&self) -> bool {
        matches!(self.step, Step::Forgetting(..))
    }

    /// The button has its place from the start, as for a forced deletion.
    pub(super) fn offered(&self) -> bool {
        !matches!(self.step, Step::Refused(_)) && !self.away()
    }

    pub(super) fn ready(&self) -> bool {
        matches!(self.step, Step::Ready(_)) && !self.away()
    }

    /// Whether its disk seems only to be not connected, so that dropping it is not offered.
    fn away(&self) -> bool {
        matches!(&self.step, Step::Ready(plan) if matches!(plan.place, Place::Disk(_)))
    }

    /// Lets what has begun end, when no frame will come any more. Whether Git forgot it.
    pub(super) fn finish(&self) -> bool {
        matches!(&self.step, Step::Forgetting(job, _)
            if matches!(job.settle(std::time::Duration::MAX), Some(Ok(_))))
    }

    /// Takes in what a job reported. Ends once Git forgot it, with what went wrong all the same.
    pub(super) fn poll(&mut self, ctx: &egui::Context) -> Option<Option<String>> {
        match &self.step {
            Step::Reading(job) => match job.poll()? {
                Ok((plan, runs)) => {
                    self.step = Step::Ready(Box::new(plan));
                    self.runs = runs;
                }
                Err(e) => self.step = Step::Refused(e.to_string()),
            },
            Step::Forgetting(job, plan) => match job.poll()? {
                Ok(error) => {
                    if let Some(command) = rescue(plan) {
                        tell_rescue(ctx, "Registration dropped", plan.only_here, &command);
                    }
                    return Some(error);
                }
                Err(e) => {
                    // What is there now is read again, for a new confirmation.
                    self.failed = Some(e.to_string());
                    self.read(ctx);
                }
            },
            _ => (),
        }
        None
    }

    /// Drops what was shown, and nothing else.
    pub(super) fn confirm(&mut self, ctx: &egui::Context) {
        let Step::Ready(plan) = &self.step else {
            return;
        };
        let (store, project, plan) = (self.store.clone(), self.project.clone(), plan.clone());
        let shown = plan.clone();
        self.failed = None;
        self.step = Step::Forgetting(
            Job::start(ctx, move || store.drop_registration(&project, &shown)),
            plan,
        );
    }

    pub(super) fn show(&self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let quiet = |ui: &mut Ui, text: String| {
            ui.label(RichText::new(text).size(13.0).color(p.muted_foreground));
        };
        let busy = |ui: &mut Ui, text: &str| {
            ui.horizontal(|ui| {
                ui.add(crate::motion::Spinner::new().size(12.0));
                quiet(ui, text.into());
            });
        };
        let away = self.away();
        ui.heading(if away {
            format!("The disk of {} seems to be away", self.title)
        } else {
            format!("Drop the missing workspace {}?", self.title)
        });
        ui.monospace(self.path().display().to_string());
        if let Some(failed) = &self.failed {
            ui.colored_label(p.destructive, failed);
        }
        let plan = match &self.step {
            Step::Reading(_) => return busy(ui, "Checking what would be lost…"),
            Step::Refused(why) => return quiet(ui, format!("It cannot be dropped: {why}.")),
            Step::Forgetting(..) => return busy(ui, "Dropping the registration…"),
            Step::Ready(plan) => plan,
        };
        ui.label(whereabouts(self.path(), &plan.place));
        if let Some(runs) = &self.runs {
            ui.colored_label(p.destructive, format!("Take care: {runs}."));
        }
        let mut lines = goes(plan);
        if away {
            ui.label(format!(
                "Ruca drops nothing of a workspace on a disk that is away. If the disk is gone for good, run git worktree remove \"{}\" in the project. Then this goes for good:",
                self.path().display()
            ));
        } else {
            ui.label("This goes for good:");
            if !self.terminals.is_empty() {
                lines.push(format!(
                    "{}, which will be stopped",
                    plural(self.terminals.len(), "open terminal", "open terminals")
                ));
            }
            lines.push(
                "What Ruca keeps for it: its name, notes, links, review notes and open tabs".into(),
            );
        }
        for line in lines {
            ui.label(
                RichText::new(format!("•  {line}"))
                    .size(13.0)
                    .color(p.destructive),
            );
        }
        if let Some(command) = rescue(plan) {
            ui.colored_label(
                p.destructive,
                format!(
                    "{} To keep them, run this in the repository:",
                    loose(plan.only_here)
                ),
            );
            ui.add(Label::new(RichText::new(&command).monospace().size(12.0)).wrap());
            if ui.button("Copy command").clicked() {
                crate::toast::copy(ui.ctx(), command, "command");
            }
        }
        match (&plan.missing.workspace.branch, &plan.head) {
            (Some(branch), Some(_)) => quiet(
                ui,
                format!("The branch {branch} stays in the repository, with its commits."),
            ),
            (Some(branch), None) => quiet(ui, format!("Its branch {branch} has no commit yet.")),
            (None, _) if plan.only_here == 0 => quiet(
                ui,
                "It is on no branch. Its commits stay: branches or tags hold them.".into(),
            ),
            (None, _) => (),
        }
        quiet(
            ui,
            "No file outside the repository's Git folder is touched. If the folder comes back, its files are there, but Git does not know it as a worktree any more.".into(),
        );
    }
}

impl Desktop {
    /// A row for each worktree of the project whose folder is not there.
    pub(super) fn missing_rows(
        &self,
        ui: &mut Ui,
        p: &Palette,
        fill: RowFill,
        project: &Project,
        forget: &mut Option<(Project, Missing)>,
    ) {
        let Some(listing) = self.listings.get(&project.path) else {
            return;
        };
        let (workspaces, metadata) = self.listed(project);
        for row in &listing.left_out.missing {
            let path = &row.workspace.path;
            // The open project's list can be older, and still have its card. One that is being
            // deleted loses its files one by one.
            if workspaces.iter().any(|w| w.path == *path) || self.deletes(path) {
                continue;
            }
            let title = card_title(&row.workspace, metadata.get(path));
            let label = format!("{title}, missing workspace of {}", project.name);
            let id = egui::Id::new(("missing-worktree", path));
            let (rect, response) = controls::keyed_row(ui, id, 28.0, fill, &label);
            let middle = rect.center().y;
            icons::paint(
                ui.painter(),
                Rect::from_center_size(pos2(rect.left() + 14.0, middle), vec2(12.0, 12.0)),
                Icon::AlertTriangle,
                p.muted_foreground,
            );
            let mark = 48.0;
            controls::text(
                ui,
                pos2(rect.left() + 26.0, middle),
                rect.width() - 38.0 - mark,
                title,
                theme::sans(12.0),
                p.muted_foreground,
            );
            controls::text(
                ui,
                pos2(rect.right() - mark - 4.0, middle),
                mark,
                "Missing",
                theme::sans(11.0),
                p.muted_foreground,
            );
            let hint = format!("{}: its folder is not there", path.display());
            if response.on_hover_text(hint).clicked() {
                *forget = Some((project.clone(), row.clone()));
            }
        }
    }

    pub(super) fn ask_forget(&mut self, ctx: &egui::Context, project: Project, row: Missing) {
        let title = card_title(
            &row.workspace,
            self.listed(&project).1.get(&row.workspace.path),
        );
        let mut asked = Box::new(Forget {
            store: self.store.clone(),
            sessions: self.sessions.clone(),
            terminals: self.held_in(&row.workspace.path).terminals,
            runs: None,
            title: title.to_owned(),
            project,
            row,
            step: Step::Refused(String::new()),
            failed: None,
        });
        asked.read(ctx);
        self.error = None;
        self.prompt = Some(Prompt::Missing(asked));
        // Its folder can be back: then the row goes, and the workspace is listed again.
        (self.listings_stale, self.rows_stale) = (true, true);
    }
}

#[cfg(test)]
mod tests;
