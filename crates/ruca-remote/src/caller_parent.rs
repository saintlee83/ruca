//! Inputs and outcomes of the caller runtime's read-only worktree parent lookup.
use serde::{Deserialize, Deserializer, Serialize, de::Error};

#[derive(Clone, Debug, Default, clap::Args, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CallerContext {
    /// Exact workspace key, worktree ID or checkout path on the caller runtime.
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_parent_workspace: Option<String>,
    /// Running interactive ruca-session UUID on that runtime.
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caller_terminal_handle: Option<String>,
    /// Exact worktree selector already resolved from the caller's current directory.
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd_parent_worktree: Option<String>,
    #[arg(long)]
    #[serde(
        default,
        deserialize_with = "literal_true",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub cwd_parent_ambiguous: bool,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

fn literal_true<'de, D: Deserializer<'de>>(de: D) -> Result<bool, D::Error> {
    bool::deserialize(de)?
        .then_some(true)
        .ok_or_else(|| D::Error::custom("expected true"))
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MissingParent {
    NoContext,
    Conflict,
    AmbiguousDirectory,
    Orchestration,
}
#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl MissingParent {
    pub fn reason(self) -> &'static str {
        match self {
            Self::NoContext => "Ruca could not find the caller's workspace.",
            Self::Conflict => "This terminal's contexts name different workspaces.",
            Self::AmbiguousDirectory => "More than one workspace matched the caller's directory.",
            Self::Orchestration => "This runtime cannot verify an orchestration task parent.",
        }
    }
}
#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl CallerContext {
    pub fn valid(&self) -> bool {
        [
            &self.env_parent_workspace,
            &self.caller_terminal_handle,
            &self.cwd_parent_worktree,
        ]
        .into_iter()
        .flatten()
        .all(|s| !s.is_empty() && s.len() <= 8192 && !s.chars().any(char::is_control))
            && self
                .comment
                .as_ref()
                .is_none_or(|s| s.len() <= 64 * 1024 && !s.contains('\0'))
    }

    pub fn candidate(
        &self,
        selected: &[(String, std::path::PathBuf)],
        terminal_path: Option<&std::path::PathBuf>,
    ) -> std::io::Result<
        Result<(std::path::PathBuf, ruca_workspace::lineage::ParentSource), MissingParent>,
    > {
        use ruca_workspace::lineage::ParentSource;
        if !self.valid() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Invalid caller context",
            ));
        }
        if self.comment.as_deref().is_some_and(|s| {
            s.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter_map(|word| word.strip_prefix("task_"))
                .any(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        }) {
            return Ok(Err(MissingParent::Orchestration));
        }
        let lookup = |selector: Option<&str>| {
            let selector = selector?;
            let raw = selector.strip_prefix("id:").unwrap_or(selector);
            let mut matches = selected.iter().filter(|(key, path)| {
                raw == key
                    || raw.strip_prefix("worktree:") == Some(key)
                    || path.to_str() == Some(raw.strip_prefix("path:").unwrap_or(raw))
            });
            let row = matches.next()?;
            matches.next().is_none().then_some(&row.1)
        };
        let env = lookup(self.env_parent_workspace.as_deref());
        if env.zip(terminal_path).is_some_and(|(a, b)| a != b) {
            return Ok(Err(MissingParent::Conflict));
        }
        let (path, source) = if let Some(path) = env {
            (path, ParentSource::EnvWorkspace)
        } else if let Some(path) = terminal_path {
            (path, ParentSource::TerminalContext)
        } else if let Some(path) = lookup(self.cwd_parent_worktree.as_deref()) {
            if self.cwd_parent_ambiguous {
                return Ok(Err(MissingParent::AmbiguousDirectory));
            }
            (path, ParentSource::CwdContext)
        } else {
            return Ok(Err(MissingParent::NoContext));
        };
        Ok(Ok((path.clone(), source)))
    }
    /// Choose only from the caller's authority. Supplied selectors are compared as data.
    pub fn resolve(
        &self,
        store: &ruca_workspace::Store,
        selected: &[(String, std::path::PathBuf)],
        terminal: Option<(std::path::PathBuf, ruca_workspace::lineage::CallerParent)>,
    ) -> std::io::Result<serde_json::Value> {
        use serde_json::json;
        let (path, source) = match self.candidate(selected, terminal.as_ref().map(|(p, _)| p))? {
            Ok(parent) => parent,
            Err(missing) => return Ok(json!({"reason":missing.reason()})),
        };
        let Some(parent) = store.published_caller_parent(&path)? else {
            return Ok(json!({"reason":"Ruca could not confirm this workspace's identity."}));
        };
        if !selected
            .iter()
            .any(|(id, p)| p == &path && parent.workspace_key.strip_prefix("worktree:") == Some(id))
            || terminal.as_ref().is_some_and(|(_, bound)| *bound != parent)
        {
            return Ok(json!({"reason":"Ruca could not confirm this workspace's identity."}));
        }
        Ok(json!({"parent":parent,"source":source}))
    }
}
