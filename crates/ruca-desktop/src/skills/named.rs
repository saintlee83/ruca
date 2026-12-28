//! The folders of skills that the settings of Copilot and OpenCode name, and the skills that
//! Gemini's extensions bring, by the rules of the versions named in `places`.
use super::codex_plugins::MAX_SKILLS;
use super::places::{Own, Project, variable};
use super::plugin_sources::{commented, json, within};
use regex::Regex;
use ruca_sessions::chat::Provider;
use ruca_workspace::{canonical_path, simplified_path};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

/// A repository can name thousands, and each is walked through. The user's own are not counted.
const MOST: usize = 32;

/// A folder that settings name.
#[derive(Debug, PartialEq)]
pub(super) struct Named {
    pub folder: PathBuf,
    /// The folder of the project it lies in, unless it is elsewhere.
    pub level: Option<PathBuf>,
    /// The project's own settings name it.
    pub by_project: bool,
}

/// The folders that settings name for `agent`, in the order it takes one of two skills with the
/// same name.
pub(super) fn folders(own: &Own, agent: Provider, project: &Project) -> Vec<Named> {
    let named = match agent {
        Provider::Copilot => copilot(own, project),
        Provider::OpenCode => open_code(own, project),
        _ => return vec![],
    };
    let within: Vec<_> = match project.top() {
        Some(_) => project.levels.iter().collect(),
        None => project.levels.first().into_iter().collect(),
    };
    let within = within.into_iter();
    let within = within.filter_map(|level| Some((level, canonical_path(level).ok()?)));
    let within: Vec<_> = within.collect();
    let mut found: Vec<Named> = vec![];
    let mut left = MOST;
    for (folder, by_project) in named {
        if by_project && left == 0 {
            continue;
        }
        left -= usize::from(by_project);
        // A repository must not have Ruca read elsewhere on the disk, and not even look there: on
        // Windows that would sign in to a server the path names.
        let plain = without_dots(&folder);
        let mut both = within.iter().flat_map(|(level, real)| [*level, real]);
        let below = both.any(|level| plain.starts_with(level));
        if by_project && !below {
            continue;
        }
        let real = canonical_path(&folder).ok();
        let holds = |level: &&(&PathBuf, PathBuf)| {
            real.as_ref().is_some_and(|real| real.starts_with(&level.1))
        };
        let level = within.iter().find(holds).map(|(level, _)| (*level).clone());
        // Also when the user names it: what is in the project is up to the project, links too.
        if below && level.is_none() {
            continue;
        }
        let folder = real.unwrap_or(folder);
        if !found.iter().any(|known| known.folder == folder) {
            found.push(Named {
                folder,
                level,
                by_project,
            });
        }
    }
    found
}

/// `path` with every `..` taken out by its spelling alone.
fn without_dots(path: &Path) -> PathBuf {
    path.components().fold(PathBuf::new(), |mut at, part| {
        match part {
            Component::ParentDir => {
                at.pop();
            }
            part => at.push(part),
        }
        at
    })
}

/// A list of texts, or nothing: an agent takes none with something else in it.
fn texts(list: &Value) -> Option<Vec<&str>> {
    list.as_array()?.iter().map(Value::as_str).collect()
}

/// `path` as one of the user's settings gives it for an agent that runs in `run`.
fn placed(own: &Own, run: Option<&PathBuf>, path: &str) -> Option<PathBuf> {
    if let Some(below) = path.strip_prefix("~/") {
        return Some(own.home.as_ref()?.join(below));
    }
    let path = Path::new(path);
    match path.is_absolute() {
        true => Some(path.to_owned()),
        false => Some(run?.join(path)),
    }
}

