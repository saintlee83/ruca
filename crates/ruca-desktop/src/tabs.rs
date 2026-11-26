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
    /// The page that starts a session; the started session takes its place.
    NewSession,
    Chat,
    Browser,
    Changes,
    /// The open issues of the project's repository.
    Issues,
    /// The workspaces of every project by status.
    Board,
    Settings,
    /// A document of the explorer, by its path in the workspace.
    File(PathBuf),
    /// A picture of the workspace, shown and not edited.
    Image(PathBuf),
}

impl Tab {
    pub fn has_session(&self, id: Uuid) -> bool {
        matches!(self, Tab::Terminal(split) if split.leaves().iter().any(|t| t.id() == id))
    }

    /// The same tab for the strip's purposes: the same file, or the same one-of-a-kind tab.
    /// Terminal tabs are never the same.
    fn same(&self, other: &Tab) -> bool {
        match (self, other) {
            (Tab::Terminal(_), _) => false,
            (Tab::File(a), Tab::File(b)) | (Tab::Image(a), Tab::Image(b)) => a == b,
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
    /// Closed tabs that can come back, the latest last. A terminal tab cannot: its sessions ended.
    pub closed: Vec<Tab>,
}

impl Tabs {
    pub fn new(list: Vec<Tab>, front: usize) -> Self {
        Self {
            list,
            front,
            ..Default::default()
        }
    }

    pub fn front(&self) -> Option<&Tab> {
        self.list.get(self.front)
    }

    /// Brings a tab to the front and remembers the one it replaces.
    pub fn focus(&mut self, index: usize) {
        if index != self.front && index < self.list.len() {
            self.previous = Some(self.front);
            self.front = index;
        }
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
        let closed = self.list.remove(index);
        let shift = |i: usize| if i > index { i - 1 } else { i };
        let previous = self.previous.take().filter(|p| *p != index).map(shift);
        if index == self.front {
            self.front = previous
                .unwrap_or(index)
                .min(self.list.len().saturating_sub(1));
        } else {
            self.front = shift(self.front);
            self.previous = previous;
        }
        closed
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

    /// Returns to the tab used before this one; twice in a row comes back.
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
