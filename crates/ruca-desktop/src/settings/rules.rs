//! What one project does differently from the general settings, on its own page: Orca's Source
//! Control AI and hosted-review defaults of a repository, and its scripts beside the setup.
use super::{
    group, named, quiet, row,
    scripts::{GROUP_KEY, GroupSetup, Names, Script},
};
use crate::{
    Desktop, Project, ProjectKind, Store, controls, egui, review::custom_command, state::Settings,
};
use eframe::egui::{RichText, Ui};
use ruca_workspace::repo_hooks::Hooks;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

#[cfg(test)]
mod tests;

/// What is not there is as in the general settings.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    /// The template of an action by its key. An empty one is Ruca's own prompt alone.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    recipes: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    draft: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    open: Option<bool>,
    /// What a newer Ruca wrote here, kept for it.
    #[serde(flatten)]
    newer: serde_json::Map<String, serde_json::Value>,
}

/// What writes for Source Control: an agent and its model, or a command.
pub(crate) struct Writer<'a> {
    pub agent: &'a str,
    pub model: &'a str,
    pub command: &'a str,
}

/// The rules of the project at `path` are used in its workspaces; without one the general
/// settings are.
impl Settings {
    fn rules(&self, path: Option<&Path>) -> Option<&Rules> {
        self.project_rules.get(&*path?.to_string_lossy())
    }

    pub(crate) fn writer(&self, path: Option<&Path>) -> Writer<'_> {
        let own = self.rules(path);
        let agent = own.and_then(|own| own.agent.as_deref());
        let agent = agent.unwrap_or(&self.source_control_agent);
        let model = own.and_then(|own| own.model.as_deref());
        let command = own.and_then(|own| own.command.as_deref());
        Writer {
            agent,
            model: model.unwrap_or_else(|| self.general_model(agent)),
            command: command.unwrap_or(&self.source_control_command),
        }
    }

    /// The general model is one of the general agent's, and says nothing to another.
    fn general_model(&self, agent: &str) -> &str {
        if agent == self.source_control_agent {
            &self.source_control_model
        } else {
            ""
        }
    }

    /// The instructions of a Source Control AI action.
    pub(crate) fn recipe(&self, path: Option<&Path>, action: &str) -> Option<&str> {
        let own = self.rules(path).and_then(|own| own.recipes.get(action));
        own.or_else(|| self.action_recipes.get(action))
            .map(String::as_str)
    }

    /// Whether a new pull request is a draft, and whether its page opens once it is there.
    pub(crate) fn pull_defaults(&self, path: Option<&Path>) -> (bool, bool) {
        let own = self.rules(path);
        (
            own.and_then(|own| own.draft).unwrap_or(self.pull_as_draft),
            own.and_then(|own| own.open)
                .unwrap_or(self.open_created_pull),
        )
    }

    /// Trust is for a script of one project, and ends with it, also when the CLI removed it.
    pub(crate) fn end_trust(&mut self, projects: &[Project]) {
        let there: BTreeSet<_> = projects.iter().map(|p| p.path.to_string_lossy()).collect();
        for trusted in [
            &mut self.setup_scripts,
            &mut self.archive_scripts,
            &mut self.issue_commands,
        ] {
            trusted.retain(|key, _| key.starts_with(GROUP_KEY) || there.contains(&**key));
        }
    }

    /// Nothing of a project that was removed waits for one that is added at its path later.
    pub(crate) fn forget_rules(&mut self, project: &Path) {
        let key = &*project.to_string_lossy();
        self.project_rules.remove(key);
        self.local_archive.remove(key);
        self.issue_commands.remove(key);
    }
}

impl Desktop {
    /// The project a workspace belongs to, whose rules are used in it.
    pub(crate) fn rules_in(&self, workspace: &Path) -> Option<&Path> {
        let open = self.workspace.as_deref() == Some(workspace);
        let open = self.project.as_ref().filter(|_| open);
        let owner = || Some(self.listed_owner(workspace)?.0);
        Some(&open.or_else(owner)?.path)
    }

    /// Lends Source Control and the forms for a new pull request what the project at `path`
    /// writes them with.
    pub(crate) fn lend_writing(&mut self, ctx: &egui::Context, path: Option<&Path>) {
        let agent = self.commit_agent_in(path);
        self.review.commit_agent.clone_from(&agent);
        crate::pulls::Writing::begin_frame(ctx, agent, self.settings.pull_defaults(path));
    }
}

