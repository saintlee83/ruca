//! The tabs of one workspace, in strip order.

use crate::split::{Goal, Move, Ratio, Split};
use crate::terminal::Terminal;
use ruca_sessions::Uuid;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[expect(
    clippy::large_enum_variant,
    reason = "a workspace has a handful of tabs; boxing the split would only add indirection"
)]
pub enum Tab {
    Terminal(Split<Terminal>),
    /// A requested terminal occupies its final position while the worker starts.
    Starting(Uuid),
    /// A placeholder while a terminal tab is rebuilt; never added to a strip on purpose.
    NewSession,
    Chat,
    /// An unsent conversation with its own composer, independent of the workspace chat.
    Draft(Uuid),
    /// Orca's chat in a tab of its own, by its conversation and the title it last had.
    Conversation(Uuid, String),
    /// A bot group's room: the group, the room, and the title it last had.
    Room(Uuid, Uuid, String),
    /// The original Browser tab is still the destination of workspace links.
    Browser,
    /// A user-created browser has a page of its own, independent of its position.
    BrowserPage(Uuid),
    Changes,
    Diff(Box<crate::review::file::View>),
    CommitDiff(Box<crate::history::CommitDiff>),
    /// Orca's Git Graph: every branch's commits, drawn as a graph.
    Graph,
    /// Orca's Conflict Review: the conflicted files, settled one conflict at a time.
    Conflicts,
    /// A document of the explorer, by its path in the workspace.
    File(PathBuf),
    /// A picture of the workspace, shown and not edited.
    Image(PathBuf),
}

impl Tab {
    pub fn new_browser() -> Self {
        Self::BrowserPage(Uuid::new_v4())
    }

    pub fn new_chat() -> Self {
        Self::Draft(Uuid::new_v4())
    }

    /// Next/Previous Tab of Same Type visits each tool's workspace tab and independent tabs.
    pub fn kind(&self) -> std::mem::Discriminant<Self> {
        match self {
            Self::BrowserPage(_) => std::mem::discriminant(&Self::Browser),
            Self::Terminal(_) => std::mem::discriminant(&Self::Starting(Uuid::nil())),
            Self::Draft(_) | Self::Conversation(..) => std::mem::discriminant(&Self::Chat),
            _ => std::mem::discriminant(self),
        }
    }

    /// What the strip and Orca's palette call the tab.
    pub fn title(&self) -> String {
        match self {
            Tab::Terminal(split) => split.title(),
            Tab::Starting(_) => "Terminal".to_owned(),
            Tab::NewSession => "New session".to_owned(),
            Tab::Chat => "Chat".to_owned(),
            Tab::Draft(_) => "New chat".to_owned(),
            Tab::Conversation(_, title) if title.is_empty() => "Chat".to_owned(),
            Tab::Conversation(_, title) | Tab::Room(_, _, title) => title.clone(),
            Tab::Browser => "Browser".to_owned(),
            Tab::BrowserPage(_) => "New Browser Tab".to_owned(),
            Tab::Changes => "Changes".to_owned(),
            Tab::Diff(view) => view.title(),
            Tab::CommitDiff(view) => format!("Commit {}", view.id.get(..8).unwrap_or(&view.id)),
            Tab::Graph => "Git Graph".to_owned(),
            Tab::Conflicts => "Conflicts".to_owned(),
            Tab::File(path) | Tab::Image(path) => path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
        }
    }

    pub(crate) fn accepts_title(&self) -> bool {
        matches!(
            self,
            Tab::Terminal(_) | Tab::Starting(_) | Tab::Draft(_) | Tab::Conversation(..)
        )
    }

    /// Who the tab is, whatever its place: its first session, its file, or its kind.
    pub fn key(&self) -> String {
        match self {
            Tab::Terminal(split) => split
                .leaves()
                .first()
                .map_or_else(String::new, |t| t.id().to_string()),
            Tab::File(path) | Tab::Image(path) => format!("file:{}", path.display()),
            Tab::Diff(view) => view.key().to_owned(),
            Tab::CommitDiff(view) => format!("commit:{}", view.id),
            Tab::Starting(id) => format!("starting:{id}"),
            Tab::Draft(id) => format!("draft:{id}"),
            Tab::Conversation(id, _) => format!("chat:{id}"),
            Tab::Room(_, id, _) => format!("room:{id}"),
            Tab::BrowserPage(id) => format!("browser:{id}"),
            other => other.title(),
        }
    }

    pub fn has_session(&self, id: Uuid) -> bool {
        matches!(self, Tab::Terminal(split) if split.leaves().iter().any(|t| t.id() == id))
    }

    /// Whether a session of it is still read.
    pub fn terminal_opens(&self) -> bool {
        matches!(self, Tab::Terminal(split) if split.leaves().iter().any(|t| t.is_opening()))
    }

