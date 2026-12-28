//! The parent status identifies gitlinks. Only expanded rows read a child,
//! and a child row can never join the parent's bulk operations.
use super::{
    Activation, ChangeView, Discard, Entry, Icon, Job, Path, Rect, RowFill, Status, Ui, controls,
    egui, file, icons, out_of_view, pos2, theme, vec2,
};
use ruca_workspace::index::{local_files::nested_repositories, submodule};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    io,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub(super) struct Key {
    path: String,
    staged: bool,
}

impl Key {
    fn new(path: &str, staged: bool) -> Self {
        Self {
            path: path.to_owned(),
            staged,
        }
    }
    fn scope(&self) -> &'static str {
        if self.staged { "staged" } else { "unstaged" }
    }
}

#[derive(Default)]
struct Children {
    serial: u64,
    result: Option<io::Result<submodule::Status>>,
}

/// The submodules among the changed paths, and the other repositories that hold some.
type Found = (HashSet<String>, BTreeSet<String>);

#[derive(Default)]
pub(super) struct Modules {
    identified: Option<u64>,
    /// These and the next are kept while they are read again: one of them that is offered for a
    /// discard would refuse them all.
    roots: HashSet<String>,
    /// Folders with listed files that are repositories of their own.
    nested: BTreeSet<String>,
    identifying: Option<(u64, Job<Found>)>,
    expanded: BTreeMap<Key, Children>,
    pending: Option<(Key, u64, Job<submodule::Status>)>,
    serial: u64,
}

fn candidate(e: &Entry, staged: bool) -> bool {
    // Of a submodule, an unstaged `T` says that a file has taken its place.
    e.conflict.is_none() && !matches!(e.code, 'D' | 'U') && (staged || e.code != 'T')
}

impl Modules {
    pub(super) fn poll(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        generation: u64,
        status: &Status,
    ) {
        if let Some((at, job)) = &self.identifying
            && let Some(result) = job.poll()
        {
            if *at == generation {
                self.identified = Some(generation);
                (self.roots, self.nested) = result.unwrap_or_default();
                self.expanded.retain(|key, value| {
                    // A listed file may keep its name through an index change.
                    // An old result must not be installed after this refresh.
                    value.result = None;
                    self.serial += 1;
                    value.serial = self.serial;
                    let rows = if key.staged {
                        &status.staged
                    } else {
                        &status.unstaged
                    };
                    self.roots.contains(&key.path)
                        && rows
                            .iter()
                            .any(|e| candidate(e, key.staged) && e.path == key.path)
                });
            }
            self.identifying = None;
        }
        if self.identified != Some(generation) && self.identifying.is_none() {
            let staged = status.staged.iter().filter(|e| candidate(e, true));
            let unstaged = status.unstaged.iter().filter(|e| candidate(e, false));
            let names: Vec<_> = staged.chain(unstaged).map(|e| e.path.clone()).collect();
            let rows = status.unstaged.iter().filter(|e| e.conflict.is_none());
            let files: Vec<_> = rows.map(|e| e.path.clone()).collect();
            if names.is_empty() && files.is_empty() {
                self.identified = Some(generation);
                self.roots.clear();
                self.nested.clear();
                self.expanded.clear();
            } else {
                let dir = path.to_owned();
                self.identifying = Some((
                    generation,
                    Job::on(ctx, path, move || {
                        let nested = nested_repositories(&dir, &files);
                        Ok((submodule::tracked(&dir, names).unwrap_or_default(), nested))
                    }),
                ));
            }
        }
        if let Some((key, serial, job)) = &self.pending
            && let Some(result) = job.poll()
        {
            if self.identified == Some(generation)
                && let Some(children) = self.expanded.get_mut(key)
                && *serial == children.serial
            {
                children.result = Some(result);
            }
            self.pending = None;
        }
        // At most one read in flight across staged and unstaged sections.
        if self.identified == Some(generation)
            && self.pending.is_none()
            && let Some((key, rows)) = self.expanded.iter().find(|(_, rows)| rows.result.is_none())
        {
            let dir = path.to_owned();
            let read = key.clone();
            self.pending = Some((
                key.clone(),
                rows.serial,
                Job::on(ctx, path, move || {
                    submodule::expanded_status(&dir, Path::new(&read.path), read.staged)
                }),
            ));
        }
    }