const ARCHIVE: Names = Names {
    what: "script",
    field: "Local archive script",
    hint: "Enter commands to run before a workspace is deleted…",
    none: "No archive script in orca.yaml.",
};
const ISSUE: Names = Names {
    what: "command",
    field: "Local issue command",
    hint: "Complete {{artifact_url}}",
    none: "No issue command in the repository.",
};

const AGENT: &str = "Source Control agent";
const MODEL: &str = "Source Control model";
const COMMAND: &str = "Custom command";
const RECIPES: &str = "Action recipes";
const DRAFT: &str = "Draft by default";
const OPEN: &str = "Open pull request after creation";
const ARCHIVE_TITLE: &str = "Archive script";
const ISSUE_TITLE: &str = "Custom GitHub issue command";
const GROUP_TITLE: &str = "Folder group setup";

/// The settings of a project's page as the searches list them, by the name drawn there, and more
/// words each is found by.
const ROWS: [(For, &[(&str, &str)]); 3] = [
    (For::All, FOR_ALL),
    (For::Git, FOR_GIT),
    (For::Group, FOR_GROUP),
];
const FOR_ALL: &[(&str, &str)] = &[
    (AGENT, "source control ai commit message provider"),
    (MODEL, "source control ai"),
    (COMMAND, "source control ai agent"),
    (RECIPES, "source control ai instructions prompt template"),
    ("Formatter command", "format on save program"),
    ("Project icon", "color emoji"),
    (
        super::project_secrets::TITLE,
        "environment variables group credentials terminal",
    ),
];
const FOR_GIT: &[(&str, &str)] = &[
    (DRAFT, "pull request defaults hosted review"),
    (OPEN, "pull request defaults hosted review browser"),
    ("Worktree location", "folder directory path"),
    (ARCHIVE_TITLE, "local script delete workspace hook"),
    (ISSUE_TITLE, "artifact_url custom hook"),
    ("Sparse checkout presets", "directories"),
    ("Setup script", "local script install hook"),
];

const FOR_GROUP: &[(&str, &str)] = &[(GROUP_TITLE, "workspace project group hook local script")];

/// The projects whose page has a row.
#[derive(Clone, Copy)]
pub(crate) enum For {
    All,
    Git,
    Group,
}

impl For {
    pub(crate) fn has(self, app: &Desktop, project: &Project) -> bool {
        match self {
            Self::All => true,
            Self::Git => project.kind == ProjectKind::Git,
            Self::Group => app
                .folder_group(project)
                .is_some_and(|group| group.parent_path.is_some()),
        }
    }
}

/// Those a project's page has.
pub(crate) fn rows(
    app: &Desktop,
    project: &Project,
) -> impl Iterator<Item = (&'static str, &'static str)> {
    let shown = ROWS.into_iter().filter(move |(of, _)| of.has(app, project));
    shown.flat_map(|(_, rows)| rows).copied()
}

/// Those that mention `wanted`, in lower case. Looked for once, not for each project.
pub(crate) fn found(wanted: &str) -> Vec<(For, &'static str)> {
    let mentions = |(name, words): &&(&str, &str)| {
        !wanted.is_empty() && (name.to_lowercase().contains(wanted) || words.contains(wanted))
    };
    ROWS.iter()
        .flat_map(|(of, rows)| {
            rows.iter()
                .filter(mentions)
                .map(move |(name, _)| (*of, *name))
        })
        .collect()
}

/// The rules on a project's page, saved with it.
#[derive(Clone, Default)]
pub(crate) struct Editor {
    pub(super) secrets: super::project_secrets::Editor,
    rules: Rules,
    dirty: bool,
    pub(super) archive: Script,
    pub(super) issue: Script,
    pub(super) group: Option<GroupSetup>,
}

impl Editor {
    /// `issue` is this profile's own issue command.
    pub(crate) fn read(
        app: &Desktop,
        project: &Project,
        hooks: Option<Result<Hooks, String>>,
        issue: Option<String>,
    ) -> Self {
        let (settings, key) = (&app.settings, &*project.path.to_string_lossy());
        let mut editor = Self {
            rules: settings
                .rules(Some(&project.path))
                .cloned()
                .unwrap_or_default(),
            group: app
                .folder_group(project)
                .and_then(|group| GroupSetup::read(&app.store, settings, &group.id)),
            ..Self::default()
        };
        if let Some(hooks) = hooks {
            editor.archive = Script::with(
                hooks.clone().map(|hooks| hooks.archive),
                settings.local_archive.get(key).cloned(),
                settings.archive_scripts.get(key),
            );
            editor.issue = issue_command(settings, project, hooks, issue);
        }
        editor
    }

