//! A workspace's review range is separate from its checkout and the repository's
//! branch creation settings. A picker only publishes a verified, explicit choice.
use super::*;
use ruca_workspace::comparison::{self, Base, Scope};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Selection {
    pub(super) reference: Option<String>,
    pub(super) all_changes: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Target {
    pub base: Base,
    pub scope: Scope,
}

impl Selection {
    pub(super) fn target(&self, upstream: bool, scope: Scope) -> Target {
        let base = match &self.reference {
            Some(reference) => Base::Branch(reference.clone()),
            None if upstream => Base::Upstream,
            None => Base::Primary,
        };
        Target { base, scope }
    }

    pub(super) fn compare_button(&self, ui: &mut Ui, upstream: bool, load: &Load) -> bool {
        let reference = self.reference.as_deref().or_else(|| {
            load.requested
                .as_ref()
                .filter(|(_, _, target)| target.base == self.target(upstream, target.scope).base)
                .and(load.revision.as_ref().map(|rev| rev.reference.as_str()))
        });
        let name = reference.map(short).unwrap_or(if upstream {
            "branch upstream"
        } else {
            "repository default"
        });
        ui.add_sized(
            [ui.available_width().clamp(110.0, 400.0), 23.0],
            egui::Button::new(format!("Compare to {name}")).truncate(),
        )
        .on_hover_text(reference.unwrap_or("Change base ref"))
        .clicked()
    }
}

pub(super) fn short(reference: &str) -> &str {
    reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/remotes/"))
        .unwrap_or(reference)
}

fn label<'a>(reference: &'a str, others: &[String]) -> &'a str {
    if others
        .iter()
        .any(|other| other != reference && short(other) == short(reference))
    {
        reference
    } else {
        short(reference)
    }
}

pub(super) struct Picker {
    owner: PathBuf,
    id: egui::Id,
    focus: bool,
    composing: bool,
    pinned: Option<String>,
    primary: Option<Job<comparison::Defaults>>,
    detected: comparison::Defaults,
    query: String,
    changed: Option<Instant>,
    search: Option<Job<Vec<String>>>,
    results: Option<io::Result<Vec<String>>>,
    validation: Option<Job<String>>,
    error: Option<String>,
}

enum Decision {
    Waiting,
    Cancel,
    Select(Option<String>),
}