/// Copilot's: those of a trusted repository, then `COPILOT_SKILLS_DIRS`, then the user's settings.
// shortcut: `ignoredSkillsLocations`, which takes folders away, is not known here, read it when
// somebody misses that.
fn copilot(own: &Own, project: &Project) -> Vec<(PathBuf, bool)> {
    let Some(at) = own.of(Provider::Copilot) else {
        return vec![];
    };
    let run = project.levels.first();
    let mut found = vec![];
    let top = project.top().or(run.filter(|_| !project.repository));
    if let Some(top) = top.filter(|top| trusted(&at, top)) {
        // Unlike the user's, they are relative to the top of the repository, and never anything else.
        let named = ["settings.local.json", "settings.json"]
            .iter()
            .find_map(|file| {
                let settings = commented(&top.join(".github/copilot").join(file));
                let paths = texts(&settings["skillDirectories"])?.into_iter();
                let paths = paths.map(str::trim).filter(|path| {
                    !path.is_empty() && !path.starts_with('~') && !Path::new(path).has_root()
                });
                Some(paths.map(|path| (top.join(path), true)).collect::<Vec<_>>())
            });
        found.extend(named.unwrap_or_default());
    }
    let settings = commented(&at.join("settings.json"));
    let variable = own.copilot_skills.as_deref().unwrap_or_default().split(',');
    let set = texts(&settings["skillDirectories"]).unwrap_or_default();
    let paths = variable.chain(set).map(str::trim);
    found.extend(paths.filter(|path| !path.is_empty()).filter_map(|path| {
        let folder = match path {
            "~" => own.home.clone(),
            _ => placed(own, run, path),
        };
        Some((folder?, false))
    }));
    found
}

/// Whether the user trusts the repository at `top`, or a folder above it, in Copilot: it reads no
/// settings of a project before.
fn trusted(copilot: &Path, top: &Path) -> bool {
    let state = commented(&copilot.join("config.json"));
    let folders = texts(&state["trustedFolders"]).unwrap_or_default();
    canonical_path(top).is_ok_and(|top| {
        let mut folders = folders
            .iter()
            .filter_map(|at| canonical_path(Path::new(at)).ok());
        folders.any(|folder| top.starts_with(folder))
    })
}

/// OpenCode's: the list of the last file that has one, as a list takes the place of an earlier one.
// shortcut: the settings that a company or an account sets for OpenCode are not known here, read
// `/Library/Application Support/opencode` and its like when somebody misses them.
fn open_code(own: &Own, project: &Project) -> Vec<(PathBuf, bool)> {
    let run = project.levels.first();
    let pair = |folder: &Path, by_project| {
        ["opencode.json", "opencode.jsonc"].map(|name| (folder.join(name), by_project))
    };
    let mut files: Vec<(PathBuf, bool)> = vec![];
    if let Some(at) = own.of(Provider::OpenCode) {
        files.push((at.join("config.json"), false));
        files.extend(pair(&at, false));
    }
    if let Some(file) = &own.open_code_file {
        let file = run.map_or_else(|| file.clone(), |run| run.join(file));
        files.extend(file.is_absolute().then_some((file, false)));
    }
    let home = own.home.as_deref();
    // It looks for them above a folder in no repository too.
    files.extend(
        home.filter(|_| project.home)
            .into_iter()
            .flat_map(|at| pair(at, false)),
    );
    files.extend(project.levels.iter().rev().flat_map(|at| pair(at, true)));
    // Of these the highest wins, not the nearest.
    let hidden = |at: &Path, by_project| pair(&at.join(".opencode"), by_project);
    files.extend(project.levels.iter().flat_map(|at| hidden(at, true)));
    files.extend(home.into_iter().flat_map(|at| hidden(at, false)));
    let folder = own.open_code.as_deref().filter(|at| at.is_absolute());
    files.extend(folder.into_iter().flat_map(|at| pair(at, false)));
    let given = own.open_code_given.as_deref().and_then(parsed);
    let given = given.and_then(|settings| open_code_paths(&settings));
    let (paths, by_project) = match given {
        Some(paths) => (paths, false),
        None => {
            let mut files = files.iter().rev();
            let last = files.find_map(|(file, by)| Some((open_code_paths(&commented(file))?, *by)));
            last.unwrap_or_default()
        }
    };
    let paths = paths.iter().filter_map(|path| placed(own, run, path));
    paths.map(|folder| (folder, by_project)).collect()
}

fn parsed(text: &str) -> Option<Value> {
    serde_json::from_str(&ruca_workspace::jsonc(text)?).ok()
}

