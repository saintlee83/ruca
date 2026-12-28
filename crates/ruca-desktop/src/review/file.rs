//! Each file diff owns its read, presentation and review state. A tab key
//! identifies a path in one source, including frozen commits for branch rows.
use super::{Activation, Ask, ChangeView, Changes, DiffView, Entry, Job, Note, Review};
use crate::{controls, icons::Icon};
use eframe::egui::{self, Ui};
pub(crate) use ruca_workspace::comparison::file::{Source, Target};
use ruca_workspace::spelling;
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Preview,
    Permanent,
    Right,
}

pub(crate) struct Request {
    pub target: Target,
    pub mode: Mode,
}

impl Mode {
    pub(super) fn from_click(hit: &egui::Response, committed: bool) -> Self {
        let held = hit.ctx.input(|i| i.modifiers);
        // Command/Shift have a bulk-selection meaning on the editable rows.
        if held.alt || (committed && (held.command || held.shift)) {
            Self::Right
        } else if hit.double_clicked() {
            Self::Permanent
        } else {
            Self::Preview
        }
    }
}

impl Entry {
    pub(super) fn source(&self, view: ChangeView) -> Source {
        if self.code == 'U' {
            Source::Untracked
        } else if view == ChangeView::Staged {
            Source::Staged
        } else {
            Source::Unstaged
        }
    }

    pub(super) fn open(&self, view: ChangeView, mode: Mode) -> Activation {
        if self.conflict.is_some() {
            return Activation::Conflicts;
        }
        Activation::Diff(Request {
            target: Target {
                path: self.path.clone(),
                old_path: self.old_path.clone(),
                source: self.source(view),
            },
            mode,
        })
    }
}

/// The unstaged or staged change of the file at `path`, as Source Control lists it.
pub(crate) fn changed(worktree: &Path, path: &str, staged: bool) -> io::Result<Target> {
    let list = super::comparison::file::status(worktree)?;
    // A capped read may end partway through a pathname.
    let text = list.text.rsplit_once('\0').map_or("", |(text, _)| text);
    let status = super::parse_status(text);
    let (entries, view, name) = if staged {
        (&status.staged, ChangeView::Staged, "staged")
    } else {
        (&status.unstaged, ChangeView::Unstaged, "unstaged")
    };
    let named = |entry: &&super::Entry| entry.path == path;
    // It can be typed in other letter case than Git has, or in parts.
    let one = |entry: &&super::Entry| {
        spelling::one_file(worktree, Path::new(&entry.path), Path::new(path))
    };
    let found = entries.iter().find(named);
    let Some(entry) = found.or_else(|| entries.iter().find(one)) else {
        return Err(io::Error::other(if list.truncated {
            format!("{path} was not found among the first changes; there are too many to list.")
        } else {
            format!("{path} has no {name} changes.")
        }));
    };
    match entry.open(view, Mode::Permanent) {
        Activation::Diff(request) => Ok(request.target),
        _ => Err(io::Error::other(format!(
            "{path} has a merge conflict. Settle it in Ruca's Conflicts tab first."
        ))),
    }
}

pub(super) fn view_menu(ui: &mut Ui) -> Option<Mode> {
    let mode = if controls::menu_item(ui, Icon::Diff, "View").clicked() {
        Mode::Preview
    } else if controls::menu_item(ui, Icon::SplitRight, "Open to the Side").clicked() {
        Mode::Right
    } else {
        return None;
    };
    ui.close();
    Some(mode)
}

/// Whether Ruca's own explorer was asked for, as Orca's words for it mean.
pub(crate) fn path_menu(ui: &mut Ui, worktree: &Path, path: &str) -> bool {
    let full = worktree.join(path);
    if ui.button("Copy Path").clicked() {
        crate::toast::copy(ui.ctx(), full.display().to_string(), "path");
        ui.close();
    }
    if ui.button("Copy Relative Path").clicked() {
        crate::toast::copy(ui.ctx(), path.to_owned(), "relative path");
        ui.close();
    }
    let there = crate::watch::known(ui.ctx(), worktree, "entry", full.clone(), |path| {
        path.symlink_metadata().is_ok()
    });
    let reveal = ui
        .add_enabled(there, egui::Button::new(crate::sidebar::REVEAL))
        .on_disabled_hover_text("This file is not in the workspace now.");
    if reveal.clicked() {
        crate::sidebar::reveal(ui.ctx(), &full);
        ui.close();
    }
    let explorer = ui.button("Open in File Explorer").clicked();
    if explorer {
        ui.close();
    }
    explorer
}