impl Picker {
    fn new(ctx: &egui::Context, worktree: &Path, pinned: Option<String>, upstream: bool) -> Self {
        let owner = worktree.to_owned();
        let path = owner.clone();
        Self {
            owner,
            id: egui::Id::new(Uuid::new_v4()),
            focus: true,
            composing: false,
            pinned,
            primary: Some(Job::start(ctx, move || {
                comparison::defaults(&path, upstream)
            })),
            detected: comparison::Defaults::default(),
            query: String::new(),
            changed: None,
            search: None,
            results: None,
            validation: None,
            error: None,
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.primary.as_ref().and_then(Job::poll) {
            self.detected = result.unwrap_or_default();
            self.primary = None;
        }
        if let Some(result) = self.search.as_ref().and_then(Job::poll) {
            self.results = Some(result);
            self.search = None;
        }
        if let Some(at) = self.changed {
            let wait = Duration::from_millis(200).saturating_sub(at.elapsed());
            if wait.is_zero() {
                let path = self.owner.clone();
                let query = self.query.clone();
                self.search = Some(Job::start(ctx, move || comparison::search(&path, &query)));
                self.changed = None;
            } else {
                ctx.request_repaint_after(wait);
            }
        }
    }

    fn show(&mut self, ctx: &egui::Context) -> Decision {
        self.poll(ctx);
        let mut select = None;
        let mut reset = false;
        let mut cancel = false;
        let mut ime = false;
        // Grow downward as results arrive. Recentering a changing list can
        // move a different branch under the user's pointer between frames.
        let top = ((ctx.screen_rect().height() - 460.0) * 0.5).max(12.0);
        let area =
            egui::Modal::default_area(self.id).anchor(egui::Align2::CENTER_TOP, vec2(0.0, top));
        let modal = egui::Modal::new(self.id)
            .area(area)
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 64.0).clamp(240.0, 500.0));
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading("Change Base Ref");
                ui.label("Pick the branch compare target for this workspace.");
                let busy = self.validation.is_some();
                let current = self.pinned.as_ref().or(self.detected.reference.as_ref());
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        reset = controls::ghost_button(
                            ui,
                            !busy && self.pinned.is_some(),
                            "Use Primary",
                        )
                        .on_hover_text("Follow Default compare base in Settings")
                        .clicked();
                        let summary = match current {
                            Some(reference) if self.pinned.is_some() => {
                                format!("Pinned · {}", short(reference))
                            }
                            Some(reference) => format!("Default · {}", short(reference)),
                            None if self.primary.is_some() => "Checking default branch…".into(),
                            None => "No default base ref".into(),
                        };
                        let info = ui.add(egui::Label::new(summary).truncate());
                        if let Some(reference) = current {
                            info.on_hover_text(reference);
                        }
                    });
                });
                let label_id = ui.label("Search branches by name...").id;
                let input = self.id.with("branches");
                let owns = self.focus || ui.memory(|m| m.has_focus(input));
                ime = controls::ime_navigation(ui, &mut self.composing, owns);
                let enter = !ime
                    && owns
                    && !busy
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                let field = ui
                    .add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut self.query)
                            .id(input)
                            .char_limit(comparison::SEARCH_QUERY_MAX_BYTES + 1)
                            .hint_text("Type at least two characters")
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(label_id);
                if std::mem::take(&mut self.focus) {
                    field.request_focus();
                }
                controls::keep_ime_focus(&field, self.composing);
                if field.changed() {
                    // Dropping the receiver prevents a superseded search from
                    // presenting candidates for the new query.
                    self.search = None;
                    self.results = None;
                    let too_long = self.query.len() > comparison::SEARCH_QUERY_MAX_BYTES;
                    self.error = too_long.then(|| "Search text exceeds 2 KiB.".into());
                    self.changed =
                        (!too_long && self.query.trim().chars().count() >= 2).then(Instant::now);
                    ctx.request_repaint();
                }
                if busy {
                    ui.label("Checking branch…");
                } else if self.changed.is_some() || self.search.is_some() {
                    ui.label("Searching branches…");
                } else if let Some(result) = &self.results {
                    match result {
                        Ok(items) if items.is_empty() => {
                            ui.label("No matching branches found.");
                        }
                        Ok(items) => {
                            egui::ScrollArea::vertical()
                                .id_salt(("base-choices", &self.query))
                                .max_height((ctx.screen_rect().height() - 285.0).clamp(50.0, 206.0))
                                .show(ui, |ui| {
                                    for reference in items {
                                        let name = label(reference, items);
                                        let active = current == Some(reference);
                                        let mut item =
                                            egui::Button::new(name).selected(active).truncate();
                                        if active {
                                            item = item.right_text("Current");
                                        }
                                        if ui
                                            .add_sized([ui.available_width(), 25.0], item)
                                            .on_hover_text(reference)
                                            .clicked()
                                            || (enter
                                                && (self.query.trim() == name
                                                    || self.query.trim() == reference))
                                        {
                                            select = Some(reference.clone());
                                        }
                                    }
                                });
                        }
                        Err(e) => {
                            ui.colored_label(ui.visuals().error_fg_color, e.to_string());
                            if ui.button("Retry").clicked() {
                                self.changed = Some(Instant::now());
                                ctx.request_repaint();
                            }
                        }
                    }
                }
                if enter
                    && select.is_none()
                    && self
                        .results
                        .as_ref()
                        .is_some_and(|r| r.as_ref().is_ok_and(|v| !v.is_empty()))
                {
                    self.error = Some("Choose a matching branch from the list.".into());
                }
                if self.detected.multiple_remotes {
                    ui.weak("Multiple remotes detected. Type a remote name or a full branch name such as upstream/main.");
                }
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    cancel = controls::ghost_button(ui, true, "Cancel").clicked();
                });
            });
        if cancel || (!ime && modal.should_close()) {
            return Decision::Cancel;
        }
        if reset {
            return Decision::Select(None);
        }
        if let Some(reference) = select {
            self.error = None;
            let path = self.owner.clone();
            self.validation = Some(Job::start(ctx, move || {
                comparison::validate(&path, &reference)?;
                Ok(reference)
            }));
        }
        if let Some(answer) = self.validation.as_ref().and_then(Job::poll) {
            self.validation = None;
            match answer {
                Ok(reference) => return Decision::Select(Some(reference)),
                Err(error) => {
                    self.error = Some(error.to_string());
                    self.focus = true;
                    self.results = None;
                    self.changed = Some(Instant::now());
                    ctx.request_repaint();
                }
            }
        }
        Decision::Waiting
    }
}

