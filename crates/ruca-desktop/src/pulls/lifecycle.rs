//! The strip under the tabs: whether the pull request can be merged, and the changes
//! to its state. As with the merge, one answer to one question is sent once.

use super::{
    Pulls,
    merge::{self, Merge},
};
use crate::{controls, icons::Icon, job::Job, theme};
use eframe::egui::{self, Align, Layout, RichText, Ui};
use ruca_workspace::github::{
    MergeStrategy,
    pull_details::{
        Header, Revision,
        lifecycle::{Change, MergeState, Queued, Shown, Standing, Status},
    },
};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

/// How long the place in a merge queue is taken for true.
const QUEUE: Duration = Duration::from_secs(30);

#[cfg(test)]
pub(super) type Sender = std::sync::Arc<dyn Fn(&Shown, Change) -> io::Result<()> + Send + Sync>;

#[derive(Default)]
pub(super) struct Lifecycle {
    reading: Option<Job<Status>>,
    status: Option<io::Result<Status>>,
    read: Option<Instant>,
    /// The status is shown until it has been read again.
    stale: bool,
    /// It was in the merge queue and GitHub now says that it changed. A queue ends with the merge.
    pub left_queue: bool,
    asking: Option<(Shown, Change)>,
    pub confirmed: Option<(Shown, Change)>,
}

/// Conflicts that GitHub reports, for the files to be looked up here.
pub(crate) struct Conflict<'a> {
    pub revision: &'a Revision,
    pub base: &'a str,
    /// The commit of the base branch on GitHub at the time of the read.
    pub latest: Option<&'a str>,
    pub read: Instant,
}

/// Where in the merge queue a pull request is, and what GitHub does with it there.
fn queue_text(queued: &Queued) -> String {
    let doing = match &*queued.state {
        "QUEUED" => "Waiting for its turn.",
        "AWAITING_CHECKS" => "Its checks run once more, together with what is before it.",
        "MERGEABLE" | "LOCKED" => "GitHub is about to merge it.",
        "UNMERGEABLE" => "GitHub cannot merge it there. Its checks may have failed.",
        _ => "",
    };
    match queued.position {
        Some(at) => format!("Position {at}. {doing}"),
        None => doing.to_owned(),
    }
}

fn state_text(state: MergeState) -> (&'static str, &'static str) {
    match state {
        MergeState::Checking => (
            "Checking",
            "GitHub is still computing this pull request merge status. Refresh to read it again.",
        ),
        MergeState::Ready => ("Able to merge", "GitHub says this PR can merge"),
        MergeState::ChecksFailed => (
            "Checks failed",
            "GitHub says this PR can merge, but some checks failed",
        ),
        MergeState::ChecksPending => (
            "Checks pending",
            "GitHub says this PR can merge, but checks are still running",
        ),
        MergeState::ReviewRequired => (
            "Approval required",
            "GitHub requires review approval before this pull request can merge",
        ),
        MergeState::ChangesRequested => (
            "Changes requested",
            "GitHub reports requested changes on this pull request. Address them and ask for another review.",
        ),
        MergeState::Conflicts => (
            "Conflicts",
            "GitHub reports merge conflicts. Resolve them and push the branch.",
        ),
        MergeState::Queue => (
            "Merge queue",
            "Pull requests are merged into this base branch by GitHub's merge queue. Merge when ready adds this one.",
        ),
        MergeState::Behind => ("Behind", "Update the branch before merging"),
        MergeState::Blocked => (
            "Blocked",
            "GitHub reports this pull request is blocked. Complete its required checks and reviews.",
        ),
    }
}

/// The merge methods the repository allows, its default first. None while that is not known.
fn allowed(status: &Option<io::Result<Status>>) -> Option<&[MergeStrategy]> {
    status.as_ref()?.as_ref().ok()?.methods.as_deref()
}

impl Lifecycle {
    /// The merge state is read again. A question about an older page is withdrawn.
    pub(super) fn on_return(self, header: &Header, same_revision: bool, merge: &mut Merge) -> Self {
        let asked = self.asking.is_some();
        let asking = self.asking.filter(|(shown, _)| *shown == header.shown());
        if asked && asking.is_none() {
            merge.notice =
                Some("The pull request changed. Review it again before changing its state.".into());
        }
        let standing = header.standing();
        let keep = |read: &io::Result<Status>| match read {
            Ok(status) if status.draft => standing == Standing::Draft,
            _ => standing == Standing::Open,
        };
        Self {
            asking,
            status: self.status.filter(|read| same_revision && keep(read)),
            read: self.read,
            stale: true,
            ..Self::default()
        }
    }

