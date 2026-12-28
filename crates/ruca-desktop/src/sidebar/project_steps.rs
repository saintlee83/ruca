//! A project's place in the list by its menu, for those who do not drag its header.

use super::{Desktop, Group, Lane, Path, PathBuf, ProjectAction, Section, Ui, egui, io};

/// The projects whose headers the list draws, from the top.
pub(super) fn drawn(sections: &[Section<'_>]) -> Vec<usize> {
    let project = |section: &Section<'_>| match section {
        Section::Cards(Lane::Project(index), _) => Some(*index),
        _ => None,
    };
    sections.iter().filter_map(project).collect()
}

/// `path` right above or below `over`, which is in the list too.
fn placed(order: &[PathBuf], path: &Path, over: &Path, up: bool) -> Option<(usize, Vec<PathBuf>)> {
    let mut order = order.to_vec();
    order.retain(|p| p != path);
    let at = order.iter().position(|p| p == over)? + usize::from(!up);
    order.insert(at, path.to_owned());
    Some((at, order))
}

/// The items that move the project past the one above or below it.
pub(super) fn items(ui: &mut Ui, beside: [Option<PathBuf>; 2]) -> Option<ProjectAction> {
    let mut chosen = None;
    for ((label, up), over) in [("Move up", true), ("Move down", false)]
        .into_iter()
        .zip(beside)
    {
        let item = ui.add_enabled(over.is_some(), egui::Button::new(label));
        if let Some(over) = over.filter(|_| item.clicked()) {
            chosen = Some(ProjectAction::Step { over, up });
        }
    }
    chosen
}

impl Desktop {
    fn group_with(&self, path: &Path) -> Option<&ruca_workspace::groups::Group> {
        let with = |group: &&ruca_workspace::groups::Group| {
            group.projects.iter().any(|project| project == path)
        };
        self.groups.iter().find(with)
    }

    /// The projects above and below this one in the list, within its group or among those in none.
    /// None where the order is not the user's.
    pub(super) fn projects_beside(
        &self,
        drawn: &[usize],
        index: usize,
    ) -> Option<[Option<PathBuf>; 2]> {
        if self.settings.project_order_recent || self.settings.view.group != Group::Project {
            return None;
        }
        let group = |index: &usize| {
            let group = self.group_with(&self.projects[*index].path);
            group.map(|group| &group.id)
        };
        let own = group(&index);
        let among: Vec<_> = drawn.iter().filter(|i| group(i) == own).collect();
        let at = among.iter().position(|i| **i == index)?;
        let path = |at: Option<usize>| Some(self.projects[**among.get(at?)?].path.clone());
        Some([path(at.checked_sub(1)), path(Some(at + 1))])
    }

    /// Moves a project past another one of its group, or of those in none.
    pub(super) fn step_project(&mut self, path: &Path, over: &Path, up: bool) -> io::Result<()> {
        if let Some(group) = self.group_with(path) {
            if let Some((at, _)) = placed(&group.projects, path, over, up) {
                let id = group.id.clone();
                self.store.move_group_project(path, Some(&id), Some(at))?;
                self.groups = self.store.groups()?;
            }
            return Ok(());
        }
        let order: Vec<_> = self.projects.iter().map(|p| p.path.clone()).collect();
        if let Some((_, order)) = placed(&order, path, over, up) {
            self.projects = self.store.reorder_projects(&order)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
