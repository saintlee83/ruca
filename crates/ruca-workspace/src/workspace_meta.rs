mod pull_link;
mod target;
use crate::{Project, Store, Workspace, invalid, project_index, workspaces};
pub use pull_link::PullLink;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::PathBuf};
pub use target::Target;

pub(crate) const NOTES_CHANGED: &str = "Notes changed since you opened them. Copy your draft and reopen the editor to see the latest notes.";

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Metadata {
    #[serde(skip)]
    pub instance_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<PathBuf>,
    pub name: Option<String>,
    pub comment: String,
    pub status: Option<String>,
    pub pinned: bool,
    pub unread: bool,
    pub order: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_sort_order: Option<i64>,
    /// The pull request the user linked or unlinked. Without one the branch decides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull: Option<PullLink>,
    #[serde(default, skip_serializing_if = "crate::folders::Fields::is_empty")]
    pub(crate) folder: crate::folders::Fields,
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

impl Patch {
    pub(crate) fn validate(&self) -> io::Result<()> {
        for s in [self.name.as_deref(), self.status.as_deref()]
            .into_iter()
            .flatten()
        {
            if s.chars().count() > 128 || s.chars().any(char::is_control) {
                return Err(invalid(
                    "Workspace names and status IDs must be single lines of up to 128 characters",
                ));
            }
        }
        if self
            .comment
            .as_ref()
            .is_some_and(|s| s.len() > 65536 || s.contains('\0'))
        {
            return Err(invalid("Comments must be text of at most 64 KiB"));
        }
        Ok(())
    }
    pub(crate) fn apply(self, m: &mut Metadata) {
        if let Some(s) = self.name {
            m.name = (!s.trim().is_empty()).then(|| s.trim().to_owned());
        }
        if let Some(s) = self.comment {
            m.comment = s;
        }
        if let Some(s) = self.status {
            m.status = (!s.trim().is_empty()).then(|| s.trim().to_owned());
        }
        if let Some(v) = self.pinned {
            m.pinned = v;
        }
        if let Some(v) = self.unread {
            m.unread = v;
        }
        if self.order.is_some() {
            m.order = self.order;
            m.runtime_sort_order = None;
            m.folder.sort_order = None;
        }
    }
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
        self.apply_metadata(project, ws, patch, None)
    }

    /// Edit only the notes seen by the caller. Check the previous value under
    /// the same catalog lock as the write so another window's notes survive.
    pub fn save_workspace_notes(
        &self,
        project: &Project,
        ws: &Workspace,
        previous: &str,
        comment: String,
    ) -> io::Result<Metadata> {
        self.apply_metadata(
            project,
            ws,
            Patch {
                comment: Some(comment),
                ..Default::default()
            },
            Some(previous),
        )
    }

    fn apply_metadata(
        &self,
        project: &Project,
        ws: &Workspace,
        patch: Patch,
        previous: Option<&str>,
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
        patch.validate()?;
        // Not under the lock, which others wait for.
        crate::reach::answers(&project.path)?;
        self.change_catalog(|c| {
            let p = &c.projects[project_index(&c.projects, &project.path)?];
            if previous.is_some()
                && (p.path != project.path
                    || p.kind != project.kind
                    || c.archived
                        .get(&p.path)
                        .is_some_and(|paths| paths.contains(&ws.path)))
            {
                return Err(invalid("The workspace is no longer active."));
            }
            if !workspaces(p)?.iter().any(|w| w.path == ws.path) {
                return Err(invalid("Unknown workspace"));
            }
            let m = c
                .metadata
                .entry(p.path.clone())
                .or_default()
                .entry(ws.path.clone())
                .or_default();
            if previous.is_some_and(|original| original != m.comment) {
                return Err(invalid(NOTES_CHANGED));
            }
            patch.apply(m);
            if p.kind == crate::ProjectKind::Folder {
                m.folder.touch()?;
            }
            Ok(m.clone())
        })
    }
    pub fn select_workspace(&self, p: &Project, w: &Workspace) -> io::Result<()> {
        crate::reach::answers(&p.path)?;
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
    /// The project and the folder of the workspace selected last. Whether it is still there is
    /// not looked at.
    pub fn selected_place(&self) -> io::Result<(Project, PathBuf)> {
        let (project, path) = self
            .catalog()?
            .selected
            .ok_or_else(|| invalid("No workspace selected; use ruca worktree activate"))?;
        Ok((self.get(&project)?, path))
    }
    pub fn selected_workspace(&self) -> io::Result<(Project, Workspace)> {
        let (p, path) = self.selected_place()?;
        let w = self
            .workspaces(&p, false)?
            .into_iter()
            .find(|w| w.path == path)
            .ok_or_else(|| invalid("Selected workspace is unavailable"))?;
        Ok((p, w))
    }
}
