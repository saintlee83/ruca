//! The skills of the Codex plugins that are on, read as Codex 0.180 reads them. The entry
//! `[plugins."name@market"]` of its config stands for `plugins/cache/market/name/<version>`.
use super::plugin_sources::{MAX_METADATA, json, within};
use ruca_update::Version;
use serde_json::Value;
use std::path::{Path, PathBuf};

// Codex's own limits for one skills folder; here for all of a plugin.
const MAX_ENTRIES: usize = 20_000;
pub(super) const MAX_SKILLS: usize = 2_000;
pub(super) const MAX_DEPTH: usize = 6;

const PORTABLE: &str = "https://agent-plugins.org/schemas/";

/// A config, or nothing when it is missing, too large or broken.
pub(super) fn config(path: &Path) -> Value {
    let small = path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= MAX_METADATA);
    small
        .then(|| std::fs::read_to_string(path).ok())
        .flatten()
        .and_then(|text| toml_edit::de::from_str(&text).ok())
        .unwrap_or_default()
}

/// The main checkout of the linked worktree `folder`.
pub(super) fn main_checkout(folder: &Path) -> Option<PathBuf> {
    let pointer = std::fs::read_to_string(folder.join(".git")).ok()?;
    let own = folder.join(pointer.trim().strip_prefix("gitdir: ")?);
    let common = std::fs::read_to_string(own.join("commondir")).ok()?;
    let common = own.join(common.trim()).canonicalize().ok()?;
    Some(common.parent()?.to_owned())
}

/// Whether the user's config trusts the workspace: Codex ignores a project's config until then.
fn trusted(user: &Value, workspace: &Path) -> bool {
    let level = |folder: PathBuf| {
        let projects = user["projects"].as_object()?;
        let (_, entry) = projects
            .iter()
            .find(|(path, _)| Path::new(path).canonicalize().is_ok_and(|p| p == folder))?;
        entry["trust_level"].as_str()
    };
    let own = workspace.canonicalize().ok().and_then(level);
    own.or_else(|| main_checkout(workspace).and_then(level)) == Some("trusted")
}

/// The cache folder of `name@market`, when both are names Codex accepts and so stay in the cache.
fn cached(codex: &Path, name: &str, market: &str) -> Option<PathBuf> {
    let plain = |text: &str, more: &[char]| {
        let allowed = |c: char| c.is_ascii_alphanumeric() || more.contains(&c);
        !text.is_empty() && text.chars().all(allowed)
    };
    let valid = plain(market, &['-', '_'])
        && plain(name, &['-', '_', '.'])
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains("..");
    valid.then(|| codex.join("plugins/cache").join(market).join(name))
}

/// The version Codex uses of those in `plugin`: `local`, else the highest.
fn active(plugin: &Path) -> Option<PathBuf> {
    let versions = std::fs::read_dir(plugin).ok()?.flatten().filter_map(|e| {
        let name = e.file_name().into_string().ok()?;
        let valid = name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c));
        (valid && e.file_type().ok()?.is_dir()).then_some(name)
    });
    let newest = versions.max_by(|a, b| {
        let by_version = || match (Version::parse(a), Version::parse(b)) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            _ => a.cmp(b),
        };
        (a == "local").cmp(&(b == "local")).then_with(by_version)
    })?;
    Some(plugin.join(newest))
}

