//! What the agent of a chat can be asked for by name, for its `/` list: its skills, and the user's
//! own commands. The rules are those of the versions named in `places`, tried out.
//!
//! All of it is foreign text. Files are only read, a bounded number of them, and none through a
//! link that leads out of the home folder or the repository.
use super::named::Named;
use super::places::{Own, Project, reach};
use super::{codex_plugins, field, named, plugin_sources, start_of};
use crate::{chat::hidden, search::fold};
use ruca_sessions::chat::Provider;
use ruca_workspace::skill_copy::Place;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

/// Files and folders looked at below one folder, and the files taken from it.
const LOOKED: usize = 20_000;
const TAKEN: usize = 1_000;
/// As deep as Orca reads commands.
const COMMANDS_DEEP: usize = 24;
/// Characters shown of a description, of the hint for an argument, and of a path.
const ABOUT: usize = 200;
const HINT: usize = 100;
const PLACE: usize = 120;

/// How the agent is asked for it.
#[derive(Clone, Debug, PartialEq)]
enum Form {
    /// `/name`, at the start of a message.
    Slash,
    /// `$name`, anywhere.
    Dollar,
    /// `[$label](file)`, for a name Codex does not take or that several have.
    Link { label: String, file: String },
    /// In words: the agent knows the names of its skills, and loads one itself.
    Words,
    /// Gemini has no per-process skills path. Ask before inserting these instructions.
    Review(PathBuf),
}

#[derive(Clone, Debug)]
pub(crate) struct Offer {
    pub name: String,
    form: Form,
    skill: bool,
    about: Option<String>,
    hint: Option<String>,
    place: String,
    /// Another one has the name, also where the agent only takes this one.
    twice: bool,
    /// It also counts behind other words.
    pub inner: bool,
    /// The name and the description as they are searched.
    pub key: String,
    pub told: String,
}

impl Offer {
    /// What is written into a message for it. `first`: at its start.
    pub fn text(&self, first: bool) -> String {
        let name = &self.name;
        match &self.form {
            Form::Slash => format!("/{name}"),
            Form::Dollar => format!("${name}"),
            Form::Link { label, file } => format!("[${label}]({file})"),
            Form::Words if first => format!("Use the {name} skill"),
            Form::Words => format!("the {name} skill"),
            Form::Review(_) => format!("Review {name}…"),
        }
    }

    pub fn review(&self) -> Option<&Path> {
        match &self.form {
            Form::Review(path) => Some(path),
            _ => None,
        }
    }

    /// Whether a message has to begin with it for the agent to see it.
    pub fn is_command(&self) -> bool {
        self.form == Form::Slash
    }

    /// Its name in the list, and what stands behind it there. `twice`: a command of Ruca's has the
    /// name as well.
    pub fn row(&self, twice: bool) -> (String, String) {
        let name = match self.form {
            Form::Slash => self.text(true),
            Form::Dollar | Form::Link { .. } => format!("${}", self.name),
            Form::Words => self.name.clone(),
            Form::Review(_) => self.text(true),
        };
        let mut about = if self.skill { "Skill" } else { "Command" }.to_owned();
        if twice || self.twice {
            about = format!("{about} in {}", self.place);
        }
        if let Some(hint) = &self.hint {
            about = format!("{hint} {about}");
        }
        if let Some(told) = &self.about {
            about = format!("{about} · {told}");
        }
        (name, about)
    }

    #[cfg(test)]
    pub fn command(name: &str) -> Self {
        let file = PathBuf::from(name);
        let found = Found {
            name: name.to_owned(),
            file,
            ..Found::default()
        };
        found.offer(Form::Slash, false, "")
    }
}

/// A folder to read, and the folders a link in it may lead into.
struct Root {
    folder: PathBuf,
    inside: Vec<PathBuf>,
}

