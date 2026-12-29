//! Hiding sleeping workspaces is a view filter. Never stop sessions or
//! infer that a live terminal is asleep merely because it has been quiet.
use super::{Desktop, Job, PathBuf, Project, ProjectKind, Tab, Workspace, egui};
use crate::state::SavedTab;
use ruca_sessions::State;
use ruca_sessions::Uuid;
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

const INTERVAL: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Live {
    ids: HashSet<Uuid>,
    dirs: HashSet<PathBuf>,
}

#[derive(Default)]
pub(crate) struct Presence {
    pending: Option<Job<Live>>,
    last: Option<Instant>,
    known: Option<Live>,
}

impl Desktop {
    pub(super) fn reset_sleeping_filter(&mut self) {
        self.settings.hide_sleeping_workspaces = false;
        self.settings.keep_primary_workspaces = true;
    }

    pub(crate) fn refresh_sleeping_filter(&mut self, ctx: &egui::Context) {
        let interested = self.settings.hide_sleeping_workspaces
            && (self.project_sidebar_visible() || self.board_open);
        let s = &mut self.sleeping;
        if let Some(result) = s.pending.as_ref().and_then(Job::poll) {
            s.pending = None;
            if s.last.is_some() {
                // Unknown liveness should not suppress any workspace.
                s.known = result.ok();
            }
        }
        if !interested {
            s.last = None;
            s.known = None;
            return;
        }
        if s.pending.is_some() {
            return;
        }
        if let Some(last) = s.last
            && last.elapsed() < INTERVAL
        {
            ctx.request_repaint_after(INTERVAL.saturating_sub(last.elapsed()));
            return;
        }
        let sessions = self.sessions.clone();
        s.last = Some(Instant::now());
        let owners = self.terminal_owners();
        self.sleeping.pending = Some(Job::start(ctx, move || {
            let mut live = Live::default();
            for (info, recorded) in sessions.list_for_desktop(|_| false)? {
                if matches!(info.state, State::Running | State::Starting) {
                    let path = if let Some(owner) = owners.owner(&info, recorded.as_deref()) {
                        // A stale duplicate in a second saved strip must not
                        // mark that workspace awake as well.
                        ruca_workspace::simplified_path(owner).to_owned()
                    } else {
                        live.ids.insert(info.id);
                        ruca_workspace::canonical_path(&info.cwd).unwrap_or(info.cwd)
                    };
                    live.dirs.insert(path);
                }
            }
            Ok(live)
        }));
    }

    pub(crate) fn visible_workspace(&self, project: &Project, workspace: &Workspace) -> bool {
        if project.kind == ProjectKind::Git
            && ((self.settings.hide_primary_workspaces && workspace.is_main)
                || (self.settings.hide_detached_workspaces && workspace.branch.is_none()))
        {
            return false;
        }
        !self.hidden_by_source(project, workspace) && self.visible_by_activity(project, workspace)
    }

    pub(crate) fn visible_by_activity(&self, project: &Project, workspace: &Workspace) -> bool {
        if !self.settings.hide_sleeping_workspaces
            || project.kind == ProjectKind::Folder
            || self.workspace.as_ref() == Some(&workspace.path)
            || (workspace.is_main && self.settings.keep_primary_workspaces)
        {
            return true;
        }
        let Some(live) = &self.sleeping.known else {
            return true;
        };
        if live.dirs.contains(&workspace.path) {
            return true;
        }
        if let Some(tabs) = self.benches.get(&workspace.path) {
            return tabs.list.iter().any(|tab| match tab {
                Tab::Starting(_)
                | Tab::Chat
                | Tab::Draft(_)
                | Tab::Conversation(..)
                | Tab::Room(..)
                | Tab::Browser
                | Tab::BrowserPage(_) => true,
                Tab::Terminal(split) => split.leaves().iter().any(|t| !t.ended),
                _ => false,
            });
        }
        // A saved split can contain PTYs started in a subdirectory. Check its
        // stable IDs until that workspace has been restored into this window.
        self.saved
            .workspace_tabs(&workspace.path)
            .is_some_and(|saved| {
                saved.tabs.iter().any(|tab| match tab {
                    SavedTab::Chat
                    | SavedTab::Draft(_)
                    | SavedTab::Conversation(..)
                    | SavedTab::Room(..)
                    | SavedTab::Browser
                    | SavedTab::BrowserPage(..) => true,
                    SavedTab::Terminal(split) => {
                        split.leaves().iter().any(|id| live.ids.contains(*id))
                    }
                    _ => false,
                })
            })
    }
}

/// A delayed confirmation owns exactly the terminals the user saw. A
/// replacement or newly started pane must never be stopped by that prompt.
#[derive(PartialEq)]
pub(crate) struct Plan {
    pub(super) path: PathBuf,
    pub(super) ids: Vec<Uuid>,
    pending: Vec<Uuid>,
}

impl Plan {
    pub(super) fn count(&self) -> usize {
        self.ids.len() + self.pending.len()
    }
}

impl Desktop {
    pub(super) fn sleep_plan(&self, path: &std::path::Path) -> Option<Plan> {
        let tabs = self.benches.get(path)?;
        let ids = tabs
            .terminals()
            .flat_map(|split| split.leaves())
            .map(|t| t.id())
            .collect();
        let pending = tabs
            .list
            .iter()
            .filter_map(|tab| {
                if let Tab::Starting(id) = tab {
                    Some(*id)
                } else {
                    None
                }
            })
            .collect();
        let plan = Plan {
            path: path.to_owned(),
            ids,
            pending,
        };
        (plan.count() > 0).then_some(plan)
    }

    pub(super) fn confirm_sleep(&mut self, plan: Plan) -> std::io::Result<()> {
        if self.sleep_plan(&plan.path).as_ref() != Some(&plan) {
            return Err(std::io::Error::other(
                "The terminal list changed. Review it before choosing Sleep again.",
            ));
        }
        self.error = None;
        self.sleep_workspace(&plan.path);
        if let Some(error) = self.error.take() {
            return Err(std::io::Error::other(error));
        }
        Ok(())
    }

    pub(crate) fn asleep(&self, path: &std::path::Path) -> bool {
        self.benches.get(path).map_or_else(
            || {
                self.saved
                    .workspace_tabs(path)
                    .is_some_and(|tabs| tabs.asleep)
            },
            |tabs| tabs.asleep,
        )
    }

    /// Reopening is an explicit user navigation. A catalog refresh, startup
    /// restore, or filter change cannot execute a shell on its own.
    pub(crate) fn wake_workspace(&mut self, ctx: &egui::Context) {
        let Some(path) = self.workspace.clone() else {
            return;
        };
        if self.wakes_later(&path) {
            return;
        }
        if self.explorer.is_none()
            || self.error.is_some()
            || self.opening_terminal(&path)
            || !self
                .benches
                .get(&path)
                .is_some_and(|tabs| tabs.asleep && tabs.terminals().next().is_none())
        {
            return;
        }
        self.start_terminal(ctx, path, vec![], None);
    }
}
