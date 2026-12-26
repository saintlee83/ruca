//! Orca's folder trust: right before Claude Code or Codex starts in a workspace, that folder is
//! marked as trusted in the agent's own config, so that its trust prompt cannot take a drafted
//! prompt for the answer. An agent whose config Ruca cannot or must not change simply asks.
// Trusting a folder lets the repository's own hooks and servers run. Only the exact workspace of
// a project in Ruca gets an entry, and one that is there already is never changed.

use super::config;
use crate::{egui, job::Job, settings};
use ruca_terminal::agents;
use ruca_workspace::{Project, ProjectKind, Store};
use serde_json::{Value, json};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    time::Duration,
};
use unicode_normalization::UnicodeNormalization;

/// Orca's limit. A slow write may still end later, and until then the agent asks. Tests, which
/// look at what was written, wait for it.
const LIMIT: Duration = Duration::from_millis(if cfg!(test) { 60_000 } else { 1500 });

pub(crate) const LABEL: &str = "Automatically trust folders for agents";

pub(crate) fn setting(ui: &mut egui::Ui, on: &mut bool) {
    crate::controls::switch_row(ui, on, LABEL);
    settings::quiet(
        ui,
        "Claude Code and Codex launched in Ruca’s terminals skip the trust prompt and load \
         project hooks and settings immediately. Turn off here or per project to allow prompts. \
         Unattended runs may pause until you answer. Existing trust stays in place.",
    );
}

/// One project's answer in its settings. Returns whether its agents are to ask from now on.
pub(crate) fn project_setting(ui: &mut egui::Ui, on: bool, asks: bool) -> Option<bool> {
    settings::quiet(
        ui,
        "Whether Claude Code and Codex launched in this project’s terminals skip their “Do you \
         trust this folder?” prompt and load the project’s agent settings and hooks right away.",
    );
    let options = [(false, "Trust project"), (true, "Let agents ask")];
    let chosen = crate::controls::segmented(ui, asks, &options);
    if !on {
        settings::quiet(
            ui,
            "Folder trust is turned off in Agents settings, so agents always ask.",
        );
    }
    chosen
}

/// Call on a worker, with the folder and command the user's agent is about to start with.
pub(crate) fn before_start(
    ctx: &egui::Context,
    store: Store,
    workspace: &Path,
    cwd: &Path,
    argv: &[OsString],
) {
    let argv = crate::without_setup(argv).to_vec();
    let agent = agents::program(&argv).and_then(agents::agent_id);
    let Some(agent @ ("claude" | "codex")) = agent else {
        return;
    };
    if cwd != workspace {
        return;
    }
    let folder = workspace.to_owned();
    let trust = Job::start(ctx, move || match main_checkout(&store, &folder)? {
        Some(main) if !store.agents_ask_trust(&main)? => {
            grant(agent, &argv, &Place { folder, main })
        }
        _ => Ok(()),
    });
    trust.settle(LIMIT);
}

struct Place {
    folder: PathBuf,
    /// The main checkout of a worktree or its bare repository, else the folder itself.
    main: PathBuf,
}

/// `None` unless the folder is a workspace of a project the user added.
fn main_checkout(store: &Store, folder: &Path) -> io::Result<Option<PathBuf>> {
    if folder.canonicalize()? != folder {
        return Ok(None);
    }
    let projects = store.list()?;
    let added = |path: &Path| projects.iter().find(|p| p.path == path);
    if added(folder).is_some_and(|project| project.kind == ProjectKind::Folder) {
        return Ok(Some(folder.to_owned()));
    }
    let here = Project {
        path: folder.to_owned(),
        name: String::new(),
        kind: ProjectKind::Git,
    };
    let checkouts = store.workspaces(&here, false)?;
    // A checkout only claims to be of a project until that project lists it too.
    let listed = checkouts.iter().any(|w| w.path == folder);
    let Some(main) = checkouts.into_iter().find(|w| w.is_main) else {
        // A bare repository has no main checkout. The project stands for it.
        let owner = projects.iter().find(|project| {
            project.is_bare()
                && (store.workspaces(project, false))
                    .is_ok_and(|rows| rows.iter().any(|w| w.path == folder))
        });
        return Ok(owner.map(|project| project.path.clone()));
    };
    Ok(Some(main.path).filter(|main| listed && added(main).is_some()))
}