    /// The same tab for the strip's purposes: the same file, or the same one-of-a-kind tab.
    /// Terminal tabs are never the same.
    fn same(&self, other: &Tab) -> bool {
        match (self, other) {
            (Tab::Terminal(_), _) => false,
            (Tab::Diff(a), Tab::Diff(b)) => a.key() == b.key(),
            (Tab::CommitDiff(a), Tab::CommitDiff(b)) => a.id == b.id,
            (Tab::File(a), Tab::File(b)) | (Tab::Image(a), Tab::Image(b)) => a == b,
            (Tab::Starting(a), Tab::Starting(b))
            | (Tab::Draft(a), Tab::Draft(b))
            | (Tab::Conversation(a, _), Tab::Conversation(b, _))
            | (Tab::Room(_, a, _), Tab::Room(_, b, _))
            | (Tab::BrowserPage(a), Tab::BrowserPage(b)) => a == b,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }
}

#[derive(Default)]
pub struct Tabs {
    /// A deliberate Sleep wakes on navigation, never on a passive restore.
    pub asleep: bool,
    /// Last visit, terminal output or completed chat turn in this workspace.
    pub last_activity_at: Option<u64>,
    pub list: Vec<Tab>,
    /// A first visit awaiting its default terminal, independent of the active workspace.
    pub initial_shell: bool,
    pub front: usize,
    /// A tab shown beside the front one, on the right.
    pub side: Option<usize>,
    /// Show Beside is bound to two specific tabs rather than a persistent group.
    beside_sizes: HashMap<[String; 2], Ratio>,
    /// One workspace's close order across tools, documents and fresh shell requests.
    pub closed: ClosedTabs,
    /// Drafts can be reopened in this window. Only their tab IDs reach the state file.
    pub chat_drafts: HashMap<Uuid, crate::chat::Chat>,
    /// Orca's preview tab: the file opened last by browsing, which the next one browsed
    /// replaces until it is edited.
    pub preview: Option<PathBuf>,
    /// Untitled notes created by this window, including while another workspace is active.
    pub(crate) untitled: std::collections::HashMap<PathBuf, crate::new_markdown::Note>,
    /// A new note's editor keeps its identity when Save as changes its file key.
    pub(crate) note_editors: std::collections::HashMap<PathBuf, Uuid>,
    /// Changes is a view of this workspace's existing file tab, not another tab.
    pub(crate) changes: HashMap<PathBuf, crate::workbench::changes_mode::Mode>,
    /// Rendered Markdown shows metadata unless the user hides it for this open file.
    pub(crate) hidden_front_matter: HashSet<PathBuf>,
    /// How many tabs at the start of the strip are pinned, as Orca's Pin Tab keeps them.
    pub pinned: usize,
    /// The tabs by who they are, the one in front last first: Orca's Most recent order.
    recency: Vec<String>,
    /// The pane in use when a terminal was last in front. `recency` cannot tell across groups:
    /// entering one also counts the tab it shows.
    last_terminal: Option<Uuid>,
    /// Orca's Tab Color, `#rrggbb` by who the tab is.
    pub colors: std::collections::BTreeMap<String, String>,
    /// User labels belong to tabs. They never overwrite an OSC title, pane name or conversation.
    pub(crate) titles: std::collections::BTreeMap<String, String>,
    pub(crate) renaming: Option<crate::workbench::TabRename>,
    pub(crate) browser_pages: crate::browser::Pages,
    /// Orca's second tab group, when the workbench is split in two.
    pub group: Option<Group>,
    /// A tab strip remembers its last saved command for this window only.
    pub(crate) recent_quick: [Option<Box<crate::state::QuickCommand>>; 2],
    /// Tabs and fields a newer Ruca saved, kept for it: each tab with its place in the saved
    /// strip and whether it was pinned.
    pub(crate) unknown: Vec<(usize, bool, crate::state::SavedTab)>,
    pub(crate) newer: serde_json::Map<String, serde_json::Value>,
}

/// Reopening restores the group's visual position, clamped to the current pin run.
/// A removed group has no destination. In that case use the active group instead.
struct Position {
    key: String,
    group: Option<bool>,
    place: usize,
    pinned: bool,
    color: Option<String>,
    title: Option<String>,
}

/// A terminal close retains only the startup directory and a user-assigned name.
/// No attachment, program, screen or session record is reused on reopen.
pub(crate) struct ClosedTerminal {
    pub cwd: PathBuf,
    pub name: Option<String>,
}

pub(crate) enum ClosedTab {
    Tool(Box<Tab>),
    Terminal(ClosedTerminal),
}

#[derive(Default)]
pub struct ClosedTabs {
    entries: Vec<(ClosedTab, Option<Position>)>,
    removed: Option<Position>,
    reopening: Option<Position>,
}

impl ClosedTabs {
    // A clean editor is removed by reconciliation *after* navigation records
    // the close. Direct closes remove the tab first. Match by identity in both cases.
    fn removed(&mut self, position: Position) {
        if let Some((ClosedTab::Tool(tab), slot)) = self.entries.last_mut()
            && slot.is_none()
            && tab.key() == position.key
        {
            *slot = Some(position);
            self.removed = None;
        } else {
            self.removed = Some(position);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn pop(&mut self) -> Option<ClosedTab> {
        let (tab, position) = self.entries.pop()?;
        self.reopening = position;
        Some(tab)
    }

    /// Keep the last close available when a configured shell cannot be resolved.
    pub fn return_terminal(&mut self, terminal: ClosedTerminal) {
        self.entries
            .push((ClosedTab::Terminal(terminal), self.reopening.take()));
    }

    /// The file picker considers closed documents, never terminal snapshots.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Tab> {
        self.entries.iter().filter_map(|(entry, _)| match entry {
            ClosedTab::Tool(tab) => Some(tab.as_ref()),
            ClosedTab::Terminal(_) => None,
        })
    }

    /// A first send can finish after the draft closed. Keep its original reopen position.
    pub fn replace_draft(&mut self, draft: Uuid, conversation: Tab) -> bool {
        for (entry, position) in &mut self.entries {
            if let ClosedTab::Tool(tab) = entry
                && matches!(tab.as_ref(), Tab::Draft(id) if *id == draft)
            {
                if let Some(position) = position {
                    position.key = conversation.key();
                }
                **tab = conversation;
                return true;
            }
        }
        false
    }

    fn collapse(&mut self, removed_second: bool) {
        // A newly opened split must not inherit a closed split's identity.
        for position in self
            .entries
            .iter_mut()
            .filter_map(|(_, p)| p.as_mut())
            .chain(&mut self.removed)
            .chain(&mut self.reopening)
        {
            position.group = position
                .group
                .filter(|g| *g != removed_second)
                .map(|_| false);
        }
    }
}

pub(crate) struct BesideLayout {
    pub index: usize,
    pub panel: crate::egui::Id,
    pub keys: [String; 2],
    pub ratio: Ratio,
}

/// The second of two tab groups, by who its tabs are, so that moves and closes keep it.
#[derive(Clone, Default)]
pub struct Group {
    pub members: Vec<String>,
    /// The tab the group without the keyboard shows.
    pub shown: Option<String>,
    /// Where it sits: below rather than beside, and before the first group rather than after.
    pub down: bool,
    pub before: bool,
    pub ratio: Ratio,
}

impl Tabs {
    pub fn new(list: Vec<Tab>, front: usize) -> Self {
        Self {
            front: front.min(list.len().saturating_sub(1)),
            list,
            ..Default::default()
        }
    }

    /// What the strip calls the tab at `index`. Orca numbers plain shells named after the
    /// same folder by the order they were started, `ruca`, `ruca · 2`, while more than one
    /// is open.
    pub fn title(&self, index: usize) -> String {
        if !self.titles.is_empty()
            && let Some(tab) = self.list.get(index)
            && let Some(title) = self.titles.get(&tab.key())
        {
            return title.clone();
        }
        if let Some(Tab::BrowserPage(id)) = self.list.get(index)
            && let Some(title) = self.browser_pages.title(*id)
        {
            return title;
        }
        if let Some(Tab::Draft(id)) = self.list.get(index)
            && let Some(chat) = self.chat_drafts.get(id)
        {
            return chat.draft_title();
        }
        let named = |tab: &Tab| match tab {
            Tab::Terminal(split) => Some(split.name()),
            _ => None,
        };
        match self.list.get(index).and_then(named) {
            Some(mine) => numbered(mine, self.list.iter().filter_map(named)),
            None => self.list.get(index).map(Tab::title).unwrap_or_default(),
        }
    }