    pub(super) fn methods(&self) -> Option<&[MergeStrategy]> {
        allowed(&self.status)
    }

    /// A change was just sent, so the status before it must not offer the same one again.
    pub(super) fn forget(&mut self) {
        self.status = None;
    }

    pub(super) fn conflict<'a>(&'a self, header: &'a Header) -> Option<Conflict<'a>> {
        let status = self.status.as_ref()?.as_ref().ok()?;
        (status.conflicting == Some(true)).then_some(Conflict {
            revision: &header.revision,
            base: header.item["base"]["ref"].as_str()?,
            latest: status.base_tip.as_deref(),
            read: self.read?,
        })
    }

    /// Orca's More actions, which hold Close so that it is never next to Merge.
    pub(super) fn more(&mut self, ui: &mut Ui, header: &Header) {
        if !matches!(header.standing(), Standing::Open | Standing::Draft) {
            return;
        }
        let more = controls::icon_button(ui, Icon::Ellipsis, "More actions");
        egui::Popup::menu(&more).show(|ui| {
            self.close_item(ui, header);
        });
    }

    pub(super) fn close_item(&mut self, ui: &mut Ui, header: &Header) {
        if matches!(header.standing(), Standing::Open | Standing::Draft)
            && controls::destructive_button(ui, true, "Close pull request").clicked()
        {
            self.asking = Some((header.shown(), Change::Close));
            ui.close();
        }
    }

    #[cfg(test)]
    pub(super) fn reading(&self) -> bool {
        self.reading.is_some()
    }

    fn collect(&mut self, ctx: &egui::Context, path: &Path, header: &Header) {
        if (self.status.is_none() || self.stale) && self.reading.is_none() {
            self.stale = false;
            let (path, revision) = (path.to_owned(), header.revision.clone());
            let draft = header.standing() == Standing::Draft;
            self.reading = Some(Job::start(ctx, move || revision.merge_status(&path, draft)));
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            let queued = matches!(&self.status, Some(Ok(status)) if status.queued.is_some());
            // Offline, reading all of it again would only replace the page by an error.
            let changed = |e: &io::Error| e.kind() == io::ErrorKind::InvalidInput;
            self.left_queue = queued && result.as_ref().is_err_and(changed);
            self.status = Some(result);
            self.read = Some(Instant::now());
        }
        // A queue moves on without a change to the pull request.
        if let (Some(Ok(status)), Some(read), None) = (&self.status, self.read, &self.reading)
            && status.queued.is_some()
        {
            self.stale |= read.elapsed() >= QUEUE;
            ctx.request_repaint_after(QUEUE.saturating_sub(read.elapsed()));
        }
    }

