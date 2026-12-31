//! Physical checkout archives retain the user's sidebar, references and Git branch.
//! The durable record exists before removing content or creating a replacement checkout.
use super::{Checkout, Project, Workspace, records::FileId};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use uuid::Uuid;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod local;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use local::grant::{Action, Approval};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
enum Phase {
    Archiving,
    Archived,
    Restoring,
    Restored,
}
#[derive(Clone, Serialize, Deserialize)]
struct Staging {
    path: PathBuf,
    root: FileId,
    #[serde(default)]
    checkout: Option<Checkout>,
    #[serde(default)]
    admin_name: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Record {
    operation: Uuid,
    primary: Checkout,
    original: Checkout,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archived_instance: Option<String>,
    original_admin: String,
    retiring: PathBuf,
    branch: String,
    head: String,
    archived_at: u64,
    was_hidden: bool,
    phase: Phase,
    #[serde(default)]
    stage: Option<Staging>,
}
pub(crate) type Records = BTreeMap<PathBuf, BTreeMap<PathBuf, Record>>;

impl Record {
    fn row(&self, path: &Path) -> Workspace {
        Workspace {
            path: path.into(),
            branch: Some(self.branch.clone()),
            head: Some(self.head.clone()),
            is_main: false,
        }
    }
    pub(crate) fn adjust_rows(records: &Records, project: &Project, rows: &mut Vec<Workspace>) {
        let Some(entries) = records.get(&project.path) else {
            return;
        };
        for (path, r) in entries {
            if r.phase == Phase::Restored {
                continue;
            }
            // Git lists the private restore staging path after worktree add, even if this host then dies.
            rows.retain(|w| {
                r.stage.as_ref().is_none_or(|s| s.path != w.path)
                    && w.path != r.retiring
                    && &w.path != path
            });
            rows.push(r.row(path));
        }
    }
}

/// A physically archived row is a reservation, not a checkout. Hidden
/// workspaces with a directory are still ordinary Git checkouts.
pub(crate) enum Settled<'a> {
    Archived(Uuid, &'a Checkout),
    Restored(&'a Checkout),
}

impl Record {
    pub(crate) fn archived(&self) -> std::io::Result<bool> {
        match self.phase {
            Phase::Archived => Ok(true),
            Phase::Restored => Ok(false),
            Phase::Archiving | Phase::Restoring => Err(crate::invalid(
                "Finish archiving or restoring the workspace before reconnecting its project.",
            )),
        }
    }

    pub(crate) fn settled(&self, primary: &Checkout) -> std::io::Result<Settled<'_>> {
        if primary != &self.primary {
            return Err(crate::invalid(
                "The archived checkout belongs to a different repository.",
            ));
        }
        if self.archived()? {
            return Ok(Settled::Archived(self.operation, &self.original));
        }
        let live = self
            .stage
            .as_ref()
            .and_then(|s| s.checkout.as_ref())
            .ok_or_else(|| crate::invalid("The restored workspace has no recorded checkout."))?;
        Ok(Settled::Restored(live))
    }
}
