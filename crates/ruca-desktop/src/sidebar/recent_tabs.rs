//! The jump palette includes the tabs of other loaded workspaces. Remember
//! only their identities. Titles, availability and group membership are live.
use super::{Card, Desktop, Navigation, Path, PathBuf, Project, Tab, Workspace, rank};
use crate::tabs::Tabs;
use std::collections::{HashMap, HashSet, VecDeque};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(crate) struct RecentTabs {
    order: VecDeque<(PathBuf, String)>,
    pub(super) expanded: Option<String>,
}

#[derive(Clone)]
pub(crate) struct TabTarget {
    project: PathBuf,
    workspace: PathBuf,
    key: String,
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

    pub(super) fn matches(
        &self,
        benches: &HashMap<PathBuf, Tabs>,
        workspaces: &[(&Project, &Workspace, Card<'_>)],
        active: Option<&Path>,
        query: &str,
    ) -> Vec<Match> {
        let mut rows = Vec::new();
        let mut listed = HashSet::new();
        let order: HashMap<_, _> = self
            .order
            .iter()
            .enumerate()
            .map(|(at, (w, key))| ((w.as_path(), key.as_str()), at + 1))
            .collect();
        for (project, workspace, card) in workspaces {
            let path = workspace.path.as_path();
            let Some(tabs) = benches.get(path) else {
                continue;
            };
            if !listed.insert(path) {
                continue;
            }
            for (index, tab) in tabs.list.iter().enumerate().filter(|(_, t)| eligible(t)) {
                let title = tabs.title(index);
                let source = match tab {
                    Tab::File(path) | Tab::Image(path) => path.to_str(),
                    Tab::Terminal(split) => split.focused().agent(),
                    _ => None,
                };
                let Some(score) = rank(
                    query,
                    &title,
                    &[
                        card.title,
                        &project.name,
                        workspace.branch.as_deref().unwrap_or_default(),
                        source.unwrap_or_default(),
                    ],
                ) else {
                    continue;
                };
                let key = tab.key();
                let current = Some(path) == active && tabs.front == index;
                let visit = if current {
                    0
                } else {
                    order
                        .get(&(path, key.as_str()))
                        .copied()
                        .unwrap_or(usize::MAX)
                };
                let detail = if project.name == card.title {
                    project.name.clone()
                } else {
                    format!("{} · {}", project.name, card.title)
                };
                rows.push((
                    (score, visit),
                    Match {
                        title,
                        detail,
                        current,
                        target: TabTarget {
                            project: project.path.clone(),
                            workspace: path.to_owned(),
                            key,
                        },
                    },
                ));
            }
        }
        // Tabs never visited by this window retain project and strip order.
        rows.sort_by_key(|row| row.0);
        rows.into_iter().map(|(_, row)| row).collect()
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
            let available = self
                .store
                .partition_workspaces(&owner)
                .is_ok_and(|(active, _)| active.iter().any(|w| w.path == workspace));
            if !available || !workspace.is_dir() {
                self.error = Some("This workspace is no longer available.".to_owned());
                return;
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