impl Root {
    fn of(place: &Place, own: &Own, agent: Provider, project: &Project) -> Self {
        let inside = if !place.confined {
            // Many keep their skills elsewhere in the home folder, and link to them.
            let folders = [own.home.clone(), own.of(agent), Some(place.base.clone())];
            folders.into_iter().flatten().collect()
        } else if project.levels.contains(&place.base) {
            vec![project.top().unwrap_or(&place.base).clone()]
        } else {
            vec![place.base.clone()]
        };
        Self {
            folder: place.path(),
            inside,
        }
    }

    /// The same for a folder that settings name.
    fn named(named: Named, own: &Own, agent: Provider, project: &Project) -> Self {
        let inside = match named.level {
            Some(level) => vec![project.top().cloned().unwrap_or(level)],
            None => {
                let folders = [own.home.clone(), own.of(agent), Some(named.folder.clone())];
                folders.into_iter().flatten().collect()
            }
        };
        Self {
            inside,
            folder: named.folder,
        }
    }
}

#[derive(Default)]
struct Found {
    name: String,
    skill: bool,
    about: Option<String>,
    hint: Option<String>,
    /// With every link on the way followed.
    file: PathBuf,
    /// Switched off, or not for the user. It still keeps others of its name out.
    off: bool,
    /// Not for the agent to load by itself.
    asked_only: bool,
    /// Insert after an explicit review of this file for this one draft.
    review: bool,
}

impl Found {
    fn offer(self, form: Form, twice: bool, place: &str) -> Offer {
        Offer {
            key: fold(&self.name),
            told: self.about.as_deref().map(fold).unwrap_or_default(),
            place: place.to_owned(),
            // Claude runs a command at the start only. In a text it loads a skill it reads of.
            inner: form != Form::Slash || self.skill && !self.asked_only,
            name: self.name,
            skill: self.skill,
            about: self.about,
            hint: self.hint,
            form,
            twice,
        }
    }
}

/// One line of a foreign text, without hidden characters.
fn line(text: &str, most: usize) -> Option<String> {
    let start: String = text.chars().take(most * 4).collect();
    let clean = hidden::strip(&start, None, None).0;
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut line: String = clean.chars().take(most).collect();
    if line.len() < clean.len() {
        line.push('…');
    }
    (!line.is_empty()).then_some(line)
}

/// Whether nothing in a name or path escapes the eye.
fn visible(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 1024
        && !text.contains(char::is_control)
        && hidden::strip(text, None, None).1.is_none()
}

/// Whether a `/` command can have the name. Its arguments begin at a space, and with another `/`
/// it would be taken for a path.
fn sayable(name: &str) -> bool {
    visible(name) && !name.contains(|c: char| c == '/' || c.is_whitespace())
}

/// The files below the folder that are `wanted`, each with the names that lead to it. Hidden ones
/// and what is in folders called `without` are left out.
fn below(
    root: &Root,
    deep: usize,
    wanted: fn(&str) -> bool,
    without: Option<&str>,
) -> Vec<(PathBuf, Vec<String>)> {
    let inside = root.inside.iter().filter_map(|to| to.canonicalize().ok());
    let inside: Vec<_> = inside.collect();
    let allowed = |path: &Path| {
        let real = path.canonicalize().ok()?;
        let within = inside.iter().any(|folder| real.starts_with(folder));
        within.then_some(real)
    };
    let (mut found, mut seen, mut looked) = (vec![], BTreeSet::new(), 0);
    // The manifest of a plugin can name a single file.
    let name = root.folder.file_name().and_then(|name| name.to_str());
    if let Some(name) = name.filter(|name| wanted(name) && root.folder.is_file()) {
        let file = allowed(&root.folder).map(|real| (real, vec![name.to_owned()]));
        return file.into_iter().collect();
    }
    let mut waiting = VecDeque::from([(root.folder.clone(), vec![])]);
    while let Some((folder, names)) = waiting.pop_front() {
        // A link can lead back to a folder above it.
        let Some(folder) = allowed(&folder).filter(|real| seen.insert(real.clone())) else {
            continue;
        };
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().take(LOOKED - looked).collect();
        looked += entries.len();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let path = entry.path();
            let kind = match entry.file_type() {
                Ok(kind) if kind.is_symlink() => path.metadata().map(|to| to.file_type()),
                kind => kind,
            };
            let Ok(kind) = kind else { continue };
            let is_wanted = kind.is_file() && wanted(&name);
            let is_open = kind.is_dir() && names.len() < deep && without != Some(&name);
            if name.starts_with('.') || !(is_wanted || is_open) {
                continue;
            }
            let mut names: Vec<String> = names.clone();
            names.push(name);
            if kind.is_dir() {
                waiting.push_back((path, names));
            } else if let Some(real) = allowed(&path) {
                found.push((real, names));
                if found.len() == TAKEN {
                    return found;
                }
            }
        }
    }
    found
}