    pub fn front(&self) -> Option<&Tab> {
        self.list.get(self.front)
    }

    /// Whether the tab at `index` is in the second group.
    pub fn in_group(&self, index: usize) -> bool {
        let Some(group) = &self.group else {
            return false;
        };
        self.list
            .get(index)
            .is_some_and(|tab| group.members.contains(&tab.key()))
    }

    /// Global indices in the strip order drawn by one group.
    pub fn group_indices(&self, second: bool) -> Vec<usize> {
        let Some(group) = &self.group else {
            return if second {
                Vec::new()
            } else {
                (0..self.list.len()).collect()
            };
        };
        let members: HashSet<_> = group.members.iter().collect();
        self.list
            .iter()
            .enumerate()
            .filter_map(|(i, t)| (members.contains(&t.key()) == second).then_some(i))
            .collect()
    }

    pub fn active_indices(&self) -> Vec<usize> {
        self.group_indices(self.in_group(self.front))
    }

    pub fn index_of(&self, key: &str) -> Option<usize> {
        self.list.iter().position(|tab| tab.key() == key)
    }

    /// The active tab of each group, regardless of which group has the keyboard.
    pub fn group_fronts(&self) -> Option<(usize, usize)> {
        let group = self.group.as_ref()?;
        let second = self.in_group(self.front);
        let shown = group
            .shown
            .as_deref()
            .and_then(|key| self.index_of(key))
            .filter(|at| self.in_group(*at) != second)
            .or_else(|| self.group_indices(!second).first().copied())?;
        Some(if second {
            (shown, self.front)
        } else {
            (self.front, shown)
        })
    }

    /// The next selection in a group whose visible tab is leaving. A restored
    /// strip with no usable history picks its right neighbour, then its left.
    fn successor(&self, index: usize) -> Option<usize> {
        let order = self.group_indices(self.in_group(index));
        let previous = self.recent_in(&order, index);
        previous
            .or_else(|| order.iter().copied().find(|i| *i > index))
            .or_else(|| order.into_iter().rev().find(|i| *i < index))
    }

    fn recent_in(&self, order: &[usize], except: usize) -> Option<usize> {
        let indices: HashMap<_, _> = order
            .iter()
            .copied()
            .filter(|i| *i != except)
            .map(|i| (self.list[i].key(), i))
            .collect();
        self.recency
            .iter()
            .find_map(|key| indices.get(key).copied())
    }

    /// Move the tab to the end of its pin partition in the target group.
    pub fn move_to_group(&mut self, index: usize, second: bool, down: bool, before: bool) {
        self.move_to_strip(index, second, usize::MAX, (down, before));
    }

    /// The place a tab let go before the one at `place` of a strip gets: a pinned tab stays
    /// among the pinned ones, and no other goes between them.
    pub fn place_in(&self, second: bool, place: usize, pinned: bool) -> usize {
        let strip = self.group_indices(second);
        let pins = strip.iter().filter(|i| **i < self.pinned).count();
        if pinned {
            place.min(pins)
        } else {
            place.clamp(pins, strip.len())
        }
    }

    /// Lets go of a tab before the one at `place` of a strip, its own or the other group's.
    pub fn drop_tab(&mut self, index: usize, second: bool, place: usize) {
        if self.in_group(index) != second {
            return self.move_to_strip(index, second, place, Default::default());
        }
        let strip = self.group_indices(second);
        let place = self.place_in(second, place, index < self.pinned);
        let gone = strip.iter().take(place).any(|i| *i == index);
        if let Some(to) = strip.get(place - usize::from(gone)) {
            self.move_tab(index, *to);
        }
    }

    /// Puts the group that is only the tab at `index` on this side of the other one.
    pub fn turn_group(&mut self, index: usize, (down, before): (bool, bool)) {
        let second = self.in_group(index);
        if let Some(group) = &mut self.group {
            (group.down, group.before) = (down, before == second);
            group.ratio = Ratio::default();
        }
        self.focus(index);
    }

    /// Move the tab before the one at `place` of the other group's strip. Without another
    /// group it is made at `side`: below rather than beside, and before rather than after.
    /// Leaving a group keeps its selection unless the selected tab itself moved.
    fn move_to_strip(&mut self, index: usize, second: bool, place: usize, side: (bool, bool)) {
        if index >= self.list.len() || self.in_group(index) == second || self.list.len() < 2 {
            return;
        }
        let key = self.list[index].key();
        let fronts = self.group_fronts();
        let source_front = fronts.map_or(self.front, |(a, b)| if second { a } else { b });
        let source = if source_front == index {
            self.successor(index)
        } else {
            Some(source_front)
        };
        let shown = source.map(|i| self.list[i].key());
        let target = fronts.map(|(a, b)| if second { b } else { a });
        if let Some(i) = target {
            self.remember(self.list[i].key());
        }
        let strip = self.group_indices(second);
        let pinned = index < self.pinned;
        let alike = |i: &&usize| (**i < self.pinned) == pinned;
        let next = strip.get(self.place_in(second, place, pinned));
        let to = match next.filter(alike) {
            Some(next) => next - usize::from(index < *next),
            None => *strip.iter().rfind(alike).unwrap_or(&index).max(&index),
        };
        if self.group.is_none() {
            self.closed.collapse(true);
        }
        let group = self.group.get_or_insert_with(|| Group {
            down: side.0,
            before: side.1,
            ..Default::default()
        });
        group.members.retain(|k| *k != key);
        if second {
            group.members.push(key);
        }
        group.shown = shown;
        self.side = None;
        self.relocate(index, to);
        self.front = to;
        self.focus_terminal();
        self.settle_groups();
        self.seen();
    }

