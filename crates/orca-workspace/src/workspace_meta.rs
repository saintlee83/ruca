use crate::{Project, Store, Workspace, invalid, project_index, workspaces};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::PathBuf};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Metadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<PathBuf>,
    pub name: Option<String>,
    pub comment: String,
    pub status: Option<String>,
    pub pinned: bool,
    pub unread: bool,
    pub order: Option<i64>,
}
#[derive(Default, PartialEq)]
pub struct Patch {
    pub name: Option<String>,
    pub comment: Option<String>,
    pub status: Option<String>,
    pub pinned: Option<bool>,
    pub unread: Option<bool>,
    pub order: Option<i64>,
}

impl Store {
    pub fn project_metadata(&self, project: &Project) -> io::Result<BTreeMap<PathBuf, Metadata>> {
        Ok(self
            .catalog()?
            .metadata
            .remove(&project.path)
            .unwrap_or_default())
    }
    pub fn workspace_metadata(
        &self,
        project: &Project,
        ws: &Workspace,
        patch: Patch,
    ) -> io::Result<Metadata> {
        if patch == Patch::default() {
            return Ok(self
                .catalog()?
                .metadata
                .get(&project.path)
                .and_then(|e| e.get(&ws.path))
                .cloned()
                .unwrap_or_default());
        }
        for s in [patch.name.as_deref(), patch.status.as_deref()]
            .into_iter()
            .flatten()
        {
            if s.chars().count() > 128 || s.chars().any(char::is_control) {
                return Err(invalid(
                    "Workspace names and status IDs must be single lines of up to 128 characters",
                ));
            }
        }
        if patch
            .comment
            .as_ref()
            .is_some_and(|s| s.len() > 65536 || s.contains('\0'))
        {
            return Err(invalid("Comments must be text of at most 64 KiB"));
        }
        self.change_catalog(|c| {
            let p = &c.projects[project_index(&c.projects, &project.path)?];
            if !workspaces(p)?.iter().any(|w| w.path == ws.path) {
                return Err(invalid("Unknown workspace"));
            }
            let m = c
                .metadata
                .entry(p.path.clone())
                .or_default()
                .entry(ws.path.clone())
                .or_default();
            if let Some(s) = patch.name {
                m.name = (!s.trim().is_empty()).then(|| s.trim().to_owned());
            }
            if let Some(s) = patch.comment {
                m.comment = s;
            }
            if let Some(s) = patch.status {
                m.status = (!s.trim().is_empty()).then(|| s.trim().to_owned());
            }
            if let Some(v) = patch.pinned {
                m.pinned = v;
            }
            if let Some(v) = patch.unread {
                m.unread = v;
            }
            if patch.order.is_some() {
                m.order = patch.order;
            }
            Ok(m.clone())
        })
    }
    pub fn select_workspace(&self, p: &Project, w: &Workspace) -> io::Result<()> {
        self.change_catalog(|c| {
            let p = &c.projects[project_index(&c.projects, &p.path)?];
            if c.archived
                .get(&p.path)
                .is_some_and(|rows| rows.contains(&w.path))
                || !workspaces(p)?.iter().any(|row| row.path == w.path)
            {
                return Err(invalid("Choose an active, registered workspace"));
            }
            c.selected = Some((p.path.clone(), w.path.clone()));
            Ok(())
        })
    }
    pub fn selected_workspace(&self) -> io::Result<(Project, Workspace)> {
        let (project, path) = self
            .catalog()?
            .selected
            .ok_or_else(|| invalid("No workspace selected; use ruca worktree activate"))?;
        let p = self.get(&project)?;
        let w = self
            .workspaces(&p, false)?
            .into_iter()
            .find(|w| w.path == path)
            .ok_or_else(|| invalid("Selected workspace is unavailable"))?;
        Ok((p, w))
    }
}