    pub(super) fn key(&self, entry: &Entry, view: ChangeView) -> Option<Key> {
        let staged = view == ChangeView::Staged;
        (candidate(entry, staged) && self.roots.contains(&entry.path))
            .then(|| Key::new(&entry.path, staged))
    }

    /// The repository of its own that holds this file, if one does.
    fn nested_in(&self, entry: &Entry) -> Option<&String> {
        self.nested.iter().find(|folder| {
            let rest = entry.path.strip_prefix(folder.as_str());
            rest.is_some_and(|rest| rest.starts_with('/'))
        })
    }

    /// Why a discard cannot take this unstaged row, if so. The changes of a submodule or a nested
    /// repository are its own to discard, and one among several paths would refuse them all.
    pub(super) fn undiscardable(&self, entry: &Entry) -> Option<&'static str> {
        if self.key(entry, ChangeView::Unstaged).is_some() {
            Some("This is a submodule. Discard its changes in the submodule itself.")
        } else if self.nested_in(entry).is_some() {
            Some("This file is in a Git repository of its own. Discard its changes there.")
        } else {
            None
        }
    }

    pub(super) fn discardable(&self, entry: &Entry) -> bool {
        self.undiscardable(entry).is_none()
    }

    /// The discard of the rows that one can take, and the nested repositories it leaves alone.
    pub(super) fn discard<'a>(&self, rows: impl Iterator<Item = &'a Entry>) -> Discard {
        let mut discard = Discard::default();
        for row in rows {
            if self.discardable(row) {
                discard.paths.extend(row.paths());
                if row.code == 'M' {
                    discard.modified.push(row.path.clone().into());
                }
            }
            discard.kept.extend(self.nested_in(row).cloned());
        }
        discard
    }

    /// Whether it is still to be found out which rows are repositories of their own.
    pub(super) fn looking(&self) -> bool {
        self.identifying.is_some()
    }

    /// Takes back out of `discard` what was found to be one, or in one, after it was asked for.
    pub(super) fn leave_out(&self, discard: &mut Discard, rows: &[Entry]) {
        for row in rows.iter().filter(|row| !self.discardable(row)) {
            let own = row.paths();
            if discard.paths.iter().any(|path| own.contains(path)) {
                let repository = self.nested_in(row).unwrap_or(&row.path);
                discard.kept.insert(repository.clone());
                discard.paths.retain(|path| !own.contains(path));
                discard.modified.retain(|path| !own.contains(path));
            }
        }
    }

    pub(super) fn disclosure(&mut self, ui: &mut Ui, key: &Key, row: Rect, x: f32) {
        let open = self.expanded.contains_key(key);
        let bounds = Rect::from_center_size(pos2(x + 6., row.center().y), vec2(18., 22.));
        let hit = ui.interact(
            bounds,
            ui.id().with(("submodule", key)),
            egui::Sense::click(),
        );
        let icon = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let p = theme::palette(ui.ctx());
        if hit.hovered() || hit.has_focus() {
            ui.painter().rect_filled(bounds, 3, p.pill_hover());
        }
        icons::paint(
            ui.painter(),
            Rect::from_center_size(bounds.center(), vec2(13., 13.)),
            icon,
            p.foreground,
        );
        let verb = if open { "Collapse" } else { "Expand" };
        let label = format!("{verb} {} submodule {}", key.scope(), key.path);
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
        if hit.on_hover_text(label).clicked() {
            if open {
                self.expanded.remove(key);
            } else {
                self.serial += 1;
                self.expanded.insert(
                    key.clone(),
                    Children {
                        serial: self.serial,
                        result: None,
                    },
                );
            }
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn children(
        &mut self,
        ui: &mut Ui,
        key: &Key,
        worktree: &Path,
        active: Option<&file::View>,
        fill: RowFill,
    ) -> Option<Activation> {
        let children = self.expanded.get_mut(key)?;
        let mut retry = false;
        let mut ask = None;
        ui.push_id(("children", worktree, key), |ui| {
            let p = theme::palette(ui.ctx());
            match &children.result {
                None => {
                    ui.weak("Loading submodule changes…");
                }
                Some(Err(error)) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(p.destructive, "Could not load submodule")
                            .on_hover_text(error.to_string());
                        retry = ui.small_button("Retry").clicked();
                    });
                }
                Some(Ok(status)) => {
                    if status.entries.is_empty() && !status.truncated() {
                        ui.weak("No changes inside this submodule");
                    }
                    for entry in &status.entries {
                        if out_of_view(ui, status.entries.len(), 24.0) {
                            continue;
                        }
                        let target = entry.comparison(&key.path, key.staged);
                        let full = format!("{}/{}", key.path, entry.path());
                        let current =
                            active.is_some_and(|tab| target.as_ref() == Some(&tab.target));
                        let kind = entry.status();
                        let source = target.as_ref().map(|t| &t.source);
                        let area = match source {
                            Some(file::Source::Submodule { view, .. }) => {
                                use ruca_workspace::comparison::file::SubmoduleView;
                                match view {
                                    SubmoduleView::Commits { .. } => "Commits",
                                    SubmoduleView::Index => "Staged",
                                    SubmoduleView::Untracked => "Untracked",
                                    SubmoduleView::Working => "Unstaged",
                                }
                            }
                            _ if kind == "conflicted" => "Conflict",
                            _ => "Unavailable",
                        };
                        let name = format!("{area} · {full}");
                        let (rect, response) = ui
                            .push_id((&name, kind), |ui| {
                                controls::row(ui, 24., current, target.is_some(), fill, &name)
                            })
                            .inner;
                        let response = if target.is_some() && kind != "deleted" {
                            crate::workbench::file_drop::row(
                                response,
                                worktree,
                                Path::new(&full),
                                None,
                            )
                        } else {
                            response
                        };
                        let mid = rect.center().y;
                        icons::paint(
                            ui.painter(),
                            Rect::from_center_size(pos2(rect.left() + 33., mid), vec2(12., 12.)),
                            crate::file_icons::for_path(entry.path()),
                            p.muted_foreground,
                        );
                        controls::text(
                            ui,
                            pos2(rect.left() + 45., mid),
                            (rect.width() - 119.).max(0.),
                            entry.path(),
                            theme::sans(12.),
                            p.foreground,
                        );
                        ui.painter().text(
                            pos2(rect.right() - 8., mid),
                            egui::Align2::RIGHT_CENTER,
                            area,
                            theme::sans(10.5),
                            p.muted_foreground,
                        );
                        let response =
                            response.on_hover_text(format!("{full}\n{kind} · read-only"));
                        let Some(target) = target else { continue };
                        if response.clicked() {
                            ask = Some(Activation::Diff(file::Request {
                                target: target.clone(),
                                mode: file::Mode::from_click(&response, true),
                            }));
                        }
                        response.context_menu(|ui| {
                            if let Some(mode) = file::view_menu(ui) {
                                ask = Some(Activation::Diff(file::Request {
                                    target: target.clone(),
                                    mode,
                                }));
                                ui.close();
                            }
                            if file::path_menu(ui, worktree, &full) {
                                ask = Some(Activation::Explorer(full.clone().into()));
                            }
                        });
                    }
                    if status.truncated() {
                        ui.weak("More submodule changes were omitted");
                    }
                }
            }
        });
        if retry {
            children.result = None;
            ui.ctx().request_repaint();
        }
        ask
    }
}
