use super::Group;
use crate::{Catalog, Project, Store, invalid, project_index};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Placement {
    pub project_group_id: Option<String>,
    pub project_group_order: Option<f64>,
}

impl Catalog {
    fn placements(&self) -> BTreeMap<&Path, Placement> {
        let mut placements: BTreeMap<_, _> = self
            .projects
            .iter()
            .map(|p| {
                let order = self
                    .repo_settings
                    .get(&p.path)
                    .and_then(|s| s.project_group_order);
                (
                    p.path.as_path(),
                    Placement {
                        project_group_id: None,
                        project_group_order: order,
                    },
                )
            })
            .collect();
        for group in self.groups.values() {
            for (index, path) in group.projects.iter().enumerate() {
                if let Some(p) = placements.get_mut(path.as_path()) {
                    p.project_group_id = Some(group.id.clone());
                    p.project_group_order.get_or_insert(index as f64);
                }
            }
        }
        placements
    }

    fn registered_for_move(&self, project: &Project, generation: &str) -> bool {
        self.projects
            .iter()
            .any(|p| p.path == project.path && p.kind == project.kind)
            && self
                .repo_settings
                .get(&project.path)
                .and_then(|s| s.sharing_registration.as_deref())
                == Some(generation)
            && !self
                .archived
                .get(&project.path)
                .is_some_and(|rows| rows.contains(&project.path))
    }

    fn place(
        &mut self,
        path: &Path,
        id: Option<&str>,
        order: Option<f64>,
    ) -> io::Result<Placement> {
        if id.is_some_and(|id| !self.groups.contains_key(id)) {
            return Err(invalid("Unknown group"));
        }
        let mut peers: Vec<(PathBuf, f64)> = self
            .placements()
            .into_iter()
            .filter(|(p, g)| *p != path && g.project_group_id.as_deref() == id)
            .filter_map(|(p, g)| Some((p.to_owned(), g.project_group_order?)))
            .collect();
        let order =
            order.unwrap_or_else(|| peers.iter().map(|(_, o)| *o).fold(-1.0, f64::max) + 1.0);
        if !order.is_finite() {
            return Err(invalid("Expected a finite project order"));
        }
        for group in self.groups.values_mut() {
            group.projects.retain(|p| p != path);
        }
        if let Some(group) = id.and_then(|id| self.groups.get_mut(id)) {
            // Freeze the old implicit indices before rearranging a legacy membership list.
            for (p, o) in &peers {
                self.repo_settings
                    .entry(p.clone())
                    .or_default()
                    .project_group_order = Some(*o);
            }
            peers.push((path.to_owned(), order));
            peers.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
            group.projects = peers.into_iter().map(|(p, _)| p).collect();
        }
        self.repo_settings
            .entry(path.to_owned())
            .or_default()
            .project_group_order = Some(order);
        Ok(Placement {
            project_group_id: id.map(str::to_owned),
            project_group_order: Some(order),
        })
    }
}

impl Store {
    pub fn move_group_project(
        &self,
        path: &Path,
        id: Option<&str>,
        position: Option<usize>,
    ) -> io::Result<Project> {
        self.change_catalog(|c| {
            let p = c.projects[project_index(&c.projects, path)?].clone();
            if let (Some(id), Some(pos)) = (id, position) {
                let group = c
                    .groups
                    .get_mut(id)
                    .ok_or_else(|| invalid("Unknown group"))?;
                let mut ordered = group.projects.clone();
                ordered.retain(|path| path != &p.path);
                ordered.insert(pos.min(ordered.len()), p.path.clone());
                for (i, path) in ordered.iter().enumerate() {
                    c.repo_settings
                        .entry(path.clone())
                        .or_default()
                        .project_group_order = Some(i as f64);
                }
                for g in c.groups.values_mut() {
                    g.projects.retain(|path| path != &p.path);
                }
                c.groups.get_mut(id).expect("validated group").projects = ordered;
            } else {
                c.place(&p.path, id, None)?;
            }
            Ok(p)
        })
    }

    pub fn move_group_project_order(
        &self,
        path: &Path,
        id: Option<&str>,
        order: f64,
    ) -> io::Result<Project> {
        self.change_catalog(|c| {
            let p = c.projects[project_index(&c.projects, path)?].clone();
            c.place(&p.path, id, Some(order))?;
            Ok(p)
        })
    }

    pub fn move_shared_group_project(
        &self,
        project: &Project,
        generation: &str,
        id: Option<&str>,
        order: Option<f64>,
        allowed: impl Fn(&BTreeMap<String, Group>, &str) -> bool,
    ) -> io::Result<Placement> {
        self.change_catalog(|c| {
            if !c.registered_for_move(project, generation)
                || id.is_some_and(|id| !allowed(&c.groups, id))
                || c.groups
                    .values()
                    .any(|g| g.projects.contains(&project.path) && !allowed(&c.groups, &g.id))
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            c.place(&project.path, id, order)
        })
    }

    pub fn shared_group_placements<'a>(
        &self,
        selections: impl Iterator<Item = (&'a Project, &'a str)>,
        visible: impl Fn(&BTreeMap<String, Group>, &str) -> bool,
    ) -> io::Result<BTreeMap<String, Placement>> {
        let c = self.catalog()?;
        let placements = c.placements();
        Ok(selections
            .filter(|(p, g)| c.registered_for_move(p, g))
            .filter_map(|(p, _)| {
                let location = placements.get(p.path.as_path())?;
                location
                    .project_group_id
                    .as_ref()
                    .is_none_or(|id| visible(&c.groups, id))
                    .then(|| (p.runtime_id(), location.clone()))
            })
            .collect())
    }
}
