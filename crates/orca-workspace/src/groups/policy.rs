//! Saved project-group hook choices and their effective setup preview.
use crate::{ProjectKind, hook_inspection, invalid};
use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Auto,
    Override,
}
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunPolicy {
    Ask,
    #[default]
    RunByDefault,
    SkipByDefault,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentStartup {
    StartImmediately,
    WaitForSetup,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CommandSource {
    SharedOnly,
    LocalOnly,
    RunBoth,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scripts {
    pub setup: String,
    pub archive: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HookSettings {
    pub mode: Mode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_run_policy: Option<RunPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_agent_startup_policy: Option<AgentStartup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_source_policy: Option<CommandSource>,
    pub scripts: Scripts,
}
impl HookSettings {
    pub(crate) fn validate(&self) -> io::Result<()> {
        if [&self.scripts.setup, &self.scripts.archive]
            .iter()
            .any(|s| s.len() > 64 * 1024 || s.contains('\0'))
        {
            return Err(invalid(
                "Group hook scripts must be at most 64 KiB without NUL bytes",
            ));
        }
        Ok(())
    }
}

pub fn inspect(root: &Dir, settings: Option<&HookSettings>) -> io::Result<Value> {
    let mut view = hook_inspection::at(root, ProjectKind::Folder, true)?;
    let local = settings.map(|s| s.scripts.setup.trim()).unwrap_or("");
    let shared = view["hooks"]["scripts"]["setup"]
        .as_str()
        .unwrap_or("")
        .trim();
    let policy = settings
        .and_then(|s| s.command_source_policy)
        .unwrap_or(if local.is_empty() {
            CommandSource::SharedOnly
        } else {
            CommandSource::LocalOnly
        });
    let setup = match policy {
        CommandSource::LocalOnly if !local.is_empty() => Some(("local", local.to_owned())),
        CommandSource::RunBoth if !local.is_empty() && !shared.is_empty() => {
            Some(("both", format!("{shared}\n\n{local}")))
        }
        CommandSource::RunBoth if !local.is_empty() => Some(("local", local.to_owned())),
        CommandSource::SharedOnly | CommandSource::RunBoth if !shared.is_empty() => {
            Some(("yaml", shared.to_owned()))
        }
        _ => None,
    };
    view["setupConfig"] = json!(
        setup.map(|(source, command)| json!({"source":source,"command":command,"kind":"setup"}))
    );
    view["setupRunPolicy"] = json!(
        settings
            .and_then(|s| s.setup_run_policy)
            .unwrap_or_default()
    );
    if let Some(settings) = settings {
        view["hookSettings"] = json!(settings);
    }
    Ok(view)
}
