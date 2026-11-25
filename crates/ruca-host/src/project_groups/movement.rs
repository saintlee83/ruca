use super::{Groups, fault};
use crate::{
    catalog::{repo_matches, repository},
    files,
    shares::{DENIED, Fault, INVALID, Share},
};
use anyhow::{Result, ensure};
use ruca_workspace::{Project, Store, groups::Placement};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

pub(super) struct ProjectGrant {
    share: Share,
    project: Project,
    generation: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Move {
    repo: String,
    group_id: Option<String>,
    order: Option<f64>,
    connection_id: Option<String>,
}

pub(super) fn open(store: &Store, paths: &[PathBuf]) -> Result<Vec<ProjectGrant>> {
    ensure!(
        paths.len() <= 256,
        "Choose at most 256 projects for group moves"
    );
    let mut rows = Vec::new();
    for path in paths {
        ensure!(
            ruca_remote::wsl::blocked_distro_for_path(path).is_none(),
            "Start the selected WSL distribution before sharing its project"
        );
        let share = Share::primary(store, path)?;
        if rows
            .iter()
            .any(|g: &ProjectGrant| g.share.path == share.path)
        {
            continue;
        }
        let project = store.get(&share.path)?;
        let generation = store.grant_repo_settings(&project)?;
        rows.push(ProjectGrant {
            share,
            project,
            generation,
        });
    }
    Ok(rows)
}

pub(crate) fn annotate(row: &mut Value, location: &Placement) {
    row["projectGroupId"] = json!(location.project_group_id);
    if let Some(order) = location.project_group_order {
        row["projectGroupOrder"] = order.into();
    }
}

impl Groups {
    pub fn can_move(&self) -> bool {
        !self.projects.is_empty()
    }

    pub fn placements(&self, store: &Store) -> Result<BTreeMap<String, Placement>, Fault> {
        if !self.can_move() {
            return Ok(BTreeMap::new());
        }
        store
            .shared_group_placements(
                self.projects
                    .iter()
                    .filter(|g| files::check_root(&g.share).is_ok())
                    .map(|g| (&g.project, g.generation.as_str())),
                |g, id| self.visible(g, id, false),
            )
            .map_err(fault)
    }

    pub(super) fn move_project(&self, store: &Store, value: Value) -> Result<Value, Fault> {
        let p: Move = serde_json::from_value(value).map_err(|_| INVALID)?;
        if !self.can_move() || p.connection_id.is_some() {
            return Err(DENIED);
        }
        let mut found = self
            .projects
            .iter()
            .filter(|g| repo_matches(&g.project, &p.repo));
        let grant = found.next().ok_or(DENIED)?;
        if found.next().is_some() {
            return Err((
                "selector_ambiguous",
                "Use the ID or path of a selected project",
            ));
        }
        files::check_root(&grant.share)?;
        let placement = store
            .move_shared_group_project(
                &grant.project,
                &grant.generation,
                p.group_id.as_deref(),
                p.order,
                |catalog, id| self.visible(catalog, id, true),
            )
            .map_err(fault)?;
        let mut row = repository(&grant.project);
        annotate(&mut row, &placement);
        Ok(json!({"repo":row}))
    }
}