impl Review {
    pub(super) fn change_base(&mut self, ctx: &egui::Context, worktree: &Path) {
        let current = self
            .comparisons
            .get(worktree)
            .and_then(|s| s.reference.clone());
        self.base_picker = Some(Picker::new(ctx, worktree, current, self.upstream));
        ctx.request_repaint();
    }

    pub(crate) fn base_dialog(&mut self, ctx: &egui::Context, workspace: Option<&Path>) {
        let Some(mut dialog) = self.base_picker.take() else {
            return;
        };
        if workspace != Some(&dialog.owner) || self.worktree.as_deref() != workspace {
            return;
        }
        match dialog.show(ctx) {
            Decision::Waiting => {
                self.base_picker = Some(dialog);
                return;
            }
            Decision::Cancel => {}
            Decision::Select(reference) => {
                self.comparisons.entry(dialog.owner).or_default().reference = reference;
                self.branch_scope = Load::default();
                if self.view == ChangeView::Branch {
                    self.diff = Load::default();
                    self.patch = None;
                }
            }
        }
        ctx.request_repaint();
    }

    /// Orca lists staged, unstaged and untracked files in either scope.
    /// Committed rows come from HEAD so a local edit cannot hide a commit.
    pub(super) fn committed_section(
        &mut self,
        ui: &mut Ui,
        worktree: &Path,
        selection: &Selection,
        show_tree: bool,
        uncommitted_matches: bool,
        active_file: Option<&file::View>,
    ) -> Option<Activation> {
        let p = theme::palette(ui.ctx());
        let target = selection.target(self.upstream, Scope::CommittedFiles);
        self.branch_scope
            .poll(ui.ctx(), worktree, ChangeView::Branch, target);
        let mut clicked = None;
        let mut change_base = false;
        egui::Frame::new()
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| match &self.branch_scope.result {
                None => {
                    ui.vertical_centered(|ui| ui.spinner());
                }
                Some(Err(err)) => {
                    ui.colored_label(p.destructive, "Branch compare unavailable");
                    ui.label(egui::RichText::new(err.to_string()).size(12.0).weak());
                    ui.horizontal_wrapped(|ui| {
                        change_base = ui.button("Change Base Ref").clicked();
                        if ui.button("Retry").clicked() {
                            self.branch_scope.stale = true;
                            ui.ctx().request_repaint();
                        }
                    });
                }
                Some(Ok(patch)) => {
                    let Some(revision) = &self.branch_scope.revision else { return };
                    let mut files = committed_files(&patch.text);
                    let wanted = self.filter.trim().to_lowercase();
                    if !wanted.is_empty() {
                        files.retain(|change| change.path.to_lowercase().contains(&wanted)
                            || change.old.is_some_and(|old| old.to_lowercase().contains(&wanted)));
                    }
                    if files.is_empty() && !patch.truncated {
                        if wanted.is_empty() {
                            controls::empty_state(ui, "No committed changes since the base.");
                        } else if !uncommitted_matches {
                            self.no_matches(ui);
                        }
                        return;
                    }
                    ui.horizontal(|ui| {
                        Self::fold_button(ui, &mut self.folded, "Committed", "committed changes");
                        controls::category(ui, "Committed");
                        ui.weak(files.len().to_string());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if controls::small_icon_button(
                                ui,
                                Icon::Diff,
                                "View all committed changes",
                            )
                            .clicked()
                            {
                                clicked = Some(Activation::Changes);
                            }
                        });
                    });
                    if self.folded.contains("Committed") {
                        return;
                    }
                    let fill = RowFill {
                        hover: p.hover(p.sidebar),
                        current: p.sidebar_accent,
                    };
                    let mut last_folder = None;
                    for change in files.iter().take(MAX_ROWS) {
                        let CommittedFile { path, old, added, deleted } = *change;
                        let (text, indent) =
                            if show_tree && let Some((folder, name)) = path.rsplit_once('/') {
                                if last_folder != Some(folder) {
                                    Self::folder_row(ui, folder, fill, &p);
                                    last_folder = Some(folder);
                                }
                                (name, 18.0)
                            } else {
                                (path, 0.0)
                            };
                        let label = format!("Committed {path}");
                        let active = active_file.filter(|tab| {
                            tab.target.path == path
                                && matches!(&tab.target.source, file::Source::Committed(shown) if shown == revision)
                        });
                        let id = (worktree, &revision.reference, &revision.merge_base, &revision.head, path);
                        let (rect, response) = ui.push_id(id, |ui| {
                            controls::row(ui, 24.0, active.is_some(), true, fill, &label)
                        }).inner;
                        let response = if comparison::file::valid_path(path) {
                            crate::workbench::file_drop::row(response, worktree, Path::new(path), None)
                        } else { response };
                        let y = rect.center().y;
                        icons::paint(
                            ui.painter(),
                            Rect::from_center_size(
                                pos2(rect.left() + indent + 14.0, y),
                                vec2(13.0, 13.0),
                            ),
                            crate::file_icons::for_path(path),
                            p.muted_foreground,
                        );
                        let count = self.notes.get(worktree).into_iter().flatten()
                            .filter(|note| note.path == path && matches!(&note.source,
                                Some(file::Source::Committed(shown)) if shown == revision))
                            .count();
                        let edge = file::review_marks(ui, path, count, active.is_some_and(file::View::viewed),
                            rect.right() - 74.0, y);
                        controls::text(
                            ui,
                            pos2(rect.left() + indent + 26.0, y),
                            edge - rect.left() - indent - 26.0,
                            text,
                            theme::sans(13.0),
                            p.foreground,
                        );
                        ui.painter().text(
                            pos2(rect.right() - 8.0, y),
                            egui::Align2::RIGHT_CENTER,
                            format!("+{added} −{deleted}"),
                            theme::mono(10.5),
                            p.muted_foreground,
                        );
                        let open = |mode| Activation::Diff(file::Request {
                            mode,
                            target: file::Target {
                                path: path.to_owned(),
                                old_path: old.map(str::to_owned),
                                source: file::Source::Committed(revision.clone()),
                            },
                        });
                        response.context_menu(|ui| {
                            if let Some(mode) = file::view_menu(ui) {
                                clicked = Some(open(mode));
                            }
                            file::path_menu(ui, worktree, path);
                        });
                        let hover = old.map_or_else(|| path.to_owned(), |old| format!("{old} → {path}"));
                        let response = response.on_hover_text(hover);
                        if response.clicked() {
                            clicked = Some(open(file::Mode::from_click(&response, true)));
                        }
                    }
                    if patch.truncated || files.len() > MAX_ROWS {
                        ui.weak("Only the first part of the comparison is shown.");
                    }
                }
            });
        if change_base {
            self.change_base(ui.ctx(), worktree);
        }
        clicked
    }
}

struct CommittedFile<'a> {
    path: &'a str,
    old: Option<&'a str>,
    added: u32,
    deleted: u32,
}

/// Git numstat -z emits an empty filename followed by two separate names
/// for a rename. Only complete records can become clickable rows.
fn committed_files(text: &str) -> Vec<CommittedFile<'_>> {
    let Some((complete, _)) = text.rsplit_once('\0') else {
        return Vec::new();
    };
    let mut records = complete.split('\0');
    let mut files = Vec::new();
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, '\t');
        let (Some(added), Some(deleted), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            break;
        };
        let (old, path) = if path.is_empty() {
            let (Some(old), Some(new)) = (records.next(), records.next()) else {
                break;
            };
            (Some(old), new)
        } else {
            (None, path)
        };
        if comparison::file::valid_path(path) && old.is_none_or(comparison::file::valid_path) {
            files.push(CommittedFile {
                path,
                old,
                added: added.parse().unwrap_or(0),
                deleted: deleted.parse().unwrap_or(0),
            });
        }
    }
    files
}

#[cfg(test)]
mod tests;
