//! Group folders own their files and tabs. Git controls always receive the
//! selected attached checkout, never the outer folder as a fallback.
use super::*;
use crate::{
    Project, Store,
    job::Job,
    review::{Activation, PanelTarget, sections},
    watch::Watch,
};
use ruca_workspace::folders::{AttachedWorktree, FolderRegistration, WorktreeList};
use same_file::Handle;

#[cfg(test)]
mod tests;

struct Snapshot {
    registration: FolderRegistration,
    rows: WorktreeList,
    keep_selection: bool,
}

#[derive(Default)]
pub(crate) struct Panel {
    path: Option<PathBuf>,
    owner: Option<Handle>,
    has_attachments: bool,
    refresh: bool,
    pending: Option<Job<Snapshot>>,
    snapshot: Option<Snapshot>,
    selected: Option<PathBuf>,
    watching: Vec<(AttachedWorktree, Watch)>,
    error: Option<String>,
}

pub(crate) struct Visit {
    folder: FolderRegistration,
    pub(crate) item: AttachedWorktree,
    action: Option<Activation>,
}

enum Ask {
    Refresh,
    Create(Project),
    Change(AttachedWorktree, bool),
    Open(AttachedWorktree),
}

/// Which folder is at `path`, or that its disk does not answer.
fn owner(path: &Path) -> io::Result<Option<Handle>> {
    let at = path.to_owned();
    ruca_workspace::reach::within(path, move || Handle::from_path(at).ok())
}

impl Panel {
    /// A catalog refresh reopens the explorer even when the user stayed in
    /// the same folder. Retain the choice only for that directory and grant.
    pub(crate) fn revisit(&mut self, store: &Store, path: &Path) -> bool {
        let Ok(owner) = owner(path) else {
            // A disk that does not answer says nothing about another folder there.
            let retained = self.path.as_deref() == Some(path);
            if !retained {
                *self = Self::default();
            }
            self.path = Some(path.to_owned());
            self.refresh = true;
            return retained;
        };
        let same = self.path.as_deref() == Some(path) && owner.is_some() && self.owner == owner;
        let known = self
            .snapshot
            .as_ref()
            .filter(|_| same)
            .and_then(|s| store.folder_has_attachments(&s.registration).ok());
        let retained = same && (self.snapshot.is_none() || known.is_some());
        if !retained {
            *self = Self::default();
        }
        self.path = Some(path.to_owned());
        self.owner = owner;
        self.has_attachments = known.unwrap_or_else(|| {
            store
                .folder_registration(path)
                .and_then(|reg| store.folder_has_attachments(&reg))
                .unwrap_or(false)
        });
        if !self.has_attachments {
            // The last link can be removed in another window. In a plain
            // folder the panel may no longer be visible to poll a new list.
            self.selected = None;
            self.watching.clear();
            self.snapshot = None;
        }
        self.refresh = true;
        retained
    }

    /// The attached checkouts under `workspace` that are watched apart from it.
    pub(crate) fn watches(
        &mut self,
        workspace: Option<&Path>,
    ) -> impl Iterator<Item = (&Path, &mut Watch)> {
        let open = self.path.as_deref() == workspace;
        let watching = self.watching.iter_mut().filter(move |_| open);
        watching.map(|(item, watch)| (item.workspace.path.as_path(), watch))
    }

    fn follow_attached(&mut self, ctx: &egui::Context, folder: &Path, enabled: bool) {
        if self.pending.is_some() {
            return;
        }
        let rows = self.snapshot.iter().flat_map(|s| &s.rows.attached);
        let mut wanted = rows.filter(|item| {
            enabled && (!item.workspace.is_main || !item.workspace.path.starts_with(folder))
        });
        self.watching
            .retain(|(known, _)| wanted.clone().any(|item| item.same_attachment(known)));
        // Watch::start also follows the linked checkout's private Git
        // directory and shared refs. Never replace the folder's own watcher.
        // One a frame, so that many attachments do not hold up the window.
        if let Some(item) = wanted.find(|item| {
            let mut known = self.watching.iter();
            !known.any(|(known, _)| item.same_attachment(known))
        }) {
            let watch = Watch::start(ctx, &item.workspace.path);
            self.watching.push((item.clone(), watch));
            ctx.request_repaint();
        }
    }

