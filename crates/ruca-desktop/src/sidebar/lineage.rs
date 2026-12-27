//! Derive both the disclosure and the title signals from the exact rows being
//! displayed, after filtering and sorting. No hidden card opens a workspace.
use super::{
    Align2, Card, Desktop, Icon, Palette, Path, PathBuf, Project, ProjectKind, Rect, Response, Ui,
    WidgetInfo, WidgetType, children_key, egui, group_key, icons, pos2, theme, vec2,
};
use std::collections::BTreeMap;

/// Deep branches still need enough space for a clickable title and toggle.
pub(super) fn indent(rect: Rect, depth: usize) -> f32 {
    (14. * depth as f32).min((rect.width() - 152.).max(0.))
}

/// Preserve sibling order and visit a stored cycle only once. An explicit
/// stack keeps even a long chain or a corrupt parent loop off the call stack.
pub(super) fn nest<'a, T, K: Ord + Copy>(
    cards: Vec<(T, Card<'a>)>,
    path: impl Fn(&T) -> K,
    parents: &BTreeMap<K, K>,
) -> Vec<(T, Card<'a>)> {
    if parents.is_empty() {
        return cards;
    }
    let paths: Vec<_> = cards.iter().map(|(w, _)| path(w)).collect();
    let positions: BTreeMap<_, _> = paths.iter().enumerate().map(|(at, p)| (*p, at)).collect();
    let mut children = vec![Vec::new(); cards.len()];
    let mut roots = Vec::new();
    for (at, path) in paths.iter().enumerate() {
        if let Some(&parent) = parents.get(path).and_then(|p| positions.get(p))
            && parent != at
        {
            children[parent].push(at);
        } else {
            roots.push(at);
        }
    }
    let mut slots: Vec<_> = cards.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(slots.len());
    let mut stack = Vec::new();
    for root in roots.into_iter().chain(0..slots.len()) {
        stack.push((root, 0));
        while let Some((at, depth)) = stack.pop() {
            let Some((row, mut card)) = slots[at].take() else {
                continue;
            };
            card.depth = depth;
            out.push((row, card));
            stack.extend(children[at].iter().rev().map(|&child| (child, depth + 1)));
        }
    }
    out
}

#[derive(Default, Clone, Copy)]
pub(super) struct Signal {
    agents: [usize; 4],
    unread: usize,
    working: bool,
    current: bool,
}

impl Signal {
    pub(super) fn of(card: &Card) -> Self {
        Self {
            agents: super::agent_counts(card.agents.iter().map(|agent| agent.status)),
            unread: usize::from(card.unread),
            working: card.working,
            current: card.current,
        }
    }