fn grant(agent: &str, argv: &[OsString], place: &Place) -> io::Result<()> {
    let program = agents::program(argv);
    // The agent's own environment in Ruca's settings comes first, as `env` sets it.
    let variable = |name: &str| -> Option<PathBuf> {
        let set = argv
            .iter()
            .take_while(|word| Some(word.as_os_str()) != program)
            .filter_map(|word| {
                let value = word.as_bytes().strip_prefix(name.as_bytes())?;
                Some(OsString::from_vec(value.strip_prefix(b"=")?.to_vec()))
            })
            .last();
        // Tests never look at the developer's own.
        let inherited = || (!cfg!(test)).then(|| env::var_os(name)).flatten();
        set.or_else(inherited)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let home = variable("HOME").or_else(|| (!cfg!(test)).then(env::home_dir).flatten());
    let home = home.ok_or(io::ErrorKind::NotFound)?;
    // Agents extend trust to what is inside: never the home folder or one around it.
    let homes = [Some(home.clone()), env::home_dir()];
    if homes.into_iter().flatten().any(|home| {
        home.starts_with(&place.folder)
            || (home.canonicalize()).is_ok_and(|home| home.starts_with(&place.folder))
    }) {
        return Ok(());
    }
    if agent == "codex" {
        let root = variable("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
        if !root.is_absolute() || !root.is_dir() {
            return Err(io::ErrorKind::NotFound.into());
        }
        return config::update(&root.join("config.toml"), |text| codex(text, place));
    }
    let moved = variable("CLAUDE_CONFIG_DIR");
    let older = moved.clone().unwrap_or_else(|| home.join(".claude"));
    let older = older.join(".config.json");
    let name = match variable("CLAUDE_CODE_CUSTOM_OAUTH_URL") {
        Some(_) => ".claude-custom-oauth.json",
        None => ".claude.json",
    };
    // Claude still reads the older file where there is one.
    let path = match older.metadata() {
        Ok(meta) if meta.is_file() && meta.len() > 0 => older,
        _ => moved.unwrap_or(home).join(name),
    };
    // Without its config Claude goes through its first start, and asks.
    if !path.is_absolute() || !path.try_exists()? {
        return Err(io::ErrorKind::NotFound.into());
    }
    #[cfg(test)]
    super::refuse_real(&path)?;
    let _lock = Lock::take(&path)?;
    config::update(&path, |text| claude(text, place))
}

/// The lock Claude itself takes on its config: a folder beside it.
struct Lock(PathBuf);

impl Lock {
    fn take(config: &Path) -> io::Result<Self> {
        let mut path = config.as_os_str().to_owned();
        path.push(".lock");
        let path = PathBuf::from(path);
        // Never taken over: Claude knows best when one of its own is stale.
        for wait in [50, 100, 200, 250, 0] {
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(wait)),
            }
        }
        Err(io::ErrorKind::WouldBlock.into())
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

/// What the config says of each folder, by its real path.
fn entries(config: &Value) -> io::Result<Vec<(PathBuf, &Value)>> {
    let Some(projects) = config.get("projects") else {
        return Ok(vec![]);
    };
    let projects = projects.as_object().ok_or(io::ErrorKind::InvalidData)?;
    let real = |path: &String| fs::canonicalize(path).unwrap_or_else(|_| path.into());
    Ok(projects.iter().map(|(p, entry)| (real(p), entry)).collect())
}

/// `text` when all it adds to `before` is the folder's entry.
fn only(
    mut before: Value,
    after: Value,
    folder: &str,
    entry: Value,
    text: String,
) -> io::Result<Option<String>> {
    before["projects"][folder] = entry;
    if before != after {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(text))
}

fn claude(text: &str, place: &Place) -> io::Result<Option<String>> {
    let config::Object(members) = serde_json::from_str(text)?;
    let before: Value = serde_json::from_str(text)?;
    // The name Claude looks a folder up by.
    let folder: String = utf8(&place.folder)?.nfc().collect();
    if entries(&before)?.iter().any(|(path, entry)| {
        *path == place.folder
            || path.as_os_str() == OsStr::new(&folder)
            || *path == place.main && entry["hasTrustDialogAccepted"] == true
    }) {
        return Ok(None);
    }
    let own = format!(
        "{}: {{\n      \"hasTrustDialogAccepted\": true\n    }}",
        Value::from(&*folder)
    );
    let after = match members.iter().find(|(name, _)| name == "projects") {
        Some((_, projects)) => insert(text, projects, &own, "  "),
        None => {
            let projects = format!("\"projects\": {{\n    {own}\n  }}");
            insert(text, text.trim(), &projects, "")
        }
    };
    let read = serde_json::from_str(&after)?;
    let entry = json!({"hasTrustDialogAccepted": true});
    only(before, read, &folder, entry, after)
}

/// The text with one more member at the end of `object`, a part of it. All but the space before
/// its closing bracket stays.
fn insert(text: &str, object: &str, member: &str, indent: &str) -> String {
    let end = object.as_ptr() as usize - text.as_ptr() as usize + object.len() - 1;
    let before = text[..end].trim_end();
    let comma = if before.ends_with('{') { "" } else { "," };
    let after = &text[end..];
    format!("{before}{comma}\n{indent}  {member}\n{indent}{after}")
}

fn codex(text: &str, place: &Place) -> io::Result<Option<String>> {
    // Its messages quote the config, which can hold keys.
    let parse = |text: &str| {
        toml_edit::de::from_str::<Value>(text)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
    };
    let before = parse(text)?;
    let inside = |path: &Path| place.folder.starts_with(path) || place.main.starts_with(path);
    if entries(&before)?.iter().any(|(path, entry)| {
        // Codex asks once for a repository, and an entry for the worktree would overrule it.
        *path == place.folder
            || *path == place.main
            || entry["trust_level"] != "trusted" && inside(path)
    }) {
        return Ok(None);
    }
    let folder = utf8(&place.folder)?;
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let gap = if text.is_empty() || text.ends_with(&eol.repeat(2)) {
        String::new()
    } else if text.ends_with(eol) {
        eol.to_owned()
    } else {
        eol.repeat(2)
    };
    // A JSON string is a TOML one too.
    let name = Value::from(folder);
    let after = format!("{text}{gap}[projects.{name}]{eol}trust_level = \"trusted\"{eol}");
    let read = parse(&after)?;
    let entry = json!({"trust_level": "trusted"});
    only(before, read, folder, entry, after)
}

fn utf8(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

#[cfg(test)]
mod tests;