    /// `narrow` puts the state above the actions, which wrap.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        header: &Header,
        merge: &mut Merge,
        narrow: bool,
    ) {
        let p = theme::palette(ui.ctx());
        let standing = header.standing();
        if matches!(standing, Standing::Open | Standing::Draft) {
            self.collect(ui.ctx(), path, header);
        }
        let status = self.status.as_ref().and_then(|read| read.as_ref().ok());
        let base = header.item["base"]["ref"].as_str().unwrap_or("base");
        let merged = format!("Merged into {base}");
        let open = status.filter(|_| standing == Standing::Open);
        let denied = open.is_some_and(|status| status.denied);
        let queued = open.and_then(|status| status.queued.as_ref());
        let place = queued.map(queue_text);
        let (label, mut hint) = match (standing, &self.status) {
            (Standing::Merged, _) => (&*merged, ""),
            (Standing::Closed, _) => ("Closed", "Reopen it to merge it"),
            (Standing::Draft, _) => ("Draft", "Mark it ready for review before merging it"),
            (_, None) => ("Checking", "Reading the merge status from GitHub"),
            (_, Some(Ok(status))) => match &place {
                Some(place) => ("In merge queue", &**place),
                None if status.auto_merge && status.state == MergeState::Queue => (
                    "Auto-merge on",
                    "GitHub adds it to the merge queue once its requirements are met.",
                ),
                None => state_text(status.state),
            },
            (_, Some(Err(_))) => (
                "Merge status unavailable",
                "It will be checked again before merging. Refresh to read it now.",
            ),
        };
        if denied {
            hint = "Your GitHub account can't merge into this repository";
        }
        let color = match (standing, open.map(|status| status.state)) {
            (Standing::Merged, _) => p.link,
            (Standing::Closed, _) => p.destructive,
            (Standing::Draft, _) | (_, None | Some(MergeState::Checking)) => p.muted_foreground,
            (_, Some(MergeState::Ready)) => p.status_success,
            (
                _,
                Some(
                    MergeState::ChecksPending
                    | MergeState::ReviewRequired
                    | MergeState::Queue
                    | MergeState::Behind,
                ),
            ) => p.status_warning,
            _ => p.destructive,
        };
        // The merge checks again, so only a state GitHub is sure of turns it off.
        let can_merge = !denied
            && open.is_none_or(|status| {
                matches!(
                    status.state,
                    MergeState::Checking
                        | MergeState::Ready
                        | MergeState::ChecksFailed
                        | MergeState::ChecksPending
                )
            });
        let stacked = header.stacked();
        if can_merge && stacked {
            hint = "Expand the stack on the pull request page to review and merge it together with the open pull requests below it.";
        }
        let mut can_merge = can_merge && !stacked;
        let no_method = self.methods().is_some_and(<[_]>::is_empty);
        if can_merge && no_method {
            can_merge = false;
            hint = "The settings of the repository and the rules of its base branch leave no way to merge. Change them on GitHub.";
        }
        let first = self.methods().and_then(<[_]>::first);
        let first = first.copied().unwrap_or(MergeStrategy::Merge);
        let hint = RichText::new(hint).size(12.0).color(p.muted_foreground);
        if narrow {
            ui.colored_label(color, label);
            if !hint.is_empty() {
                ui.add(egui::Label::new(hint.clone()).wrap());
            }
            ui.horizontal_wrapped(|ui| {
                merge.button(ui, header, can_merge, hint.text(), first);
                self.actions(ui, header);
            });
        } else {
            controls::toolbar(ui, p.card, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    merge.button(ui, header, can_merge, hint.text(), first);
                    self.actions(ui, header);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.colored_label(color, label);
                        ui.add(egui::Label::new(hint).truncate());
                    });
                });
            });
        }
        self.question(ui.ctx(), header);
    }

    fn actions(&mut self, ui: &mut Ui, header: &Header) {
        let status = self.status.as_ref().and_then(|read| read.as_ref().ok());
        match header.standing() {
            Standing::Closed => {
                if ui.button("Reopen").clicked() {
                    self.asking = Some((header.shown(), Change::Reopen));
                }
            }
            Standing::Draft => {
                if controls::primary_button(ui, true, "Ready for review").clicked() {
                    self.confirmed = Some((header.shown(), Change::Ready));
                }
            }
            Standing::Open => {
                if let Some(status) = status {
                    // Only a queue has these.
                    if let Some(queued) = status.queued.as_ref().filter(|_| !status.denied) {
                        if ui.button("Remove from merge queue").clicked() {
                            let entry = queued.entry.clone();
                            self.asking = Some((header.shown(), Change::LeaveQueue { entry }));
                        }
                    } else if let Some(change) = &status.when_ready
                        && controls::primary_button(ui, !header.stacked(), "Merge when ready")
                            .on_hover_text("Add this pull request to the GitHub merge queue")
                            .on_disabled_hover_text(
                                "Expand the stack on the pull request page to review and merge it together with the open pull requests below it.",
                            )
                            .clicked()
                    {
                        self.asking = Some((header.shown(), change.clone()));
                    }
                    if status.auto_merge {
                        if ui
                            .button("Disable auto-merge")
                            .on_hover_text("GitHub auto-merge is enabled for this pull request")
                            .clicked()
                        {
                            self.confirmed = Some((header.shown(), Change::DisableAutoMerge));
                        }
                    } else if let Some(method) = status.auto_methods.first()
                        && ui
                            .add_enabled(
                                !header.stacked(),
                                egui::Button::new("Enable auto-merge"),
                            )
                            .on_hover_text(
                                "Merge this pull request automatically once requirements are met",
                            )
                            .on_disabled_hover_text(
                                "In a stack. Enable it on GitHub, together with any open pull requests below it.",
                            )
                            .clicked()
                    {
                        self.asking = Some((header.shown(), Change::EnableAutoMerge(*method)));
                    }
                }
            }
            Standing::Merged => {}
        }
    }

    fn question(&mut self, ctx: &egui::Context, header: &Header) {
        let Some((shown, change)) = &mut self.asking else {
            return;
        };
        let p = theme::palette(ctx);
        let number = shown.revision.number;
        let (title, body, action) = match change {
            Change::Close => (
                format!("Close PR #{number}?"),
                "This will close the pull request on GitHub.",
                "Close",
            ),
            Change::Reopen => (
                format!("Reopen PR #{number}?"),
                "This will reopen the pull request on GitHub.",
                "Reopen",
            ),
            Change::MergeWhenReady(through) => (
                format!("Merge PR #{number} when ready?"),
                match through {
                    Some(_) => {
                        "GitHub adds this pull request to the merge queue of its base branch as soon as its requirements are met. The queue merges it with the method it is set to."
                    }
                    None => {
                        "GitHub adds this pull request to the merge queue of its base branch now. The queue merges it with the method it is set to."
                    }
                },
                "Merge when ready",
            ),
            Change::LeaveQueue { .. } => (
                format!("Remove PR #{number} from the merge queue?"),
                "It loses its place there. You can add it again later.",
                "Remove",
            ),
            _ => (
                format!("Enable auto-merge for PR #{number}?"),
                "GitHub will merge this pull request automatically once requirements are met.",
                "Enable",
            ),
        };
        let allowed = allowed(&self.status);
        let mut confirmed = false;
        let modal = egui::Modal::new("change-pull-request".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 440.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading(title);
                if let Some(title) = header.item["title"].as_str() {
                    ui.label(title);
                }
                ui.label(
                    RichText::new(&shown.revision.repo)
                        .monospace()
                        .size(12.0)
                        .color(p.muted_foreground),
                );
                ui.label(body);
                let fits = match change {
                    Change::EnableAutoMerge(method) => merge::choose(ui, method, allowed),
                    _ => true,
                };
                ui.add_space(8.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 28.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        confirmed = if *change == Change::Close {
                            controls::destructive_button(ui, true, action)
                        } else {
                            controls::primary_button(ui, fits, action)
                        }
                        .clicked();
                        if controls::ghost_button(ui, true, "Cancel").clicked() {
                            ui.close();
                        }
                    },
                );
            });
        if confirmed {
            self.confirmed = self.asking.take();
        } else if modal.should_close() {
            self.asking = None;
        }
    }
}