    /// Reconcile restored keys with live tabs. The surviving group takes over
    /// the sole strip if its sibling loses its last tab.
    pub fn settle_groups(&mut self) {
        self.front = self.front.min(self.list.len().saturating_sub(1));
        self.pinned = self.pinned.min(self.list.len());
        let Some(group) = &mut self.group else { return };
        let keys: Vec<_> = self.list.iter().map(Tab::key).collect();
        let members: HashSet<_> = group.members.iter().collect();
        let second: Vec<_> = keys
            .iter()
            .filter(|key| members.contains(key))
            .cloned()
            .collect();
        if second.is_empty() || second.len() == keys.len() {
            self.closed.collapse(second.is_empty());
            let other = self.recent_quick[1].take();
            if !second.is_empty() {
                self.recent_quick[0] = other;
            }
            self.group = None;
            return;
        }
        group.members = second;
        let front_second = group.members.contains(&keys[self.front]);
        if !group
            .shown
            .as_ref()
            .is_some_and(|key| keys.contains(key) && group.members.contains(key) != front_second)
        {
            let other =
                |key: &&String| group.members.contains(key) != front_second && keys.contains(key);
            group.shown = self
                .recency
                .iter()
                .find(other)
                .or_else(|| keys.iter().find(other))
                .cloned();
        }
    }

    fn remember(&mut self, key: String) {
        if self.recency.first() != Some(&key) {
            self.recency.retain(|k| *k != key);
            self.recency.insert(0, key);
        }
    }

    pub fn seen(&mut self) {
        if let Some(key) = self.front().map(Tab::key) {
            self.remember(key);
        }
        if let Some(Tab::Terminal(split)) = self.front() {
            self.last_terminal = Some(split.focused().id());
        }
    }

    /// The terminal pane used last in this workspace, in either group.
    pub(crate) fn terminal_in_use(&self) -> Option<Uuid> {
        let last = self
            .last_terminal
            .and_then(|id| self.list.iter().position(|tab| tab.has_session(id)));
        let mut order = std::iter::once(self.front)
            .chain(last)
            .chain(self.by_recency())
            .chain(0..self.list.len());
        order.find_map(|index| match self.list.get(index)? {
            Tab::Terminal(split) => Some(split.focused().id()),
            _ => None,
        })
    }

    /// Ctrl+Tab cycles the active group's history. Tabs that were never
    /// selected follow in their current visual order.
    pub fn by_recency(&self) -> Vec<usize> {
        let mut order = self.active_indices();
        let rank: HashMap<_, _> = self
            .recency
            .iter()
            .enumerate()
            .map(|(i, key)| (key, i))
            .collect();
        order.sort_by_cached_key(|i| {
            if *i == self.front {
                0
            } else {
                rank.get(&self.list[*i].key()).map_or(usize::MAX, |r| r + 1)
            }
        });
        order
    }

    pub(crate) fn diff_preview(&self, second: bool) -> Option<usize> {
        self.list.iter().enumerate().position(|(index, tab)| {
            index >= self.pinned
                && self.in_group(index) == second
                && matches!(tab, Tab::Diff(file) if file.preview)
        })
    }

    pub fn focus(&mut self, index: usize) {
        if index >= self.list.len() {
            return;
        }
        if index != self.front {
            self.seen();
            let second = self.in_group(index);
            if second != self.in_group(self.front) {
                if let Some((a, b)) = self.group_fronts() {
                    self.remember(self.list[if second { b } else { a }].key());
                }
                let key = self.front().map(Tab::key);
                if let Some(group) = &mut self.group {
                    group.shown = key;
                }
            }
            self.front = index;
            if let Tab::Diff(view) = &mut self.list[index] {
                view.reload();
            }
        }
        // Clicking the highlighted tab can also return from a popup or sidebar.
        self.focus_terminal();
        if self.side == Some(self.front) {
            self.side = None;
        }
        self.seen();
    }

    pub(crate) fn focus_terminal(&mut self) {
        if let Some(Tab::Terminal(split)) = self.list.get_mut(self.front) {
            split.focused_mut().grab_focus();
        }
    }

    pub fn beside(&self) -> Option<usize> {
        self.side
            .filter(|side| *side != self.front && *side < self.list.len())
    }

    fn beside_pair(&self) -> Option<(usize, [String; 2])> {
        let side = self.beside()?;
        Some((side, [self.front()?.key(), self.list[side].key()]))
    }

    pub(crate) fn beside_layout(&self, workspace: &std::path::Path) -> Option<BesideLayout> {
        let (index, keys) = self.beside_pair()?;
        // The visible side tab owns its scroll areas even if the front
        // changes. The ordered pair owns only its divider position.
        Some(BesideLayout {
            index,
            panel: crate::egui::Id::new(("tab-beside", workspace, &keys[1])),
            ratio: self.beside_sizes.get(&keys).copied().unwrap_or_default(),
            keys,
        })
    }

    pub(crate) fn remember_beside_ratio(&mut self, ratio: Ratio) {
        if let Some((_, keys)) = self.beside_pair() {
            self.beside_sizes.insert(keys, ratio);
        }
    }

    pub fn show_beside(&mut self, index: usize) {
        if index >= self.list.len() || self.list.len() < 2 {
            return;
        }
        if index == self.front {
            let other = self
                .recent_in(&self.active_indices(), index)
                .unwrap_or(if index == 0 { 1 } else { index - 1 });
            self.focus(other);
        }
        self.side = Some(index);
    }

    /// Only user closes enter the shared history. Keep the last ten terminal
    /// and browser snapshots each, without evicting drafts or editor history.
    pub fn remember_closed(&mut self, tab: Tab) {
        const LIMIT: usize = 10;
        let position = self.closed.removed.take().filter(|p| p.key == tab.key());
        let terminal = matches!(tab, Tab::Terminal(_));
        let browser = matches!(tab, Tab::BrowserPage(_));
        let closed = match tab {
            Tab::Starting(_) | Tab::NewSession => return,
            Tab::Terminal(split) => {
                let pane = split.focused();
                ClosedTab::Terminal(ClosedTerminal {
                    cwd: pane.startup_cwd().to_owned(),
                    name: pane.name.clone(),
                })
            }
            // Never retain content, pending reads or note drafts in close history.
            Tab::Diff(view) => ClosedTab::Tool(Box::new(Tab::Diff(
                crate::review::file::View::new(view.target, false),
            ))),
            Tab::CommitDiff(view) => ClosedTab::Tool(Box::new(Tab::CommitDiff(
                crate::history::CommitDiff::new(view.id),
            ))),
            tab => ClosedTab::Tool(Box::new(tab)),
        };
        let entries = &mut self.closed.entries;
        entries.push((closed, position));
        if !terminal && !browser {
            return;
        }
        let Some((oldest, _)) = entries
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, (entry, _))| match entry {
                ClosedTab::Terminal(_) => terminal,
                ClosedTab::Tool(tab) => browser && matches!(tab.as_ref(), Tab::BrowserPage(_)),
            })
            .nth(LIMIT)
        else {
            return;
        };
        let (evicted, _) = entries.remove(oldest);
        if let ClosedTab::Tool(tab) = evicted
            && let Tab::BrowserPage(id) = *tab
        {
            self.browser_pages.forget_closed(id);
        }
    }