    pub(super) fn dirty(&self) -> bool {
        let group = self.group.as_ref().is_some_and(|group| group.dirty);
        self.dirty || self.archive.dirty || self.issue.dirty || group
    }

    pub(super) fn validate(&self) -> io::Result<()> {
        self.archive.validate(&ARCHIVE)?;
        self.issue.validate(&ISSUE)?;
        self.group.as_ref().map_or(Ok(()), GroupSetup::validate)
    }

    /// What a save takes along. The page is unsaved again with its next edit.
    pub(super) fn submit(&mut self) -> Self {
        let sent = self.clone();
        self.dirty = false;
        for script in [&mut self.archive, &mut self.issue] {
            (script.dirty, script.typed) = (false, false);
        }
        if let Some(group) = &mut self.group {
            (group.dirty, group.typed) = (false, false);
        }
        sent
    }

    /// The save failed: what it took along is unsaved still.
    pub(super) fn take_back(&mut self, sent: &Self) {
        self.dirty |= sent.dirty;
        for (script, sent) in [
            (&mut self.archive, &sent.archive),
            (&mut self.issue, &sent.issue),
        ] {
            script.dirty |= sent.dirty;
            script.typed |= sent.typed;
        }
        if let (Some(group), Some(sent)) = (&mut self.group, &sent.group) {
            group.dirty |= sent.dirty;
            group.typed |= sent.typed;
        }
    }

    /// Saves what the CLI and paired devices know too. Only what was edited here, as another
    /// window or the CLI can have changed the rest since the page was opened.
    pub(super) fn save(&self, store: &Store, project: &Path) -> io::Result<()> {
        if self.issue.typed {
            store.set_issue_command(project, self.issue.local.clone())?;
        }
        self.group
            .as_ref()
            .map_or(Ok(()), |group| group.save(store))
    }

    pub(super) fn apply(&self, settings: &mut Settings, project: &Project) {
        let key = project.path.to_string_lossy().into_owned();
        if self.dirty {
            settings.project_rules.remove(&key);
            if self.rules != Rules::default() {
                let rules = self.rules.clone();
                settings.project_rules.insert(key.clone(), rules);
            }
        }
        let local = Some(&mut settings.local_archive);
        self.archive
            .apply(local, &mut settings.archive_scripts, &key);
        self.issue.apply(None, &mut settings.issue_commands, &key);
        if let Some(group) = &self.group {
            group.apply(settings);
        }
    }

    pub(super) fn show_ai(&mut self, ui: &mut Ui, settings: &Settings, able: &[&str]) {
        let before = self.rules.clone();
        let rules = &mut self.rules;
        group(ui, "Source Control AI", |ui| {
            quiet(
                ui,
                "What Settings → Git & Source Control sets for every project, and what this one does differently. In a workspace over several repositories, each uses its own.",
            );
            let general = agent_name(&settings.source_control_agent);
            let general = format!("As in general settings ({general})");
            row(ui, AGENT, "", |ui| {
                // As wide as its longest text, which a combo box does not wrap for.
                if ui.available_size_before_wrap().x < 300.0 {
                    ui.end_row();
                }
                let shown = rules.agent.as_deref().map(agent_name);
                let combo = egui::ComboBox::from_id_salt("project-source-control-agent")
                    .selected_text(shown.unwrap_or(&general));
                combo.show_ui(ui, |ui| {
                    ui.selectable_value(&mut rules.agent, None, &general);
                    for id in ["", custom_command::CHOICE].iter().chain(able) {
                        let own = Some((*id).to_owned());
                        ui.selectable_value(&mut rules.agent, own, agent_name(id));
                    }
                });
            });
            let agent = rules.agent.as_deref();
            let general = settings.general_model(agent.unwrap_or(&settings.source_control_agent));
            own_text(ui, MODEL, &mut rules.model, general, "the agent's own", 1);
            let general = &settings.source_control_command;
            own_text(ui, COMMAND, &mut rules.command, general, "none", 1);
            quiet(ui, "Runs when the Source Control agent is Custom command.");
            controls::rule(ui);
            let header = egui::CollapsingHeader::new(RichText::new(RECIPES).size(14.0));
            controls::section(ui, header, "project-recipes", |ui| {
                quiet(
                    ui,
                    "Use {basePrompt} where Ruca's own prompt goes; leave an own one empty for the prompt alone.",
                );
                for (key, title) in crate::recipes::ACTIONS {
                    let general = settings.recipe(None, key).unwrap_or_default();
                    let mut own = rules.recipes.remove(key);
                    own_text(ui, title, &mut own, general, "Ruca's own prompt", 2);
                    if let Some(own) = own {
                        rules.recipes.insert(key.to_owned(), own);
                    }
                }
            });
        });
        self.dirty |= self.rules != before;
    }

