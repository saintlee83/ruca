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
    /// A document of the explorer, by its path in the workspace.
    File(PathBuf),
}

impl Tab {
    pub fn has_session(&self, id: Uuid) -> bool {
        matches!(self, Tab::Terminal(split) if split.leaves().iter().any(|t| t.id() == id))
    }
}

#[derive(Default)]
pub struct Tabs {
    pub list: Vec<Tab>,
    pub front: usize,
}

impl Tabs {
    pub fn front(&self) -> Option<&Tab> {
        self.list.get(self.front)
    }

    /// Brings the first tab `is` matches to the front, adding `new` at the end when none does.
    pub fn show(&mut self, is: impl Fn(&Tab) -> bool, new: Tab) {
        self.front = self.list.iter().position(is).unwrap_or_else(|| {
            self.list.push(new);
            self.list.len() - 1
        });
    }

    /// Removes a tab. The tab in front stays in front; when it is the one removed, its right
    /// neighbor takes over, or the left one at the end of the strip.
    pub fn close(&mut self, index: usize) -> Tab {
        let closed = self.list.remove(index);
        if index < self.front || self.front == self.list.len() {
            self.front = self.front.saturating_sub(1);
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

    /// Adds a terminal tab in front. It takes the place of the new session page when one is open.
    pub fn open_terminal(&mut self, terminal: Terminal) {
        let tab = Tab::Terminal(Split::Leaf(terminal));
        match self.list.iter().position(|t| matches!(t, Tab::NewSession)) {
            Some(page) => {
                self.list[page] = tab;
                self.front = page;
            }
            None => {
                self.list.push(tab);
                self.front = self.list.len() - 1;
            }
        }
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

    fn names(tabs: &Tabs) -> (Vec<String>, usize) {
        let names = tabs
            .list
            .iter()
            .map(|tab| match tab {
                Tab::File(path) => path.display().to_string(),
                Tab::Chat => "chat".into(),
                Tab::Browser => "browser".into(),
                _ => "other".into(),
            })
            .collect();
        (names, tabs.front)
    }

    #[test]
    fn closing_tabs_keeps_the_front_tab_or_moves_to_a_neighbor() {
        let file = |name: &str| Tab::File(name.into());
        let mut tabs = Tabs {
            list: vec![Tab::Chat, file("a"), file("b"), Tab::Browser],
            front: 2,
        };
        // Showing an open tab moves the front; showing a missing one appends it.
        tabs.show(
            |t| matches!(t, Tab::File(p) if p.as_os_str() == "a"),
            file("a"),
        );
        assert_eq!(names(&tabs).1, 1);
        tabs.show(
            |t| matches!(t, Tab::File(p) if p.as_os_str() == "c"),
            file("c"),
        );
        assert_eq!(
            names(&tabs),
            (
                ["chat", "a", "b", "browser", "c"]
                    .map(String::from)
                    .to_vec(),
                4
            )
        );

        // The last tab closes onto its left neighbor.
        tabs.close(4);
        assert_eq!(names(&tabs).1, 3);
        // A tab left of the front closes without changing which tab is in front.
        tabs.close(0);
        assert_eq!(
            names(&tabs),
            (["a", "b", "browser"].map(String::from).to_vec(), 2)
        );
        // The front tab in the middle hands over to its right neighbor.
        tabs.front = 1;
        tabs.close(1);
        assert_eq!(
            names(&tabs),
            (["a", "browser"].map(String::from).to_vec(), 1)
        );

        tabs.retain(|t| !matches!(t, Tab::File(_)));
        assert_eq!(names(&tabs), (["browser"].map(String::from).to_vec(), 0));
        tabs.close(0);
        assert_eq!(names(&tabs), (vec![], 0));
    }
}
