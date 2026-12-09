//! The tabs of one workspace, in strip order.

use crate::split::Split;
use crate::terminal::Terminal;
use ruca_sessions::Uuid;
use std::path::PathBuf;

#[expect(
    clippy::large_enum_variant,
    reason = "a workspace has a handful of tabs; boxing the split would only add indirection"
)]
pub enum Tab {
    Terminal(Split<Terminal>),
    /// A placeholder while a terminal tab is rebuilt; never added to a strip on purpose.
    NewSession,
    Chat,
    /// Orca's chat in a tab of its own, by its conversation and the title it last had.
    Conversation(Uuid, String),
    Browser,
    Changes,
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
    /// What the strip and Orca's palette call the tab.
    pub fn title(&self) -> String {
        match self {
            Tab::Terminal(split) => split.title(),
            Tab::NewSession => "New session".to_owned(),
            Tab::Chat => "Chat".to_owned(),
            Tab::Conversation(_, title) if title.is_empty() => "Chat".to_owned(),
            Tab::Conversation(_, title) => title.clone(),
            Tab::Browser => "Browser".to_owned(),
            Tab::Changes => "Changes".to_owned(),
            Tab::Graph => "Git Graph".to_owned(),
            Tab::Conflicts => "Conflicts".to_owned(),
            Tab::File(path) | Tab::Image(path) => path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
        }
    }

    /// Who the tab is, whatever its place: its first session, its file, or its kind.
    pub fn key(&self) -> String {
        match self {
            Tab::Terminal(split) => split
                .leaves()
                .first()
                .map_or_else(String::new, |t| t.id().to_string()),
            Tab::File(path) | Tab::Image(path) => format!("file:{}", path.display()),
            Tab::Conversation(id, _) => format!("chat:{id}"),
            other => other.title(),
        }
    }

    pub fn has_session(&self, id: Uuid) -> bool {
        matches!(self, Tab::Terminal(split) if split.leaves().iter().any(|t| t.id() == id))
    }

    /// The same tab for the strip's purposes: the same file, or the same one-of-a-kind tab.
    /// Terminal tabs are never the same.
    fn same(&self, other: &Tab) -> bool {
        match (self, other) {
            (Tab::Terminal(_), _) => false,
            (Tab::File(a), Tab::File(b)) | (Tab::Image(a), Tab::Image(b)) => a == b,
            (Tab::Conversation(a, _), Tab::Conversation(b, _)) => a == b,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }
}

#[derive(Default)]
pub struct Tabs {
    pub list: Vec<Tab>,
    pub front: usize,
    /// The tab that was in front before this one: the way back.
    previous: Option<usize>,
    /// A tab shown beside the front one, on the right.
    pub side: Option<usize>,
    /// Closed tabs that can come back, the latest last. A terminal tab cannot: its sessions ended.
    pub closed: Vec<Tab>,
    /// Orca's preview tab: the file opened last by browsing, which the next one browsed
    /// replaces until it is edited.
    pub preview: Option<PathBuf>,
    /// How many tabs at the start of the strip are pinned, as Orca's Pin Tab keeps them.
    // shortcut: pins last while the app runs; save them with the strip once a tab has an id
    // that survives a restart.
    pub pinned: usize,
    /// The tabs by who they are, the one in front last first: Orca's Most recent order.
    recency: Vec<String>,
    /// Orca's Tab Color, `#rrggbb` by who the tab is.
    pub colors: std::collections::BTreeMap<String, String>,
    /// Orca's second tab group, when the workbench is split in two.
    pub group: Option<Group>,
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
}

impl Tabs {
    pub fn new(list: Vec<Tab>, front: usize) -> Self {
        Self {
            list,
            front,
            ..Default::default()
        }
    }

