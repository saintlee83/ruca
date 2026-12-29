//! Group cards across projects without losing their workspace identities.
//! Disclosure keys are independent across project, status and review views.
use super::*;
use ruca_workspace::github::sidebar::Reviews;
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ReviewGroup {
    Done,
    InReview,
    InProgress,
    Closed,
}

impl ReviewGroup {
    /// How the work on `branch`, whose checkout is at `head`, stands.
    pub(super) fn of(
        (branch, head): (Option<&str>, Option<&str>),
        listing: Option<&Listing>,
        link: Option<&PullLink>,
    ) -> Self {
        let Some(listing) = listing else {
            return Self::InProgress;
        };
        let reviews = &listing.pulls;
        let chosen = workspace_pull(Some(reviews), branch, link);
        if let Some(chosen) = chosen {
            return match chosen.standing() {
                Some(Standing::Merged) => Self::Done,
                Some(Standing::Closed) => Self::Closed,
                Some(Standing::Open) => Self::InReview,
                Some(Standing::Draft) | None => Self::InProgress,
            };
        }
        let finished = reviews.each().find_map(|reviews| {
            let this = reviews.finished.iter().filter(|row| {
                branch == Some(&*row.pull.head_ref_name)
                    && row.pull.head_ref_name != row.pull.base_ref_name
                    && head == Some(&*row.commit)
                    && link.is_none_or(|link| !link.hides(reviews.repo.as_deref(), row.pull.number))
            });
            // One that was closed can have been offered again and merged.
            this.max_by_key(|row| row.merged)
        });
        if let Some(finished) = finished {
            return if finished.merged {
                Self::Done
            } else {
                Self::Closed
            };
        }
        Self::InProgress
    }

    fn label(self) -> &'static str {
        match self {
            Self::Done => "Done",
            Self::InReview => "In review",
            Self::InProgress => "In progress",
            Self::Closed => "Closed",
        }
    }
}

