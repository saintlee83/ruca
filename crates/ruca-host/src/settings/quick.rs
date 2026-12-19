//! Never expose command bodies through unrelated settings reads.
use super::{DENIED, Fault, INVALID, Value, io, json};
use crate::{chat_store::Pinned, options::SessionOptions, worktree_ps::Grant};
use ruca_sessions::chat::quick::Mutation;
use ruca_workspace::Store;
use std::{collections::BTreeSet, path::Path};

pub(crate) struct Grants {
    db: Pinned,
    global: bool,
    global_write: bool,
    projects: Vec<(Grant, bool)>,
}
const UNAVAILABLE: Fault = (
    "quick_commands_unavailable",
    "Could not access saved terminal commands",
);
impl Grants {
    pub fn open(
        store: &Store,
        opts: &SessionOptions,
        credentials: &[Option<&Path>],
    ) -> anyhow::Result<Option<Self>> {
        let global = opts.share_quick_commands || opts.edit_quick_commands;
        let all = opts
            .share_project_commands
            .iter()
            .chain(&opts.edit_project_commands)
            .cloned()
            .collect::<Vec<_>>();
        if !global && all.is_empty() {
            return Ok(None);
        }
        let edits = opts
            .edit_project_commands
            .iter()
            .map(|p| ruca_workspace::canonical_path(p))
            .collect::<io::Result<BTreeSet<_>>>()?;
        let mut projects = Vec::new();
        for grant in Grant::capture(store, &all, credentials, true)? {
            anyhow::ensure!(
                grant.share.path == grant.project.path,
                "Select the primary registered project for quick commands"
            );
            let writable = edits.contains(&grant.project.path);
            projects.push((grant, writable));
        }
        ruca_sessions::Store::at(store.profile_dir())?.chats()?;
        Ok(Some(Self {
            db: Pinned::open(store.profile_dir())?,
            global,
            global_write: opts.edit_quick_commands,
            projects,
        }))
    }
    pub fn writable(&self) -> bool {
        self.global_write || self.projects.iter().any(|(_, w)| *w)
    }
    pub fn query(&self, store: &Store, method: &str, p: Value) -> Result<Value, Fault> {
        let write = method == "settings.updateTerminalQuickCommands";
        let fields = p.as_object().ok_or(INVALID)?;
        if fields
            .keys()
            .any(|k| k != "repo" && !(write && k == "mutation"))
        {
            return Err(INVALID);
        }
        let chats = self.db.lock(UNAVAILABLE)?;
        let (scope, _guard) = if let Some(repo) = fields.get("repo") {
            let name = repo
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 4096)
                .ok_or(INVALID)?;
            let (grant, edit) = self
                .projects
                .iter()
                .find(|(g, _)| g.share.matches(name) || g.project.runtime_id() == name)
                .ok_or(DENIED)?;
            if write && !edit {
                return Err(DENIED);
            }
            let guard = grant.hold_registration(store).map_err(|_| DENIED)?;
            grant.active(store)?;
            let key = store
                .repo_settings_registration(&grant.project)
                .map_err(|_| DENIED)?
                .ok_or(DENIED)?;
            (Some(key.parse().map_err(|_| DENIED)?), Some(guard))
        } else {
            if !self.global || (write && !self.global_write) {
                return Err(DENIED);
            }
            (None, None)
        };
        let mutation: Option<Mutation> = if write {
            Some(serde_json::from_value(p["mutation"].clone()).map_err(|_| INVALID)?)
        } else {
            None
        };
        let commands = chats
            .quick_commands(scope, mutation)
            .map_err(|err| match err.kind() {
                io::ErrorKind::InvalidInput => INVALID,
                io::ErrorKind::AlreadyExists => (
                    "settings_changed",
                    "Read the latest template and revision before editing",
                ),
                _ => UNAVAILABLE,
            })?;
        Ok(json!({"terminalQuickCommands":commands}))
    }
}
