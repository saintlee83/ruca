//! Saved project-group hook choices and their effective setup preview.
use super::{Group, timestamp};
use crate::{ProjectKind, Store, hook_inspection, invalid};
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
#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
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
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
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

/// Which scripts set up a group's folder workspaces: chosen, or else the local one if it has one.
pub fn command_source(settings: Option<&HookSettings>) -> CommandSource {
    let local = settings.is_some_and(|s| !s.scripts.setup.trim().is_empty());
    settings
        .and_then(|s| s.command_source_policy)
        .unwrap_or(if local {
            CommandSource::LocalOnly
        } else {
            CommandSource::SharedOnly
        })
}

/// The setup of a group's folder workspaces and where it comes from: the `shared` script of the
/// group folder's `orca.yaml`, the `local` one, or both.
pub fn setup(shared: &str, source: CommandSource, local: &str) -> Option<(&'static str, String)> {
    let (shared, local) = (shared.trim(), local.trim());
    match source {
        CommandSource::LocalOnly if !local.is_empty() => Some(("local", local.to_owned())),
        CommandSource::RunBoth if !local.is_empty() && !shared.is_empty() => {
            Some(("both", format!("{shared}\n\n{local}")))
        }
        CommandSource::RunBoth if !local.is_empty() => Some(("local", local.to_owned())),
        CommandSource::SharedOnly | CommandSource::RunBoth if !shared.is_empty() => {
            Some(("yaml", shared.to_owned()))
        }
        _ => None,
    }
}

impl Store {
    /// Changes what sets up the folder workspaces of a group, and keeps its other hook settings.
    /// Without `script` only when it runs changes.
    pub fn set_group_setup(
        &self,
        id: &str,
        script: Option<(CommandSource, &str)>,
        run: RunPolicy,
    ) -> io::Result<Group> {
        self.change_catalog(|c| {
            let group = c
                .groups
                .get_mut(id)
                .ok_or_else(|| invalid("Unknown group"))?;
            let settings = group.hook_settings.get_or_insert(HookSettings {
                mode: Mode::Auto,
                setup_run_policy: None,
                setup_agent_startup_policy: None,
                command_source_policy: None,
                scripts: Scripts {
                    setup: String::new(),
                    archive: String::new(),
                },
            });
            if let Some((source, script)) = script {
                settings.command_source_policy = Some(source);
                settings.scripts.setup = script.to_owned();
            }
            settings.setup_run_policy = Some(run);
            settings.validate()?;
            group.updated_at = timestamp().max(group.updated_at);
            Ok(group.clone())
        })
    }
}

pub fn inspect(root: &Dir, settings: Option<&HookSettings>) -> io::Result<Value> {
    let mut view = hook_inspection::at(root, ProjectKind::Folder, true)?;
    let shared = view["hooks"]["scripts"]["setup"].as_str().unwrap_or("");
    let local = settings.map_or("", |s| &s.scripts.setup);
    let setup = setup(shared, command_source(settings), local);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_group_s_setup_changes_alone_and_shows_what_runs() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = crate::canonical_path(temp.path())?.join("group");
        fs::create_dir(&folder)?;
        fs::write(folder.join("orca.yaml"), "scripts:\n  setup: echo shared\n")?;
        let store = Store::new(temp.path().join("profile"));
        let id = store.create_group("Team", None, Some(&folder))?.id;
        let kept: HookSettings = serde_json::from_value(json!({
            "mode": "override",
            "setupAgentStartupPolicy": "wait-for-setup",
            "scripts": {"setup": "", "archive": "echo bye"},
        }))?;
        store.update_groups(vec![super::super::Update {
            group_id: id.clone(),
            name: None,
            is_collapsed: None,
            tab_order: None,
            color: None,
            hook_settings: Some(kept),
            root_project_order: None,
        }])?;
        let root = crate::repo_hooks::group_directory(&folder)?;
        for (source, runs) in [
            (CommandSource::SharedOnly, ("yaml", "echo shared")),
            (CommandSource::LocalOnly, ("local", "echo local")),
            (
                CommandSource::RunBoth,
                ("both", "echo shared\n\necho local"),
            ),
        ] {
            let group = store.set_group_setup(&id, Some((source, "echo local")), RunPolicy::Ask)?;
            let settings = group.hook_settings.unwrap();
            assert_eq!(settings.scripts.archive, "echo bye");
            let startup = &settings.setup_agent_startup_policy;
            assert!(matches!(startup, Some(AgentStartup::WaitForSetup)));
            assert!(matches!(settings.mode, Mode::Override));
            let config = &inspect(&root, Some(&settings))?["setupConfig"];
            assert_eq!(
                (&config["source"], &config["command"]),
                (&json!(runs.0), &json!(runs.1))
            );
        }
        let long = "x".repeat(64 * 1024 + 1);
        for refused in [&long, "a\0b"] {
            let change = store.set_group_setup(
                &id,
                Some((CommandSource::LocalOnly, refused)),
                RunPolicy::Ask,
            );
            assert!(change.is_err());
        }
        assert!(store.set_group_setup("gone", None, RunPolicy::Ask).is_err());
        // When it runs changes alone, whatever the script has become since it was read.
        store.set_group_setup(&id, None, RunPolicy::SkipByDefault)?;
        let group = store.group_catalog()?.remove(&id).unwrap();
        let settings = group.hook_settings.unwrap();
        assert_eq!(settings.scripts.setup, "echo local");
        assert!(settings.command_source_policy == Some(CommandSource::RunBoth));
        assert!(settings.setup_run_policy == Some(RunPolicy::SkipByDefault));
        Ok(())
    }
}