fn is_skill(name: &str) -> bool {
    name == "SKILL.md"
}

fn is_command(name: &str) -> bool {
    name.ends_with(".md")
}

/// What a SKILL.md or the file of a command says of itself.
struct Head {
    found: Found,
    name: Option<String>,
    /// The first words below the front matter.
    begins: Option<String>,
    /// Claude knows such a skill only once it works on a file that its `paths` name.
    later: bool,
}

fn read(file: PathBuf, skill: bool) -> Option<Head> {
    let (text, _) = start_of(&file).ok()??;
    let (front, body) = crate::markdown::split_front_matter(&text);
    let of = |key| front.and_then(|front| field(front, key));
    // Claude takes any word but these for a no.
    let says = |key| {
        let text = of(key)?;
        let word = text.split_whitespace().next()?;
        let yes = ["true", "yes", "on", "1"];
        Some(yes.iter().any(|yes| yes.eq_ignore_ascii_case(word)))
    };
    let paths = of("paths").unwrap_or_default();
    let mut paths = paths.split([' ', ',', '"', '\'', '[', ']']);
    let mut lines = body.lines().map(|line| line.trim_start_matches(['#', ' ']));
    let begins = lines.find(|line| line.contains(char::is_alphanumeric));
    Some(Head {
        name: of("name"),
        begins: begins.and_then(|text| line(text, ABOUT)),
        later: paths.any(|path| !["", "-", "**", "/**"].contains(&path)),
        found: Found {
            skill,
            about: of("description").and_then(|text| line(&text, ABOUT)),
            hint: of("argument-hint").and_then(|text| line(&text, HINT)),
            off: says("user-invocable") == Some(false),
            asked_only: says("disable-model-invocation") == Some(true),
            review: false,
            file,
            name: String::new(),
        },
    })
}

/// The name of the folder of the skill at the end of `names`, below `root`.
fn folder_name(root: &Path, names: &[String]) -> Option<String> {
    match names {
        [.., folder, _] => Some(folder.clone()),
        _ => Some(root.file_name()?.to_str()?.to_owned()),
    }
}

/// The skills below `roots`, as `agent` finds them.
fn nested(agent: Provider, roots: Vec<Root>) -> Vec<Found> {
    let (deep, within) = reach(agent);
    let mut found = vec![];
    for root in roots {
        let mut files = below(&root, deep, is_skill, None);
        if !within {
            // What is in the folder of a skill belongs to that.
            let folders = files.iter().map(|(_, names)| &names[..names.len() - 1]);
            let skills: BTreeSet<_> = folders.map(<[String]>::to_vec).collect();
            files.retain(|(_, names)| {
                !(0..names.len() - 1).any(|deep| skills.contains(&names[..deep]))
            });
        }
        for (file, names) in files {
            found.extend(described(agent, file, folder_name(&root.folder, &names)));
        }
    }
    found
}

