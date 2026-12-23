//! Read Ruca's built-in launch options for a native workspace. There is no
//! provider invocation, PATH refresh, chat creation or account discovery here.
#[cfg(test)]
mod tests;
use super::{Checks, DENIED, Fault, INVALID, Shares, UNAVAILABLE, locate};
use crate::agent_path::Inventory;
use ruca_remote::preflight::{Agent, AgentModels};
use ruca_sessions::chat::{CLAUDE_MODELS, GEMINI_MODELS, codex};
use ruca_workspace::{Project, Store};
use serde_json::{Value, json};
use std::{collections::BTreeMap, env, ffi::OsStr, path::Path};

#[derive(Default)]
pub(super) struct Grants(BTreeMap<String, Pin>);

struct Pin {
    project: Project,
    registration: String,
}

// Do not stat a UNC or WSL PATH component even when another component has
// a matching executable. A Windows runtime must use a native drive path.
fn native(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    {
        !path.as_os_str().as_encoded_bytes().starts_with(b"//")
    }
}

fn installed(agent: Agent, path: &OsStr) -> bool {
    let Ok(search) = env::join_paths(env::split_paths(path).filter(|p| native(p))) else {
        return false;
    };
    // The five native launch IDs are also the exact executable names.
    // Restrict discovery to this one binary so other agent configuration
    // directories and shell startup scripts are never consulted.
    let program = format!("{}{}", agent.id(), env::consts::EXE_SUFFIX);
    locate(&program, &search).is_some()
}

fn catalog(agent: Agent) -> Value {
    // The runtime cannot attest to a live account catalog, its default or
    // entitlement. Expose Ruca's fallback separately from the live origin.
    let (provider, choices) = match agent {
        Agent::Codex => ("codex", codex::MODELS),
        Agent::Claude => ("claude", CLAUDE_MODELS),
        Agent::Gemini => ("gemini", GEMINI_MODELS),
        Agent::OpenCode | Agent::OpenCode2 => ("opencode", &[][..]),
    };
    let models = choices
        .iter()
        .map(|&(id, label)| {
            let levels = if agent == Agent::Codex {
                codex::efforts(Some(id))
            } else {
                &[]
            };
            let efforts = levels
                .iter()
                .map(|(key, name)| json!({"value":key,"label":name,"id":key,"name":name}))
                .collect::<Vec<_>>();
            json!({"id":id,"label":label,"name":label,"isDefault":false,"efforts":efforts})
        })
        .collect::<Vec<_>>();
    json!({"agent":agent,"provider":provider,"origin":"unknown","source":"built-in","models":models})
}

impl Checks {
    pub(crate) fn with_models(
        mut self,
        store: &Store,
        diagnostics: &Shares,
        enabled: bool,
    ) -> anyhow::Result<Self> {
        if enabled {
            for share in &diagnostics.0 {
                if !native(&share.path) || !native(&share.project) || !native(&share.supplied_path)
                {
                    continue;
                }
                let project = store.get(&share.project)?;
                let registration = match store.repo_settings_registration(&project)? {
                    Some(existing) => existing,
                    None => store.grant_repo_settings(&project)?,
                };
                self.models.0.insert(
                    share.id.clone(),
                    Pin {
                        project,
                        registration,
                    },
                );
            }
        }
        Ok(self)
    }

    pub(crate) fn has_models(&self) -> bool {
        !self.models.0.is_empty()
    }

    pub(crate) fn agent_models(
        &self,
        store: &Store,
        diagnostics: &Shares,
        inventory: &Inventory,
        params: Value,
    ) -> Result<Value, Fault> {
        if !self.has_models() {
            return Err(DENIED);
        }
        if !params.is_object() {
            return Err(INVALID);
        }
        let request: AgentModels = serde_json::from_value(params).map_err(|_| INVALID)?;
        let key = &request.worktree_id;
        if key.trim().is_empty()
            || key.len() > 4096
            || key == "global-floating-terminal"
            || request.worktree_host_id.is_empty()
            || request.worktree_host_id.len() > 4096
        {
            return Err(INVALID);
        }
        let scope = json!({"worktreeId":key,"worktreeHostId":request.worktree_host_id});
        let selected = diagnostics.agent_scope(store, &scope)?.ok_or(DENIED)?;
        let pin = self.models.0.get(&selected.id).ok_or(DENIED)?;
        let _guard = store
            .hold_repo_settings_grant(&pin.project, &pin.registration)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        let verify = || -> Result<(), Fault> {
            let current = diagnostics.agent_scope(store, &scope)?.ok_or(DENIED)?;
            if !std::ptr::eq(selected, current)
                || ruca_workspace::canonical_path(&selected.supplied_path).map_err(|_| DENIED)?
                    != selected.path
            {
                return Err(DENIED);
            }
            Ok(())
        };
        verify()?;
        let agent = request.agent;
        let prefs = store.agent_preferences().map_err(|_| UNAVAILABLE)?;
        if prefs.disabled_tui_agents.contains(agent.id()) {
            return Err((
                "agent_unconfigured",
                "The selected agent is disabled on this host",
            ));
        }
        if !installed(agent, &inventory.current_path()) {
            return Err((
                "agent_unconfigured",
                "The selected agent is not installed on this host",
            ));
        }
        let response = catalog(agent);
        verify()?;
        Ok(response)
    }
}
