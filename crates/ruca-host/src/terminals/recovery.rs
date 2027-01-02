//! The owner's diagnostic grant applies to one terminal and one registered
//! workspace. It grants no transcript, input, launch or process capabilities.
mod pane;
pub(crate) use pane::Panes;

use super::{DENIED, Fault, INVALID, Store, UNAVAILABLE, Uuid};
use crate::worktree_ps::Grant;
use anyhow::{Result, ensure};
use ruca_sessions::terminal_recovery::Target;
use serde_json::Value;
use std::path::{Path, PathBuf};

struct Selection {
    grant: Grant,
    id: Uuid,
    target: Target,
}

pub(crate) struct Grants(Vec<Selection>);

impl Grants {
    pub(crate) fn enabled(&self) -> bool {
        !self.0.is_empty()
    }

    pub(crate) fn open(
        store: &Store,
        args: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            args.len().is_multiple_of(2) && args.len() <= 64,
            "Choose up to 32 worktree and terminal UUID pairs"
        );
        let mut selected: Vec<Selection> = Vec::new();
        for pair in args.chunks_exact(2) {
            let id = Uuid::parse_str(&pair[1])?;
            ensure!(
                !id.is_nil() && !selected.iter().any(|s| s.id == id),
                "Choose distinct terminal UUIDs"
            );
            let grant = Grant::capture(store, &[PathBuf::from(&pair[0])], credentials, false)?
                .pop()
                .ok_or_else(|| anyhow::anyhow!("Choose a registered workspace"))?;
            let _held = grant.hold_registration(store)?;
            let target = Target::capture(store, &grant.project, &grant.share.path, id)?;
            grant
                .active(store)
                .map_err(|_| anyhow::anyhow!("The terminal workspace changed"))?;
            selected.push(Selection { grant, id, target });
        }
        Ok(Self(selected))
    }

    pub(crate) fn query(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        let fields = params.as_object().filter(|p| p.len() == 2).ok_or(INVALID)?;
        let key = fields
            .get("worktree")
            .and_then(Value::as_str)
            .ok_or(INVALID)?;
        let handle = fields
            .get("terminal")
            .and_then(Value::as_str)
            .ok_or(INVALID)?;
        let id = Uuid::parse_str(handle)
            .ok()
            .filter(|s| !s.is_nil() && s.to_string() == handle)
            .ok_or(INVALID)?;
        let selection = self
            .0
            .iter()
            .find(|s| s.id == id && s.grant.share.matches(key))
            .ok_or(DENIED)?;
        let _held = selection
            .grant
            .hold_registration(store)
            .map_err(|_| DENIED)?;
        selection.grant.active(store)?;
        let result = selection.target.report(store).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => DENIED,
            _ => UNAVAILABLE,
        })?;
        selection.grant.active(store)?;
        Ok(result)
    }
}
