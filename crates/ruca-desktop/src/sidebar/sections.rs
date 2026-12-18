//! A workspace appears once. Pins and their displayed descendants sit
//! above either view. Project groups keep their own disclosure state.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Lane {
    Pinned,
    Status(Option<String>),
    Project(usize),
}

impl Lane {
    pub fn fold_key(&self, app: &Desktop) -> PathBuf {
        match self {
            Self::Pinned => PathBuf::from("workspace-pinned"),
            Self::Status(Some(id)) => PathBuf::from(format!("workspace-status:{id}")),
            Self::Status(None) => PathBuf::from("workspace-no-status"),
            Self::Project(index) => app.projects[*index].path.clone(),
        }
    }
}

type Cards<'a> = Vec<((usize, &'a Workspace), Card<'a>)>;
pub(super) enum Section<'a> {
    Group(usize),
    Cards(Lane, Cards<'a>),
}

pub(super) fn ranks(meta: Option<&Metadata>) -> i128 {
    meta.and_then(|m| {
        m.runtime_sort_order
            .map(|n| -i128::from(n))
            .or_else(|| m.order.map(i128::from))
    })
    .unwrap_or(i128::MAX)
}

fn pinned_paths<'a>(
    meta: &'a BTreeMap<PathBuf, Metadata>,
    visible: &[(&'a Workspace, Card<'a>)],
) -> BTreeSet<&'a Path> {
    let mut stack: Vec<_> = visible
        .iter()
        .filter(|(_, c)| c.pinned)
        .map(|(w, _)| w.path.as_path())
        .collect();
    if stack.is_empty() {
        return BTreeSet::new();
    }
    let mut children: BTreeMap<&Path, Vec<&Path>> = BTreeMap::new();
    for (path, m) in meta {
        if let Some(parent) = m.parent.as_deref() {
            children.entry(parent).or_default().push(path);
        }
    }
    let mut pins = BTreeSet::new();
    while let Some(path) = stack.pop() {
        if pins.insert(path)
            && let Some(nested) = children.remove(path)
        {
            stack.extend(nested);
        }
    }
    pins
}

impl Desktop {
    fn visible_cards(&self, project: &Project) -> Vec<(&Workspace, Card<'_>)> {
        let (workspaces, metadata) = self.listed(project);
        workspaces
            .iter()
            .filter(|w| self.visible_by_activity(project, w))
            .map(|w| {
                (
                    w,
                    Card::of(w, metadata.get(&w.path), project.kind == ProjectKind::Git),
                )
            })
            .filter(|(_, card)| matches(&self.filter, project, card))
            .collect()
    }

