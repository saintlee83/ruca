//! The jump palette includes the tabs of other loaded workspaces. Remember
//! only their identities. Titles, availability and group membership are live.
use super::palette::{Field, Hit, Index, Place, Query};
use super::{Desktop, Navigation, Path, PathBuf, Tab};
use crate::tabs::Tabs;
use std::collections::{BTreeSet, HashMap, VecDeque};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(crate) struct RecentTabs {
    order: VecDeque<(PathBuf, String)>,
}

#[derive(Clone)]
pub(crate) struct TabTarget {
    project: PathBuf,
    pub(crate) workspace: PathBuf,
    key: String,
}

impl TabTarget {
    pub(super) fn id(&self) -> crate::egui::Id {
        crate::egui::Id::new((&self.project, &self.workspace, &self.key))
    }
}

pub(super) struct Match {
    pub target: TabTarget,
    pub title: String,
    pub detail: String,
    pub current: bool,
}

fn eligible(tab: &Tab) -> bool {
    !matches!(tab, Tab::Starting(_) | Tab::NewSession)
}

impl RecentTabs {
    pub(super) fn visit(&mut self, path: &Path, tab: &Tab) {
        if !eligible(tab) {
            return;
        }
        let key = tab.key();
        let same = |(w, k): &(PathBuf, String)| w == path && *k == key;
        if !self.order.front().is_some_and(same) {
            self.order.retain(|entry| !same(entry));
            self.order.push_front((path.to_owned(), key));
            self.order.truncate(128);
        }
    }

    /// The tabs that match, best first, and of equals the one visited last. `only` holds the
    /// projects of the palette's filter.
    pub(super) fn matches(
        &self,
        benches: &HashMap<PathBuf, Tabs>,
        index: &Index,
        active: Option<&Path>,
        query: &Query,
        only: &BTreeSet<PathBuf>,
    ) -> Vec<(Hit, Match)> {
        let mut rows = Vec::new();
        let order: HashMap<_, _> = self
            .order
            .iter()
            .enumerate()
            .map(|(at, (w, key))| ((w.as_path(), key.as_str()), at + 1))
            .collect();
        for (path, tabs) in benches {
            let Some(&at) = index.at.get(path) else {
                continue;
            };
            let workspace = &index.rows[at];
            let project = &index.projects[workspace.project];
            if !only.is_empty() && !only.contains(&project.path) {
                continue;
            }
            for (slot, tab) in tabs.list.iter().enumerate().filter(|(_, t)| eligible(t)) {
                let title = tabs.title(slot);
                let source = match tab {
                    Tab::File(path) | Tab::Image(path) => path.to_str(),
                    Tab::Terminal(split) => split.focused().agent(),
                    _ => None,
                };
                let own = [title.as_str(), source.unwrap_or_default()].map(Field::of);
                let [a, b, c] = index.names(at, true);
                let names = [(&own[0], Place::Name), (&own[1], Place::Beside), a, b, c];
                let Some(hit) = Hit::of(query, &names) else {
                    continue;
                };
                let key = tab.key();
                let current = Some(path.as_path()) == active && tabs.front == slot;
                let visit = if current {
                    0
                } else {
                    order
                        .get(&(path.as_path(), key.as_str()))
                        .copied()
                        .unwrap_or(usize::MAX)
                };
                let detail = if project.name == workspace.title {
                    project.name.clone()
                } else {
                    format!("{} · {}", project.name, workspace.title)
                };
                rows.push((
                    // Tabs never visited by this window retain project and strip order.
                    (hit, visit, at, slot),
                    Match {
                        title,
                        detail,
                        current,
                        target: TabTarget {
                            project: project.path.clone(),
                            workspace: path.clone(),
                            key,
                        },
                    },
                ));
            }
        }
        rows.sort_by_key(|row| row.0);
        rows.into_iter()
            .map(|((hit, ..), row)| (hit, row))
            .collect()
    }
}

impl Desktop {
    pub(super) fn request_open_tab(&mut self, target: TabTarget) {
        if self.workspace.as_ref() == Some(&target.workspace) {
            self.visit_open_tab(target);
        } else {
            self.next = Some(Navigation::OpenTab(target));
        }
    }

    pub(crate) fn visit_open_tab(&mut self, target: TabTarget) {
        // Recheck ownership and identity after a Save / Discard / Cancel
        // prompt. No replacement tab at the same numeric slot can win.
        let Some(owner) = self
            .projects
            .iter()
            .find(|p| p.path == target.project)
            .cloned()
        else {
            return;
        };
        let workspace = target.workspace;
        if self
            .benches
            .get(&workspace)
            .and_then(|tabs| tabs.index_of(&target.key))
            .is_none()
        {
            return;
        }
        if self.workspace.as_ref() != Some(&workspace) {
            let (listed, _) = self.listed(&owner);
            let available = listed.iter().any(|w| w.path == workspace);
            match ruca_workspace::reach::there(&workspace) {
                Ok(true) if available => {}
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                    self.error = Some(e.to_string());
                    return;
                }
                _ => {
                    self.error = Some("This workspace is no longer available.".to_owned());
                    return;
                }
            }
            self.select_project(Some(owner), Some(workspace.clone()));
        }
        if self.workspace.as_ref() == Some(&workspace)
            && let Some(tabs) = self.benches.get_mut(&workspace)
            && let Some(index) = tabs.index_of(&target.key)
        {
            self.page = crate::Page::Workbench;
            tabs.focus(index);
        }
    }
}