    /// Whether Source Control lists several repositories at once.
    fn stacked(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| {
            !s.rows.attached.is_empty() && s.rows.attached.len() + s.rows.missing.len() > 1
        })
    }

    fn read(
        &mut self,
        ctx: &egui::Context,
        store: &Store,
        path: &Path,
        change: Option<(AttachedWorktree, bool)>,
    ) {
        let path = path.to_owned();
        if self.path.as_ref() != Some(&path) {
            *self = Self::default();
            self.owner = owner(&path).ok().flatten();
        }
        self.path = Some(path.clone());
        self.refresh = false;
        self.error = None;
        let store = store.clone();
        let old = self.snapshot.as_ref().map(|s| s.registration.clone());
        let previous = self.snapshot.as_ref().and_then(|s| {
            s.rows
                .attached
                .iter()
                .find(|item| Some(&item.workspace.path) == self.selected.as_ref())
                .map(|item| (s.registration.clone(), item.clone()))
        });
        self.pending = Some(Job::start(ctx, move || {
            if let Some((item, attach)) = change {
                let current =
                    old.ok_or_else(|| io::Error::other("Refresh the folder workspace first."))?;
                store.set_folder_attachment(&current, &item, attach)?;
            }
            let registration = store.folder_registration(&path)?;
            let rows = store.folder_worktrees(&registration)?;
            let keep_selection =
                previous.is_none_or(|(prior, item)| store.verify_attachment(&prior, &item).is_ok());
            Ok(Snapshot {
                registration,
                rows,
                keep_selection,
            })
        }));
    }

    fn poll(&mut self, ctx: &egui::Context, store: &Store, path: &Path) {
        if self.path.as_deref() != Some(path) || (self.refresh && self.pending.is_none()) {
            self.read(ctx, store, path, None);
        }
        let Some(reply) = self.pending.as_ref().and_then(Job::poll) else {
            return;
        };
        self.pending = None;
        match reply {
            Ok(snapshot) => {
                self.has_attachments = !snapshot.rows.attached.is_empty();
                if !snapshot.keep_selection
                    || !snapshot
                        .rows
                        .attached
                        .iter()
                        .any(|w| Some(&w.workspace.path) == self.selected.as_ref())
                {
                    self.watching.clear();
                    self.selected = snapshot
                        .rows
                        .attached
                        .first()
                        .map(|i| i.workspace.path.clone());
                }
                self.snapshot = Some(snapshot);
            }
            Err(error) => {
                self.watching.clear();
                self.selected = None;
                self.snapshot = None;
                self.error = Some(error.to_string());
            }
        }
        if self.refresh {
            self.read(ctx, store, path, None);
        }
    }

    pub(crate) fn selected(&self, path: &Path) -> Option<&AttachedWorktree> {
        if self.pending.is_some() || self.path.as_deref() != Some(path) {
            return None;
        }
        self.snapshot
            .as_ref()?
            .rows
            .attached
            .iter()
            .find(|item| Some(&item.workspace.path) == self.selected.as_ref())
    }

    fn header(&mut self, ui: &mut Ui, activity: Activity) -> Option<Ask> {
        let p = theme::palette(ui.ctx());
        let mut ask = None;
        let count = self
            .snapshot
            .as_ref()
            .map_or(0, |s| s.rows.attached.len() + s.rows.missing.len());
        controls::bar(ui, 30., 10., p.sidebar, |ui| {
            if self.pending.is_some() {
                crate::motion::spinner(ui);
                ui.label("Reading worktrees…");
                return;
            }
            ui.label(
                egui::RichText::new(format!(
                    "{count} attached worktree{}",
                    if count == 1 { "" } else { "s" }
                ))
                .size(12.)
                .strong(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if controls::small_icon_button(ui, Icon::Refresh, "Refresh attached worktrees")
                    .clicked()
                {
                    ask = Some(Ask::Refresh);
                }
            });
        });
        if let Some(error) = &self.error {
            ui.colored_label(p.destructive, error);
        }
        if self.pending.is_some() {
            return ask;
        }
        let Some(snapshot) = self.snapshot.as_ref() else {
            return ask;
        };
        let rows = &snapshot.rows;
        let stacked = activity == Activity::SourceControl && self.stacked();
        // An attached repository says it in its own section.
        let failures = rows.failures.iter().filter(|(failed, _)| {
            let mut missing = rows.missing.iter();
            !(stacked && missing.any(|(own, path, _)| path == failed || own.path == *failed))
        });
        for (path, failure) in failures.take(3) {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("Couldn’t read {}", path.display()))
                        .color(p.destructive),
                )
                .truncate(),
            )
            .on_hover_text(failure);
        }
        if rows.attached.is_empty() {
            ui.add_space(10.);
            controls::empty_state(ui, "No attached worktrees yet");
        }
        if activity == Activity::Attached || rows.attached.is_empty() {
            egui::Frame::new().inner_margin(8).show(ui,|ui|{
                ui.horizontal_wrapped(|ui|{
                    ui.add_enabled_ui(!rows.available.is_empty(),|ui|{
                        ui.menu_button("Attach worktree",|ui|{
                            egui::ScrollArea::vertical().max_height(320.).show(ui,|ui|{
                                for item in &rows.available {
                                    let label=format!("{} · {}",item.project.name,item.name);
                                    if ui.button(label).on_hover_text(item.workspace.path.display().to_string()).clicked(){
                                        ask=Some(Ask::Change(item.clone(),true));
                                        ui.close();
                                    }
                                }
                            });
                        });
                    });
                    ui.add_enabled_ui(!rows.projects.is_empty(),|ui|{
                        ui.menu_button("New worktree",|ui|{
                            for project in &rows.projects {
                                if ui.button(&project.name).on_hover_text(project.path.display().to_string()).clicked(){
                                    ask=Some(Ask::Create(project.clone()));
                                    ui.close();
                                }
                            }
                        });
                    });
                });
                if rows.projects.is_empty(){
                    ui.weak("Add a Git project to this group or register a repository inside the folder.");
                }
            });
            egui::ScrollArea::vertical()
                .id_salt("attached-worktrees")
                .show(ui, |ui| {
                    for item in &rows.attached {
                        ui.push_id(&item.workspace.path, |ui| {
                            egui::Frame::new().inner_margin(10).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let label = format!("{} · {}", item.project.name, item.name);
                                    if ui
                                        .add_sized(
                                            [(ui.available_width() - 38.).max(40.), 24.],
                                            egui::Button::new(label).truncate().frame(false),
                                        )
                                        .on_hover_text("Open this workspace")
                                        .clicked()
                                    {
                                        ask = Some(Ask::Open(item.clone()));
                                    }
                                    if controls::small_icon_button(
                                        ui,
                                        Icon::Minus,
                                        "Detach worktree",
                                    )
                                    .on_hover_text("Keep the checkout, its branch and all files.")
                                    .clicked()
                                    {
                                        ask = Some(Ask::Change(item.clone(), false));
                                    }
                                });
                                let path = item.workspace.path.display().to_string();
                                ui.add(
                                    egui::Label::new(egui::RichText::new(&path).weak().size(11.5))
                                        .truncate(),
                                )
                                .on_hover_text(path);
                            });
                            ui.separator();
                        });
                    }
                });
        } else if !stacked {
            egui::Frame::new().inner_margin(8).show(ui, |ui| {
                let selected = rows
                    .attached
                    .iter()
                    .find(|i| Some(&i.workspace.path) == self.selected.as_ref());
                ui.horizontal(|ui| {
                    let picker = egui::ComboBox::from_id_salt("workspace-repository")
                        .width((ui.available_width() - 40.).max(80.))
                        .selected_text(
                            selected
                                .map(sections::title)
                                .unwrap_or_else(|| "Choose worktree".into()),
                        )
                        .show_ui(ui, |ui| {
                            for item in &rows.attached {
                                ui.selectable_value(
                                    &mut self.selected,
                                    Some(item.workspace.path.clone()),
                                    sections::title(item),
                                )
                                .on_hover_text(item.workspace.path.display().to_string());
                            }
                        })
                        .response
                        .on_hover_text("Choose the attached repository and worktree.");
                    ui.ctx().accesskit_node_builder(picker.id, |node| {
                        node.set_label("Attached repository");
                        if let Some(item) = selected {
                            node.set_value(sections::title(item));
                        }
                    });
                    if controls::small_icon_button(
                        ui,
                        Icon::ExternalLink,
                        "Open attached workspace",
                    )
                    .clicked()
                        && let Some(item) = selected
                    {
                        ask = Some(Ask::Open(item.clone()));
                    }
                });
            });
        }
        ask
    }
}