    fn include(&mut self, other: Self) {
        self.unread += other.unread;
        self.working |= other.working;
        self.current |= other.current;
        for (total, n) in self.agents.iter_mut().zip(other.agents) {
            *total += n;
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Children {
    pub count: usize,
    attention: usize,
    working: usize,
    all: Signal,
}

pub(super) struct Row {
    pub visible: bool,
    pub folded: bool,
    pub children: Children,
    parent: Option<usize>,
    own: Signal,
}

/// A direct child contributes a single priority state to its parent's chip.
/// The title and tooltip additionally account for every hidden descendant.
pub(super) fn rows(nodes: impl Iterator<Item = (usize, bool, Signal)>) -> Vec<Row> {
    let mut stack: Vec<usize> = Vec::new();
    let mut rows: Vec<Row> = Vec::with_capacity(nodes.size_hint().0);
    for (depth, folded, own) in nodes {
        stack.truncate(depth);
        let parent = stack.last().copied();
        let visible = parent.is_none_or(|p| rows[p].visible && !rows[p].folded);
        stack.push(rows.len());
        rows.push(Row {
            visible,
            folded,
            children: Children::default(),
            parent,
            own,
        });
    }
    for i in (0..rows.len()).rev() {
        let Some(parent) = rows[i].parent else {
            continue;
        };
        let own = rows[i].own;
        let descendants = rows[i].children.all;
        let summary = &mut rows[parent].children;
        summary.count += 1;
        if own.agents[0] != 0 {
            summary.attention += 1;
        } else if own.working {
            summary.working += 1;
        }
        summary.all.include(own);
        summary.all.include(descendants);
    }
    rows
}

impl Row {
    pub(super) fn apply(self, card: &mut Card) {
        card.children = self.children;
        card.folded = self.folded && self.children.count > 0;
        card.waiting = self.own.agents[0] > 0;
        if card.folded {
            card.unread |= self.children.all.unread > 0;
            card.waiting |= self.children.all.agents[0] > 0;
            card.working |= self.children.all.working;
        }
    }
}

impl Children {
    pub(super) fn contains_current(self) -> bool {
        self.all.current
    }

    fn description(self) -> String {
        let mut detail = Vec::new();
        if self.attention != 0 {
            detail.push(if self.attention == 1 {
                "1 needs attention".into()
            } else {
                format!("{} need attention", self.attention)
            });
        }
        if self.working != 0 {
            detail.push(format!("{} working", self.working));
        }
        let mut lines = Vec::new();
        if !detail.is_empty() {
            lines.push(detail.join(", "));
        }
        if self.all.agents.iter().any(|&n| n > 0) {
            lines.push(super::describe_agents(self.all.agents));
        }
        if self.all.unread != 0 {
            let suffix = if self.all.unread == 1 { "" } else { "s" };
            lines.push(format!("{} unread workspace{suffix}", self.all.unread));
        }
        lines.join("\n")
    }
}

/// Keep the disclosure in the same corner in compact and full layouts. Drop
/// optional counters before they would displace the title in a narrow card.
pub(super) struct Toggle {
    pub hit: Response,
    count: String,
    branch: bool,
    folded: bool,
    counters: Vec<(Option<Icon>, String, f32)>,
}

impl Toggle {
    pub(super) fn show(
        ui: &mut Ui,
        workspace: &Path,
        card: &Card,
        bounds: Rect,
        trailing: &mut f32,
    ) -> Option<Self> {
        let summary = card.children;
        if summary.count == 0 {
            return None;
        }
        let verb = if card.folded { "Show" } else { "Hide" };
        let suffix = if summary.count == 1 { "" } else { "s" };
        let name = format!("{verb} {} child workspace{suffix}", summary.count);
        let count = summary.count.to_string();
        let digit = ui.fonts(|f| f.glyph_width(&theme::mono(11.), '0'));
        let mut width = 21. + digit * count.len() as f32;
        let badges = 18. * f32::from(u8::from(card.pinned) + u8::from(card.muted))
            + if card.pull.is_some() { 56. } else { 0. }
            + if card.main { 54. } else { 0. }
            + if card.ports > 0 { 32. } else { 0. };
        let room = *trailing - bounds.left() - badges - 95.;
        let mut counters = Vec::new();
        if card.folded {
            for (icon, n) in [
                (Some(Icon::Bell), summary.attention),
                (None, summary.working),
            ] {
                if n == 0 {
                    continue;
                }
                let text = n.to_string();
                let slot = 17. + text.len() as f32 * digit;
                if width + slot > room {
                    break;
                }
                width += slot;
                counters.push((icon, text, slot));
            }
        }
        // Give visible statuses priority over the branch decoration.
        let branch = width + 14. <= room;
        if branch {
            width += 14.;
        }
        let at = Rect::from_min_size(pos2(*trailing - width, bounds.top() + 7.), vec2(width, 18.));
        *trailing -= width + 4.;
        let hit = ui.interact(
            at,
            card.control_id(("workspace-children", workspace)),
            // Own the full pointer gesture, or a drag starting on the
            // disclosure would move the workspace card underneath it.
            egui::Sense::click_and_drag(),
        );
        hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &name));
        let detail = summary.description();
        ui.ctx().accesskit_node_builder(hit.id, |node| {
            node.set_expanded(!card.folded);
            if !detail.is_empty() {
                node.set_description(detail.clone());
            }
        });
        let hit = hit.on_hover_text(if detail.is_empty() {
            name
        } else {
            format!("{name}\n{detail}")
        });
        Some(Self {
            hit,
            count,
            branch,
            folded: card.folded,
            counters,
        })
    }

    pub(super) fn paint(self, ui: &Ui, p: &Palette) {
        let at = self.hit.rect;
        let painter = ui.painter();
        if self.hit.hovered() || self.hit.has_focus() {
            painter.rect_filled(at, 4, p.hover(p.worktree_sidebar_accent));
        }
        let y = at.center().y;
        if self.branch {
            let branch = Rect::from_center_size(pos2(at.left() + 8., y), vec2(11., 11.));
            icons::paint(painter, branch, Icon::GitBranch, p.muted_foreground);
        }
        let mark = Rect::from_center_size(pos2(at.right() - 8., y), vec2(12., 12.));
        icons::paint(
            painter,
            mark,
            if self.folded {
                Icon::ChevronRight
            } else {
                Icon::ChevronDown
            },
            p.muted_foreground,
        );
        painter.text(
            pos2(at.left() + if self.branch { 16. } else { 2. }, y),
            Align2::LEFT_CENTER,
            self.count,
            theme::mono(11.),
            p.muted_foreground,
        );
        let mut x = at.right() - 16.;
        for (icon, text, width) in self.counters.into_iter().rev() {
            x -= width;
            let ink = if icon.is_some() {
                p.status_warning
            } else {
                p.link
            };
            let mark = Rect::from_center_size(pos2(x + 6., y), vec2(10., 10.));
            if let Some(icon) = icon {
                icons::paint(painter, mark, icon, ink);
            } else {
                painter.circle_filled(mark.center(), 3., ink);
            }
            painter.text(
                pos2(x + 13., y),
                Align2::LEFT_CENTER,
                text,
                theme::mono(11.),
                ink,
            );
        }
    }
}

impl Desktop {
    /// A filter can remove a row from the tree entirely. Only a folded
    /// descendant can be represented or revealed by its visible ancestor.
    fn active_card_in_tree(&self, project: &Project, active: &Path) -> bool {
        let key = project.path.to_string_lossy();
        let picked = &self.settings.project_filter;
        if self.settings.hidden_projects.iter().any(|p| p == &key)
            || (!picked.is_empty() && !picked.iter().any(|p| p == &key))
        {
            return false;
        }
        self.workspaces
            .iter()
            .find(|w| w.path == active)
            .is_some_and(|w| {
                self.visible_workspace(project, w)
                    && super::matches(
                        &self.filter,
                        project,
                        &Card::of(
                            w,
                            self.metadata.get(active),
                            project.kind == ProjectKind::Git,
                        ),
                    )
            })
    }