/// One without a description is left out by all agents but Claude and Copilot, which takes its
/// first words for that, and one without a name by all but Codex and Copilot, which take its
/// `folder`.
fn described(agent: Provider, file: PathBuf, folder: Option<String>) -> Option<Found> {
    let head = read(file, true)?;
    let mut found = head.found;
    if agent == Provider::Copilot && head.name.is_some() {
        found.about = found.about.or(head.begins);
    }
    found.about.as_ref()?;
    let unnamed = matches!(agent, Provider::Codex | Provider::Copilot);
    let name = head.name.or(folder.filter(|_| unnamed))?;
    Some(Found { name, ..found })
}

/// Claude's skills or commands in one folder, with the name of the plugin that brings them.
fn claude_files(root: &Root, skills: bool, plugin: Option<&str>) -> Vec<Found> {
    let files = match skills {
        true => below(root, 1, is_skill, None),
        // Claude finds no command in packages.
        false => below(root, COMMANDS_DEEP, is_command, Some("node_modules")),
    };
    // A folder of commands with a SKILL.md is one command, and its other files belong to it.
    let whole: BTreeSet<Vec<String>> = files
        .iter()
        .filter_map(|(_, names)| names.split_last())
        .filter(|(file, above)| is_skill(file) && !above.is_empty())
        .map(|(_, above)| above.to_vec())
        .collect();
    let mut found = vec![];
    for (file, names) in files {
        let Some((last, above)) = names.split_last() else {
            continue;
        };
        let part = !skills && !is_skill(last) && whole.contains(above);
        // Only a plugin can be a single skill.
        if part || skills && above.is_empty() && plugin.is_none() {
            continue;
        }
        let Some(head) = read(file, skills) else {
            continue;
        };
        if head.later && skills && plugin.is_none() {
            continue;
        }
        let name = if skills {
            // Claude goes by the folder first, and also knows a skill by the name it gives itself.
            let folder = above.last().filter(|name| sayable(name)).cloned();
            let given = folder.or(head.name);
            // The folder of a plugin that is a skill itself is only named after its version.
            let whole = plugin.filter(|_| root.inside.contains(&root.folder));
            given.or_else(|| match whole {
                Some(plugin) => Some(plugin.to_owned()),
                None => folder_name(&root.folder, &names),
            })
        } else {
            let file = last.strip_suffix(".md").filter(|_| !is_skill(last));
            let parts: Vec<_> = above.iter().map(String::as_str).chain(file).collect();
            Some(parts.join(":"))
        };
        let Some(name) = name.filter(|name| sayable(name)) else {
            continue;
        };
        found.push(Found {
            name: match plugin {
                Some(plugin) => format!("{plugin}:{name}"),
                None => name,
            },
            about: head.found.about.or(head.begins),
            ..head.found
        });
    }
    found
}

fn claude(own: &Own, project: &Project, workspace: &Path) -> Vec<Found> {
    let mut found = vec![];
    // The user's own come before the project's, and skills before commands.
    for (kind, folder, skills) in [
        ("skills", ".claude/skills", true),
        ("commands", ".claude/commands", false),
    ] {
        for place in own.claude_places(project, kind, folder) {
            let root = Root::of(&place, own, Provider::Claude, project);
            found.extend(claude_files(&root, skills, None));
        }
    }
    let Some(own) = &own.of(Provider::Claude) else {
        return found;
    };
    // It says nothing of what a plugin brings.
    let settings = plugin_sources::settings(own, Some(workspace));
    for this in &mut found {
        let mut set = settings.iter().rev();
        match set.find_map(|of| of["skillOverrides"][&this.name].as_str()) {
            Some("off") => this.off = true,
            Some("user-invocable-only") => this.asked_only = true,
            _ => {}
        }
    }
    for (id, root) in plugin_sources::plugins(own, Some(workspace)) {
        let manifest = plugin_sources::json(&root.join(".claude-plugin/plugin.json"));
        let name = manifest["name"].as_str().unwrap_or(&id);
        if !sayable(name) {
            continue;
        }
        let at = |folder| Root {
            folder,
            inside: vec![root.clone()],
        };
        // Unlike the user's own, its commands come before its skills.
        for place in plugin_sources::commands(&root) {
            found.extend(claude_files(&at(place), false, Some(name)));
        }
        for folder in plugin_sources::skill_folders(&root) {
            found.extend(claude_files(&at(folder), true, Some(name)));
        }
    }
    found
}