    /// Transfer the old strip position to a fresh launch slot. The worker will
    /// transfer this same position to the new session when it is ready.
    pub fn reopen_terminal_slot(&mut self, id: Uuid) {
        let tab = Tab::Starting(id);
        if let Some(position) = &mut self.closed.reopening {
            position.key = tab.key();
        }
        self.reveal(tab);
    }

    /// Reveal an existing entity in its own group. New entities follow the
    /// active group unless a recently closed tab still has a live destination.
    pub fn reveal(&mut self, tab: Tab) {
        self.reveal_in_group(tab, self.in_group(self.front));
    }

    pub fn reveal_in_group(&mut self, tab: Tab, second: bool) -> usize {
        let key = tab.key();
        let position = self.closed.reopening.take().filter(|p| p.key == key);
        if let Some(position) = position {
            if let Some(index) = self.index_of(&key) {
                self.focus(index);
                return index;
            }
            let group = position
                .group
                .filter(|group| !*group || self.group.is_some());
            let second = group.unwrap_or_else(|| self.in_group(self.front));
            let index = group
                .and_then(|g| self.group_indices(g).get(position.place).copied())
                .unwrap_or(self.list.len());
            let index = if position.pinned {
                index.min(self.pinned)
            } else {
                index.max(self.pinned)
            };
            if let Some(title) = position.title {
                self.titles.insert(key.clone(), title);
            }
            if let Some(color) = position.color {
                self.colors.insert(key, color);
            }
            if self
                .preview
                .as_ref()
                .is_some_and(|p| matches!(&tab, Tab::File(path) if path == p))
            {
                self.preview = None;
            }
            return self.insert_at(tab, index, second, position.pinned);
        }
        self.insert_in_group(tab, second, None)
    }

    /// Unanchored creation appends. An explicit anchor must belong to the
    /// destination group. New unpinned tabs never split the pinned prefix.
    pub fn insert_in_group(&mut self, tab: Tab, second: bool, after: Option<usize>) -> usize {
        if let Some(index) = self.list.iter().position(|open| open.same(&tab)) {
            self.focus(index);
            return index;
        }
        let second = second && self.group.is_some();
        let at = after
            .filter(|i| *i < self.list.len() && self.in_group(*i) == second)
            .map_or(self.list.len(), |i| (i + 1).max(self.pinned));
        self.insert_at(tab, at, second, false)
    }

    /// Add a tab at the end of the active group. The tabs on screen stay there.
    pub(crate) fn insert_behind(&mut self, tab: Tab) -> usize {
        if let Some(index) = self.list.iter().position(|open| open.same(&tab)) {
            return index;
        }
        self.initial_shell = false;
        self.closed.removed = None;
        if self.in_group(self.front)
            && let Some(group) = &mut self.group
        {
            group.members.push(tab.key());
        }
        self.list.push(tab);
        self.list.len() - 1
    }

    fn insert_at(&mut self, tab: Tab, index: usize, second: bool, pinned: bool) -> usize {
        self.initial_shell = false;
        self.closed.removed = None;
        if !self.list.is_empty() && self.front >= index {
            self.front += 1;
        }
        if let Some(side) = &mut self.side
            && *side >= index
        {
            *side += 1;
        }
        if second && let Some(group) = &mut self.group {
            group.members.push(tab.key());
        }
        self.list.insert(index, tab);
        self.pinned += usize::from(pinned);
        self.focus(index);
        self.settle_groups();
        index
    }

    /// Keep the slot, pin, color, group and focus history when an entity
    /// acquires its permanent identity. Never create a second copy of a live key.
    pub fn replace_tab(&mut self, index: usize, tab: Tab) -> Option<Tab> {
        let old = self.list.get(index)?.key();
        let key = tab.key();
        if old != key && self.index_of(&key).is_some() {
            return None;
        }
        let replaced = std::mem::replace(&mut self.list[index], tab);
        if old != key
            && let Tab::File(from) = &replaced
        {
            self.changes.remove(from);
        }
        if let Tab::File(from) = &replaced
            && let Some(editor) = self.note_editors.remove(from)
            && let Tab::File(to) = &self.list[index]
        {
            self.note_editors.insert(to.clone(), editor);
        }
        if let Tab::File(from) = &replaced
            && self.hidden_front_matter.remove(from)
            && let Tab::File(to) = &self.list[index]
        {
            self.hidden_front_matter.insert(to.clone());
        }
        if matches!(&replaced, Tab::File(path) if self.preview.as_ref() == Some(path)) {
            self.preview = match &self.list[index] {
                Tab::File(path) => Some(path.clone()),
                _ => None,
            };
        }
        self.remap_key(&old, &key);
        Some(replaced)
    }

    /// A split's key is its first terminal. When that pane leaves, transfer the
    /// tab metadata to the surviving split before the old pane gets another tab.
    pub fn remap_key(&mut self, old: &str, new: &str) {
        if old == new || self.index_of(old).is_some() || self.index_of(new).is_none() {
            return;
        }
        let moved: Vec<_> = self
            .beside_sizes
            .extract_if(|keys, _| keys.iter().any(|key| key == old))
            .collect();
        for (mut pair, ratio) in moved {
            for key in &mut pair {
                if key == old {
                    new.clone_into(key);
                }
            }
            self.beside_sizes.insert(pair, ratio);
        }
        if let Some(group) = &mut self.group {
            for member in &mut group.members {
                if member == old {
                    *member = new.to_owned();
                }
            }
            if group.shown.as_deref() == Some(old) {
                group.shown = Some(new.to_owned());
            }
        }
        if let Some(color) = self.colors.remove(old) {
            self.colors.insert(new.to_owned(), color);
        }
        if let Some(title) = self.titles.remove(old) {
            self.titles.insert(new.to_owned(), title);
        }
        if let Some(edit) = &mut self.renaming {
            if edit.key == old {
                edit.key = new.to_owned();
            }
            if edit.front == old {
                edit.front = new.to_owned();
            }
        }
        self.recency.retain(|k| k != new);
        for entry in &mut self.recency {
            if entry == old {
                *entry = new.to_owned();
            }
        }
    }

