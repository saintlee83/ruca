//! OSC 7 may put a new pane in a directory that is itself a workspace.
//! The pane stays on its original strip, including through a restart.
use crate::{Desktop, split::Split, state::SavedTab};
use ruca_sessions::{Info, Store, Uuid};
use std::{
    collections::HashMap,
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
        let mut owners = Owners::default();
        for (path, tabs) in &self.benches {
            for pane in tabs.terminals().flat_map(|split| split.leaves()) {
                owners.open.insert(pane.id(), path.clone());
            }
        }
        for (key, tabs) in &self.saved.workspaces {
            let path = Path::new(key);
            if self.benches.contains_key(path) {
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
        owners
    }
}

impl Owners {
    /// Older versions could save a second, single-pane tab at the launch
    /// directory. Prefer a split over that copy, then a placement outside
    /// the launch directory. Break ties in saved order, independent of visits.
    pub(crate) fn owner<'a>(&'a self, info: &Info, recorded: Option<&'a Path>) -> Option<&'a Path> {
        recorded
            .or_else(|| self.open.get(&info.id).map(PathBuf::as_path))
            .or_else(|| {
                let candidates = self.saved.get(&info.id)?;
                if let [(path, _)] = candidates.as_slice() {
                    return Some(path.as_path());
                }
                let cwd = ruca_workspace::canonical_path(&info.cwd).ok();
                candidates
                    .iter()
                    .max_by_key(|(path, split)| (*split, Some(path) != cwd.as_ref()))
                    .map(|(path, _)| path.as_path())
            })
    }

    pub(crate) fn includes(
        &self,
        info: &Info,
        recorded: Option<&Path>,
        workspace: &Path,
        cwd: &Path,
    ) -> bool {
        self.owner(info, recorded)
            .map_or(info.cwd == cwd, |owner| owner == workspace)
    }

    pub(crate) fn in_workspace(&self, sessions: &Store, workspace: &Path) -> io::Result<Vec<Info>> {
        let cwd = workspace.canonicalize()?;
        Ok(sessions
            .list_for_desktop()?
            .into_iter()
            .filter(|(info, recorded)| self.includes(info, recorded.as_deref(), workspace, &cwd))
            .map(|(info, _)| info)
            .collect())
    }
}

#[cfg(test)]
mod tests;
