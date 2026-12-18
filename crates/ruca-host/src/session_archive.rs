//! Independent grants for a native launch recipe and one imported copy.
//! No caller can substitute a path, a provider home or a newer thread.
use crate::{
    chat_store::Pinned,
    shares::{DENIED, Fault, INVALID},
    worktree_ps::Grant,
};
use anyhow::{Result, ensure};
use ruca_sessions::chat::vault::lifecycle::{Removal, Resume};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{collections::BTreeMap, io, path::Path};
use uuid::Uuid;

const CHANGED: Fault = ("session_changed", "Review the stored session again");
const UNAVAILABLE: Fault = (
    "session_unavailable",
    "Cannot inspect the local history database",
);
pub(crate) struct Access {
    db: Pinned,
    resumes: BTreeMap<Uuid, Resume>,
    copies: BTreeMap<Uuid, Removal>,
    scopes: Vec<Grant>,
}
fn chat_id(file: &str) -> Result<Uuid, Fault> {
    file.strip_prefix("ruca-session://chat/")
        .and_then(|s| Uuid::parse_str(s).ok().filter(|id| id.to_string() == s))
        .ok_or(DENIED)
}

impl Access {
    pub(crate) fn open(
        store: &Store,
        ids: &[Uuid],
        removals: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Option<Self>> {
        if ids.is_empty() && removals.is_empty() {
            return Ok(None);
        }
        ensure!(
            ids.len() + removals.len() / 2 <= 64,
            "Choose up to 64 history operations"
        );
        let mut db = Pinned::open(store.profile_dir())?;
        let chats = db.initial();
        let mut resumes = BTreeMap::new();
        let mut copies = BTreeMap::new();
        for id in ids {
            let recipe = chats.prepare_session_resume(*id)?;
            ensure!(
                resumes.insert(*id, recipe).is_none(),
                "Choose each resume conversation once"
            );
        }
        let roots = resumes
            .values()
            .map(|row| row.cwd.clone())
            .collect::<Vec<_>>();
        let scopes = Grant::capture(store, &roots, credentials, true)?;
        for pair in removals.chunks_exact(2) {
            let id = pair[0].parse()?;
            let review = chats.review_import_removal(id)?;
            ensure!(
                review.version == pair[1] && copies.insert(id, review).is_none(),
                "Select one current version of each read-only import"
            );
        }
        Ok(Some(Self {
            db,
            resumes,
            copies,
            scopes,
        }))
    }
    pub(crate) fn capabilities(&self, caps: &mut Vec<Value>) {
        if !self.resumes.is_empty() {
            caps.push(json!(ruca_transport::catalog::SESSION_RESUME));
        }
        if !self.copies.is_empty() {
            caps.push(json!(ruca_transport::catalog::REMOVE_IMPORT));
        }
    }

    pub(crate) fn call(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        let q = params.as_object().ok_or(INVALID)?;
        let text = |key: &str| {
            q.get(key)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .ok_or(INVALID)
        };
        let agent = text("agent")?;
        let id = chat_id(text("filePath")?)?;
        let native = q.get("sessionId").map(|_| text("sessionId")).transpose()?;
        let db = self.db.lock(UNAVAILABLE)?;
        if method == "aiVault.prepareSessionResume" {
            let row = self.resumes.get(&id).ok_or(DENIED)?;
            if q.keys().any(|s| {
                !matches!(
                    s.as_str(),
                    "agent" | "filePath" | "sessionId" | "codexHome" | "fork" | "executionHostId"
                )
            }) || q.get("codexHome") != Some(&Value::Null)
                || q.get("fork").is_some_and(|v| v != false)
                || q.get("executionHostId").is_some_and(|v| v != "local")
            {
                return Err(INVALID);
            }
            if serde_json::to_value(row.agent).map_err(|_| UNAVAILABLE)? != agent
                || native.is_some_and(|s| s != row.session_id.to_string())
            {
                return Err(DENIED);
            }
            let scope = self
                .scopes
                .iter()
                .find(|g| g.share.session_cwd == row.cwd)
                .ok_or(DENIED)?;
            let _guard = scope.hold_registration(store).map_err(|_| DENIED)?;
            scope.active(store)?;
            if db.prepare_session_resume(id).map_err(|_| CHANGED)? != *row {
                return Err(CHANGED);
            }
            return serde_json::to_value(row).map_err(|_| UNAVAILABLE);
        }
        if method != "aiVault.deleteSession" {
            return Err(INVALID);
        }
        let approved = self.copies.get(&id).ok_or(DENIED)?;
        if q.keys()
            .any(|s| !matches!(s.as_str(), "agent" | "filePath" | "sessionId" | "version"))
        {
            return Err(INVALID);
        }
        if serde_json::to_value(approved.agent).map_err(|_| UNAVAILABLE)? != agent
            || native.is_some_and(|s| s != approved.session_id)
            || text("version")? != approved.version
        {
            return Err(DENIED);
        }
        let removed = db
            .remove_import(id, &approved.version)
            .map_err(|e| match e.kind() {
                io::ErrorKind::InvalidInput | io::ErrorKind::NotFound => CHANGED,
                _ => UNAVAILABLE,
            })?;
        Ok(json!({"chat":id,"deleted":true,"originalDeleted":false,"replayed":!removed}))
    }
}