    /// Closing an inactive tab never steals focus. Each group independently
    /// chooses its MRU successor, then a neighbouring tab in the same strip.
    pub fn close(&mut self, index: usize) -> Tab {
        self.initial_shell = false;
        let key = self.list[index].key();
        self.beside_sizes.retain(|pair, _| !pair.contains(&key));
        let second = self.in_group(index);
        let fronts = self.group_fronts();
        let visible = fronts.map_or(self.front, |(a, b)| if second { b } else { a });
        let next = (visible == index).then(|| self.successor(index)).flatten();
        let other = fronts.map(|(a, b)| if second { a } else { b });
        let position = self
            .group_indices(second)
            .iter()
            .position(|i| *i == index)
            .unwrap_or(0);
        if self.renaming.as_ref().is_some_and(|edit| edit.key == key) {
            self.finish_title_edit();
        }
        self.closed.removed(Position {
            key: key.clone(),
            group: Some(second),
            place: position,
            pinned: index < self.pinned,
            color: self.colors.remove(&key),
            title: self.titles.remove(&key),
        });
        if index < self.pinned {
            self.pinned -= 1;
        }
        let closed = self.list.remove(index);
        self.recency.retain(|k| k != &key);
        if let Tab::File(path) = &closed {
            self.note_editors.remove(path);
            self.changes.remove(path);
            self.hidden_front_matter.remove(path);
            if self.preview.as_ref() == Some(path) {
                self.preview = None;
            }
        }
        if let Tab::BrowserPage(id) = &closed {
            self.browser_pages.close(*id);
        }
        if let Tab::Draft(id) = &closed
            && let Some(chat) = self.chat_drafts.get_mut(id)
        {
            chat.let_draft_go();
        }
        let shift = |i: usize| if i > index { i - 1 } else { i };
        self.side = self.side.filter(|side| *side != index).map(shift);
        if self.front == index {
            self.front = next.or(other).map(shift).unwrap_or(0);
            self.focus_terminal();
        } else {
            self.front = shift(self.front);
            if visible == index
                && let Some(group) = &mut self.group
            {
                group.shown = next.map(|i| self.list[shift(i)].key());
            }
        }
        if self.side == Some(self.front) {
            self.side = None;
        }
        self.settle_groups();
        self.seen();
        closed
    }

    /// Pinning or unpinning deliberately crosses the boundary. Reordering cannot.
    pub fn pin(&mut self, index: usize) {
        if index >= self.pinned && index < self.list.len() {
            if matches!(&self.list[index], Tab::File(path) if self.preview.as_ref() == Some(path)) {
                self.preview = None;
            }
            if let Tab::Diff(view) = &mut self.list[index] {
                view.preview = false;
            }
            self.relocate(index, self.pinned);
            self.pinned += 1;
            self.settle_groups();
        }
    }

    pub fn unpin(&mut self, index: usize) {
        if index < self.pinned && index < self.list.len() {
            self.relocate(index, self.pinned - 1);
            self.pinned -= 1;
            self.settle_groups();
        }
    }

    pub fn retain(&mut self, keep: impl Fn(&Tab) -> bool) {
        for index in (0..self.list.len()).rev() {
            if !keep(&self.list[index]) {
                self.close(index);
            }
        }
    }

    pub fn step(&mut self, forward: bool) {
        self.step_where(forward, |_| true);
    }

    pub fn step_where(&mut self, forward: bool, wanted: impl Fn(&Tab) -> bool) {
        let order = self.active_indices();
        let Some(front) = order.iter().position(|i| *i == self.front) else {
            return;
        };
        let count = order.len();
        let next = (1..count)
            .map(|by| order[(front + if forward { by } else { count - by }) % count])
            .find(|at| wanted(&self.list[*at]));
        if let Some(at) = next {
            self.focus(at);
        }
    }

    #[cfg(test)]
    pub fn recent(&mut self) {
        if let Some(previous) = self.recent_in(&self.active_indices(), self.front) {
            self.focus(previous);
        }
    }

    /// The tab beside `index` in its strip, on the right or on the left, that it can trade
    /// places with: a pinned tab stays among the pinned ones, and no tab goes past an end.
    pub fn neighbor(&self, index: usize, right: bool) -> Option<usize> {
        let strip = self.group_indices(self.in_group(index));
        let at = strip.iter().position(|i| *i == index)?;
        let to = *strip.get(if right { at + 1 } else { at.checked_sub(1)? })?;
        ((to < self.pinned) == (index < self.pinned)).then_some(to)
    }