    pub(super) fn show_pulls(&mut self, ui: &mut Ui, settings: &Settings) {
        let (draft, open) = settings.pull_defaults(None);
        group(ui, "Pull request defaults", |ui| {
            for (title, general, own) in [
                (DRAFT, draft, &mut self.rules.draft),
                (OPEN, open, &mut self.rules.open),
            ] {
                let general = if general { "on" } else { "off" };
                let general = format!("As in general settings ({general})");
                let choices = [(None, &*general), (Some(true), "On"), (Some(false), "Off")];
                let chosen = row(ui, title, "", |ui| controls::segmented(ui, *own, &choices));
                if let Some(chosen) = chosen {
                    (*own, self.dirty) = (chosen, true);
                }
            }
        });
    }

    pub(super) fn show_archive(&mut self, ui: &mut Ui) {
        group(ui, ARCHIVE_TITLE, |ui| {
            quiet(
                ui,
                "It runs in a workspace before that is deleted, and only if it is ticked in the dialog that deletes it. A local script runs instead of the repository's.",
            );
            self.archive.show(ui, &ARCHIVE);
        });
    }

    pub(super) fn show_issue(&mut self, ui: &mut Ui) {
        group(ui, ISSUE_TITLE, |ui| {
            quiet(
                ui,
                "Runs in a terminal of its own in a workspace that is created from a GitHub or GitLab issue, once you agree to it there. Use {{artifact_url}} for the issue's address and {{issue}} for its number. A local command, which ruca repo settings and paired devices can also set, runs instead of the repository's.",
            );
            self.issue.show(ui, &ISSUE);
        });
    }

    pub(super) fn show_group(&mut self, ui: &mut Ui) {
        if let Some(setup) = &mut self.group {
            group(ui, GROUP_TITLE, |ui| {
                quiet(
                    ui,
                    &format!(
                        "Runs in the group's folder when a folder workspace is added to {}. It is the same for every project of the group.",
                        setup.group.name
                    ),
                );
                setup.show(ui);
            });
        }
    }
}

/// The issue command of a project: this profile's `own`, or else the repository's.
pub(crate) fn issue_command(
    settings: &Settings,
    project: &Project,
    hooks: Result<Hooks, String>,
    own: Option<String>,
) -> Script {
    let shared = hooks.map(|hooks| hooks.shared_issue_command);
    let reviewed = settings
        .issue_commands
        .get(&*project.path.to_string_lossy());
    Script::with(shared, own, reviewed)
}

fn agent_name(id: &str) -> &str {
    match id {
        "" => "Use default agent",
        custom_command::CHOICE => "Custom command",
        id => id,
    }
}

/// A text as in the general settings, or the project's own, which starts out as that.
fn own_text(
    ui: &mut Ui,
    title: &str,
    own: &mut Option<String>,
    general: &str,
    nothing: &str,
    rows: usize,
) {
    let choices = [(false, "As in general settings"), (true, "Own")];
    let chosen = row(ui, title, "", |ui| {
        controls::segmented(ui, own.is_some(), &choices)
    });
    if let Some(mine) = chosen {
        *own = mine.then(|| general.to_owned());
    }
    match own {
        Some(text) => {
            let field = match rows {
                1 => egui::TextEdit::singleline(text),
                _ => egui::TextEdit::multiline(text),
            };
            let field = field
                .hint_text(nothing)
                .desired_rows(rows)
                .desired_width(f32::INFINITY);
            named(ui.add(field), title);
        }
        None if general.trim().is_empty() => quiet(ui, nothing),
        None => quiet(ui, general),
    }
}