/// Draw to the left of line counts and return the available edge for text.
pub(super) fn review_marks(
    ui: &Ui,
    path: &str,
    notes: usize,
    viewed: bool,
    mut x: f32,
    y: f32,
) -> f32 {
    if notes == 0 && !viewed {
        return x;
    }
    let p = crate::theme::palette(ui.ctx());
    let icon = |name, color, right| {
        crate::icons::paint(
            ui.painter(),
            egui::Rect::from_center_size(egui::pos2(right - 8.0, y), egui::vec2(12.0, 12.0)),
            name,
            color,
        );
    };
    if viewed {
        icon(Icon::Check, p.git_added, x);
        x -= 17.0;
    }
    if notes > 0 {
        let number = ui.painter().text(
            egui::pos2(x - 3.0, y),
            egui::Align2::RIGHT_CENTER,
            notes,
            crate::theme::mono(10.5),
            p.muted_foreground,
        );
        icon(Icon::Chat, p.muted_foreground, number.left());
        let title = if notes == 1 {
            "review note"
        } else {
            "review notes"
        };
        let label = format!("{path} · {notes} {title}");
        let hit = ui.interact(
            egui::Rect::from_min_max(
                egui::pos2(number.left() - 16.0, y - 8.0),
                egui::pos2(x, y + 8.0),
            ),
            ui.next_auto_id().with(("review-note-count", path)),
            egui::Sense::hover(),
        );
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &label));
        hit.on_hover_text(label);
        x = number.left() - 20.0;
    }
    x
}

pub(crate) struct View {
    pub target: Target,
    pub preview: bool,
    key: String,
    owner: Option<PathBuf>,
    generation: Option<u64>,
    pending: Option<Job<Changes>>,
    patch: Option<io::Result<DiffView>>,
    truncated: bool,
}

impl View {
    pub fn new(target: Target, preview: bool) -> Box<Self> {
        // A rename's source can change on the next index read. The target
        // path and source identify the reusable tab, without delimiter ambiguity.
        let key = format!(
            "diff:{}",
            serde_json::to_string(&(&target.source, &target.path)).unwrap()
        );
        Box::new(Self {
            target,
            key,
            preview,
            owner: None,
            generation: None,
            pending: None,
            patch: None,
            truncated: false,
        })
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn title(&self) -> String {
        let name = self
            .target
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&self.target.path);
        if let Source::Commit(id) = &self.target.source {
            return format!("{name} ({})", id.get(..8).unwrap_or(id));
        }
        format!("{name} ({})", self.scope())
    }

    fn scope(&self) -> &'static str {
        match &self.target.source {
            Source::Staged => "Staged",
            Source::Unstaged => "Unstaged",
            Source::Untracked => "Untracked",
            Source::Committed(_) => "Committed",
            Source::Commit(_) => "Commit",
            Source::Submodule { staged: true, .. } => "Staged submodule",
            Source::Submodule { view, .. } => {
                use ruca_workspace::comparison::file::SubmoduleView;
                match view {
                    SubmoduleView::Index => "Submodule index",
                    SubmoduleView::Working => "Submodule changes",
                    SubmoduleView::Untracked => "Submodule untracked",
                    SubmoduleView::Commits { .. } => "Submodule commits",
                }
            }
        }
    }

    pub fn reload(&mut self) {
        self.generation = None;
        self.pending = None;
    }

    #[cfg(test)]
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// The note being written on it.
    pub fn unfinished(&self) -> Option<Note> {
        let mut note = self.patch.as_ref()?.as_ref().ok()?.unfinished()?;
        note.source = Some(self.target.source.clone());
        Some(note)
    }

    #[cfg(test)]
    pub(super) fn begin(&mut self, note: Note) {
        self.patch = Some(Ok(DiffView::noting_on(note)));
    }

    pub fn viewed(&self) -> bool {
        self.patch
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .is_some_and(DiffView::file_viewed)
    }

    fn poll(&mut self, ctx: &egui::Context, workspace: &Path, generation: u64) {
        if self.owner.as_deref() != Some(workspace) {
            self.reload();
            self.patch = None;
            self.owner = Some(workspace.to_owned());
        }
        let reading = self.pending.is_some();
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            // The patch stays while its disk does not answer, and is asked for again.
            let kept = matches!(self.patch, Some(Ok(_)));
            if kept && result.is_err() && ruca_workspace::reach::silent(workspace) {
                self.generation = None;
                return ctx.request_repaint();
            }
            // A newer write supersedes an in-flight read. Coalesce refreshes
            // and never publish the obsolete patch, even for a single frame.
            if self.generation == Some(generation) {
                let same = self
                    .patch
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .zip(result.as_ref().ok())
                    .is_some_and(|(view, data)| {
                        !self.truncated && !data.truncated && view.matches_patch(&data.text)
                    });
                if same {
                    if let Some(Ok(view)) = &mut self.patch {
                        view.reread_pictures();
                    }
                } else {
                    let mut old = self.patch.take().and_then(Result::ok);
                    self.patch = Some(result.map(|data| {
                        self.truncated = data.truncated;
                        let mut view = DiffView::for_file(data.text, &self.target.path);
                        view.notes = true;
                        view.editable(&self.target.source);
                        view.truncated = data.truncated;
                        view.compare_pictures(workspace, &self.target.source);
                        if matches!(self.target.source, Source::Unstaged | Source::Untracked) {
                            view.previews = Some(workspace.to_owned());
                        }
                        if let Some(old) = &mut old {
                            view.stay(old);
                            view.carry_note(old);
                            view.keep_pictures(old);
                            view.keep_search(old);
                        }
                        view
                    }));
                }
            }
        }
        // The patch is hidden while it is read again, which would end a drag over it.
        if self.generation != Some(generation)
            && self.pending.is_none()
            && (reading || self.patch.is_none() || !super::pointer_held(ctx))
        {
            let target = self.target.clone();
            let path = workspace.to_owned();
            self.generation = Some(generation);
            self.pending = Some(Job::on(ctx, workspace, move || target.read(&path)));
        }
    }
}