    /// Reorder only the slots drawn by the source strip in the same pin run.
    /// A one-slot move across a hidden sibling reaches the next visible tab.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from == to || from >= self.list.len() || to >= self.list.len() {
            return;
        }
        let slots: Vec<_> = self
            .group_indices(self.in_group(from))
            .into_iter()
            .filter(|i| (*i < self.pinned) == (from < self.pinned))
            .collect();
        let Some(mut at) = slots.iter().position(|i| *i == from) else {
            return;
        };
        let dest = if from < to {
            slots
                .iter()
                .position(|i| *i >= to)
                .unwrap_or(slots.len() - 1)
        } else {
            slots.iter().rposition(|i| *i <= to).unwrap_or(0)
        };
        while at != dest {
            let next = if at < dest { at + 1 } else { at - 1 };
            let (a, b) = (slots[at], slots[next]);
            self.list.swap(a, b);
            self.map_indices(|i| {
                if i == a {
                    b
                } else if i == b {
                    a
                } else {
                    i
                }
            });
            at = next;
        }
        self.settle_groups();
    }

    fn relocate(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        let tab = self.list.remove(from);
        self.list.insert(to, tab);
        self.map_indices(|i| match i {
            i if i == from => to,
            i if from < i && i <= to => i - 1,
            i if to <= i && i < from => i + 1,
            i => i,
        });
    }

    fn map_indices(&mut self, moved: impl Fn(usize) -> usize) {
        self.front = moved(self.front);
        self.side = self.side.map(moved);
    }

    /// Choose the successor while the last pane still identifies its group. A
    /// surviving split inherits the old key's metadata if its first pane left.
    pub fn remove_pane(&mut self, index: usize, pane: Uuid) -> Option<Terminal> {
        let tab = self.list.get(index)?;
        if !tab.has_session(pane) {
            return None;
        }
        if matches!(tab, Tab::Terminal(Split::Leaf(_))) {
            let Tab::Terminal(Split::Leaf(terminal)) = self.close(index) else {
                unreachable!()
            };
            return Some(terminal);
        }
        let old = tab.key();
        let Tab::Terminal(mut split) = std::mem::replace(&mut self.list[index], Tab::NewSession)
        else {
            unreachable!()
        };
        if index == self.front
            && let Some(next) = split.close_successor(&|t| t.id() == pane && t.focused)
        {
            next.grab_focus();
        }
        let (rest, removed) = split.remove(&|t: &Terminal| t.id() == pane);
        self.list[index] = Tab::Terminal(rest.expect("a split has another pane"));
        self.remap_key(&old, &self.list[index].key());
        removed
    }

    /// Gives a pane of a split a tab of its own, before the one at `place` of a strip.
    pub fn detach_pane(&mut self, index: usize, pane: Uuid, second: bool, place: usize) {
        let split = matches!(
            self.list.get(index),
            Some(Tab::Terminal(Split::Branch { .. }))
        );
        let place = self.place_in(second, place, false);
        let next = self.group_indices(second).get(place).copied();
        if split && let Some(terminal) = self.remove_pane(index, pane) {
            let tab = Tab::Terminal(Split::Leaf(terminal));
            self.insert_at(tab, next.unwrap_or(self.list.len()), second, false);
        }
    }

    /// Does what a pane's menu asks for: the pane keeps the keyboard.
    pub fn move_by_menu(&mut self, index: usize, pane: Uuid, to: Move) {
        match to {
            Move::To(goal, side) => self.move_pane(index, pane, goal, side),
            Move::Out => {
                let second = self.in_group(index);
                let strip = self.group_indices(second);
                let own = strip.iter().position(|i| *i == index);
                self.detach_pane(index, pane, second, own.map_or(strip.len(), |own| own + 1));
            }
        }
        for split in self.terminals_mut() {
            if let Some(moved) = split.leaves_mut().into_iter().find(|t| t.id() == pane) {
                moved.grab_focus();
            }
        }
    }

    /// Puts a pane at this side of another one of its tab, or of all the others.
    pub fn move_pane(&mut self, index: usize, pane: Uuid, to: Goal, side: (bool, bool)) {
        let Some(tab @ Tab::Terminal(_)) = self.list.get_mut(index) else {
            return;
        };
        let old = tab.key();
        if let Tab::Terminal(split) = std::mem::replace(tab, Tab::NewSession) {
            let moved = |t: &Terminal| t.id() == pane;
            *tab = Tab::Terminal(match to {
                Goal::Pane(to) => split.place(&moved, &|t| t.id() == to, side),
                Goal::Rest => split.at_edge(&moved, side),
            });
        }
        let new = tab.key();
        self.remap_key(&old, &new);
    }

    pub fn open_terminal_in_group(&mut self, terminal: Terminal, second: bool) -> usize {
        self.asleep = false;
        let tab = Tab::Terminal(Split::Leaf(terminal));
        let second = second && self.group.is_some();
        if let Some(page) = self
            .list
            .iter()
            .enumerate()
            .position(|(i, t)| matches!(t, Tab::NewSession) && self.in_group(i) == second)
        {
            self.replace_tab(page, tab);
            self.focus(page);
            page
        } else {
            self.insert_in_group(tab, second, None)
        }
    }

    pub fn terminals(&self) -> impl Iterator<Item = &Split<Terminal>> {
        self.list.iter().filter_map(|tab| match tab {
            Tab::Terminal(split) => Some(split),
            _ => None,
        })
    }

    pub fn terminals_mut(&mut self) -> impl Iterator<Item = &mut Split<Terminal>> {
        self.list.iter_mut().filter_map(|tab| match tab {
            Tab::Terminal(split) => Some(split),
            _ => None,
        })
    }
}

/// A tab's name with its number among the plain shells of the same folder: none for the
/// first started, ` · 2` and on for the rest.
// shortcut: numbers follow start order among the tabs still open, so closing the first
// renumbers the rest; Orca keeps them from each terminal's default title.
fn numbered(
    (name, folder, mine): (String, bool, (u64, Uuid)),
    all: impl Iterator<Item = (String, bool, (u64, Uuid))>,
) -> String {
    if !folder {
        return name;
    }
    let key = name.to_lowercase();
    let before = all
        .filter(|(other, shared, started)| {
            *shared && other.to_lowercase() == key && *started < mine
        })
        .count();
    match before {
        0 => name,
        n => format!("{name} · {}", n + 1),
    }
}

