//! The names of all workspaces, folded once and kept while the palette is open: with thousands
//! of them, folding and comparing them for each frame would make typing stick.
use super::matching::{Field, Hit, Place, Query};
use crate::sidebar::card_title;
use ruca_workspace::{Project, ProjectKind, Workspace, workspace_meta::Metadata};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(in crate::sidebar) struct Index {
    pub projects: Vec<Project>,
    names: Vec<Field>,
    pub rows: Vec<Row>,
    /// Where a workspace is in the rows: its first place, if two projects have it.
    pub at: HashMap<PathBuf, usize>,
    /// What the hits below are for. None once a name has changed.
    asked: Option<(String, BTreeSet<PathBuf>)>,
    hits: Vec<(Hit, usize)>,
}

pub(in crate::sidebar) struct Row {
    /// The place of its project in the index.
    pub project: usize,
    pub path: PathBuf,
    pub title: String,
    pub branch: Option<String>,
    /// The main checkout of a repository.
    pub main: bool,
    names: [Field; 2],
}

impl Index {
    /// Takes in what has changed in the lists. `listed` gives a project's workspaces.
    pub fn refresh<'a>(
        &mut self,
        projects: &'a [Project],
        listed: impl Fn(&'a Project) -> (&'a [Workspace], &'a BTreeMap<PathBuf, Metadata>),
    ) {
        let mut changed = self.projects != projects;
        if changed {
            self.projects = projects.to_vec();
            self.names = projects.iter().map(|p| Field::of(&p.name)).collect();
            self.rows.clear();
        }
        let mut count = 0;
        for (at, project) in projects.iter().enumerate() {
            let (workspaces, metadata) = listed(project);
            for workspace in workspaces {
                let title = card_title(workspace, metadata.get(&workspace.path));
                let main = workspace.is_main && project.kind == ProjectKind::Git;
                let same = self.rows.get(count).is_some_and(|row| {
                    row.project == at
                        && row.main == main
                        && row.title == title
                        && row.branch == workspace.branch
                        && row.path == workspace.path
                });
                if !same {
                    let row = Row {
                        project: at,
                        path: workspace.path.clone(),
                        title: title.to_owned(),
                        branch: workspace.branch.clone(),
                        main,
                        names: [title, workspace.branch.as_deref().unwrap_or_default()]
                            .map(Field::of),
                    };
                    match self.rows.get_mut(count) {
                        Some(place) => *place = row,
                        None => self.rows.push(row),
                    }
                    changed = true;
                }
                count += 1;
            }
        }
        changed |= self.rows.len() > count;
        if changed {
            self.rows.truncate(count);
            self.at.clear();
            for (at, row) in self.rows.iter().enumerate() {
                self.at.entry(row.path.clone()).or_insert(at);
            }
            self.asked = None;
        }
    }

    /// The names a workspace is found by, and those of it a tab in it is found by.
    pub fn names(&self, at: usize, tab: bool) -> [(&Field, Place); 3] {
        let row = &self.rows[at];
        let [title, branch] = &row.names;
        let project = &self.names[row.project];
        if tab {
            [title, branch, project].map(|name| (name, Place::Holder))
        } else {
            [
                (title, Place::Name),
                (branch, Place::Beside),
                (project, Place::About),
            ]
        }
    }

    /// The workspaces that match, best first, or all in the order of the list for no text.
    /// Worked out again only when the text, the filter or a name has changed.
    pub fn find(
        &mut self,
        query: &Query,
        only: &BTreeSet<PathBuf>,
        used: impl Fn(&Path) -> Option<u64>,
    ) -> &[(Hit, usize)] {
        let asked = self.asked.as_ref();
        if asked.is_none_or(|(text, filter)| *text != query.whole || filter != only) {
            let rows = (0..self.rows.len()).filter(|at| {
                only.is_empty() || only.contains(&self.projects[self.rows[*at].project].path)
            });
            let mut hits: Vec<_> = rows
                .filter_map(|at| Some((Hit::of(query, &self.names(at, false))?, at)))
                .collect();
            if !query.is_empty() {
                let now = crate::sidebar::now_ms();
                hits.sort_by_cached_key(|(hit, at)| hit.with_age(used(&self.rows[*at].path), now));
            }
            self.hits = hits;
            self.asked = Some((query.whole.clone(), only.clone()));
        }
        &self.hits
    }
}
