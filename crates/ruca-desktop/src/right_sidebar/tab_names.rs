//! An open file's tab keeps to the name of its file.
use super::{Desktop, Path, PathBuf, Tab};
use ruca_workspace::spelling;

#[cfg(all(test, target_os = "macos"))]
mod tests;

impl Desktop {
    /// Follows a file or folder that Ruca moved or renamed.
    pub(super) fn tabs_follow(&mut self, workspace: &Path, from: &Path, to: &Path) {
        // A file's path is also its tab key. Keep the active
        // group, pin, color and history attached to the same slot.
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        for i in 0..tabs.list.len() {
            let tab = &tabs.list[i];
            let (Tab::File(open) | Tab::Image(open)) = tab else {
                continue;
            };
            let Some(now) = crate::explorer::moved(open, from, to) else {
                continue;
            };
            if self.previews.remove(open) {
                self.previews.insert(now.clone());
            }
            if self.side_previews.remove(open) {
                self.side_previews.insert(now.clone());
            }
            let moved = if matches!(tab, Tab::File(_)) {
                Tab::File(now)
            } else {
                Tab::Image(now)
            };
            let source = tabs.editor_id(workspace, open).with("source");
            if let Some(old) = tabs.replace_tab(i, moved)
                && self.page == crate::Page::Settings
                && let Tab::File(now) = &tabs.list[i]
            {
                self.settings_visit.remap_editor(
                    workspace,
                    (old.key(), source),
                    (
                        tabs.list[i].key(),
                        tabs.editor_id(workspace, now).with("source"),
                    ),
                );
            }
        }
    }

    /// Names the open files as the disk does by now. Git can write one anew as it spells it, and
    /// an earlier Ruca could open one file by two names: one tab of it stays.
    pub(crate) fn respell_tabs(&mut self, workspace: &Path) {
        let Some(tabs) = self.benches.get(workspace) else {
            return;
        };
        let files = tabs.list.iter().filter_map(|tab| match tab {
            Tab::File(path) | Tab::Image(path) => Some(path.clone()),
            _ => None,
        });
        for told in files.collect::<Vec<PathBuf>>() {
            let path = spelling::on_disk(workspace, &told);
            if path == told {
                continue;
            }
            if let Some(explorer) = &mut self.explorer {
                let kept = explorer.kept_of(&told);
                if explorer.expects(&told) && explorer.close_saved(&told) {
                    match kept {
                        Some(kept) => explorer.expect_kept(path.clone(), kept),
                        None => explorer.expect(path.clone()),
                    }
                }
                let at = |path: &Path| explorer.documents.iter().position(|doc| doc.path == path);
                match (at(&told), at(&path)) {
                    // Edits in either text are the user's to keep.
                    (Some(_), Some(_)) if !explorer.close_saved(&told) => continue,
                    (Some(at), None) => explorer.documents[at].path = path.clone(),
                    _ => {}
                }
            }
            let mode = (self.benches.get_mut(workspace)).and_then(|t| t.changes.remove(&told));
            self.tabs_follow(workspace, &told, &path);
            let Some(tabs) = self.benches.get_mut(workspace) else {
                return;
            };
            if let Some(mode) = mode {
                tabs.changes.entry(path.clone()).or_insert(mode);
            }
            let named = |of: &Path| {
                let mut list = tabs.list.iter();
                list.position(|t| matches!(t, Tab::File(p) | Tab::Image(p) if p == of))
            };
            if let Some(second) = named(&told) {
                let in_front = tabs.front == second;
                tabs.close(second);
                if in_front && let Some(at) = tabs.index_of(&Tab::File(path).key()) {
                    tabs.focus(at);
                }
            }
        }
    }
}
