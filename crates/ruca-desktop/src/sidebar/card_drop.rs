//! A single primary-pointer gesture can change lineage, pin a workspace,
//! or place it within a lane. Never infer a drop merely from a lost drag.
use super::{
    sections::{Lane, ranks},
    *,
};
use egui::{Id, PointerButton, Pos2};
use ruca_workspace::{
    lineage::Checkout,
    worktree_order::{CardChange, CardPosition},
};

#[derive(Clone, PartialEq)]
struct Source {
    project: Project,
    path: PathBuf,
    lane: Lane,
    parent: Option<PathBuf>,
    status: Option<String>,
    pinned: bool,
    view: Option<PathBuf>,
    grouped: Group,
    sort: Sort,
    repeat_pinned: bool,
    filter: String,
    filters: [bool; 7],
    selected: Vec<String>,
}

#[derive(Clone)]
struct Grab {
    source: Source,
    checkout: Option<Checkout>,
}

struct Spot<'a> {
    index: usize,
    workspace: &'a Workspace,
    lane: Lane,
    depth: usize,
    rect: Option<Rect>,
}

#[derive(Default)]
pub(super) struct Drag<'a> {
    rows: Vec<Spot<'a>>,
    headers: Vec<(Lane, Rect)>,
    active: Option<(usize, bool, bool)>,
}

pub(super) enum Drop {
    Parent(PathBuf, PathBuf),
    Save {
        rows: Vec<CardPosition>,
        ordered: bool,
        reveal: Option<PathBuf>,
    },
}

enum Hint {
    Outline(Rect),
    Line(Rect, f32),
}

impl Hint {
    fn show(&self, ui: &Ui, p: &Palette) {
        match self {
            Self::Outline(rect) => {
                ui.painter()
                    .rect_stroke(*rect, 6, (1.5, p.primary), egui::StrokeKind::Inside);
            }
            Self::Line(rect, y) => {
                ui.painter().hline(rect.x_range(), *y, (2., p.foreground));
            }
        }
    }
}

impl<'a> Drag<'a> {
    pub fn header(&mut self, lane: &Lane, rect: Rect) {
        self.headers.push((lane.clone(), rect));
    }

    pub fn row(
        &mut self,
        lane: &Lane,
        index: usize,
        workspace: &'a Workspace,
        depth: usize,
        response: Option<&Response>,
    ) {
        if let Some(r) = response {
            let button = PointerButton::Primary;
            if r.drag_started_by(button) || r.dragged_by(button) || r.drag_stopped_by(button) {
                self.active = Some((
                    self.rows.len(),
                    r.drag_started_by(button),
                    r.drag_stopped_by(button),
                ));
            }
        }
        self.rows.push(Spot {
            index,
            workspace,
            lane: lane.clone(),
            depth,
            rect: response.map(|r| r.rect),
        });
    }

    fn end(&self, index: usize) -> usize {
        let row = &self.rows[index];
        index
            + 1
            + self.rows[index + 1..]
                .iter()
                .take_while(|w| w.lane == row.lane && w.depth > row.depth)
                .count()
    }

