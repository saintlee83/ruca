//! The skills of the Claude plugins that are on, which live in the plugins' own folders.
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

pub(super) const MAX_METADATA: u64 = 4 << 20;

/// The text of a file, unless it is too large for settings.
fn text(path: &Path) -> Option<String> {
    // Reading a pipe would wait for its writer.
    path.metadata().ok().filter(|about| about.is_file())?;
    let mut text = String::new();
    let file = std::fs::File::open(path).ok()?;
    let read = file.take(MAX_METADATA + 1).read_to_string(&mut text).ok()?;
    (read as u64 <= MAX_METADATA).then_some(text)
}

pub(super) fn json(path: &Path) -> Value {
    text(path)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The same for a file that its agent lets have comments and a comma too many.
pub(super) fn commented(path: &Path) -> Value {
    text(path)
        .and_then(|text| serde_json::from_str(&ruca_workspace::jsonc(&text)?).ok())
        .unwrap_or_default()
}

/// Whether `path`, with every link in it followed, is inside `root`.
pub(super) fn within(root: &Path, path: &Path) -> bool {
    let (Ok(root), Ok(path)) = (root.canonicalize(), path.canonicalize()) else {
        return false;
    };
    path.starts_with(root)
}

/// Where the plugin at `root` keeps skills: its `skills` folder and the ones its manifest adds,
/// which must be inside it, or the plugin itself when it is a single skill.
pub(super) fn skill_folders(root: &Path) -> Vec<PathBuf> {
    let declared = &json(&root.join(".claude-plugin/plugin.json"))["skills"];
    let usual = root.join("skills");
    if declared.is_null() && !usual.exists() && root.join("SKILL.md").is_file() {
        return vec![root.to_owned()];
    }
    let added = inside(root, declared);
    std::iter::once(usual).chain(added).collect()
}

/// Where the plugin at `root` keeps commands: the files and folders its manifest names, else its
/// `commands` folder.
// shortcut: commands that a manifest or a marketplace describes itself are not known here, read
// them when a plugin that is in use has some.
pub(super) fn commands(root: &Path) -> Vec<PathBuf> {
    match &json(&root.join(".claude-plugin/plugin.json"))["commands"] {
        Value::Null => vec![root.join("commands")],
        declared => inside(root, declared),
    }
}

/// The places inside `root` that a manifest names, one or a list of them.
fn inside(root: &Path, declared: &Value) -> Vec<PathBuf> {
    let paths = match declared {
        Value::Array(paths) => &paths[..],
        path => std::slice::from_ref(path),
    };
    let places = paths.iter().filter_map(|path| {
        let place = match path.as_str()? {
            "." | "./" => root.to_owned(),
            path => root.join(path.strip_prefix("./")?),
        };
        within(root, &place).then_some(place)
    });
    places.collect()
}

/// Each enabled plugin's name and skills folders, as Claude resolves them for `workspace`, for the
/// user's Claude folder `claude`.
pub(super) fn folders(claude: &Path, workspace: Option<&Path>) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = vec![];
    for (name, root) in plugins(claude, workspace) {
        for folder in skill_folders(&root) {
            if !found.iter().any(|(_, known)| *known == folder) {
                found.push((name.clone(), folder));
            }
        }
    }
    found
}

/// Claude's settings, of which later ones win: the user's in the folder `claude`, the project's,
/// then the project's local ones.
pub(super) fn settings(claude: &Path, workspace: Option<&Path>) -> Vec<Value> {
    let project = ["settings.json", "settings.local.json"]
        .map(|file| workspace.map(|w| w.join(".claude").join(file)));
    std::iter::once(Some(claude.join("settings.json")))
        .chain(project)
        .flatten()
        .map(|path| json(&path))
        .collect()
}

/// Each enabled plugin's name and own folder, for the user's Claude folder `claude`.
pub(super) fn plugins(claude: &Path, workspace: Option<&Path>) -> Vec<(String, PathBuf)> {
    let settings = settings(claude, workspace);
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
                    .then_some(((rank, project.len(), at), path))
            })
            .max_by_key(|(order, _)| *order);
        if let Some((_, root)) = active {
            let name = id.split('@').next().unwrap_or(id);
            found.push((name.to_owned(), root.to_owned()));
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
            folders(&home.join(".claude"), Some(&workspace)),
            [named("docs", "new"), named("local", "here")]
        );
        assert_eq!(
            folders(&home.join(".claude"), None),
            [
                named("docs", "new"),
                named("local", "everywhere"),
                named("off", "off")
            ]
        );
        assert!(folders(&workspace.join(".claude"), None).is_empty());
        Ok(())
    }

    #[test]
    fn a_manifest_adds_skill_folders_inside_its_plugin() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let plugin = root.path().join("plugin");
        let skill = |path: &str| {
            let folder = root.path().join(path);
            std::fs::create_dir_all(&folder)?;
            std::fs::write(folder.join("SKILL.md"), "# Skill\n")
        };
        for path in [
            "plugin/skills/usual",
            "plugin/extra/more",
            "plugin/one",
            "outside/no",
        ] {
            skill(path)?;
        }
        std::fs::create_dir(plugin.join(".claude-plugin"))?;
        let manifest = plugin.join(".claude-plugin/plugin.json");
        let declared = [
            "./extra/",
            "./one",
            "./skills/usual",
            "../outside",
            "./../outside",
            "extra",
        ];
        std::fs::write(&manifest, json!({ "skills": declared }).to_string())?;
        let home = root.path().join("home");
        std::fs::create_dir_all(home.join(".claude/plugins"))?;
        std::fs::write(
            home.join(".claude/plugins/installed_plugins.json"),
            json!({"plugins": {"docs@market": [{"scope": "user", "installPath": plugin}],
                "single@market": [{"scope": "user", "installPath": root.path().join("single")}]}})
            .to_string(),
        )?;
        std::fs::write(
            home.join(".claude/settings.json"),
            json!({"enabledPlugins": {"docs@market": true, "single@market": true}}).to_string(),
        )?;
        let listed = || -> Vec<String> {
            let found = super::super::listing(&super::super::Own::at(&home), None);
            found.skills.into_iter().map(|skill| skill.name).collect()
        };
        assert_eq!(listed(), ["more", "one", "usual"]);
        // One path need not be in a list.
        std::fs::write(&manifest, json!({"skills": "./extra"}).to_string())?;
        // A plugin that is a skill itself.
        skill("single")?;
        assert_eq!(listed(), ["more", "single", "usual"]);
        Ok(())
    }
}
