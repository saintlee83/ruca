//! The skills of the Claude plugins that are on, which live in the plugins' own folders.
use serde_json::Value;
use std::path::{Path, PathBuf};

const MAX_METADATA: u64 = 4 << 20;

fn json(path: &Path) -> Value {
    let small = path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= MAX_METADATA);
    small
        .then(|| std::fs::read(path).ok())
        .flatten()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

/// Each enabled plugin's name and skills folder, as Claude resolves them for `workspace`.
pub(super) fn folders(home: &Path, workspace: Option<&Path>) -> Vec<(String, PathBuf)> {
    let claude = home.join(".claude");
    // Later settings win: the user's, the project's, then the project's local ones.
    let settings: Vec<Value> = [Some(claude.join("settings.json"))]
        .into_iter()
        .chain(
            ["settings.json", "settings.local.json"]
                .map(|file| workspace.map(|w| w.join(".claude").join(file))),
        )
        .flatten()
        .map(|path| json(&path))
        .collect();
    let on = |id: &str| {
        settings
            .iter()
            .rev()
            .find_map(|s| s["enabledPlugins"][id].as_bool())
            == Some(true)
    };
    let installed = json(&claude.join("plugins/installed_plugins.json"));
    let mut found: Vec<(String, PathBuf)> = vec![];
    for (id, installs) in installed["plugins"].as_object().into_iter().flatten() {
        if !on(id) {
            continue;
        }
        let active = installs
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|install| {
                let path = Path::new(install["installPath"].as_str()?);
                let project = install["projectPath"].as_str().unwrap_or_default();
                let rank = match install["scope"].as_str()? {
                    "user" => 0,
                    scope @ ("project" | "local") => {
                        let inside = Path::new(project).is_absolute()
                            && workspace.is_some_and(|w| w.starts_with(project));
                        if !inside {
                            return None;
                        }
                        1 + u8::from(scope == "local")
                    }
                    _ => return None,
                };
                let at = install["lastUpdated"]
                    .as_str()
                    .or(install["installedAt"].as_str())
                    .and_then(crate::agent_list::iso_ms);
                path.is_absolute()
                    .then(|| ((rank, project.len(), at), path.join("skills")))
            })
            .max_by_key(|(order, _)| *order);
        if let Some((_, folder)) = active
            && !found.iter().any(|(_, known)| *known == folder)
        {
            let name = id.split('@').next().unwrap_or(id);
            found.push((name.to_owned(), folder));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_plugins_that_are_on_for_the_workspace_give_skills() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let (home, workspace) = (root.path().join("home"), root.path().join("work"));
        let at = |name: &str| root.path().join(name);
        std::fs::create_dir_all(home.join(".claude/plugins"))?;
        std::fs::create_dir_all(workspace.join(".claude"))?;
        let install = |scope: &str, path: &str, updated: &str| {
            json!({"scope": scope, "installPath": at(path), "projectPath": workspace,
                   "lastUpdated": updated})
        };
        let old = "2026-01-01T00:00:00Z";
        std::fs::write(
            home.join(".claude/plugins/installed_plugins.json"),
            json!({"plugins": {
                "docs@market": [install("user", "new", "2026-02-01T00:00:00Z"), install("user", "old", old)],
                "local@market": [install("user", "everywhere", old), install("local", "here", old)],
                "off@market": [install("user", "off", old)],
                "unset@market": [install("user", "unset", old)],
            }})
            .to_string(),
        )?;
        std::fs::write(
            home.join(".claude/settings.json"),
            json!({"enabledPlugins": {"docs@market": true, "local@market": true, "off@market": true}})
                .to_string(),
        )?;
        std::fs::write(
            workspace.join(".claude/settings.local.json"),
            json!({"enabledPlugins": {"off@market": false}}).to_string(),
        )?;
        let named = |name: &str, folder: &str| (name.to_owned(), at(folder).join("skills"));
        assert_eq!(
            folders(&home, Some(&workspace)),
            [named("docs", "new"), named("local", "here")]
        );
        assert_eq!(
            folders(&home, None),
            [
                named("docs", "new"),
                named("local", "everywhere"),
                named("off", "off")
            ]
        );
        assert!(folders(&workspace, None).is_empty());
        Ok(())
    }
}