    pub(super) fn card_sections<'a>(
        &'a self,
        rows: Vec<ProjectRow>,
        excluded: &[String],
    ) -> Vec<Section<'a>> {
        let mut buckets: BTreeMap<Lane, Cards<'_>> = BTreeMap::new();
        let grouped = self.settings.group_by_workspace_status;
        let mut parents = BTreeMap::new();
        for (index, project) in self.projects.iter().enumerate() {
            if excluded.iter().any(|s| Path::new(s) == project.path) {
                continue;
            }
            let metadata = self.listed(project).1;
            let shown = self.visible_cards(project);
            let pins = pinned_paths(metadata, &shown);
            for (child, m) in metadata {
                if let Some(parent) = m.parent.as_deref() {
                    parents.insert((index, child.as_path()), (index, parent));
                }
            }
            for (w, mut card) in shown {
                let meta = metadata.get(&w.path);
                card.muted = self
                    .settings
                    .muted_workspaces
                    .iter()
                    .any(|m| Path::new(m) == w.path);
                let (working, unseen) = self.session_marks(&w.path);
                card.working = working;
                card.unread |= unseen;
                let lane = if pins.contains(w.path.as_path()) {
                    Lane::Pinned
                } else if grouped {
                    Lane::Status(meta.and_then(|m| m.status.clone()))
                } else {
                    Lane::Project(index)
                };
                buckets.entry(lane).or_default().push(((index, w), card));
            }
        }
        let mut sections = Vec::new();
        let cards = |lane: Lane, mut list: Cards<'a>| {
            // The store already ranks each project's list. A shared lane
            // merges those lists before applying the chosen stable sort.
            if !matches!(lane, Lane::Project(_)) {
                list.sort_by_key(|((index, w), _)| {
                    ranks(self.listed(&self.projects[*index]).1.get(&w.path))
                });
            }
            arrange(
                &mut list,
                self.settings.sort_by_name,
                self.settings.sort_by_activity,
            );
            Section::Cards(
                lane,
                nest(list, |(index, w)| (*index, w.path.as_path()), &parents),
            )
        };
        if let Some(pins) = buckets.remove(&Lane::Pinned) {
            sections.push(cards(Lane::Pinned, pins));
        }
        if grouped {
            // Keep the board's explicit No status and custom status IDs,
            // including IDs that no longer appear in the settings.
            let known = std::iter::once(None).chain(
                self.settings
                    .board_statuses
                    .iter()
                    .map(|s| Some(s.id.clone())),
            );
            for status in known {
                let lane = Lane::Status(status);
                if let Some(list) = buckets.remove(&lane) {
                    sections.push(cards(lane, list));
                }
            }
            sections.extend(buckets.into_iter().map(|(lane, list)| cards(lane, list)));
        } else {
            for row in rows {
                match row {
                    ProjectRow::Group(i) => sections.push(Section::Group(i)),
                    ProjectRow::Project(i) => {
                        let lane = Lane::Project(i);
                        let list = buckets.remove(&lane).unwrap_or_default();
                        let filtered = !self.filter.trim().is_empty()
                            || (self.settings.hide_sleeping_workspaces
                                && !self.listed(&self.projects[i]).0.is_empty());
                        if !list.is_empty() || !filtered {
                            sections.push(cards(lane, list));
                        }
                    }
                }
            }
        }
        sections
    }

    pub(super) fn card_group_keys(&self) -> Vec<PathBuf> {
        let mut keys = BTreeSet::new();
        for project in &self.projects {
            let name = project.path.to_string_lossy();
            if self.settings.hidden_projects.iter().any(|p| p == &name)
                || (!self.settings.project_filter.is_empty()
                    && !self.settings.project_filter.iter().any(|p| p == &name))
            {
                continue;
            }
            let meta = self.listed(project).1;
            let visible = self.visible_cards(project);
            let pins = pinned_paths(meta, &visible);
            for (workspace, _) in visible {
                let lane = if pins.contains(workspace.path.as_path()) {
                    Lane::Pinned
                } else {
                    Lane::Status(meta.get(&workspace.path).and_then(|m| m.status.clone()))
                };
                keys.insert(lane.fold_key(self));
            }
        }
        keys.into_iter().collect()
    }

    pub(super) fn active_lane_key(&self, project: &Project, path: &Path) -> Option<PathBuf> {
        let lane = if pinned_paths(&self.metadata, &self.visible_cards(project)).contains(path) {
            Lane::Pinned
        } else if self.settings.group_by_workspace_status {
            Lane::Status(self.metadata.get(path).and_then(|m| m.status.clone()))
        } else {
            return None;
        };
        Some(lane.fold_key(self))
    }

    pub(super) fn status_header(
        &self,
        ui: &mut Ui,
        p: &Palette,
        fill: RowFill,
        lane: &Lane,
        n: usize,
        expanded: bool,
    ) -> (Rect, Response) {
        let (label, color) = match lane {
            Lane::Pinned => ("Pinned", None),
            Lane::Status(Some(id)) => self
                .settings
                .board_statuses
                .iter()
                .find(|s| &s.id == id)
                .map_or((id.as_str(), None), |s| {
                    (s.label.as_str(), s.color.as_deref())
                }),
            Lane::Status(None) => ("No status", None),
            Lane::Project(_) => unreachable!(),
        };
        let (rect, response) = controls::row(ui, 28., false, true, fill, label);
        let center = rect.center().y;
        let left = pos2(rect.left() + 14., center);
        if lane == &Lane::Pinned {
            icons::paint(
                ui.painter(),
                Rect::from_center_size(left, vec2(14., 14.)),
                Icon::Pin,
                p.muted_foreground,
            );
        } else {
            let ink = color
                .and_then(|s| Color32::from_hex(s).ok())
                .unwrap_or(p.muted_foreground);
            ui.painter().circle_stroke(left, 4., (1.5, ink));
        }
        controls::text(
            ui,
            pos2(rect.left() + 28., center),
            rect.width() - 92.,
            label,
            theme::sans(13.),
            p.foreground,
        );
        ui.painter().text(
            pos2(rect.right() - 30., center),
            Align2::RIGHT_CENTER,
            n.to_string(),
            theme::sans(11.),
            p.muted_foreground,
        );
        icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(rect.right() - 14., center), vec2(14., 14.)),
            if expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            p.muted_foreground,
        );
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_expanded(expanded);
            node.set_description(format!(
                "{n} {}. {}",
                if n == 1 { "workspace" } else { "workspaces" },
                if lane == &Lane::Pinned {
                    "Drop here to pin"
                } else {
                    "Drop here to change status"
                }
            ));
        });
        (rect, response)
    }

    pub(super) fn sidebar_extras(
        &self,
        ui: &mut Ui,
        p: &Palette,
        fill: RowFill,
        project: &Project,
        archive_change: &mut Option<(PathBuf, bool)>,
    ) {
        let current = self.project.as_ref() == Some(project);
        if self
            .creation
            .as_ref()
            .is_some_and(|c| &c.project == project)
        {
            controls::strip(ui, 28.0, 0.0, |ui| {
                ui.add_space(8.0);
                ui.add(egui::Spinner::new().size(12.0));
                ui.add(
                    Label::new(RichText::new("Creating workspace…").size(12.0).weak())
                        .selectable(false),
                );
            });
        }
        if current && !self.archived.is_empty() {
            let label = format!("Archived, {} worktrees", self.archived.len());
            let (rect, response) = controls::row(ui, 28.0, false, true, fill, &label);
            let middle = rect.center().y;
            let used = controls::text(
                ui,
                pos2(rect.left() + 26.0, middle),
                rect.width() - 34.0,
                "Archived",
                theme::sans(12.0),
                p.muted_foreground,
            );
            controls::text(
                ui,
                pos2(rect.left() + 34.0 + used, middle),
                rect.width() - 42.0 - used,
                &self.archived.len().to_string(),
                theme::sans(11.0),
                p.muted_foreground,
            );
            egui::Popup::menu(&response).show(|ui| {
                ui.add(
                    Label::new(RichText::new("Restore archived worktree").size(12.0).weak())
                        .selectable(false),
                );
                for w in &self.archived {
                    if ui.button(w.path.display().to_string()).clicked() {
                        *archive_change = Some((w.path.clone(), false));
                        ui.close();
                    }
                }
            });
        }
    }
}
