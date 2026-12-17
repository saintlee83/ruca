//! Browser placement is relative to the live workspace strip, never a saved slot.
use super::{Browser, Uuid};
use crate::tabs::{Tab, Tabs};

impl Tabs {
    pub(crate) fn new_browser_split_right(&mut self) {
        // Preserve a Show Beside pair when upgrading it to two full strips.
        if self.group.is_none()
            && let Some(beside) = self.beside()
        {
            self.move_to_group(beside, true, false, false);
        }
        if let Some(group) = &self.group {
            // Ruca has two groups. Reuse the physical right side, or the other
            // pane in a stacked layout so the invoking page remains visible.
            let second = if group.down {
                !self.in_group(self.front)
            } else {
                !group.before
            };
            self.insert_in_group(Tab::new_browser(), second, None);
        } else {
            let added = self.insert_in_group(Tab::new_browser(), false, None);
            // An empty workspace starts with a single page, with no empty split.
            if self.list.len() > 1 {
                self.move_to_group(added, true, false, false);
            }
        }
    }

    pub(crate) fn duplicate_browser(&mut self, key: &str, links: &Browser) {
        let Some(source) = self.index_of(key) else {
            return;
        };
        // Restore only a submitted HTTP(S) address. The duplicate starts with
        // its own view and never inherits a draft, session or workspace grant.
        let address = match &self.list[source] {
            Tab::Browser => links.saved_address(),
            Tab::BrowserPage(id) => self.browser_pages.saved_address(*id),
            _ => return,
        }
        .map(str::to_owned);
        let tab = match address {
            Some(url) => Tab::BrowserPage(self.browser_pages.restore(Uuid::new_v4(), Some(&url))),
            None => Tab::new_browser(),
        };
        self.insert_in_group(tab, self.in_group(source), Some(source));
    }
}

#[cfg(test)]
mod tests;