/// The folders of the skills that the plugin at `root` brings.
fn skill_folders(root: &Path) -> Vec<PathBuf> {
    let read = |path: &Path| match within(root, path) {
        true => json(path),
        false => Value::Null,
    };
    let mut depths = 1..=MAX_DEPTH + 1;
    let mut roots = vec![];
    let portable = read(&root.join("plugin.json"));
    match portable["$schema"].as_str() {
        Some(schema) if schema.starts_with(PORTABLE) => {
            if schema.strip_prefix(PORTABLE) != Some("1.0.0/plugin.schema.json") {
                return vec![];
            }
            depths = 2..=2;
        }
        _ => {
            let manifest = [".codex-plugin", ".claude-plugin", ".cursor-plugin"]
                .map(|folder| root.join(folder).join("plugin.json"))
                .into_iter()
                .find(|path| path.symlink_metadata().is_ok())
                .map(|path| read(&path))
                .unwrap_or_default();
            // Codex does not load a plugin without a manifest it can read.
            if !manifest.is_object() {
                return vec![];
            }
            let paths = match &manifest["skills"] {
                Value::Array(paths) => &paths[..],
                path => std::slice::from_ref(path),
            };
            roots.extend(paths.iter().take(MAX_SKILLS).filter_map(|path| {
                let path = path.as_str()?.strip_prefix("./")?;
                let inside = !path.is_empty() && !path.split(['/', '\\']).any(|part| part == "..");
                inside.then(|| root.join(path))
            }));
        }
    }
    // Unlike Claude, Codex reads the usual folder only when the manifest names no other.
    if roots.is_empty() {
        roots.push(root.join("skills"));
    }
    if depths != (2..=2) {
        roots.push(root.join(".codex-plugin/migrated-command-skills"));
    }
    roots
        .into_iter()
        .filter(|folder| within(root, folder))
        .flat_map(|folder| {
            ignore::WalkBuilder::new(folder)
                .standard_filters(false)
                .hidden(true)
                .max_depth(Some(*depths.end()))
                .build()
        })
        .take(MAX_ENTRIES)
        .flatten()
        // Codex copies no links into its cache, so one there is never followed.
        .filter(|entry| {
            depths.contains(&entry.depth())
                && entry.file_name() == "SKILL.md"
                && entry.file_type().is_some_and(|kind| kind.is_file())
                && entry.metadata().is_ok_and(|m| m.len() <= MAX_METADATA)
        })
        .filter_map(|entry| Some(entry.path().parent()?.to_owned()))
        .take(MAX_SKILLS)
        .collect()
}