    /// What the strip calls the tab at `index`. Orca numbers plain shells named after the
    /// same folder by the order they were started, `ruca`, `ruca · 2`, while more than one
    /// is open.
    pub fn title(&self, index: usize) -> String {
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

    /// The tab each group shows, the first group's then the second's; the front tab is the
    /// one of the group with the keyboard. `None` while the workbench is not split.
    pub fn group_fronts(&self) -> Option<(usize, usize)> {
        let group = self.group.as_ref()?;
        let second = self.in_group(self.front);
        let shown = group
            .shown
            .as_ref()
            .and_then(|key| self.list.iter().position(|tab| &tab.key() == key))
            .filter(|at| self.in_group(*at) != second)
            .or_else(|| (0..self.list.len()).find(|at| self.in_group(*at) != second))?;
        Some(if second {
            (shown, self.front)
        } else {
            (self.front, shown)
        })
    }

    /// Orca's Move Tab to Split: the tab goes to the second group, made on that side when
    /// there is none, or back to the first.
    pub fn move_to_group(&mut self, index: usize, second: bool, down: bool, before: bool) {
        let Some(key) = self.list.get(index).map(Tab::key) else {
            return;
        };
        let group = self.group.get_or_insert_with(|| Group {
            down,
            before,
            ..Default::default()
        });
        group.members.retain(|k| *k != key);
        if second {
            group.members.push(key);
        }
        self.focus(index);
        self.settle_groups();
    }

    /// Ends the split when a group has no tab left, and forgets tabs that closed.
    pub fn settle_groups(&mut self) {
        let keys: Vec<String> = self.list.iter().map(Tab::key).collect();
        let Some(group) = &mut self.group else {
            return;
        };
        group.members.retain(|k| keys.contains(k));
        let second = keys.iter().filter(|k| group.members.contains(k)).count();
        if second == 0 || second == keys.len() {
            self.group = None;
        }
    }

    /// Notes the front tab as the most recent; called each frame, so any way of changing
    /// the front tab counts.
    pub fn seen(&mut self) {
        let Some(key) = self.front().map(Tab::key) else {
            return;
        };
        if self.recency.first() != Some(&key) {
            self.recency.retain(|k| *k != key);
            self.recency.insert(0, key);
            self.recency.truncate(64);
        }
    }

    /// The tabs' places, the most recently in front first; tabs never in front follow in
    /// the strip's order.
    pub fn by_recency(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.list.len()).collect();
        let place = |index: &usize| {
            let key = self.list[*index].key();
            self.recency
                .iter()
                .position(|k| *k == key)
                .unwrap_or(usize::MAX)
        };
        order.sort_by_key(place);
        order
    }

    /// Brings a tab to the front and remembers the one it replaces. A tab that was shown
    /// beside the front one leaves the side for the front.
    pub fn focus(&mut self, index: usize) {
        // Into the other group: the group left keeps showing the tab it had.
        if index != self.front
            && index < self.list.len()
            && self.group.is_some()
            && self.in_group(index) != self.in_group(self.front)
            && let Some(key) = self.list.get(self.front).map(Tab::key)
            && let Some(group) = &mut self.group
        {
            group.shown = Some(key);
        }
        if index != self.front && index < self.list.len() {
            self.previous = Some(self.front);
            self.front = index;
        }
        if self.side == Some(self.front) {
            self.side = None;
        }
    }

    /// The tab shown beside the front one, when there is one and it is another tab.
    pub fn beside(&self) -> Option<usize> {
        self.side
            .filter(|side| *side != self.front && *side < self.list.len())
    }

    /// Shows a tab beside the front one. The front tab itself gives the front to the tab used
    /// before it, so that two tabs are in view.
    pub fn show_beside(&mut self, index: usize) {
        if index >= self.list.len() || self.list.len() < 2 {
            return;
        }
        if index == self.front {
            let other = self
                .previous
                .filter(|p| *p != index && *p < self.list.len());
            self.front = other.unwrap_or(if index == 0 { 1 } else { index - 1 });
            self.previous = None;
        }
        self.side = Some(index);
    }

    /// Brings the tab that is the same as `tab` to the front, adding `tab` at the end when
    /// there is none.
    pub fn reveal(&mut self, tab: Tab) {
        let index = self
            .list
            .iter()
            .position(|open| open.same(&tab))
            .unwrap_or_else(|| {
                self.list.push(tab);
                self.list.len() - 1
            });
        self.focus(index);
    }