    pub fn finish(self, ui: &Ui, p: &Palette, app: &Desktop) -> io::Result<Option<Drop>> {
        let key = Id::new("workspace-card-drag");
        let prior = ui.data_mut(|d| d.remove_temp::<Option<Grab>>(key).flatten());
        let Some((from, started, released)) = self.active else {
            return Ok(None);
        };
        if app.ordering.is_some()
            || app.form.is_some()
            || app.prompt.is_some()
            || ui.input(|i| {
                !i.focused
                    || i.raw.events.iter().any(|e| {
                        matches!(
                            e,
                            egui::Event::Key {
                                key: Key::Escape,
                                pressed: true,
                                ..
                            }
                        )
                    })
            })
        {
            ui.ctx().stop_dragging();
            return Ok(None);
        }
        let row = &self.rows[from];
        let project = &app.projects[row.index];
        let meta = app.listed(project).1.get(&row.workspace.path);
        let source = Source {
            project: project.clone(),
            path: row.workspace.path.clone(),
            lane: row.lane.clone(),
            parent: meta.and_then(|m| m.parent.clone()),
            status: meta.and_then(|m| m.status.clone()),
            pinned: meta.is_some_and(|m| m.pinned),
            view: app.workspace.clone(),
            grouped: app.settings.view.group,
            sort: app.settings.view.sort,
            repeat_pinned: app.settings.cards.repeat_pinned,
            filter: app.filter.clone(),
            filters: [
                app.settings.hide_sleeping_workspaces,
                app.settings.keep_primary_workspaces,
                app.settings.hide_primary_workspaces,
                app.settings.hide_detached_workspaces,
                app.settings.hide_cli_workspaces,
                app.settings.hide_paired_workspaces,
                app.settings.hide_automation_workspaces,
            ],
            selected: app.settings.project_filter.clone(),
        };
        let grab = if started {
            let checkout = if project.kind == ProjectKind::Git {
                ruca_workspace::reach::answers(&row.workspace.path)?;
                Some(Checkout::read(&project.path, &row.workspace.path)?)
            } else {
                None
            };
            Grab { source, checkout }
        } else if let Some(grab) = prior.filter(|grab| grab.source == source) {
            grab
        } else {
            return Ok(None);
        };
        let pointer = ui.input(|i| {
            if released {
                i.raw.events.iter().rev().find_map(|e| match e {
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        ..
                    } => Some(*pos),
                    _ => None,
                })
            } else {
                i.pointer.interact_pos()
            }
        });
        if !released {
            ui.data_mut(|d| d.insert_temp(key, Some(grab.clone())));
        }
        let Some(pos) = pointer.filter(|pos| {
            ui.clip_rect().contains(*pos) && ui.ctx().layer_id_at(*pos) == Some(ui.layer_id())
        }) else {
            return Ok(None);
        };
        if !released {
            // Keep distant headers reachable without releasing the pointer.
            let viewport = ui.clip_rect();
            let edge = (viewport.height() * 0.5).min(56.);
            let up = (viewport.top() + edge - pos.y).max(0.);
            let down = (pos.y - viewport.bottom() + edge).max(0.);
            let moving = (up > 0. && ui.min_rect().top() < viewport.top())
                || (down > 0. && ui.min_rect().bottom() > viewport.bottom());
            if edge > 0. && moving {
                let seconds = ui.input(|i| i.stable_dt.min(0.032));
                let dy = 960. * seconds * (up - down) / edge;
                ui.scroll_with_delta_animation(vec2(0., dy), egui::style::ScrollAnimation::none());
                ui.ctx().request_repaint();
            }
        }
        let Some((drop, hint)) = self.resolve(app, from, pos, &grab, released) else {
            return Ok(None);
        };
        if released {
            return Ok(drop);
        }
        hint.show(ui, p);
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        Ok(None)
    }

    fn resolve(
        &self,
        app: &Desktop,
        from: usize,
        pos: Pos2,
        grab: &Grab,
        released: bool,
    ) -> Option<(Option<Drop>, Hint)> {
        let source = &grab.source;
        let can_order = app.active_filters() == 0
            && !app.projects.iter().any(|project| {
                app.settings
                    .external_worktrees
                    .contains_key(project.path.to_string_lossy().as_ref())
                    && app
                        .listed(project)
                        .0
                        .iter()
                        .any(|w| app.hidden_by_source(project, w))
            });
        let subtree = from..self.end(from);
        let header = self.headers.iter().find(|(_, r)| r.contains(pos));
        let (lane, rect, at) = if let Some((lane, rect)) = header {
            (lane, *rect, None)
        } else {
            let to = self
                .rows
                .iter()
                .position(|r| r.rect.is_some_and(|r| r.contains(pos)))?;
            if subtree.contains(&to) {
                return None;
            }
            let row = &self.rows[to];
            if source.path == row.workspace.path && row.index == self.rows[from].index {
                return None;
            }
            let rect = row.rect?;
            let path = &row.workspace.path;
            let middle = rect.shrink2(vec2(0., rect.height() * 0.25)).contains(pos);
            // The existing lineage menu is scoped to the open Git project.
            if middle
                && can_order
                && source.lane == row.lane
                && self.rows[from].index == row.index
                && app.project.as_ref() == Some(&source.project)
                && source.project.kind == ProjectKind::Git
                && !self.rows[from].workspace.is_main
                && source.parent.as_ref() != Some(path)
                && !descends_from(path, &source.path, &parents(&app.metadata))
            {
                return Some((
                    released.then(|| Drop::Parent(source.path.clone(), path.clone())),
                    Hint::Outline(rect),
                ));
            }
            (&row.lane, rect, Some(to))
        };
        let changed_lane = &source.lane != lane;
        let mut reveal = None;
        let mut moving = subtree;
        let mut order = can_order;
        let change = match lane {
            Lane::Pinned if changed_lane || at.is_none() => {
                if source.pinned {
                    return None;
                }
                moving = from..from + 1;
                reveal = Some(lane.fold_key(app));
                order = false;
                CardChange::Pin
            }
            Lane::Status(id) if changed_lane => {
                // A status change never unpins a card. A folded header
                // supplies no insertion line, so preserve the existing rank.
                order &= source.lane != Lane::Pinned
                    && self
                        .rows
                        .iter()
                        .any(|row| &row.lane == lane && row.rect.is_some());
                CardChange::Status(id.clone())
            }
            _ if changed_lane => return None,
            _ => {
                if !order {
                    return None;
                }
                CardChange::Keep
            }
        };
        let mut hint = Hint::Outline(rect);
        let mut indices = moving.clone().collect::<Vec<_>>();
        if order {
            let group: Vec<_> = self
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| &row.lane == lane)
                .map(|(i, _)| i)
                .collect();
            let to = at.unwrap_or(*group.first()?);
            // A parent and its rendered descendants occupy a single slot.
            // A child may also move among its siblings without reparenting.
            let mut root = to;
            let target_depth = if changed_lane {
                0
            } else {
                self.rows[from].depth
            };
            while self.rows[root].depth > target_depth {
                root = root.checked_sub(1)?;
            }
            if target_depth > 0 {
                let target = &self.rows[root];
                let parent = app
                    .listed(&app.projects[target.index])
                    .1
                    .get(&target.workspace.path)?
                    .parent
                    .as_ref();
                if target.index != self.rows[from].index || parent != source.parent.as_ref() {
                    return None;
                }
            }
            let after = at.is_some() && pos.y > rect.center().y;
            let insert = if after { self.end(root) } else { root };
            let mut next: Vec<_> = group
                .iter()
                .copied()
                .filter(|i| !moving.contains(i))
                .collect();
            let at = next.partition_point(|i| *i < insert);
            next.splice(at..at, moving.clone());
            if group == next {
                return None;
            }
            indices = next;
            let line = if after {
                self.rows[root..insert]
                    .iter()
                    .rev()
                    .find_map(|r| r.rect)?
                    .bottom()
            } else {
                self.rows[root].rect?.top()
            };
            hint = Hint::Line(rect, line);
        }
        if !order
            && let CardChange::Status(id) = &change
            && moving.clone().all(|i| {
                let row = &self.rows[i];
                app.listed(&app.projects[row.index])
                    .1
                    .get(&row.workspace.path)
                    .and_then(|m| m.status.as_ref())
                    == id.as_ref()
            })
        {
            return None;
        }
        // Metadata can include long notes. Only copy it on a real release.
        if !released {
            return Some((None, hint));
        }
        let rows = indices
            .into_iter()
            .map(|index| {
                let row = &self.rows[index];
                let project = &app.projects[row.index];
                let previous = app
                    .listed(project)
                    .1
                    .get(&row.workspace.path)
                    .cloned()
                    .unwrap_or_default();
                CardPosition {
                    project: project.clone(),
                    workspace: row.workspace.clone(),
                    previous,
                    change: if moving.contains(&index) {
                        change.clone()
                    } else {
                        CardChange::Keep
                    },
                    checkout: if from == index {
                        grab.checkout.clone()
                    } else {
                        None
                    },
                }
            })
            .collect::<Vec<_>>();
        Some((
            Some(Drop::Save {
                rows,
                ordered: order,
                reveal,
            }),
            hint,
        ))
    }
}

