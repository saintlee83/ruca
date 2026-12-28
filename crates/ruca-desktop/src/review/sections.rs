//! Orca's Source Control of a folder workspace: one section for each attached repository.
//! Every section is a whole `Review`, so its reads, draft, questions and running change
//! stay with its own checkout while the others are drawn.
use super::*;

/// Status reads the sections run at the same time.
const READS: usize = 4;

/// The checkout as the attachment lists name it.
pub(crate) fn title(item: &AttachedWorktree) -> String {
    format!("{} · {}", item.project.name, item.name)
}

/// A section's first line. The caller gets the clicks on the row, and on the button that opens
/// its workspace where it `has_workspace`.
pub(crate) fn header(
    ui: &mut Ui,
    title: &str,
    state: &str,
    open: Option<bool>,
    has_workspace: bool,
) -> (bool, bool) {
    let p = theme::palette(ui.ctx());
    let fill = RowFill {
        hover: p.hover(p.sidebar),
        current: p.sidebar_accent,
    };
    let label = format!("{title}, {state}");
    let (rect, row) = controls::row(ui, 30.0, false, open.is_some(), fill, &label);
    if let Some(open) = open {
        controls::folds(&row, open);
        icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(rect.left() + 12.0, rect.center().y), vec2(10.0, 10.0)),
            if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            p.muted_foreground,
        );
    }
    let mut opened = false;
    let mut right = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(6.0, 0.0)))
            .layout(Layout::right_to_left(Align::Center)),
    );
    if has_workspace {
        opened = controls::small_icon_button(
            &mut right,
            Icon::ExternalLink,
            &format!("Open workspace {title}"),
        )
        .clicked();
    }
    let state = right.label(egui::RichText::new(state).size(11.5).weak());
    let left = rect.left() + 22.0;
    controls::text(
        ui,
        pos2(left, rect.center().y),
        state.rect.left() - left - 8.0,
        title,
        theme::sans(13.0),
        p.foreground,
    );
    (row.clicked(), opened)
}

impl Review {
    /// Brings out one repository's section, or none, and puts the one before away whole.
    pub(crate) fn turn_to(&mut self, item: Option<&AttachedWorktree>) {
        // A note being written must outlive the section.
        self.leave_note();
        let mut next = item.map_or_else(Self::default, |item| {
            let path = &item.workspace.path;
            self.sections.remove(path).map_or_else(
                || Self {
                    worktree: Some(path.clone()),
                    attached: Some(item.clone()),
                    actions: self.parked.remove(path).unwrap_or_default(),
                    ..Self::default()
                },
                |section| *section,
            )
        });
        self.hand_over(&mut next);
        let previous = std::mem::replace(self, next);
        if let Some(owner) = previous.worktree.clone() {
            self.sections.insert(owner, Box::new(previous));
        }
    }

    /// Moves what belongs to the window or to every worktree.
    pub(super) fn hand_over(&mut self, next: &mut Self) {
        next.sections = std::mem::take(&mut self.sections);
        next.parked = std::mem::take(&mut self.parked);
        next.unfinished_pulls = std::mem::take(&mut self.unfinished_pulls);
        next.pulls_changed = self.pulls_changed.take();
        next.notes = std::mem::take(&mut self.notes);
        next.noted = std::mem::take(&mut self.noted);
        next.comparisons = std::mem::take(&mut self.comparisons);
        next.shared = std::mem::take(&mut self.shared);
        next.file_generation = self.file_generation;
        next.upstream = self.upstream;
        next.staged_first = self.staged_first;
        next.commit_agent = self.commit_agent.take();
        next.split = self.split;
    }

    /// Forgets the sections of other attachments, a different checkout at the same path
    /// included. Drafts, running changes and unfinished pull requests wait for their worktree.
    pub(crate) fn keep_sections(&mut self, items: &[AttachedWorktree]) {
        let gone = self.sections.extract_if(|_, section| {
            !section
                .attached
                .as_ref()
                .is_some_and(|own| items.iter().any(|item| item.same_attachment(own)))
        });
        for (path, mut section) in gone {
            section.leave_pulls();
            self.unfinished_pulls.extend(section.unfinished_pulls);
            section.actions.park();
            if !section.actions.is_empty() {
                self.parked.insert(path, section.actions);
            }
        }
    }

    /// Reads one attached worktree again after something changed in it.
    pub(crate) fn invalidate_worktree(&mut self, path: &Path) {
        self.file_generation = self.file_generation.wrapping_add(1);
        if self.worktree.as_deref() == Some(path) {
            self.outdate();
        } else if let Some(section) = self.sections.get_mut(path) {
            section.outdate();
        }
    }

    /// Reads the status, waiting for a turn while other sections read theirs.
    pub(super) fn poll_status(&mut self, ctx: &egui::Context, worktree: &Path) {
        let reading = self.sections.values().filter(|s| s.status.busy()).count();
        if self.status.busy() || reading < READS {
            let (view, target) = (ChangeView::Summary, Target::default());
            self.status.poll(ctx, worktree, view, target, |path, _, _| {
                Ok((None, comparison::file::status(path)?))
            });
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        self.poll_status_details(ctx, worktree);
    }

    /// What the section's header says about its repository.
    fn state(&self) -> String {
        match (&self.status.result, &self.parsed) {
            (Some(Ok(data)), Some((_, status))) => {
                let (_, ahead, behind) = tracking_of(&status.tracking);
                let count = status.staged.len() + status.unstaged.len();
                let mut parts = vec![];
                if let Some(stopped) = &self.stopped {
                    parts.push(format!("{} in progress", paused::name(stopped.kind)));
                }
                for (n, arrow) in [(ahead, "↑"), (behind, "↓")] {
                    if n > 0 {
                        parts.push(format!("{arrow}{n}"));
                    }
                }
                parts.push(match count {
                    0 => "No changes".to_owned(),
                    1 => "1 change".to_owned(),
                    n => format!("{n}{} changes", if data.truncated { "+" } else { "" }),
                });
                parts.join(" · ")
            }
            (Some(Err(_)), _) => "Unavailable".to_owned(),
            _ => "Reading…".to_owned(),
        }
    }

    /// One repository's section: its header, and its whole panel while it is unfolded. Says
    /// whether to open the workspace, and what the panel asked for.
    // shortcut: unfolded sections off screen are laid out too, cull them when many large
    // repositories in one folder make scrolling slow.
    pub(crate) fn section(
        &mut self,
        ui: &mut Ui,
        folder: &FolderRegistration,
        item: &AttachedWorktree,
        store: &Store,
        show_tree: &mut bool,
    ) -> (bool, Option<Activation>) {
        let worktree = &item.workspace.path;
        let switched = self.settle(ui.ctx(), worktree);
        self.poll_status(ui.ctx(), worktree);
        // Orca decides once, at the first status: later edits leave the choice alone.
        if self.unfolded.is_none()
            && let Some((_, status)) = &self.parsed
        {
            self.unfolded = Some(!status.staged.is_empty() || !status.unstaged.is_empty());
        }
        let unfolded = self.unfolded.unwrap_or(true);
        let (toggled, open) = header(ui, &title(item), &self.state(), Some(unfolded), true);
        if toggled {
            self.unfolded = Some(!unfolded);
        }
        if !unfolded {
            return (open, switched);
        }
        if self.status.result.is_none() {
            ui.add_space(8.0);
            ui.vertical_centered(crate::motion::spinner);
            ui.add_space(8.0);
            return (open, switched);
        }
        let target = PanelTarget::Section(folder, item);
        let asked = self.panel(ui, target, store, show_tree, None);
        (open, switched.or(asked))
    }
}