    /// The fold that Orca's Toggle child workspaces turns: of the card the list's keyboard is on,
    /// or else of the open workspace, and of its parent when it has no child in the list itself.
    pub(crate) fn child_fold(&self) -> Option<PathBuf> {
        let (project, path) = match &self.list_cursor {
            Some((project, path)) => (project, path),
            None => (self.project.as_ref()?, self.workspace.as_ref()?),
        };
        let notes = self.listed(project).1.get(path);
        [Some(path), notes.and_then(|m| m.parent.as_ref())]
            .into_iter()
            .flatten()
            .find(|path| self.card_parents.contains(*path))
            .map(|path| children_key(path))
    }

    pub(crate) fn toggle_children(&mut self) {
        if self.list_cursor.is_some() && self.marked_in_sight().is_none() {
            return;
        }
        let Some(key) = self.child_fold() else {
            return;
        };
        if self.collapsed.remove(&key) {
            self.sidebar_open = true;
        } else {
            self.collapsed.insert(key);
        }
    }

    /// Reveal the active branch only. Sibling disclosures stay as the user left them.
    pub(super) fn reveal_card_ancestors(&mut self) {
        let (Some(project), Some(path)) = (&self.project, &self.workspace) else {
            return;
        };
        if !self.active_card_in_tree(project, path) {
            return;
        }
        if let Some(key) = self.active_lane_key(project, path) {
            self.collapsed.remove(&key);
        } else {
            self.collapsed.remove(&project.path);
            for group in self
                .groups
                .iter()
                .filter(|group| group.projects.contains(&project.path))
            {
                let mut next = Some(group.id.as_str());
                for _ in 0..self.groups.len() {
                    let Some(id) = next else { break };
                    self.collapsed.remove(&group_key(id));
                    next = self
                        .groups
                        .iter()
                        .find(|g| g.id == id)
                        .and_then(|g| g.parent_group_id.as_deref());
                }
            }
        }
        let mut cursor = path;
        for _ in 0..self.metadata.len() {
            let Some(parent) = self.metadata.get(cursor).and_then(|m| m.parent.as_ref()) else {
                break;
            };
            if parent == path {
                break;
            }
            self.collapsed.remove(&children_key(parent));
            cursor = parent;
        }
    }

    /// Stepping past a folded active branch starts at its visible parent.
    pub(crate) fn visible_workspace_position(&self) -> Option<usize> {
        let active = self.workspace.as_ref()?;
        let project = self.project.as_ref()?;
        let index = |path: &Path| {
            self.card_order
                .iter()
                .position(|(p, w)| p.path == project.path && w == path)
        };
        if let Some(at) = index(active) {
            return Some(at);
        }
        if !self.active_card_in_tree(project, active) {
            return None;
        }
        let mut cursor = active;
        for _ in 0..self.metadata.len() {
            cursor = self.metadata.get(cursor)?.parent.as_ref()?;
            if self.collapsed.contains(&children_key(cursor))
                && let Some(at) = index(cursor)
            {
                return Some(at);
            }
        }
        None
    }
}
