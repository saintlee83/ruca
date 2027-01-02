//! Inspect only selected native chat launchers. No version subprocess,
//! release lookup, shell, login data or executable path is sent to a peer.
use super::{DENIED, Fault, Handle, Installation, Service, Value, json};
use std::{env, ffi::OsStr, io, path::PathBuf};

fn native(agent: &str) -> bool {
    matches!(
        agent,
        "codex" | "claude" | "copilot" | "opencode" | "opencode2"
    )
}

fn launcher(name: &str, search: &OsStr) -> Option<PathBuf> {
    let file = format!("{name}{}", env::consts::EXE_SUFFIX);
    ruca_workspace::diagnostics::locate(&file, search)
}

impl Installation {
    fn availability(&self, search: &OsStr) -> Result<Value, Fault> {
        let agent = self.agent;
        let unknown = || json!({"agent":agent,"state":"unknown","chatProgram":"unknown"});
        // A separately authorised updater can temporarily hold the installation.
        let Ok(state) = self.state.try_lock() else {
            return Ok(unknown());
        };
        let expected = state.as_ref().ok_or(DENIED)?;
        if Handle::from_path(self.path.parent().ok_or(DENIED)?).map_err(|_| DENIED)? != self.parent
        {
            return Err(DENIED);
        }
        // Absence is a useful state. A different occupant, a redirected
        // symlink or a changed approval is never adopted from the search path.
        if self
            .supplied
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return Ok(json!({"agent":agent,"state":"unknown","chatProgram":"missing"}));
        }
        if &self.current().map_err(|_| DENIED)? != expected {
            return Err(DENIED);
        }
        let Some(found) = launcher(agent, search) else {
            return Ok(json!({"agent":agent,"state":"unknown","chatProgram":"missing"}));
        };
        // Match Provider::installed's precedence when both OpenCode programs exist.
        if (agent == "opencode" && launcher("opencode2", search).is_some())
            || ruca_workspace::canonical_path(&found).ok().as_ref() != Some(&self.path)
        {
            return Ok(unknown());
        }
        if !self.verified(&state) {
            return Err(DENIED);
        }
        Ok(json!({"agent":agent,"state":"available","chatProgram":"available"}))
    }
}

impl Service {
    pub(crate) fn shares_availability(&self) -> bool {
        self.installs.keys().any(|agent| native(agent))
    }

    pub(crate) fn availability(&self) -> Result<Value, Fault> {
        // Native launchers use only absolute PATH entries. Resolve the
        // selected names, without enumerating unrelated installed agents.
        let path = ruca_terminal::agents::search_path().unwrap_or_default();
        let search = ruca_workspace::diagnostics::absolute(&path).map_err(|_| DENIED)?;
        let agents = self
            .installs
            .values()
            .filter(|i| native(i.agent))
            .map(|i| i.availability(&search))
            .collect::<Result<Vec<_>, _>>()?;
        if agents.is_empty() {
            return Err(DENIED);
        }
        Ok(json!({"type":"availability","agents":agents}))
    }
}
