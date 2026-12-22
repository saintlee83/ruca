//! Group folders own their files and tabs. Git controls always receive the
//! selected attached checkout, never the outer folder as a fallback.
use super::*;
use crate::{Project, Store, job::Job, review::Activation};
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
    watching: Option<(PathBuf, Option<crate::watch::Watch>)>,
    error: Option<String>,
}

pub(crate) struct Visit {
    folder: FolderRegistration,
    item: AttachedWorktree,
    action: Option<Activation>,
}

enum Ask {
    Refresh,
    Create(Project),
    Change(AttachedWorktree, bool),
    Open(AttachedWorktree),
}

impl Panel {
    /// A catalog refresh reopens the explorer even when the user stayed in
    /// the same folder. Retain the choice only for that directory and grant.
    pub(crate) fn revisit(&mut self, store: &Store, path: &Path) -> bool {
        let owner = Handle::from_path(path).ok();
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
            self.watching = None;
            self.snapshot = None;
        }
        self.refresh = true;
        retained
    }

    pub(crate) fn watch(&self, workspace: Option<&Path>) -> Option<&crate::watch::Watch> {
        let (root, watch) = self.watching.as_ref()?;
        if self.path.as_deref() != workspace || self.selected.as_ref() != Some(root) {
            return None;
        }
        watch.as_ref()
    }

    fn follow_selection(&mut self, ctx: &egui::Context, folder: &Path, enabled: bool) {
        if self.pending.is_some() {
            return;
        }
        let target = self
            .selected(folder)
            .filter(|item| {
                enabled && (!item.workspace.is_main || !item.workspace.path.starts_with(folder))
            })
            .map(|item| &item.workspace.path);
        if self.watching.as_ref().map(|(path, _)| path) == target {
            return;
        }
        // Watch::start also follows the linked checkout's private Git
        // directory and shared refs. Never replace the folder's own watcher.
        self.watching =
            target.map(|path| (path.clone(), crate::watch::Watch::start(ctx, path).ok()));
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
            self.owner = Handle::from_path(&path).ok();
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
                    self.watching = None;
                    self.selected = snapshot
                        .rows
                        .attached
                        .first()
                        .map(|i| i.workspace.path.clone());
                }
                self.snapshot = Some(snapshot);
            }
            Err(error) => {
                self.watching = None;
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
            .map_or(0, |snapshot| snapshot.rows.attached.len());
        controls::bar(ui, 30., 10., p.sidebar, |ui| {
            if self.pending.is_some() {
                ui.spinner();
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
        for (path, failure) in rows.failures.iter().take(3) {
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
        } else {
            egui::Frame::new().inner_margin(8).show(ui, |ui| {
                let selected = rows
                    .attached
                    .iter()
                    .find(|i| Some(&i.workspace.path) == self.selected.as_ref());
                let title =
                    |item: &AttachedWorktree| format!("{} · {}", item.project.name, item.name);
                ui.horizontal(|ui| {
                    let picker = egui::ComboBox::from_id_salt("workspace-repository")
                        .width((ui.available_width() - 40.).max(80.))
                        .selected_text(
                            selected
                                .map(title)
                                .unwrap_or_else(|| "Choose worktree".into()),
                        )
                        .show_ui(ui, |ui| {
                            for item in &rows.attached {
                                ui.selectable_value(
                                    &mut self.selected,
                                    Some(item.workspace.path.clone()),
                                    title(item),
                                )
                                .on_hover_text(item.workspace.path.display().to_string());
                            }
                        })
                        .response
                        .on_hover_text("Choose the attached repository and worktree.");
                    ui.ctx().accesskit_node_builder(picker.id, |node| {
                        node.set_label("Attached repository");
                        if let Some(item) = selected {
                            node.set_value(title(item));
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
        panel.follow_selection(ui.ctx(), path, self.follows_disk);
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
        let Some(item) = panel.selected(path).cloned() else {
            return;
        };
        let Some(folder) = registration else { return };
        if self.activity == Activity::Checks {
            self.attached_checks(ui.ctx(), &item);
            if let Some(help) = self.checks_panel(ui) {
                self.next = Some(Navigation::Attached(Box::new(Visit {
                    folder,
                    item,
                    action: Some(Activation::ReviewHelp(Box::new(help))),
                })));
            }
            return;
        }
        self.share_known_pulls(&item.workspace.path);
        let activation = ui
            .push_id(&item.workspace.path, |ui| {
                self.review.panel(
                    ui,
                    crate::review::PanelTarget::Attached(&folder, &item),
                    &self.store,
                    &mut self.settings.source_control_tree,
                    None,
                )
            })
            .inner;
        match activation {
            Some(Activation::Branch(_)) => {
                self.listings_stale = true;
                self.folder_tools.read(ui.ctx(), &self.store, path, None);
            }
            Some(action) => {
                self.next = Some(Navigation::Attached(Box::new(Visit {
                    folder,
                    item,
                    action: Some(action),
                })))
            }
            None => {}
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
