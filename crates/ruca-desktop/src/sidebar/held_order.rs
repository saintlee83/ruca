//! Orca's lists keep their order while the user is at them: with Recent or Agent Activity a row
//! would else move under the pointer just before a click. What a row shows stays live, and a
//! row that comes or goes does so at once.
use super::*;
use std::time::Duration;

/// How long the order waits for a pointer or a keyboard that does nothing.
const REST: f64 = 60.0;

/// What the rows of a list were sorted by when the user came to it. Empty when it is free.
#[derive(Default)]
pub(crate) struct HeldOrder<Keys> {
    pub(crate) keys: Keys,
    visit: Option<Visit>,
}

/// The user is at the list, though maybe for too long without doing anything.
#[derive(Clone, Copy)]
struct Visit {
    /// The order that was chosen then.
    sorted: egui::Id,
    /// When the pointer or the keys last did something in it.
    stirred: f64,
    pass: u64,
}

impl<Keys: Default> HeldOrder<Keys> {
    /// Whether the rows keep their places: those of `keys`, which has to get what it lacks. To
    /// be asked before a list in `ui` is drawn, with the order the user chose for it, and
    /// whether the keys are at it other than by the focus.
    pub(crate) fn holds(&mut self, ui: &Ui, sorted: egui::Id, keyboard: bool) -> bool {
        let (ctx, list) = (ui.ctx(), ui.clip_rect());
        let pass = ctx.cumulative_pass_nr();
        // Another order shows at once, and so does a list that was away.
        let before = self
            .visit
            .filter(|visit| visit.sorted == sorted && visit.pass + 1 >= pass);
        let pointer = ui.rect_contains_pointer(list);
        let keyboard = keyboard || crate::focus::keys_within(ui, list);
        let (now, moved, typed, pressed) = ctx.input(|i| {
            use egui::Event;
            let any = |of: fn(&Event) -> bool| i.events.iter().any(of);
            (
                i.time,
                any(|e| {
                    matches!(
                        e,
                        Event::PointerMoved(_)
                            | Event::PointerButton { .. }
                            | Event::MouseWheel { .. }
                            | Event::Touch { .. }
                    )
                }),
                any(|e| matches!(e, Event::Key { .. } | Event::Text(_) | Event::Ime(_))),
                i.pointer.any_down() || i.pointer.any_released(),
            )
        });
        // A row's menu lies over the list, and a drag can leave it.
        let menu = before.is_some() && egui::Popup::is_any_open(ctx);
        let drag = before.is_some() && pressed;
        self.visit = (pointer || keyboard || menu || drag).then(|| Visit {
            sorted,
            // A touch that the system takes over never ends for egui, so a button that is down
            // does nothing by itself.
            stirred: before
                .filter(|_| !(menu || (pointer || drag) && moved || keyboard && typed))
                .map_or(now, |visit| visit.stirred),
            pass,
        });
        let left = self.visit.map_or(0.0, |visit| REST - (now - visit.stirred));
        if before.is_none() || left <= 0.0 {
            self.keys = Keys::default();
        }
        if left > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(left));
        }
        left > 0.0
    }
}

/// What puts a workspace in its place.
#[derive(Clone, Copy)]
pub(crate) struct Key {
    pub unread: bool,
    pub working: bool,
    pub visited: Option<u64>,
    /// The visit, or else the creation.
    pub latest: Option<u64>,
}

/// By the folders of the project and the workspace.
pub(crate) type Workspaces = BTreeMap<PathBuf, BTreeMap<PathBuf, Key>>;

impl Desktop {
    pub(super) fn sort_key(
        &self,
        project: &Project,
        workspace: &Workspace,
        meta: Option<&Metadata>,
    ) -> Key {
        let (working, unseen) = self.session_marks(&workspace.path);
        let visited = self.last_activity(&workspace.path);
        let details = self.workspace_details(project, &workspace.path);
        let created = details.and_then(|details| details.creation);
        Key {
            unread: unseen || meta.is_some_and(|m| m.unread),
            working,
            visited,
            latest: visited.max(created.map(|c| c.created_at_ms)),
        }
    }

    pub(super) fn held_key(&self, project: &Project, path: &Path) -> Option<Key> {
        self.held_order.keys.get(&project.path)?.get(path).copied()
    }

    /// When any workspace of the project was last visited, by which the projects are sorted.
    pub(super) fn project_visited(&self, project: &Project) -> u64 {
        let live = |w: &Workspace| self.last_activity(&w.path);
        match self.held_order.keys.get(&project.path) {
            Some(held) => held.values().filter_map(|key| key.visited).max(),
            None => self.listed(project).0.iter().filter_map(live).max(),
        }
        .unwrap_or_default()
    }

    pub(super) fn hold_order(&mut self, ui: &Ui) {
        let mut order = std::mem::take(&mut self.held_order);
        let (sort, projects) = (self.settings.view.sort, self.settings.project_order_recent);
        let keyboard = self.list_cursor.is_some() || self.renaming.is_some();
        // The other orders change only when the user changes something.
        let moves = projects || matches!(sort, Sort::Recent | Sort::Activity);
        if order.holds(ui, egui::Id::new((sort as u8, projects)), keyboard) && moves {
            for project in &self.projects {
                let known = order.keys.entry(project.path.clone()).or_default();
                let (workspaces, metadata) = self.listed(project);
                for w in workspaces {
                    if !known.contains_key(&w.path) {
                        let key = self.sort_key(project, w, metadata.get(&w.path));
                        known.insert(w.path.clone(), key);
                    }
                }
            }
        }
        self.held_order = order;
    }
}

#[cfg(test)]
mod tests;