/// Codex puts the name of a plugin in front of the skills inside it, also where a repository is
/// one itself.
fn codex_plugin(file: &Path) -> Option<String> {
    file.ancestors().skip(1).find_map(|folder| {
        let manifest = [".codex-plugin", ".claude-plugin"]
            .map(|at| folder.join(at).join("plugin.json"))
            .into_iter()
            .find(|path| path.is_file())?;
        let manifest = plugin_sources::json(&manifest);
        let name = manifest.as_object()?.get("name").and_then(Value::as_str);
        match name.map(str::trim) {
            Some(name) if !name.is_empty() => Some(name.to_owned()),
            _ => Some(folder.file_name()?.to_str()?.to_owned()),
        }
    })
}

fn codex(own: &Own, project: &Project, workspace: &Path, bot: Vec<Root>) -> Vec<Found> {
    let mut folders = roots(own, Provider::Codex, project);
    folders.extend(bot);
    let mut found = nested(Provider::Codex, folders);
    let own = own.of(Provider::Codex);
    let own = own.as_deref();
    for (_, folder) in own.map_or(vec![], |own| codex_plugins::folders(own, Some(workspace))) {
        if let Ok(file) = folder.join("SKILL.md").canonicalize() {
            let folder = folder_name(&folder, &[]);
            found.extend(described(Provider::Codex, file, folder));
        }
    }
    // Codex loads none with a longer name.
    found.retain(|this| this.name.chars().count() <= 64);
    for this in &mut found {
        if let Some(plugin) = codex_plugin(&this.file) {
            this.name = format!("{plugin}:{}", this.name);
        }
        this.off = false;
    }
    let config = own.map(|own| codex_plugins::config(&own.join("config.toml")));
    let entries = config
        .as_ref()
        .and_then(|config| config["skills"]["config"].as_array());
    for entry in entries.into_iter().flatten() {
        let Some(on) = entry["enabled"].as_bool() else {
            continue;
        };
        let file = entry["path"].as_str().map(Path::new);
        let file = file.and_then(|path| path.canonicalize().ok());
        for this in &mut found {
            let meant = match &file {
                Some(path) => this.file == *path || this.file.parent() == Some(path.as_path()),
                None => entry["name"].as_str() == Some(this.name.as_str()),
            };
            if meant {
                this.off = !on;
            }
        }
    }
    found.retain(|this| !this.off);
    found
}

fn copilot(own: &Own, project: &Project, bot: Vec<Root>) -> Vec<Found> {
    let places = own.places(Provider::Copilot, project);
    let personal = places.iter().position(|place| place.folder == "skills");
    let personal = personal.unwrap_or(places.len());
    let mut roots = roots(own, Provider::Copilot, project);
    let named = named::folders(own, Provider::Copilot, project).into_iter();
    let (of_project, of_user): (Vec<_>, Vec<_>) = named.partition(|named| named.by_project);
    let root = |named| Root::named(named, own, Provider::Copilot, project);
    // A bot's come after the project's and before the user's own.
    let before = of_project.into_iter().map(root).chain(bot);
    roots.splice(personal..personal, before);
    roots.extend(of_user.into_iter().map(root));
    let mut found = nested(Provider::Copilot, roots);
    for this in &mut found {
        // As it is typed.
        this.name = this.name.split_whitespace().collect::<Vec<_>>().join("-");
    }
    // Copilot loads none with another name.
    found.retain(|this| {
        let named = |c: char| c.is_ascii_alphanumeric() || "-_.:".contains(c);
        this.name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && this.name.chars().all(named)
            && this.name.len() <= 64
    });
    let settings = own.of(Provider::Copilot);
    let settings = settings.map(|own| plugin_sources::commented(&own.join("settings.json")));
    switch_off(&mut found, &settings.unwrap_or_default()["disabledSkills"]);
    found
}