/// How a card's pull request stands, as far as the last read tells.
pub(super) fn standing(
    reviews: &Reviews,
    number: u64,
    pull: Option<&PullRequest>,
) -> Option<Standing> {
    let same = |pull: &PullRequest| pull.number == number;
    // A linked pull request can be finished, whatever this checkout's commit is.
    let linked = reviews.linked.iter().find(|row| same(&row.pull));
    if let Some(ended @ (Standing::Merged | Standing::Closed)) = linked.map(|row| row.standing) {
        return Some(ended);
    }
    if let Some(row) = reviews.finished.iter().find(|row| same(&row.pull)) {
        return Some(if row.merged {
            Standing::Merged
        } else {
            Standing::Closed
        });
    }
    Some(if pull?.is_draft {
        Standing::Draft
    } else {
        Standing::Open
    })
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Lane {
    Pinned,
    All,
    Review(ReviewGroup),
    Status(Option<String>),
    Project(usize),
}

impl Lane {
    pub fn fold_key(&self, app: &Desktop) -> PathBuf {
        match self {
            Self::All => PathBuf::from("workspace-all"),
            Self::Review(status) => PathBuf::from(format!("workspace-pr:{status:?}")),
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
    pub(crate) fn last_activity(&self, path: &Path) -> Option<u64> {
        self.benches
            .get(path)
            .and_then(|tabs| tabs.last_activity_at)
            .or_else(|| self.saved.workspace_tabs(path)?.last_activity_at)
    }

    fn workspace_lane(&self, index: usize, workspace: &Workspace, meta: Option<&Metadata>) -> Lane {
        match self.settings.view.group {
            Group::Project => Lane::Project(index),
            Group::None => Lane::All,
            Group::Status => Lane::Status(meta.and_then(|m| m.status.clone())),
            Group::PullRequest => Lane::Review(ReviewGroup::of(
                (workspace.branch.as_deref(), workspace.head.as_deref()),
                self.listings.get(&self.projects[index].path),
                meta.and_then(|m| m.pull.as_ref()),
            )),
        }
    }

    fn visible_cards(&self, project: &Project) -> Vec<(&Workspace, Card<'_>)> {
        let (workspaces, metadata) = self.listed(project);
        workspaces
            .iter()
            .filter(|w| self.visible_workspace(project, w))
            .map(|w| {
                (
                    w,
                    Card::of(w, metadata.get(&w.path), project.kind == ProjectKind::Git),
                )
            })
            .filter(|(_, card)| matches(&self.filter, project, card))
            .collect()
    }

    /// The workspaces under a project's own header, without those that only Pinned lists.
    pub(super) fn unpinned<'a>(
        &'a self,
        project: &'a Project,
    ) -> impl Iterator<Item = &'a Workspace> + use<'a> {
        let shown = self.visible_cards(project);
        let pins: Vec<PathBuf> = if self.settings.cards.repeat_pinned {
            vec![]
        } else {
            let pins = pinned_paths(self.listed(project).1, &shown);
            pins.into_iter().map(Path::to_owned).collect()
        };
        shown
            .into_iter()
            .map(|(w, _)| w)
            .filter(move |w| !pins.contains(&w.path))
    }

    pub(super) fn card_sections<'a>(
        &'a self,
        rows: Vec<ProjectRow>,
        excluded: &[String],
    ) -> Vec<Section<'a>> {
        let mut buckets: BTreeMap<Lane, Cards<'_>> = BTreeMap::new();
        // Look up each card once, even when most of the workspaces are muted.
        let muted: HashSet<&Path> = self
            .settings
            .muted_workspaces
            .iter()
            .map(Path::new)
            .collect();
        let group = self.settings.view.group;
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
                card.muted = muted.contains(w.path.as_path());
                let key = self.sort_key(project, w, meta);
                (card.working, card.unread) = (key.working, key.unread);
                card.last_activity = key.latest;
                card.held = self.held_key(project, &w.path);
                if pins.contains(w.path.as_path()) {
                    let pinned = buckets.entry(Lane::Pinned).or_default();
                    if !self.settings.cards.repeat_pinned {
                        pinned.push(((index, w), card));
                        continue;
                    }
                    pinned.push(((index, w), card.clone()));
                    card.repeated = true;
                }
                let lane = self.workspace_lane(index, w, meta);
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
            arrange(&mut list, self.settings.view.sort, |(index, _)| {
                self.projects[*index].name.as_str()
            });
            Section::Cards(
                lane,
                nest(list, |(index, w)| (*index, w.path.as_path()), &parents),
            )
        };
        if let Some(pins) = buckets.remove(&Lane::Pinned) {
            sections.push(cards(Lane::Pinned, pins));
        }
        if group != Group::Project && group != Group::Status {
            sections.extend(buckets.into_iter().map(|(lane, list)| cards(lane, list)));
        } else if group == Group::Status {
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
                            || (self.active_filters() > 0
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

    /// The rows of the list by project, and the projects left out of it: hidden ones, and those
    /// the Projects filter does not pick.
    pub(super) fn list_rows(&self) -> (Vec<ProjectRow>, Vec<String>) {
        let mut excluded = self.settings.hidden_projects.clone();
        let picked = &self.settings.project_filter;
        if !picked.is_empty() {
            excluded.extend(
                self.projects
                    .iter()
                    .map(|p| p.path.to_string_lossy().into_owned())
                    .filter(|key| !picked.contains(key)),
            );
        }
        let mut rows = project_rows(&self.projects, &self.groups, &self.collapsed, &excluded);
        if self.settings.project_order_recent {
            by_recency(&mut rows, |index| {
                u64::MAX - self.project_visited(&self.projects[index])
            });
        }
        (rows, excluded)
    }

    /// The workspaces from the top of the list, as [`Self::project_list`] shows them, without
    /// drawing it: it is not in view on most pages.
    pub(crate) fn listed_order(&self) -> Vec<(Project, PathBuf)> {
        let (rows, excluded) = self.list_rows();
        let mut listed = BTreeSet::new();
        let mut order = vec![];
        for section in self.card_sections(rows, &excluded) {
            let Section::Cards(lane, cards) = section else {
                continue;
            };
            if lane != Lane::All && self.collapsed.contains(&lane.fold_key(self)) {
                continue;
            }
            let shown = lineage::rows(cards.iter().map(|((_, w), card)| {
                let folded = self.collapsed.contains(&children_key(&w.path));
                (card.depth, folded, lineage::Signal::of(card))
            }));
            for (((index, w), _), row) in cards.iter().zip(shown) {
                if row.visible && listed.insert((*index, w.path.as_path())) {
                    order.push((self.projects[*index].clone(), w.path.clone()));
                }
            }
        }
        order
    }

    pub(super) fn card_group_keys(&self) -> Vec<PathBuf> {
        let mut keys = BTreeSet::new();
        for (index, project) in self.projects.iter().enumerate() {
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
                if pins.contains(workspace.path.as_path()) {
                    keys.insert(Lane::Pinned.fold_key(self));
                    if !self.settings.cards.repeat_pinned {
                        continue;
                    }
                }
                let lane = self.workspace_lane(index, workspace, meta.get(&workspace.path));
                if lane != Lane::All {
                    keys.insert(lane.fold_key(self));
                }
            }
        }
        keys.into_iter().collect()
    }

    pub(super) fn active_lane_key(&self, project: &Project, path: &Path) -> Option<PathBuf> {
        let lane = if pinned_paths(&self.metadata, &self.visible_cards(project)).contains(path) {
            Lane::Pinned
        } else if self.settings.view.group != Group::Project {
            let index = self.projects.iter().position(|p| p.path == project.path)?;
            let workspace = self.workspaces.iter().find(|w| w.path == path)?;
            self.workspace_lane(index, workspace, self.metadata.get(path))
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
        cards: &Cards<'_>,
        expanded: bool,
    ) -> (Rect, Response) {
        let n = cards.len();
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
            Lane::Review(status) => (status.label(), None),
            Lane::Project(_) | Lane::All => unreachable!(),
        };
        let (rect, response) =
            controls::keyed_row(ui, ui.id().with(lane.fold_key(self)), 28., fill, label);
        let center = rect.center().y;
        let left = pos2(rect.left() + 14., center);
        if lane == &Lane::Pinned {
            icons::paint(
                ui.painter(),
                Rect::from_center_size(left, vec2(14., 14.)),
                Icon::Pin,
                p.muted_foreground,
            );
        } else if let Lane::Review(status) = lane {
            icons::paint(
                ui.painter(),
                Rect::from_center_size(left, vec2(14., 14.)),
                Icon::GitPullRequest,
                match status {
                    ReviewGroup::Done => p.status_success,
                    ReviewGroup::InReview => p.primary,
                    ReviewGroup::Closed => p.destructive,
                    ReviewGroup::InProgress => p.muted_foreground,
                },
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
        if controls::all_needed(ui.ctx()) {
            let hidden = cards.iter().filter(|_| !expanded);
            let hidden = hidden.map(|((index, w), _)| (&self.projects[*index], *w));
            controls::name(&response, &self.header_words(label, hidden, None));
            controls::folds(&response, expanded);
        }
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_description(format!(
                "{n} {}. {}",
                if n == 1 { "workspace" } else { "workspaces" },
                match lane {
                    Lane::Pinned => "Drop here to pin",
                    Lane::Status(_) => "Drop here to change status",
                    Lane::Review(_) => "Grouped by pull request status",
                    _ => unreachable!(),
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
        let several = self.creations().count() > 1;
        for job in self.creations().filter(|c| &c.project == project) {
            let text = if several {
                format!("Creating {}…", job.branch)
            } else {
                "Creating workspace…".to_owned()
            };
            let row = |ui: &mut Ui| {
                ui.add_space(8.0);
                ui.add(crate::motion::Spinner::new().size(12.0));
                ui.scope(|ui| {
                    ui.set_max_width((ui.available_width() - 28.0).max(40.0));
                    let text = RichText::new(text).size(12.0).weak();
                    ui.add(Label::new(text).selectable(false).truncate())
                        .on_hover_text(&job.branch);
                });
                if !job.progress.cancelled() {
                    let branch = several.then_some(job.branch.as_str());
                    job.progress.cancel_button(ui, true, branch);
                }
            };
            ui.push_id(job.progress.id(), |ui| controls::strip(ui, 28.0, 0.0, row));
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
