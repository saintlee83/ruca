//! OSC 7 may put a new pane in a directory that is itself a workspace.
//! The pane stays on its original strip, including through a restart.
use crate::{Desktop, split::Split, state::SavedTab};
use ruca_sessions::{Info, State, Store, Uuid};
use ruca_workspace::simplified_path;
use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(crate) struct Owners {
    open: HashMap<Uuid, PathBuf>,
    saved: HashMap<Uuid, Vec<(PathBuf, bool)>>,
}

impl Desktop {
    pub(crate) fn terminal_owners(&self) -> Owners {
        Owners::from_layout(&self.benches, &self.saved, &self.legacy_pane_owners)
    }
}

impl Owners {
    pub(crate) fn from_layout(
        benches: &HashMap<PathBuf, crate::tabs::Tabs>,
        saved: &crate::state::Saved,
        legacy: &BTreeMap<Uuid, String>,
    ) -> Self {
        let mut owners = Owners::default();
        for (path, tabs) in benches {
            for split in tabs.terminals() {
                let multiple = matches!(split, Split::Branch { .. });
                for pane in split.leaves() {
                    if pane.is_opening() {
                        // Another strip may have it, which is decided as if both were closed.
                        let saved = owners.saved.entry(pane.id()).or_default();
                        saved.push((path.clone(), multiple));
                    } else {
                        owners.open.insert(pane.id(), path.clone());
                    }
                }
            }
        }
        for (key, tabs) in &saved.workspaces {
            let path = Path::new(key);
            if benches.contains_key(path) {
                continue;
            }
            for tab in &tabs.tabs {
                if let SavedTab::Terminal(split) = tab {
                    let multiple = matches!(split, Split::Branch { .. });
                    for id in split.leaves() {
                        owners
                            .saved
                            .entry(*id)
                            .or_default()
                            .push((path.to_owned(), multiple));
                    }
                }
            }
        }
        // A tie must end the same whichever of two strips is opened first.
        for claims in owners.saved.values_mut() {
            claims.sort_by(|(a, _), (b, _)| a.as_os_str().cmp(b.as_os_str()));
        }
        for (id, key) in legacy {
            owners.saved.insert(*id, vec![(PathBuf::from(key), false)]);
        }
        owners
    }

    /// Older versions could save a second, single-pane tab at the launch
    /// directory. Prefer a split over that copy, then a placement outside
    /// the launch directory. Break ties in saved order, independent of visits.
    pub(crate) fn owner<'a>(&'a self, info: &Info, recorded: Option<&'a Path>) -> Option<&'a Path> {
        self.open
            .get(&info.id)
            .map(PathBuf::as_path)
            .or(recorded)
            .or_else(|| {
                let candidates = self.saved.get(&info.id)?;
                if let [(path, _)] = candidates.as_slice() {
                    return Some(path.as_path());
                }
                let cwd = simplified_path(&info.cwd);
                candidates
                    .iter()
                    .max_by_key(|(path, split)| (*split, simplified_path(path) != cwd))
                    .map(|(path, _)| path.as_path())
            })
    }

    /// Every strip that shows this terminal or was saved with it.
    fn strips(&self, id: Uuid) -> impl Iterator<Item = &Path> {
        let saved = self.saved.get(&id).into_iter().flatten();
        let saved = saved.map(|(path, _)| path);
        self.open
            .get(&id)
            .into_iter()
            .chain(saved)
            .map(PathBuf::as_path)
    }

    pub(crate) fn placed(&self, id: Uuid) -> bool {
        self.strips(id).next().is_some()
    }

    /// Whether no other workspace has this terminal in its strip, and it has ended or stops with
    /// this one.
    pub(crate) fn only_in(&self, info: &Info, workspace: &Path) -> bool {
        let here = |path: &Path| simplified_path(path) == simplified_path(workspace);
        let ended = matches!(info.state, State::Exited | State::Stopped | State::Failed);
        (ended || self.placed(info.id)) && self.strips(info.id).all(here)
    }

    pub(crate) fn includes(
        &self,
        info: &Info,
        recorded: Option<&Path>,
        workspace: &Path,
        cwd: &Path,
    ) -> bool {
        if let Some(open) = self.open.get(&info.id) {
            // Two open tab strips may use different Windows spellings of the
            // same directory. Only the strip holding the pane may reattach.
            return open == workspace;
        }
        self.owner(info, recorded).map_or(info.cwd == cwd, |owner| {
            simplified_path(owner) == simplified_path(workspace)
        })
    }

    pub(crate) fn in_workspace(&self, sessions: &Store, workspace: &Path) -> io::Result<Vec<Info>> {
        self.list(sessions, workspace, |_| true, |_| {})
    }

    /// Preserve the winning workspace before either saved strip can change.
    /// A cross-directory claim still matters if a visit already retired the
    /// other copy. Leave new desktop sessions and ordinary CLI records alone.
    pub(crate) fn restore(
        &self,
        sessions: &Store,
        workspace: &Path,
        legacy: &mut BTreeMap<Uuid, String>,
    ) -> io::Result<Vec<Info>> {
        // An ended session matters to a strip only when one was saved with it.
        let placed = |id| self.saved.contains_key(&id);
        self.list(sessions, workspace, placed, |id| {
            if let Some(key) = workspace.to_str() {
                legacy.insert(id, key.to_owned());
            }
        })
    }

    fn list(
        &self,
        sessions: &Store,
        workspace: &Path,
        also: impl Fn(Uuid) -> bool,
        mut remember: impl FnMut(Uuid),
    ) -> io::Result<Vec<Info>> {
        let cwd = ruca_workspace::reach::real(workspace)?;
        if simplified_path(&cwd) != simplified_path(workspace) {
            return Err(io::Error::other(
                "The original workspace is no longer available.",
            ));
        }
        Ok(sessions
            .list_for_desktop(also)?
            .into_iter()
            .filter(|(info, recorded)| self.includes(info, recorded.as_deref(), workspace, &cwd))
            .map(|(info, recorded)| {
                if recorded.is_none()
                    && self
                        .saved
                        .get(&info.id)
                        .is_some_and(|claims| claims.len() > 1 || info.cwd != cwd)
                {
                    remember(info.id);
                }
                info
            })
            .collect())
    }
}

#[cfg(test)]
pub(crate) mod tests;