    /// Removes a tab. A tab behind the front leaves the front alone. Closing the front tab
    /// returns to the tab used before it, or else to its right neighbor, or the left one at
    /// the end of the strip.
    pub fn close(&mut self, index: usize) -> Tab {
        if index < self.pinned {
            self.pinned -= 1;
        }
        let closed = self.list.remove(index);
        let shift = |i: usize| if i > index { i - 1 } else { i };
        self.side = self.side.filter(|side| *side != index).map(shift);
        let previous = self.previous.take().filter(|p| *p != index).map(shift);
        if index == self.front {
            self.front = previous
                .unwrap_or(index)
                .min(self.list.len().saturating_sub(1));
        } else {
            self.front = shift(self.front);
            self.previous = previous;
        }
        // The tab the front moved to is no longer beside it.
        if self.side == Some(self.front) {
            self.side = None;
        }
        closed
    }

    /// Pins the tab at `index`: it moves to the end of the pinned ones at the strip's start.
    pub fn pin(&mut self, index: usize) {
        if index >= self.pinned && index < self.list.len() {
            self.move_tab(index, self.pinned);
            self.pinned += 1;
        }
    }

    /// Unpins the tab at `index`: it moves to the first place after the pinned ones.
    pub fn unpin(&mut self, index: usize) {
        if index < self.pinned {
            self.move_tab(index, self.pinned - 1);
            self.pinned -= 1;
        }
    }

    /// Keeps the tabs `keep` accepts, with the same rule for the front as `close`.
    pub fn retain(&mut self, keep: impl Fn(&Tab) -> bool) {
        for index in (0..self.list.len()).rev() {
            if !keep(&self.list[index]) {
                self.close(index);
            }
        }
    }

    /// Moves to the next or the previous tab, wrapping at the ends.
    pub fn step(&mut self, forward: bool) {
        let count = self.list.len();
        if count > 1 {
            self.focus((self.front + if forward { 1 } else { count - 1 }) % count);
        }
    }

    /// Moves to the next or the previous tab that is `wanted`, wrapping at the ends; nothing
    /// moves when no other tab is.
    pub fn step_where(&mut self, forward: bool, wanted: impl Fn(&Tab) -> bool) {
        let count = self.list.len();
        let next = (1..count)
            .map(|by| (self.front + if forward { by } else { count - by }) % count)
            .find(|at| wanted(&self.list[*at]));
        if let Some(at) = next {
            self.focus(at);
        }
    }

    /// Returns to the tab used before this one; twice in a row comes back. Ctrl+Tab goes
    /// through Switch Tab now, so only the tests walk the way back a closed front tab takes.
    #[cfg(test)]
    pub fn recent(&mut self) {
        if let Some(previous) = self.previous {
            self.focus(previous);
        }
    }

    /// Moves the tab at `from` to position `to`; the front tab stays the front tab.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from == to || from >= self.list.len() || to >= self.list.len() {
            return;
        }
        let tab = self.list.remove(from);
        self.list.insert(to, tab);
        // Where the tab that was at `index` sits after the move.
        let moved = |index: usize| match index {
            i if i == from => to,
            i if from < i && i <= to => i - 1,
            i if to <= i && i < from => i + 1,
            i => i,
        };
        let front = moved(self.front);
        self.previous = self.previous.map(moved);
        self.side = self.side.map(moved);
        self.front = front;
    }

    /// Adds a terminal tab in front. It takes the place of the new session page when one is open.
    pub fn open_terminal(&mut self, terminal: Terminal) {
        let tab = Tab::Terminal(Split::Leaf(terminal));
        let index = match self.list.iter().position(|t| matches!(t, Tab::NewSession)) {
            Some(page) => {
                self.list[page] = tab;
                page
            }
            None => {
                self.list.push(tab);
                self.list.len() - 1
            }
        };
        self.focus(index);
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
