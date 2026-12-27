//! Display choices for Activity. Keep a path as each group's identity even
//! when two worktrees or projects have the same short display name.
use super::{Desktop, Inbox, Thread, controls};
use crate::find;
use eframe::egui::{self, RichText, Ui};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Group {
    Status,
    Project,
    Worktree,
    Agent,
    #[default]
    #[serde(other)]
    None,
}

#[derive(Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    Project,
    Worktree,
    #[default]
    #[serde(other)]
    All,
}

#[derive(Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct View {
    group: Group,
    scope: Scope,
    pub(super) compact: bool,
    search: bool,
}

#[derive(Default)]
pub(super) struct Places {
    projects: HashMap<PathBuf, (PathBuf, String)>,
    current: Option<PathBuf>,
    workspace: Option<PathBuf>,
}

impl Places {
    pub(super) fn new(app: &Desktop) -> Self {
        let mut projects = HashMap::new();
        for project in &app.projects {
            let (workspaces, _) = app.listed(project);
            for path in std::iter::once(&project.path).chain(workspaces.iter().map(|w| &w.path)) {
                projects.insert(path.clone(), (project.path.clone(), project.name.clone()));
            }
        }
        Self {
            projects,
            current: app.project.as_ref().map(|p| p.path.clone()),
            workspace: app.workspace.clone(),
        }
    }

    fn root<'a>(&'a self, path: &'a Path) -> &'a Path {
        self.projects
            .get(path)
            .map_or(path, |(root, _)| root.as_path())
    }
}

fn short(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests;

impl View {
    pub(super) fn options(&mut self, ui: &mut Ui, inbox: &mut Inbox) -> bool {
        let initial = *self;
        ui.set_min_width(174.);
        ui.label(RichText::new("Filters").size(11.).weak());
        if ui
            .checkbox(&mut inbox.unread_only, "Show unread only")
            .changed()
        {
            inbox.filter();
        }
        ui.radio_value(&mut self.scope, Scope::All, "All projects");
        ui.radio_value(&mut self.scope, Scope::Project, "Current project");
        ui.radio_value(&mut self.scope, Scope::Worktree, "Current worktree");
        ui.separator();
        ui.label(RichText::new("View").size(11.).weak());
        ui.menu_button("Group by", |ui| {
            for (what, label) in [
                (Group::None, "None"),
                (Group::Status, "Status"),
                (Group::Project, "Project"),
                (Group::Worktree, "Worktree"),
                (Group::Agent, "Agent"),
            ] {
                if ui.radio_value(&mut self.group, what, label).clicked() {
                    ui.close();
                }
            }
        });
        ui.checkbox(&mut self.compact, "Compact mode");
        let toggled = ui.checkbox(&mut self.search, "Show search").changed();
        if !self.search {
            inbox.query.clear();
            inbox.composing = false;
        }
        if initial.scope != self.scope || initial.group != self.group || toggled {
            inbox.filter();
        }
        ui.separator();
        if toggled {
            ui.close();
        }
        toggled && self.search
    }

    pub(super) fn searches(self) -> bool {
        self.search
    }

    pub(super) fn search_field(self, ui: &mut Ui, inbox: &mut Inbox, focus: bool) {
        if !self.search {
            return;
        }
        let id = ui.id().with("activity-search");
        let active = focus
            || ui.memory(|m| {
                m.has_focus(id) || (m.focused().is_none() && m.had_focus_last_frame(id))
            });
        let composing = controls::ime_navigation(ui, &mut inbox.composing, active);
        let escape = active
            && !composing
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let field = ui.add(
            egui::TextEdit::singleline(&mut inbox.query)
                .id(id)
                .hint_text("Search activity")
                .desired_width(f32::INFINITY)
                .char_limit(1024),
        );
        if field.changed() || escape {
            inbox.filter();
        }
        if field.has_focus() {
            super::has_keyboard(ui.ctx());
        }
        find::offer(ui.ctx(), find::Place::Activity, || {
            find::page_field(&field, &inbox.query)
        });
        if escape {
            inbox.query.clear();
            field.surrender_focus();
        } else if focus || field.has_focus() || (active && composing) {
            inbox.focus = false;
            if focus || composing {
                field.request_focus();
            }
        } else if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            inbox.focus = true;
        }
    }

    pub(super) fn prepare(
        self,
        inbox: &mut Inbox,
        threads: &mut Vec<Thread>,
        places: &Places,
    ) -> bool {
        let needle = if self.search {
            inbox.query.trim().to_lowercase()
        } else {
            String::new()
        };
        inbox.order(threads);
        // Each group keeps that order.
        match self.group {
            Group::Status => threads.sort_by_key(|t| {
                ["Needs attention", "Working", "Done", "Idle"]
                    .iter()
                    .position(|w| *w == t.status)
            }),
            Group::Agent => threads.sort_by_key(|t| t.agent),
            Group::Project => {
                threads.sort_by(|a, b| places.root(&a.workspace).cmp(places.root(&b.workspace)))
            }
            Group::Worktree => threads.sort_by(|a, b| a.workspace.cmp(&b.workspace)),
            Group::None => (),
        }
        inbox.matching(threads, |t| {
            let path = &t.workspace;
            let in_scope = match self.scope {
                Scope::All => true,
                Scope::Project => places.current.as_deref() == Some(places.root(path)),
                Scope::Worktree => places.workspace.as_ref() == Some(path),
            };
            in_scope
                && (needle.is_empty()
                    || [&t.title, t.agent, t.status]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&needle))
                    || path.to_string_lossy().to_lowercase().contains(&needle)
                    || places
                        .projects
                        .get(path)
                        .is_some_and(|(_, name)| name.to_lowercase().contains(&needle)))
        });
        !needle.is_empty() || self.scope != Scope::All
    }

    pub(super) fn heading(self, t: &Thread, places: &Places) -> Option<(PathBuf, String)> {
        let path = &t.workspace;
        match self.group {
            Group::None => None,
            Group::Worktree => Some((path.clone(), short(path))),
            Group::Project => Some(
                places
                    .projects
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| (path.clone(), short(path))),
            ),
            Group::Status => Some((t.status.into(), t.status.into())),
            Group::Agent => Some((t.agent.into(), t.agent.into())),
        }
    }
}