pub(super) fn parents(metadata: &BTreeMap<PathBuf, Metadata>) -> BTreeMap<&Path, &Path> {
    metadata
        .iter()
        .filter_map(|(child, m)| Some((child.as_path(), m.parent.as_deref()?)))
        .collect()
}

pub(crate) struct Placement {
    view: Option<PathBuf>,
    grouped: Group,
    rows: Vec<(CardPosition, Metadata)>,
    sorted: Option<Sort>,
    reveal: Option<PathBuf>,
}

impl Desktop {
    pub(super) fn save_card_drop(
        &mut self,
        ctx: &egui::Context,
        rows: Vec<CardPosition>,
        ordered: bool,
        reveal: Option<PathBuf>,
    ) {
        if self.ordering.is_some() {
            return;
        }
        let sorted = ordered.then_some(self.settings.view.sort);
        let store = self.store.clone();
        let view = self.workspace.clone();
        let grouped = self.settings.view.group;
        self.ordering = Some(Job::start(ctx, move || {
            let updated = store.commit_card_drop(&rows, ordered)?;
            Ok(Placement {
                view,
                grouped,
                rows: rows.into_iter().zip(updated).collect(),
                sorted,
                reveal,
            })
        }));
    }

    pub(super) fn finish_card_drop(&mut self, ctx: &egui::Context) {
        let Some(result) = self.ordering.as_ref().and_then(Job::poll) else {
            return;
        };
        self.ordering = None;
        let placed = match result {
            Ok(placed) => placed,
            Err(error) => {
                self.error = Some(error.to_string());
                return;
            }
        };
        // A project or workspace may have changed while the catalog lock
        // was held. Only patch the matching cached rows, never reopen tabs.
        let mut changed = BTreeMap::new();
        for (row, updated) in placed.rows {
            changed
                .entry(row.project.path.clone())
                .or_insert_with(Vec::new)
                .push((row, updated));
        }
        let mut refresh = false;
        for (project, changes) in changed {
            let apply = |list: &mut [Workspace], metadata: &mut BTreeMap<PathBuf, Metadata>| {
                for (row, updated) in &changes {
                    let path = &row.workspace.path;
                    if !list.iter().any(|w| &w.path == path) {
                        continue;
                    }
                    let m = metadata.entry(path.clone()).or_default();
                    if m.status == row.previous.status {
                        m.status = updated.status.clone();
                    }
                    if m.pinned == row.previous.pinned {
                        m.pinned = updated.pinned;
                    }
                    if m.runtime_sort_order == row.previous.runtime_sort_order
                        && m.order == row.previous.order
                    {
                        m.runtime_sort_order = updated.runtime_sort_order;
                    }
                }
                if placed.sorted.is_some() {
                    list.sort_by_key(|w| ranks(metadata.get(&w.path)));
                }
            };
            if self.project.as_ref().is_some_and(|p| p.path == project) {
                apply(&mut self.workspaces, &mut self.metadata);
                self.rows_stale |= self.rows_job.is_some();
            } else {
                refresh = true;
            }
            if let Some(listing) = self.listings.get_mut(&project) {
                apply(&mut listing.workspaces, &mut listing.metadata);
            }
        }
        if refresh {
            // A snapshot of before this commit is not shown.
            self.readings.outdate();
        }
        if self.workspace != placed.view || self.settings.view.group != placed.grouped {
            ctx.request_repaint();
            return;
        }
        if let Some(key) = placed.reveal {
            self.collapsed.remove(&key);
        }
        // A manual position is promised only after the catalog accepted
        // the complete move. Keep a sort the user chose while waiting.
        if let Some(sorted) = placed.sorted
            && sorted != Sort::Manual
            && sorted == self.settings.view.sort
        {
            self.manual_switch = Some(sorted);
            self.settings.view.sort = Sort::Manual;
            let label = sorted.label();
            crate::toast::action(
                ctx,
                "Sort changed to Manual",
                "Manual keeps workspaces where you drop them.",
                format!("Back to {label}"),
                BACK_TO_SORT,
                8.,
            );
        }
        ctx.request_repaint();
    }
}