impl Pulls {
    pub(super) fn change(&mut self, shown: Shown, change: Change, ctx: &egui::Context) {
        let name = format!("{} #{}", shown.revision.repo, shown.revision.number);
        let done = match &change {
            Change::Close => format!("Pull request closed: {name}"),
            Change::Reopen => format!("Pull request reopened: {name}"),
            Change::Ready => format!("Pull request marked ready: {name}"),
            Change::EnableAutoMerge(_) => format!("Auto-merge enabled: {name}"),
            Change::DisableAutoMerge => format!("Auto-merge disabled: {name}"),
            Change::MergeWhenReady(_) => format!("GitHub merges it when ready: {name}"),
            Change::LeaveQueue { .. } => format!("Removed from the merge queue: {name}"),
        };
        let failed = format!("The change to {name} was not confirmed");
        // The others can also have merged it, or not yet.
        let standing = match &change {
            Change::Close => Some(Standing::Closed),
            Change::Reopen | Change::Ready => Some(Standing::Open),
            _ => None,
        };
        let confirmed = standing.map(|now| (shown.revision.clone(), now));
        #[cfg(test)]
        let sender = self.change_sender.clone();
        self.write(done, failed, confirmed, ctx, move |path| {
            #[cfg(not(test))]
            return shown.change(path, change);
            #[cfg(test)]
            {
                let _ = path;
                sender.expect("a test must not reach GitHub")(&shown, change)
            }
        });
    }
}

#[cfg(test)]
mod tests;