/// Switches off those that the settings of an agent name in `off`, in any letter case.
fn switch_off(found: &mut [Found], off: &Value) {
    let off = off.as_array().into_iter().flatten();
    let off: BTreeSet<_> = off
        .filter_map(Value::as_str)
        .map(str::to_lowercase)
        .collect();
    for this in found {
        this.off |= off.contains(&this.name.to_lowercase());
    }
}

fn open_code(own: &Own, project: &Project, bot: Vec<Root>) -> Vec<Found> {
    let mut roots = roots(own, Provider::OpenCode, project);
    let named = named::folders(own, Provider::OpenCode, project).into_iter();
    roots.extend(named.map(|named| Root::named(named, own, Provider::OpenCode, project)));
    roots.extend(bot);
    let mut found = nested(Provider::OpenCode, roots);
    in_words(&mut found);
    found
}

fn gemini(own: &Own, project: &Project, workspace: &Path) -> Vec<Found> {
    let mut found = nested(Provider::Gemini, roots(own, Provider::Gemini, project));
    for (_, folder) in named::extensions(own, Some(workspace)) {
        if let Ok(file) = folder.join("SKILL.md").canonicalize() {
            found.extend(described(Provider::Gemini, file, None));
        }
    }
    for this in &mut found {
        // As Gemini does, so that they can name a file.
        let no_file = [':', '\\', '/', '<', '>', '*', '?', '"', '|'];
        this.name = this.name.replace(no_file, "-");
    }
    in_words(&mut found);
    let user = own.of(Provider::Gemini);
    let project = project.levels.first().map(|level| level.join(".gemini"));
    let mut on = true;
    // What the project says of all skills wins, and of single ones both count.
    for folder in [user, project].into_iter().flatten() {
        let settings = &plugin_sources::commented(&folder.join("settings.json"))["skills"];
        on = settings["enabled"].as_bool().unwrap_or(on);
        switch_off(&mut found, &settings["disabled"]);
    }
    found.retain(|_| on);
    found
}

/// Keeps those that an agent can be asked for in a sentence.
fn in_words(found: &mut Vec<Found>) {
    // The name goes into a sentence of the user's: no more of it than a name has.
    found.retain(|this| visible(&this.name) && this.name.chars().count() <= 64);
    for this in found {
        // The agent goes by what the skill is for, and lists these too.
        this.off = false;
    }
}

fn roots(own: &Own, agent: Provider, project: &Project) -> Vec<Root> {
    let places = own.places(agent, project).into_iter();
    places
        .map(|place| Root::of(&place, own, agent, project))
        .collect()
}

/// Codex's own rule for `$name`, which leaves the names of common variables alone.
fn dollar(name: &str) -> bool {
    let variables = [
        "PATH",
        "HOME",
        "USER",
        "SHELL",
        "PWD",
        "TMPDIR",
        "TEMP",
        "TMP",
        "LANG",
        "TERM",
        "XDG_CONFIG_HOME",
    ];
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || "_-:".contains(c))
        && !variables
            .iter()
            .any(|variable| name.eq_ignore_ascii_case(variable))
}

fn codex_form(this: &Found, alone: bool) -> Option<Form> {
    let plain = dollar(&this.name);
    if plain && alone {
        return Some(Form::Dollar);
    }
    let file = ruca_workspace::simplified_path(&this.file).to_str()?;
    let label = if plain { this.name.as_str() } else { "skill" };
    (visible(&this.name) && visible(file) && !file.contains(')')).then(|| Form::Link {
        label: label.to_owned(),
        file: file.to_owned(),
    })
}