/// Orca keeps each repository in a card, so that its groups never read as another one's.
fn card(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    let p = theme::palette(ui.ctx());
    egui::Frame::new()
        .stroke((1.0, p.border))
        .corner_radius(8)
        .outer_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            contents(ui);
        });
}

impl Desktop {
    pub(crate) fn has_folder_tools(&self) -> bool {
        let Some(folder) = self
            .project
            .as_ref()
            .filter(|p| p.kind == ruca_workspace::ProjectKind::Folder)
        else {
            return false;
        };
        self.groups
            .iter()
            .any(|group| group.projects.contains(&folder.path))
            || (self.folder_tools.path.as_ref() == Some(&folder.path)
                && self.folder_tools.has_attachments)
            || self.projects.iter().any(|p| {
                p.kind == ruca_workspace::ProjectKind::Git && p.path.starts_with(&folder.path)
            })
    }

    pub(super) fn folder_panel(&mut self, ui: &mut Ui, path: &Path) {
        let panel = &mut self.folder_tools;
        panel.poll(ui.ctx(), &self.store, path);
        let action = panel.header(ui, self.activity);
        panel.follow_attached(ui.ctx(), path, self.follows_disk);
        let registration = panel.snapshot.as_ref().map(|s| s.registration.clone());
        if let Some(action) = action {
            match action {
                Ask::Refresh => {
                    panel.read(ui.ctx(), &self.store, path, None);
                    self.listings_stale = true;
                    self.review.invalidate();
                    self.checks = Default::default();
                }
                Ask::Change(item, attach) => {
                    if attach {
                        panel.selected = Some(item.workspace.path.clone());
                    }
                    panel.read(ui.ctx(), &self.store, path, Some((item, attach)));
                }
                Ask::Open(item) => {
                    if let Some(folder) = registration {
                        self.next = Some(Navigation::Attached(Box::new(Visit {
                            folder,
                            item,
                            action: None,
                        })));
                    }
                }
                Ask::Create(project) => {
                    if self.creation.is_none()
                        && self.form.is_none()
                        && let Some(registration) = registration
                    {
                        let title = self
                            .metadata
                            .get(path)
                            .and_then(|m| m.name.clone())
                            .filter(|name| !name.trim().is_empty())
                            .or_else(|| self.project.as_ref().map(|p| p.name.clone()))
                            .unwrap_or_default();
                        self.open_worktree_form_in(Some(project));
                        if let Some(crate::Form::Worktree { source, .. }) = &mut self.form {
                            source.folder = Some((registration, title));
                        }
                    }
                }
            }
            return;
        }
        if self.activity == Activity::Attached {
            return;
        }
        let stacked = self.activity == Activity::SourceControl && panel.stacked();
        let rows = panel.snapshot.as_ref().filter(|_| panel.pending.is_none());
        let (items, missing) = match rows {
            Some(s) if stacked => (s.rows.attached.clone(), s.rows.missing.clone()),
            _ => (panel.selected(path).cloned().into_iter().collect(), vec![]),
        };
        let Some(folder) = registration else { return };
        if self.activity == Activity::Checks {
            let Some(item) = items.into_iter().next() else {
                return;
            };
            self.attached_checks(ui.ctx(), &item);
            if let Some(action) = self.checks_panel(ui, Some(&item)) {
                self.next = Some(Navigation::Attached(Box::new(Visit {
                    folder,
                    item,
                    action: Some(action),
                })));
            }
            return;
        }
        if items.is_empty() {
            return;
        }
        self.review.turn_to(None);
        self.review.keep_sections(&items);
        if stacked {
            egui::ScrollArea::vertical()
                .id_salt("attached-repositories")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    card(ui, |ui| {
                        let missing = missing.iter().map(|(project, ..)| project.name.clone());
                        self.review
                            .shared_commit(ui, &folder, &items, missing, &self.store);
                    });
                    for item in &items {
                        card(ui, |ui| self.attached_changes(ui, &folder, item, true));
                    }
                    for (project, checkout, error) in &missing {
                        card(ui, |ui| {
                            sections::header(ui, &project.name, "Unavailable", None, false);
                            egui::Frame::new().inner_margin(8).show(ui, |ui| {
                                ui.label(format!("Couldn’t read {}", checkout.display()));
                                ui.weak(error);
                                ui.label("Restore the checkout, then refresh attached worktrees.");
                            });
                        });
                    }
                });
        } else {
            self.attached_changes(ui, &folder, &items[0], false);
        }
        self.review.turn_to(None);
        // Others draw after it, for the open project.
        let project = self.project.as_ref().map(|p| p.path.clone());
        self.lend_writing(ui.ctx(), project.as_deref());
    }

    /// Source Control of one attached checkout. What it asks for opens its own workspace.
    fn attached_changes(
        &mut self,
        ui: &mut Ui,
        folder: &FolderRegistration,
        item: &AttachedWorktree,
        section: bool,
    ) {
        let checkout = &item.workspace.path;
        self.review.turn_to(Some(item));
        self.lend_writing(ui.ctx(), Some(&item.project.path));
        self.share_known_pulls(checkout);
        let tree = &mut self.settings.source_control_tree;
        let (open, asked) = ui
            .push_id(checkout, |ui| {
                if section {
                    self.review.section(ui, folder, item, &self.store, tree)
                } else {
                    let target = PanelTarget::Attached(folder, item);
                    (
                        false,
                        self.review.panel(ui, target, &self.store, tree, None),
                    )
                }
            })
            .inner;
        self.review.base_dialog(ui.ctx(), Some(checkout));
        let asked = asked.or_else(|| self.review.recovery(ui.ctx()));
        if let Some(Activation::Branch(_)) = asked {
            self.listings_stale = true;
            // Not at once: the sections after this one still draw the list.
            self.folder_tools.refresh = true;
            ui.ctx().request_repaint();
        } else if open || asked.is_some() {
            self.next = Some(Navigation::Attached(Box::new(Visit {
                folder: folder.clone(),
                item: item.clone(),
                action: asked,
            })));
        }
    }

    pub(crate) fn visit_attached(&mut self, ctx: &egui::Context, visit: Visit) {
        let Visit {
            folder,
            item,
            action,
        } = visit;
        if let Err(error) = self.store.verify_attachment(&folder, &item) {
            self.error = Some(error.to_string());
            self.folder_tools = Panel::default();
            return;
        }
        let path = item.workspace.path;
        self.select_project(Some(item.project), Some(path.clone()));
        if self.workspace.as_ref() != Some(&path) || self.explorer.is_none() {
            return;
        }
        self.page = crate::Page::Workbench;
        self.scroll_to_current = true;
        self.activate_review(ctx, &path, action);
    }
}
