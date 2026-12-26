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
        Header,
        lifecycle::{Change, MergeState, Shown, Standing, Status},
    },
};
use std::{io, path::Path};

#[cfg(test)]
pub(super) type Sender = std::sync::Arc<dyn Fn(&Shown, Change) -> io::Result<()> + Send + Sync>;

#[derive(Default)]
pub(super) struct Lifecycle {
    reading: Option<Job<Status>>,
    status: Option<io::Result<Status>>,
    /// The status is shown until it has been read again.
    stale: bool,
    asking: Option<(Shown, Change)>,
    pub confirmed: Option<(Shown, Change)>,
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
            "Merge when ready",
            "This base branch uses GitHub merge queue. Add the pull request to it on GitHub.",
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
        let keep = same_revision && header.standing() == Standing::Open;
        Self {
            asking,
            status: self.status.filter(|_| keep),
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
            self.reading = Some(Job::start(ctx, move || revision.merge_status(&path)));
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.status = Some(result);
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
        if standing == Standing::Open {
            self.collect(ui.ctx(), path, header);
        }
        let status = self.status.as_ref().and_then(|read| read.as_ref().ok());
        let base = header.item["base"]["ref"].as_str().unwrap_or("base");
        let merged = format!("Merged into {base}");
        let denied = status.is_some_and(|status| status.denied);
        let (label, mut hint) = match (standing, &self.status) {
            (Standing::Merged, _) => (&*merged, ""),
            (Standing::Closed, _) => ("Closed", "Reopen it to merge it"),
            (Standing::Draft, _) => ("Draft", "Mark it ready for review before merging it"),
            (_, None) => ("Checking", "Reading the merge status from GitHub"),
            (_, Some(Ok(status))) => state_text(status.state),
            (_, Some(Err(_))) => (
                "Merge status unavailable",
                "It will be checked again before merging. Refresh to read it now.",
            ),
        };
        if denied {
            hint = "Your GitHub account can't merge into this repository";
        }
        let color = match (standing, status.map(|status| status.state)) {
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
            && status.is_none_or(|status| {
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
            hint = "In a stack. Merge it on GitHub, together with any open pull requests below it.";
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
                ui.set_width(440.0);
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
        let done = match change {
            Change::Close => format!("Pull request closed: {name}"),
            Change::Reopen => format!("Pull request reopened: {name}"),
            Change::Ready => format!("Pull request marked ready: {name}"),
            Change::EnableAutoMerge(_) => format!("Auto-merge enabled: {name}"),
            Change::DisableAutoMerge => format!("Auto-merge disabled: {name}"),
        };
        let failed = format!("The change to {name} was not confirmed");
        #[cfg(test)]
        let sender = self.change_sender.clone();
        self.write(done, failed, ctx, move |path| {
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
