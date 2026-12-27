//! The scripts of a project's page: the repository's own, or one of this computer in its place.
//! Only a text that was reviewed as it is runs without being asked about.
use super::{
    named,
    setup::{Policy, script_preview},
};
use crate::{SetupChoice, controls, egui, state::Settings, theme};
use ruca_workspace::{
    Store,
    groups::{
        Group,
        policy::{self, CommandSource, RunPolicy},
    },
    repo_hooks::CommandText,
};
use std::{collections::BTreeMap, io};

const LIMIT: usize = 64 * 1024;

/// What a script is called where it is chosen.
pub(super) struct Names {
    pub what: &'static str,
    /// The name of the field, for a screen reader.
    pub field: &'static str,
    pub hint: &'static str,
    pub none: &'static str,
}

/// The text field of a script, which the CLI or a paired device may have written. Whether it was
/// edited.
fn edit(ui: &mut egui::Ui, names: &Names, text: &mut String) -> bool {
    let field = egui::TextEdit::multiline(text)
        .font(egui::TextStyle::Monospace)
        .desired_rows(4)
        .desired_width(f32::INFINITY)
        .hint_text(names.hint);
    let edited = named(ui.add(field), names.field).changed();
    // The field draws nothing where they are.
    if crate::chat::hidden::reveal(text) != text.replace("\r\n", "\n") {
        ui.weak(format!("This {} has hidden characters:", names.what));
        script_preview(ui, names.field, text);
    }
    edited
}

/// Which of the two runs, and its text. Whether that changed.
pub(super) fn choose(
    ui: &mut egui::Ui,
    names: &Names,
    local: &mut Option<String>,
    shared: Option<(&str, &str)>,
    error: Option<&str>,
) -> bool {
    let mut own = local.is_some();
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut own, false, format!("Repository {}", names.what));
        ui.selectable_value(&mut own, true, format!("Local {}", names.what));
    });
    let switched = own != local.is_some();
    if switched {
        *local = own.then(|| shared.map(|(_, text)| text.to_owned()).unwrap_or_default());
    }
    if let Some(text) = local {
        return edit(ui, names, text) || switched;
    }
    match shared {
        Some((source, text)) => {
            ui.weak(source);
            script_preview(ui, names.field, text);
        }
        None => match error {
            Some(error) => {
                ui.colored_label(theme::palette(ui.ctx()).destructive, error);
            }
            None => {
                ui.weak(names.none);
            }
        },
    }
    switched
}

/// Keeps what is there now, and nothing of before.
fn put(kept: &mut BTreeMap<String, String>, key: &str, now: Option<&str>) {
    match now {
        Some(now) => kept.insert(key.to_owned(), now.to_owned()),
        None => kept.remove(key),
    };
}

/// An archive script or an issue command.
#[derive(Clone, Default)]
pub(crate) struct Script {
    shared: Option<CommandText>,
    pub(super) local: Option<String>,
    /// This very text was reviewed.
    pub(super) always: bool,
    error: Option<String>,
    /// Edited since it was read or saved, and the local text itself.
    pub(super) dirty: bool,
    pub(super) typed: bool,
}

impl Script {
    pub(crate) fn with(
        shared: Result<Option<CommandText>, String>,
        local: Option<String>,
        reviewed: Option<&String>,
    ) -> Self {
        let mut script = Self {
            local,
            ..Self::default()
        };
        match shared {
            Ok(shared) => script.shared = shared,
            Err(error) => script.error = Some(error),
        }
        script.always = reviewed.is_some_and(|text| script.text() == Some(text));
        script
    }

    pub(super) fn text(&self) -> Option<&str> {
        let shared = || self.shared.as_ref().map(|script| &*script.content);
        let text = self.local.as_deref().or_else(shared)?.trim();
        (!text.is_empty()).then_some(text)
    }

    /// The script as a dialog offers it.
    pub(crate) fn choice(&self) -> Option<SetupChoice> {
        let shared = self.shared.as_ref().map(|script| script.source);
        let source = match self.local {
            Some(_) => "local settings",
            None => shared?,
        };
        Some(SetupChoice {
            script: self.text()?.to_owned(),
            source,
            run: self.always,
            trust: self.always,
            wait: false,
            seen: false,
        })
    }

    pub(super) fn validate(&self, names: &Names) -> io::Result<()> {
        check(self.local.as_deref(), names)
    }

    /// Keeps the local text and the review of the one that runs.
    pub(super) fn apply(
        &self,
        local: Option<&mut BTreeMap<String, String>>,
        reviewed: &mut BTreeMap<String, String>,
        key: &str,
    ) {
        if !self.dirty {
            return;
        }
        if let Some(local) = local {
            put(local, key, self.local.as_deref().map(str::trim));
        }
        put(reviewed, key, self.text().filter(|_| self.always));
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, names: &Names) {
        let shared = self.shared.as_ref();
        let shared = shared.map(|script| (script.source, &*script.content));
        let error = self.error.as_deref();
        if choose(ui, names, &mut self.local, shared, error) {
            (self.dirty, self.typed, self.always) = (true, true, false);
        }
        let mut policy = if self.always {
            Policy::Always
        } else {
            Policy::Ask
        };
        if policies(ui, names.what, self.text().is_some(), false, &mut policy) {
            (self.dirty, self.always) = (true, policy == Policy::Always);
        }
        if let Err(error) = self.validate(names) {
            let p = theme::palette(ui.ctx());
            ui.colored_label(p.destructive, error.to_string());
        }
    }
}