/// What `agent` can be asked for by name in `workspace`, by name, with the skills in the folder of
/// the `bot` it is. Reads many files: not for the window's thread.
pub(crate) fn offers(
    agent: Provider,
    own: &Own,
    workspace: &Path,
    bot: impl IntoIterator<Item = PathBuf>,
) -> Vec<Offer> {
    let project = Project::of(workspace, own.home.as_deref());
    let bot = bot
        .into_iter()
        .map(|folder| Root {
            inside: vec![folder.clone()],
            folder,
        })
        .collect::<Vec<_>>();
    let mut found = match agent {
        Provider::Claude => {
            let mut found = claude(own, &project, workspace);
            // They are loaded as a plugin of this name.
            found.extend(
                bot.iter()
                    .flat_map(|bot| claude_files(bot, true, Some("ruca-bot"))),
            );
            found
        }
        Provider::Codex => codex(own, &project, workspace, bot),
        Provider::Copilot => copilot(own, &project, bot),
        Provider::OpenCode => open_code(own, &project, bot),
        Provider::Gemini => {
            let mut found = gemini(own, &project, workspace);
            let mut own = nested(Provider::Gemini, bot);
            in_words(&mut own);
            for mut this in own {
                // Make it distinct from a skill already installed under the same name.
                this.name = format!("ruca-bot:{}", this.name);
                this.review = true;
                found.push(this);
            }
            found
        }
        Provider::Unsupported => vec![],
    };
    // One file can be reached in two ways.
    let mut files = BTreeSet::new();
    found.retain(|this| files.insert(this.file.clone()));
    let home = own.home.as_ref().and_then(|home| home.canonicalize().ok());
    let top = project.top().or(project.levels.first());
    let top = top.and_then(|top| top.canonicalize().ok());
    let place = |this: &Found| {
        let at = if this.skill {
            this.file.parent()
        } else {
            Some(&*this.file)
        };
        let at = at.unwrap_or(&this.file);
        let of_project = top.as_ref().and_then(|top| at.strip_prefix(top).ok());
        let of_home = home.as_ref().and_then(|home| at.strip_prefix(home).ok());
        let text = match (of_project, of_home) {
            (Some(path), _) => crate::slash_path(path).to_string(),
            (_, Some(path)) => format!("~/{}", crate::slash_path(path)),
            _ => ruca_workspace::simplified_path(at).display().to_string(),
        };
        line(&text, PLACE).unwrap_or_default()
    };
    let mut named = BTreeMap::<String, Vec<String>>::new();
    for this in &found {
        named
            .entry(this.name.clone())
            .or_default()
            .push(place(this));
    }
    let mut taken = BTreeSet::new();
    let mut offers = vec![];
    for this in found {
        let places = &named[&this.name];
        let twice = places.len() > 1;
        let first = taken.insert(this.name.clone());
        // Codex has them all, the others take the first.
        let form = match agent {
            Provider::Codex => codex_form(&this, !twice),
            Provider::Gemini if this.review => Some(Form::Review(this.file.clone())),
            _ if !first || this.off => None,
            Provider::OpenCode | Provider::Gemini => Some(Form::Words),
            _ => Some(Form::Slash),
        };
        if let Some(form) = form {
            let place = match agent {
                // It reads them all at once, and the last one read stays.
                Provider::OpenCode => line(&places.join(" or "), 2 * PLACE).unwrap_or_default(),
                _ => place(&this),
            };
            offers.push(this.offer(form, twice, &place));
        }
    }
    offers.sort_by(|a, b| (&a.key, &a.place).cmp(&(&b.key, &b.place)));
    offers
}

#[cfg(test)]
mod tests;