impl Review {
    pub(crate) fn show_file(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        file: &mut View,
        focused: bool,
        terminals: &[(ruca_sessions::Uuid, String)],
    ) -> Option<Ask> {
        self.enter(path);
        file.poll(ui.ctx(), path, self.file_generation);
        let (mut ask, mut explorer) = (None, None);
        let mut refresh = false;
        ui.push_id((path, file.key.clone()), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(file.scope());
                if let Source::Submodule { root, .. } = &file.target.source {
                    ui.weak(root)
                        .on_hover_text("Read-only submodule comparison");
                }
                if let Source::Commit(id) = &file.target.source {
                    ui.monospace(id.get(..10).unwrap_or(id)).on_hover_text(id);
                }
                if let Source::Committed(revision) = &file.target.source {
                    ui.weak(format!(
                        "{} · {}…{}",
                        super::base_ref::short(&revision.reference),
                        revision.merge_base.get(..8).unwrap_or_default(),
                        revision.head.get(..8).unwrap_or_default()
                    ))
                    .on_hover_text(format!(
                        "{}\n{}…{}",
                        revision.reference, revision.merge_base, revision.head
                    ));
                }
                ui.checkbox(&mut self.split, "Side by side");
                refresh =
                    controls::small_icon_button(ui, Icon::Refresh, "Refresh file diff").clicked();
                if file.pending.is_some() {
                    crate::motion::spinner(ui);
                }
            });
            let label = file.target.old_path.as_ref().map_or_else(
                || file.target.path.clone(),
                |old| format!("{old} → {}", file.target.path),
            );
            ui.add(egui::Label::new(format!("File · {label}")).truncate())
                .on_hover_text(&label)
                .context_menu(|ui| {
                    if path_menu(ui, path, &file.target.path) {
                        explorer = Some(Ask::Explorer(PathBuf::from(&file.target.path)));
                    }
                });
            if let Some(notes) = self.notes.get_mut(path) {
                ask = Self::notes_strip(ui, path, notes, terminals, Some(&file.target));
            }
            if file.pending.is_some() {
                if let Some(Ok(view)) = &mut file.patch {
                    view.waiting_for_patch(ui, focused);
                }
                // A changed, deleted or restaged file must not offer the old
                // patch's line actions before its current read has completed.
                return;
            }
            match &mut file.patch {
                None => {}
                Some(Err(e)) => {
                    ui.colored_label(ui.visuals().error_fg_color, e.to_string());
                    refresh |= ui.button("Retry").clicked();
                }
                Some(Ok(view)) if view.matches_patch("") => {
                    controls::empty_state(ui, "No changes for this file in this comparison.");
                }
                Some(Ok(view)) => {
                    if file.truncated {
                        ui.weak("Showing the first 256 KiB.");
                    }
                    view.split = self.split;
                    view.edits.unsaved = self.unsaved.contains(&file.target.path);
                    view.file_controls(ui);
                    if let Some(mut note) = view.show_active(ui, focused) {
                        note.source = Some(file.target.source.clone());
                        file.preview = false;
                        self.notes.entry(path.to_owned()).or_default().push(note);
                    }
                    if let Some(file_path) = view.previewed.take() {
                        file.preview = false;
                        ask = Some(Ask::Preview(PathBuf::from(file_path)));
                    }
                    if let Some(edit) = view.take_edit(ui.ctx()) {
                        file.preview = false;
                        ask = Some(Ask::Edit(edit));
                    }
                }
            }
        });
        if refresh {
            file.reload();
            ui.ctx().request_repaint();
        }
        explorer.or(ask)
    }
}