fn check(local: Option<&str>, names: &Names) -> io::Result<()> {
    let bad = |text: &str| text.trim().is_empty() || text.len() > LIMIT || text.contains('\0');
    if local.is_some_and(bad) {
        return Err(io::Error::other(format!(
            "Enter a local {0} of up to 64 KiB or choose the repository {0}.",
            names.what
        )));
    }
    Ok(())
}

/// When the script runs without being asked about. Whether that changed.
fn policies(ui: &mut egui::Ui, what: &str, there: bool, never: bool, now: &mut Policy) -> bool {
    let before = *now;
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(now, Policy::Ask, "Ask each time");
        ui.add_enabled_ui(there, |ui| {
            ui.selectable_value(now, Policy::Always, format!("Always for this {what}"));
        });
        if never {
            ui.selectable_value(now, Policy::Never, "Never");
        }
    });
    if !cfg!(unix) {
        ui.weak(format!("The {what} requires a POSIX shell on this host."));
    }
    *now != before
}

const GROUP: Names = Names {
    what: "script",
    field: "Local folder group setup",
    hint: "Enter commands to run for a new folder workspace…",
    none: "No setup script in the orca.yaml of the group's folder.",
};

/// What sets up the folder workspaces of a project group. The group keeps it, for the CLI and
/// paired devices too; which text was reviewed is this window's to keep.
#[derive(Clone)]
pub(crate) struct GroupSetup {
    pub(crate) group: Group,
    shared: String,
    source: CommandSource,
    local: String,
    policy: Policy,
    error: Option<String>,
    /// Edited since it was read or saved, and the script itself.
    pub(super) dirty: bool,
    pub(super) typed: bool,
}

/// What the key of a group's reviewed setup begins with, and no project's path does.
pub(super) const GROUP_KEY: &str = "group:";

pub(crate) fn group_key(id: &str) -> String {
    format!("{GROUP_KEY}{id}")
}

impl GroupSetup {
    /// As it is stored now. None for a group without a folder.
    pub(crate) fn read(store: &Store, settings: &Settings, id: &str) -> Option<Self> {
        let group = store.group_catalog().ok()?.remove(id)?;
        group.parent_path.as_ref()?;
        let hooks = group.hook_settings.as_ref();
        let (shared, error) = match store.group_hooks(id) {
            Ok(hooks) => (hooks.setup.map(|script| script.content), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let mut setup = Self {
            shared: shared.unwrap_or_default(),
            source: policy::command_source(hooks),
            local: hooks.map(|h| h.scripts.setup.clone()).unwrap_or_default(),
            policy: Policy::Ask,
            error,
            dirty: false,
            typed: false,
            group,
        };
        let hooks = setup.group.hook_settings.as_ref();
        let reviewed = settings.setup_scripts.get(&group_key(id));
        if hooks.and_then(|h| h.setup_run_policy) == Some(RunPolicy::SkipByDefault) {
            setup.policy = Policy::Never;
        } else if reviewed.is_some() && setup.runs().map(|(_, text)| text).as_ref() == reviewed {
            setup.policy = Policy::Always;
        }
        Some(setup)
    }

    fn runs(&self) -> Option<(&'static str, String)> {
        policy::setup(&self.shared, self.source, &self.local)
    }

    /// The script as the dialog for a new folder workspace offers it.
    pub(crate) fn choice(&self) -> Option<SetupChoice> {
        let (source, script) = self.runs().filter(|_| self.policy != Policy::Never)?;
        let always = self.policy == Policy::Always;
        Some(SetupChoice {
            script,
            source: match source {
                "both" => "orca.yaml and local settings",
                "local" => "local settings",
                _ => "orca.yaml",
            },
            run: always,
            trust: always,
            wait: false,
            seen: false,
        })
    }

    pub(super) fn validate(&self) -> io::Result<()> {
        let local = self.source != CommandSource::SharedOnly;
        check(local.then_some(&*self.local), &GROUP)
    }

    pub(super) fn save(&self, store: &Store) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let run = match self.policy {
            Policy::Ask => RunPolicy::Ask,
            Policy::Always => RunPolicy::RunByDefault,
            Policy::Never => RunPolicy::SkipByDefault,
        };
        let script = self.typed.then(|| (self.source, self.local.trim()));
        store.set_group_setup(&self.group.id, script, run).map(drop)
    }

    pub(super) fn apply(&self, settings: &mut Settings) {
        if self.dirty {
            let always = self.policy == Policy::Always;
            let runs = self.runs().filter(|_| always).map(|(_, text)| text);
            let key = group_key(&self.group.id);
            put(&mut settings.setup_scripts, &key, runs.as_deref());
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        let sources = [
            (CommandSource::SharedOnly, "Group folder's script"),
            (CommandSource::LocalOnly, "Local script"),
            (CommandSource::RunBoth, "Both"),
        ];
        let mut changed = false;
        if let Some(source) = controls::segmented(ui, self.source, &sources) {
            (self.source, changed) = (source, true);
        }
        if self.source != CommandSource::LocalOnly {
            if self.shared.is_empty() {
                ui.weak(GROUP.none);
            } else {
                ui.weak("orca.yaml");
                script_preview(ui, "group-setup", &self.shared);
            }
        }
        if self.source != CommandSource::SharedOnly {
            changed |= edit(ui, &GROUP, &mut self.local);
        }
        self.typed |= changed;
        if changed && self.policy == Policy::Always {
            self.policy = Policy::Ask;
        }
        let there = self.runs().is_some();
        changed |= policies(ui, GROUP.what, there, true, &mut self.policy);
        self.dirty |= changed;
        let p = theme::palette(ui.ctx());
        if let Some(error) = &self.error {
            ui.colored_label(p.destructive, error);
        }
        if let Err(error) = self.validate() {
            ui.colored_label(p.destructive, error.to_string());
        }
    }
}