/// `skills.paths`, or a list of paths and addresses as OpenCode 2 has it.
fn open_code_paths(settings: &Value) -> Option<Vec<String>> {
    static VARIABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{env:([^}]+)\}").unwrap());
    let skills = &settings["skills"];
    let paths = match texts(skills) {
        Some(mixed) => {
            let address = |text: &&str| {
                let text = text.to_ascii_lowercase();
                text.starts_with("http://") || text.starts_with("https://")
            };
            mixed.into_iter().filter(|text| !address(text)).collect()
        }
        None => texts(&skills["paths"])?,
    };
    let filled = |path: &str| {
        let value = |found: &regex::Captures| {
            let value = variable(&found[1]).and_then(|value| value.into_string().ok());
            value.unwrap_or_default()
        };
        VARIABLE.replace_all(path, value).into_owned()
    };
    Some(paths.into_iter().map(filled).collect())
}

/// The rules that switch an extension on and off, of which the last that fits counts.
#[derive(Deserialize)]
struct Rules {
    overrides: Vec<String>,
}

impl Rules {
    fn on(&self, folder: &str) -> bool {
        let fits = |rule: &String| {
            let glob = regex::escape(rule.strip_prefix('!').unwrap_or(rule));
            let glob = glob.replace(r"/\*", "(/.*)?").replace(r"\*", "(.*)?");
            Regex::new(&format!("^{glob}$")).is_ok_and(|glob| glob.is_match(folder))
        };
        let last = self.overrides.iter().rfind(|rule| fits(rule));
        last.is_none_or(|rule| !rule.starts_with('!'))
    }
}

/// The names of the extensions that are on in `workspace`, each with the folder of a skill it
/// brings. Of two skills with one name Gemini takes the first here.
// shortcut: whether an extension was changed since it was installed, and which ones a company
// allows, is not looked at. Gemini loads none of those, ask it when they are listed wrongly.
pub(super) fn extensions(own: &Own, workspace: Option<&Path>) -> Vec<(String, PathBuf)> {
    let (Some(at), Some(folder)) = (own.of(Provider::Gemini), workspace.or(own.home.as_deref()))
    else {
        return vec![];
    };
    // Gemini goes by the folder it runs in with every link followed.
    let folder = canonical_path(folder).unwrap_or_else(|_| folder.to_owned());
    let mut folder = simplified_path(&folder)
        .to_string_lossy()
        .replace('\\', "/");
    if !folder.starts_with('/') {
        folder.insert(0, '/');
    }
    if !folder.ends_with('/') {
        folder.push('/');
    }
    let all = at.join("extensions");
    let rules = json(&all.join("extension-enablement.json"));
    // Rules it cannot read count for none.
    let rules: BTreeMap<String, Rules> = serde_json::from_value(rules).unwrap_or_default();
    // One that Gemini did not install itself is not loaded.
    let known = json(&at.join("extension_integrity.json"));
    let mut found = vec![];
    for extension in below(&all) {
        let about = json(&extension.join(".gemini-extension-install.json"));
        // One that is linked is used where it lies.
        let root = match about["type"].as_str() {
            Some("link") => about["source"].as_str().map(PathBuf::from),
            _ => Some(extension),
        };
        let Some(root) = root.filter(|root| root.is_absolute()) else {
            continue;
        };
        let manifest = json(&root.join("gemini-extension.json"));
        // Gemini loads none with another name.
        let plain = |name: &&str| {
            let mut letters = name.chars();
            !name.is_empty() && letters.all(|c| c.is_ascii_alphanumeric() || c == '-')
        };
        let Some(name) = manifest["name"].as_str().filter(plain) else {
            continue;
        };
        let on = rules.get(name).is_none_or(|rules| rules.on(&folder));
        if !on || manifest["version"].is_null() || known["store"][name].is_null() {
            continue;
        }
        let skills = root.join("skills");
        let folders = std::iter::once(skills.clone()).chain(below(&skills));
        let inside = |file: &Path| {
            within(&root, file) || own.home.as_ref().is_some_and(|home| within(home, file))
        };
        let folders = folders.filter(|folder| inside(&folder.join("SKILL.md")));
        found.extend(folders.map(|folder| (name.to_owned(), folder)));
    }
    found.truncate(MAX_SKILLS);
    found
}

/// The folders in `folder` that are not hidden, the last by name first.
fn below(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let entries = entries.filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."));
    let folders = entries
        .map(|entry| entry.path())
        .filter(|path| path.is_dir());
    let mut folders: Vec<_> = folders.take(MAX_SKILLS).collect();
    folders.sort_unstable_by(|a, b| b.cmp(a));
    folders
}

#[cfg(test)]
mod tests;
