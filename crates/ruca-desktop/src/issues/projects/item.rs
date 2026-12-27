//! An issue or pull request opened from a view, on the page that the issue list has for one. Its
//! repository can be any on GitHub.com: it is read and changed only with the account that read
//! the view, and a workspace for it begins in the Ruca project that has the repository.

use super::{
    Shared,
    cells::Place,
    data::{Row, Table},
};
use crate::{
    Desktop, Project, controls,
    issues::{Issue, Source, Start, View, details::Details, people},
    job::Job,
    toast,
};
use eframe::egui::{self, RichText, Ui};
use ruca_workspace::{
    ProjectKind,
    github::{
        issues::{Remote, Target},
        projects::views::Reader,
        remote_of,
    },
};
use std::{path::Path, time::Instant};

/// A project of Ruca, its remote that is the repository of the item, and whether another
/// project has it just the same.
type Home = Option<(Project, &'static str, bool)>;

#[derive(Default)]
enum Search {
    #[default]
    Wanted,
    Pending(Job<Home>),
    Done(Home),
}

pub(super) struct Open {
    /// The item in the project.
    row: String,
    /// The title in the table, and the time of the first read.
    title: String,
    read: Option<String>,
    issue: Issue,
    details: Details,
    home: Search,
    /// What to begin once the project for it is known.
    start: Option<Start>,
    /// No project has the repository.
    missing: bool,
}

#[derive(Default)]
pub(super) struct Outcome {
    pub back: bool,
    pub url: Option<String>,
    pub start: Option<Start>,
}

impl Open {
    /// None for a draft, which is all in the table, and for an item of an Enterprise server.
    pub fn new(ctx: &egui::Context, place: Place<'_>, row: &Row) -> Option<Self> {
        if place.project.host != "github.com" {
            return None;
        }
        let target = row.target()?;
        let issue = Issue {
            number: row.number()?,
            title: row.name().to_owned(),
            body: String::new(),
            author: String::new(),
            labels: vec![],
            state: "Open",
            target: Some(target),
            updated: String::new(),
            assignees: vec![],
            comments: 0,
            loaded: Instant::now(),
            access: place.table.reader.as_ref().and_then(Reader::access),
        };
        Some(Self {
            row: row.id.clone(),
            title: issue.title.clone(),
            read: None,
            details: Details::open(0, &issue, place.path, ctx, Remote::Project),
            issue,
            home: Search::Wanted,
            start: None,
            missing: false,
        })
    }

    /// Keeps only an unsent text or a change on its way while another workspace is shown.
    pub fn park(self) -> Option<Self> {
        Some(Self {
            details: self.details.park()?,
            home: Search::Wanted,
            start: None,
            missing: false,
            ..self
        })
    }

    pub fn unsent(&self, places: &mut Vec<String>) {
        self.details.unsent(&self.issue, places);
    }

    pub fn busy(&self) -> bool {
        self.details.busy()
    }

    /// Whether the table may show something else than the item has now.
    pub fn changed(&self, ctx: &egui::Context) -> bool {
        // GitHub may have made a change that it did not confirm.
        let item = self.issue.item(Remote::Project);
        let doubt = item.is_some_and(|item| {
            let editor = people::editor(ctx, &item);
            editor.lock().unwrap().problem.is_some()
        });
        let first = self.read.as_ref();
        doubt
            || first
                .is_some_and(|first| *first != self.issue.updated || self.title != self.issue.title)
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        table: Option<&Table>,
        refresh: bool,
        shared: &mut Shared<'_>,
    ) -> Outcome {
        if refresh {
            self.details.refresh(&self.issue, path, ui.ctx());
        }
        if let Some(table) = table
            && let Some(row) = table.rows.iter().find(|row| row.id == self.row)
        {
            // The page has the others itself.
            let own = ["TITLE", "ITEM_TYPE", "REPOSITORY", "ASSIGNEES", "LABELS"];
            let fields = table.columns.iter().filter(|field| {
                let kind = field.data_type.as_str();
                !own.contains(&kind)
            });
            self.details.fields = fields
                .map(|field| (field.name.clone(), row.cell(field)))
                .filter(|(_, value)| !value.is_empty())
                .collect();
        }
        let shown = (self.details).show(ui, path, &mut self.issue, shared.markdown, shared.links);
        if self.read.is_none() && self.issue.target.as_ref().is_some_and(Target::known) {
            self.read = Some(self.issue.updated.clone());
        }
        let mut outcome = Outcome {
            back: shown.back,
            url: shown.url,
            ..Default::default()
        };
        if shown.start.is_some() {
            self.start = shown.start;
            // The project may have been added or removed since the item was opened.
            self.home = Search::Wanted;
            ui.ctx().request_repaint();
        }
        if self.start.is_some()
            && let Search::Done(home) = &self.home
        {
            let start = self.start.take();
            match (home, start) {
                (Some((project, remote, others)), Some(mut start)) => {
                    let task = start.task.as_mut();
                    if let Some(review) = task.and_then(|task| task.review.as_mut()) {
                        review.remote = Some(remote);
                    }
                    // The form names a project, not its folder.
                    if *others && let Some(target) = &self.issue.target {
                        let text = format!(
                            "More than one project has {}. This workspace begins in {}. To use another project, select it before you open the item.",
                            target.repository(),
                            project.path.display()
                        );
                        toast::warning(ui.ctx(), text);
                    }
                    outcome.start = Some(start);
                }
                _ => self.missing = true,
            }
        }
        if self.missing {
            self.ask_for_project(ui.ctx(), &mut outcome, shared.add_project);
        }
        outcome
    }

    /// Orca's dialog for an item whose repository is no project here.
    fn ask_for_project(&mut self, ctx: &egui::Context, outcome: &mut Outcome, add: &mut bool) {
        let Some(target) = &self.issue.target else {
            return;
        };
        let modal = egui::Modal::new(egui::Id::new("item-without-project"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 400.0);
                ui.label(RichText::new("Repository not in Ruca").size(16.0).strong());
                let text = format!(
                    "{} is no project in Ruca. Add it to start work, or open the item in GitHub.",
                    target.repository()
                );
                ui.add(egui::Label::new(RichText::new(text).size(13.0).weak()).wrap());
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        *add = controls::primary_button(ui, true, "Add project").clicked();
                        if controls::ghost_button(ui, true, "Open in GitHub").clicked() {
                            outcome.url = Some(target.url());
                        }
                        let cancel = controls::ghost_button(ui, true, "Cancel").clicked();
                        cancel || *add || outcome.url.is_some()
                    })
                    .inner
                })
                .inner
            });
        self.missing = !modal.inner && !modal.should_close();
    }

    /// The project that has the repository of the item, once it was looked for. The `current`
    /// one goes before the others, and one that is the repository before a fork of it.
    fn home(
        &mut self,
        ctx: &egui::Context,
        current: Option<&Project>,
        projects: &[Project],
    ) -> Option<Project> {
        if let Search::Pending(job) = &self.home {
            if let Some(found) = job.poll() {
                self.home = Search::Done(found.unwrap_or_default());
            }
        } else if matches!(self.home, Search::Wanted)
            && let Some(target) = &self.issue.target
        {
            let repo = target.repository().to_owned();
            let current = current.cloned();
            let projects = (current.iter().chain(projects))
                .filter(|project| project.kind == ProjectKind::Git)
                .cloned()
                .collect::<Vec<_>>();
            self.home = Search::Pending(Job::start(ctx, move || {
                let mut home = None;
                for project in projects {
                    let Some(remote) = remote_of(&project.path, &repo) else {
                        continue;
                    };
                    if current.as_ref() == Some(&project) {
                        return Ok(Some((project, remote, false)));
                    }
                    home = match home {
                        Some((first, at, _)) if at == remote => Some((first, at, true)),
                        Some(first @ (_, "origin", _)) => Some(first),
                        _ => Some((project, remote, false)),
                    };
                }
                Ok(home)
            }));
        }
        match &self.home {
            Search::Done(Some((project, ..))) => Some(project.clone()),
            _ => None,
        }
    }
}

impl Desktop {
    /// The project in which to work on what Tasks shows: the one that has the repository of an
    /// item opened from a GitHub project, or else the current one.
    pub(crate) fn task_project(&mut self, ctx: &egui::Context) -> Option<Project> {
        let tasks = &mut self.tasks;
        let selection = tasks.projects.selection.as_mut();
        let open = selection.and_then(|selection| selection.item.as_mut());
        let home = open
            .filter(|_| tasks.source == Source::GitHub && tasks.view == View::Projects)
            .and_then(|open| open.home(ctx, self.project.as_ref(), &self.projects));
        home.or_else(|| self.project.clone())
    }
}

#[cfg(test)]
mod tests;