/// Each enabled plugin's name and the folders of its skills, for the Codex home folder `codex`
/// and `workspace`.
// shortcut: plugins of a ChatGPT account and Codex's system-wide config are not known here,
// ask Codex's app server (`skills/list`) when they are wanted.
pub(super) fn folders(codex: &Path, workspace: Option<&Path>) -> Vec<(String, PathBuf)> {
    let user = config(&codex.join("config.toml"));
    let project = workspace
        .filter(|workspace| trusted(&user, workspace))
        .map(|workspace| config(&workspace.join(".codex/config.toml")))
        .unwrap_or_default();
    // The project's settings win.
    let set = |of: &dyn Fn(&Value) -> Value| match of(&project) {
        Value::Null => of(&user),
        value => value,
    };
    if set(&|config| config["features"]["plugins"].clone()) == false {
        return vec![];
    }
    let ids: std::collections::BTreeSet<&String> = [&user, &project]
        .into_iter()
        .filter_map(|config| config["plugins"].as_object())
        .flat_map(|plugins| plugins.keys())
        .collect();
    let mut found = vec![];
    for id in ids {
        // An entry that does not say is on.
        let on = set(&|config| config["plugins"][id]["enabled"].clone());
        let Some((name, market)) = id.rsplit_once('@') else {
            continue;
        };
        if !on.is_null() && on != true {
            continue;
        }
        let root = cached(codex, name, market).and_then(|plugin| active(&plugin));
        let folders = root.map_or_else(Vec::new, |root| skill_folders(&root));
        found.extend(folders.into_iter().map(|folder| (name.to_owned(), folder)));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const MANIFEST: &str = ".codex-plugin/plugin.json";

    struct Home(tempfile::TempDir);

    impl Home {
        fn new() -> std::io::Result<Self> {
            Ok(Self(tempfile::tempdir()?))
        }
        fn write(&self, path: &str, text: &str) -> std::io::Result<PathBuf> {
            let path = self.0.path().join(path);
            fs::create_dir_all(path.parent().ok_or(std::io::ErrorKind::InvalidInput)?)?;
            fs::write(&path, text)?;
            Ok(path)
        }
        fn plugin(&self, place: &str, manifest: &str, skills: &[&str]) -> std::io::Result<()> {
            let root = format!("home/.codex/plugins/cache/{place}");
            self.write(&format!("{root}/{MANIFEST}"), manifest)?;
            for skill in skills {
                self.write(&format!("{root}/{skill}/SKILL.md"), "# Skill\n")?;
            }
            Ok(())
        }
        fn listed(&self, workspace: Option<&Path>) -> Vec<String> {
            super::super::listing(
                &super::super::Own::at(&self.0.path().join("home")),
                workspace,
            )
            .skills
            .into_iter()
            .map(|s| {
                let agents = super::super::agent_names(&s.agents);
                format!("{}:{}", s.plugin.unwrap_or(agents), s.name)
            })
            .collect()
        }
    }

    #[test]
    fn the_version_codex_uses_of_each_plugin_that_is_on_is_listed() -> std::io::Result<()> {
        let home = Home::new()?;
        home.plugin("lab/viz/1.9.0", "{}", &["skills/older"])?;
        home.plugin("lab/viz/1.10.0", "{}", &["skills/newer", "skills/a/deep"])?;
        home.plugin("lab/dev/9.0.0", "{}", &["skills/release"])?;
        home.plugin("lab/dev/local", "{}", &["skills/working"])?;
        home.plugin("lab/off/1.0.0", "{}", &["skills/off"])?;
        home.plugin("lab/removed/1.0.0", "{}", &["skills/removed"])?;
        home.plugin("other/viz/2.0.0", "{}", &["skills/other-market"])?;
        home.plugin("outside", "{}", &["skills/traversal"])?;
        home.write(
            "home/.codex/config.toml",
            "[plugins.\"viz@lab\"]\nenabled = true\n[plugins.\"dev@lab\"]\n\
             [plugins.\"off@lab\"]\nenabled = false\n[plugins.\"..@lab\"]\n[plugins.\"gone@lab\"]\n",
        )?;
        assert_eq!(home.listed(None), ["viz:deep", "viz:newer", "dev:working"]);
        Ok(())
    }

    #[test]
    fn a_trusted_project_s_config_wins_and_a_broken_one_hides_nothing_else() -> std::io::Result<()>
    {
        let home = Home::new()?;
        home.plugin("lab/viz/1.0.0", "{}", &["skills/chart"])?;
        home.plugin("lab/off/1.0.0", "{}", &["skills/hidden"])?;
        home.write("home/.codex/skills/own/SKILL.md", "# Own\n")?;
        let user =
            "[plugins.\"viz@lab\"]\nenabled = true\n[plugins.\"off@lab\"]\nenabled = false\n";
        home.write("home/.codex/config.toml", user)?;
        let project =
            "[plugins.\"viz@lab\"]\nenabled = false\n[plugins.\"off@lab\"]\nenabled = true\n";
        home.write("work/.codex/config.toml", project)?;
        let work = home.0.path().join("work");
        assert_eq!(home.listed(Some(&work)), ["viz:chart", "Codex:own"]);

        let trust = |folder: &str| {
            let folder = Value::from(home.0.path().join(folder).to_string_lossy());
            let text = format!("{user}[projects.{folder}]\ntrust_level = \"trusted\"\n");
            home.write("home/.codex/config.toml", &text)
        };
        trust("work")?;
        assert_eq!(home.listed(Some(&work)), ["off:hidden", "Codex:own"]);

        // A linked worktree is trusted with its main checkout.
        let own = home.write("main/.git/worktrees/work/commondir", "../..\n")?;
        let own = own.with_file_name("");
        home.write("work/.git", &format!("gitdir: {}\n", own.display()))?;
        trust("main")?;
        assert_eq!(home.listed(Some(&work)), ["off:hidden", "Codex:own"]);

        home.write("work/.codex/config.toml", "[features]\nplugins = false\n")?;
        assert_eq!(home.listed(Some(&work)), ["Codex:own"]);
        home.write("work/.codex/config.toml", "[broken")?;
        assert_eq!(home.listed(Some(&work)), ["viz:chart", "Codex:own"]);
        home.write("home/.codex/config.toml", "[broken")?;
        assert_eq!(home.listed(Some(&work)), ["Codex:own"]);
        Ok(())
    }

    #[test]
    fn a_manifest_says_where_a_plugin_s_skills_are() -> std::io::Result<()> {
        let home = Home::new()?;
        home.write(
            "home/.codex/config.toml",
            "[plugins.\"viz@lab\"]\n[plugins.\"ok@lab\"]\n",
        )?;
        home.plugin("lab/ok/1.0.0", "{}", &["skills/ok"])?;
        let folders = [
            "skills/usual",
            "extra/more",
            "extra/.hidden/no",
            "extra/a/b",
        ];
        for (manifest, listed) in [
            ("{}", &["ok:ok", "viz:usual"][..]),
            (r#"{"skills": "./extra/"}"#, &["viz:b", "viz:more", "ok:ok"]),
            (
                r#"{"skills": ["./extra/more", "./extra", "./skills/usual"]}"#,
                &["viz:b", "viz:more", "ok:ok", "viz:usual"],
            ),
            (
                r#"{"skills": ["../../ok", "./../../ok/1.0.0", "./"]}"#,
                &["ok:ok", "viz:usual"],
            ),
            ("{broken", &["ok:ok"]),
        ] {
            home.plugin("lab/viz/1.0.0", manifest, &folders)?;
            assert_eq!(home.listed(None), listed, "{manifest}");
        }
        // A portable plugin has its own manifest, and skills right in its skills folder.
        let portable = |version: &str| {
            home.write(
                "home/.codex/plugins/cache/lab/viz/1.0.0/plugin.json",
                &format!(r#"{{"$schema": "{PORTABLE}{version}/plugin.schema.json"}}"#),
            )
        };
        home.plugin("lab/viz/1.0.0", "{broken", &["skills/group/deeper"])?;
        portable("1.0.0")?;
        assert_eq!(home.listed(None), ["ok:ok", "viz:usual"]);
        portable("9.0.0")?;
        assert_eq!(home.listed(None), ["ok:ok"]);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn links_and_oversized_files_in_the_cache_are_left_alone() -> std::io::Result<()> {
        use std::os::unix::fs::symlink;
        let home = Home::new()?;
        home.write(
            "home/.codex/config.toml",
            "[plugins.\"viz@lab\"]\n[plugins.\"ln@lab\"]\n",
        )?;
        home.plugin(
            "lab/viz/1.0.0",
            r#"{"skills": ["./skills", "./out"]}"#,
            &["skills/ok"],
        )?;
        home.plugin("lab/ln/1.0.0", "{}", &["skills/linked-manifest"])?;
        let secret = home.write("outside/secret/SKILL.md", "# Secret\n")?;
        let manifest = home.write("outside/plugin.json", "{}")?;
        let cache = home.0.path().join("home/.codex/plugins/cache/lab");
        let viz = cache.join("viz/1.0.0");
        symlink(home.0.path().join("outside"), viz.join("out"))?;
        symlink(
            home.0.path().join("outside/secret"),
            viz.join("skills/folder"),
        )?;
        symlink(&viz, viz.join("skills/loop"))?;
        fs::create_dir(viz.join("skills/file"))?;
        symlink(&secret, viz.join("skills/file/SKILL.md"))?;
        fs::create_dir(viz.join("skills/large"))?;
        fs::File::create(viz.join("skills/large/SKILL.md"))?.set_len(MAX_METADATA + 1)?;
        let linked = cache.join("ln/1.0.0").join(MANIFEST);
        fs::remove_file(&linked)?;
        symlink(manifest, linked)?;
        // One that is not text is no skill, and what is beside it is not looked at instead.
        fs::create_dir(viz.join("skills/binary"))?;
        fs::write(viz.join("skills/binary/SKILL.md"), [0xff])?;
        symlink(secret.with_file_name(""), viz.join("skills/binary/beside"))?;
        symlink(home.0.path().join("outside"), cache.join("viz/2.0.0"))?;
        assert_eq!(home.listed(None), ["viz:ok"]);
        Ok(())
    }
}