#[cfg(test)]
mod group_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn plain_shells_of_one_folder_are_numbered_by_when_they_started() {
        let id = |n: u128| Uuid::from_u128(n);
        let tabs = [
            ("ruca".to_owned(), true, (20, id(1))),
            ("ruca".to_owned(), true, (10, id(2))),
            ("Ruca".to_owned(), true, (30, id(3))),
            ("vim notes".to_owned(), false, (5, id(4))),
        ];
        let named = |at: usize| numbered(tabs[at].clone(), tabs.iter().cloned());
        assert_eq!(
            [named(0), named(1), named(2), named(3)],
            ["ruca · 2", "ruca", "Ruca · 3", "vim notes"]
        );
        // Alone, a folder's shell has no number.
        assert_eq!(numbered(tabs[0].clone(), tabs[..1].iter().cloned()), "ruca");
    }
    use super::*;

    #[test]
    fn pinned_tabs_gather_at_the_start_and_a_close_keeps_the_count() {
        let mut tabs = Tabs::new(vec![Tab::Chat, Tab::Browser, Tab::Changes, file("d")], 0);
        tabs.pin(2);
        assert!(matches!(tabs.list[0], Tab::Changes));
        assert_eq!(tabs.pinned, 1);
        tabs.pin(3);
        assert!(matches!(tabs.list[..2], [Tab::Changes, Tab::File(_)]));
        // Pinning a pinned tab changes nothing; unpinning puts it right after the pins.
        tabs.pin(0);
        assert_eq!(tabs.pinned, 2);
        tabs.unpin(0);
        assert!(matches!(tabs.list[..2], [Tab::File(_), Tab::Changes]));
        assert_eq!(tabs.pinned, 1);
        tabs.close(0);
        assert_eq!(tabs.pinned, 0);
    }

    fn strip(tabs: &Tabs) -> String {
        let names: Vec<String> = tabs
            .list
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let name = match tab {
                    Tab::File(path) => path.display().to_string(),
                    Tab::Chat => "chat".into(),
                    Tab::Browser => "browser".into(),
                    _ => "other".into(),
                };
                if i == tabs.front {
                    format!("[{name}]")
                } else {
                    name
                }
            })
            .collect();
        names.join(" ")
    }

    fn file(name: &str) -> Tab {
        Tab::File(name.into())
    }

    #[test]
    fn closing_tabs_keeps_the_front_tab_or_moves_to_a_neighbor() {
        let mut tabs = Tabs::new(vec![Tab::Chat, file("a"), file("b"), Tab::Browser], 2);
        // Revealing an open tab moves the front; revealing a missing one appends it.
        tabs.reveal(file("a"));
        assert_eq!(strip(&tabs), "chat [a] b browser");
        tabs.reveal(file("c"));
        assert_eq!(strip(&tabs), "chat a b browser [c]");

        // The front tab closes onto the tab used before it.
        tabs.close(4);
        assert_eq!(strip(&tabs), "chat [a] b browser");
        // With no tab used before, the last tab closes onto its left neighbor.
        tabs.focus(3);
        tabs.close(1);
        assert_eq!(strip(&tabs), "chat b [browser]");
        tabs.close(2);
        assert_eq!(strip(&tabs), "chat [b]");
        // A tab left of the front closes without changing which tab is in front.
        tabs.close(0);
        assert_eq!(strip(&tabs), "[b]");
        tabs.retain(|t| !matches!(t, Tab::File(_)));
        assert_eq!((strip(&tabs), tabs.front), (String::new(), 0));
    }

    #[test]
    fn a_second_group_keeps_its_tab_while_the_first_has_the_keyboard() {
        let mut tabs = Tabs::new(vec![file("a"), file("b"), file("c")], 0);
        assert_eq!(tabs.group_fronts(), None);
        // b moves to a group of its own and takes the keyboard; a stays in view on the left.
        tabs.move_to_group(1, true, false, false);
        assert_eq!(tabs.group_fronts(), Some((0, 1)));
        tabs.focus(2);
        assert_eq!(tabs.group_fronts(), Some((2, 1)));
        tabs.focus(1);
        assert_eq!(tabs.group_fronts(), Some((2, 1)));
        // Its last tab gone, the split ends.
        tabs.close(1);
        tabs.settle_groups();
        assert!(tabs.group.is_none());
    }

    #[test]
    fn stepping_by_kind_skips_the_other_tabs_and_wraps() {
        let mut tabs = Tabs::new(vec![file("a"), Tab::Chat, file("b"), Tab::Browser], 0);
        let files = |t: &Tab| matches!(t, Tab::File(_));
        tabs.step_where(true, files);
        assert_eq!(strip(&tabs), "a chat [b] browser");
        tabs.step_where(true, files);
        assert_eq!(strip(&tabs), "[a] chat b browser");
        tabs.step_where(false, files);
        assert_eq!(strip(&tabs), "a chat [b] browser");
        // The only tab of its kind stays.
        tabs.focus(1);
        tabs.step_where(true, |t| matches!(t, Tab::Chat));
        assert_eq!(strip(&tabs), "a [chat] b browser");
    }

    #[test]
    fn the_most_recent_order_follows_the_tabs_through_moves() {
        let mut tabs = Tabs::new(vec![Tab::Chat, file("a"), file("b"), Tab::Browser], 0);
        for front in [0, 2, 3, 1] {
            tabs.focus(front);
            tabs.seen();
        }
        assert_eq!(tabs.by_recency(), [1, 3, 2, 0]);
        // Moved to the strip's start, the browser keeps its turn.
        tabs.move_tab(3, 0);
        tabs.seen();
        assert_eq!(tabs.by_recency(), [2, 0, 3, 1]);
    }

    #[test]
    fn a_tab_is_shown_beside_the_front_one_until_it_takes_the_front_or_closes() {
        let mut tabs = Tabs::new(vec![Tab::Chat, file("a"), file("b"), Tab::Browser], 1);
        tabs.show_beside(3);
        assert_eq!(
            (strip(&tabs), tabs.beside()),
            ("chat [a] b browser".into(), Some(3))
        );
        // It keeps its place through closes and moves of other tabs.
        tabs.close(0);
        assert_eq!(
            (strip(&tabs), tabs.beside()),
            ("[a] b browser".into(), Some(2))
        );
        tabs.move_tab(2, 0);
        assert_eq!(
            (strip(&tabs), tabs.beside()),
            ("browser [a] b".into(), Some(0))
        );
        // The front tab shown beside gives the front to another tab.
        tabs.show_beside(1);
        assert_eq!(
            (strip(&tabs), tabs.beside()),
            ("[browser] a b".into(), Some(1))
        );
        // Brought to the front, it is no longer beside; closed, neither.
        tabs.focus(1);
        assert_eq!(
            (strip(&tabs), tabs.beside()),
            ("browser [a] b".into(), None)
        );
        tabs.show_beside(2);
        tabs.close(2);
        assert_eq!(tabs.beside(), None);
        // The front tab closes onto its neighbor, which then is not beside itself.
        tabs.show_beside(0);
        tabs.close(1);
        assert_eq!((strip(&tabs), tabs.beside()), ("[browser]".into(), None));
        tabs.show_beside(0);
        assert_eq!(tabs.beside(), None);
    }

    #[test]
    fn the_strip_steps_goes_back_and_reorders_around_the_front_tab() {
        let mut tabs = Tabs::new(vec![file("a"), file("b"), file("c"), file("d")], 0);
        tabs.step(false);
        assert_eq!(strip(&tabs), "a b c [d]");
        tabs.step(true);
        assert_eq!(strip(&tabs), "[a] b c d");
        // Going back twice returns to where it started.
        tabs.recent();
        assert_eq!(strip(&tabs), "a b c [d]");
        tabs.recent();
        assert_eq!(strip(&tabs), "[a] b c d");

        // Moving a tab keeps the front tab in front, and the way back still leads to "d".
        tabs.move_tab(0, 2);
        assert_eq!(strip(&tabs), "b c [a] d");
        tabs.move_tab(3, 0);
        assert_eq!(strip(&tabs), "d b c [a]");
        tabs.recent();
        assert_eq!(strip(&tabs), "[d] b c a");
        tabs.move_tab(1, 9);
        assert_eq!(strip(&tabs), "[d] b c a");
    }
}
