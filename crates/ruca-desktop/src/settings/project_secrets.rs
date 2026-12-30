//! Only the variable *names* travel with a project or group. A reference
//! never changes ordinary terminal launches, agents, scripts or restarts.
//! Resolve on the launch worker for a single approved local shell.
use super::{Ui, controls, egui, group, quiet};
use crate::{Desktop, Project, Store, job::Job, state::Settings, terminal::Terminal};
use ruca_sessions::chat::shell_env;
use ruca_workspace::groups::Group;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ffi::OsString, io, path::PathBuf};

pub(super) const TITLE: &str = "Shared project secrets";
const LIMIT: usize = 16;
const CHANGED: &str =
    "The project, group or terminal destination changed. Review the references again.";
type References = BTreeMap<String, Vec<Binding>>;

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Stage {
    Build,
    Runtime,
    #[default]
    Both,
}

impl Stage {
    fn label(self) -> &'static str {
        match self {
            Self::Build => "Build",
            Self::Runtime => "Runtime",
            Self::Both => "Both",
        }
    }

    fn includes(self, chosen: Self) -> bool {
        self == Self::Both || self == chosen
    }
}

/// A name can be bound to a different name on this host. There is no
/// field for a literal, a command, a file name or a remote provider.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    source: String,
    target: String,
    stage: Stage,
    required: bool,
}

impl Default for Binding {
    fn default() -> Self {
        Self {
            source: String::new(),
            target: String::new(),
            stage: Stage::Both,
            required: true,
        }
    }
}

fn name(text: &str) -> bool {
    text.len() <= 96
        && shell_env::is_name(text)
        && !text.bytes().any(|b| b.is_ascii_lowercase())
        && !shell_env::is_reserved(text)
        && ruca_workspace::redact::shown(text) == text
}

/// Reject variables which could replace programs, interpreters, command
/// arguments or Ruca's own launch settings. Only credential names qualify.
fn credential(text: &str) -> bool {
    name(text)
        && ![
            "LD_",
            "DYLD_",
            "BASH_",
            "ZSH_",
            "PROMPT_",
            "SSH_",
            "GIT_CONFIG_",
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
        && matches!(
            text.rsplit('_').next(),
            Some(
                "KEY"
                    | "TOKEN"
                    | "SECRET"
                    | "PASSWORD"
                    | "PASS"
                    | "PASSPHRASE"
                    | "CREDENTIALS"
                    | "AUTH"
                    | "ID"
                    | "USER"
                    | "USERNAME"
                    | "URL"
                    | "DSN"
                    | "CERT"
                    | "CERTIFICATE"
                    | "SIGNATURE"
            )
        )
        && !matches!(text, "USER" | "USERNAME")
}

impl Binding {
    fn valid(&self) -> bool {
        name(&self.source) && credential(&self.target)
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.target == other.target
            && (self.stage.includes(other.stage) || other.stage.includes(self.stage))
    }

    fn label(&self) -> String {
        let required = if self.required {
            "required"
        } else {
            "optional"
        };
        format!(
            "{} → {} ({}, {required})",
            self.source,
            self.target,
            self.stage.label()
        )
    }
}

fn valid(rows: &[Binding]) -> bool {
    rows.len() <= 2 * LIMIT
        && rows
            .iter()
            .enumerate()
            .all(|(at, row)| row.valid() && !rows[..at].iter().any(|prior| prior.overlaps(row)))
}

/// Snapshot all destinations and names at the click. Neither changing
/// workspaces nor joining another group can transfer the approval.
#[derive(Clone, PartialEq)]
struct Destination {
    project: Project,
    group: Option<(String, String)>,
    workspace: Option<PathBuf>,
}

impl Destination {
    fn new(project: &Project, groups: &[Group], workspace: Option<&PathBuf>) -> Self {
        Self {
            project: project.clone(),
            group: groups
                .iter()
                .find(|g| g.projects.contains(&project.path))
                .map(|g| (g.id.clone(), g.name.clone())),
            workspace: workspace.cloned(),
        }
    }

    fn scopes(&self) -> Vec<(String, String)> {
        let mut keys = vec![(
            format!("project:{}", self.project.runtime_id()),
            "This project".to_owned(),
        )];
        if let Some((id, label)) = &self.group {
            keys.push((format!("group:{id}"), format!("Group {label}")));
        }
        keys
    }

    fn rows(&self, saved: &References) -> Vec<Binding> {
        self.scopes()
            .into_iter()
            .filter_map(|(key, _)| saved.get(&key))
            .flatten()
            .cloned()
            .collect()
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Grant {
    to: Destination,
    workspace: PathBuf,
    shell: PathBuf,
    stage: Stage,
    rows: Vec<Binding>,
}

impl Grant {
    fn review(to: &Destination, stage: Stage, rows: &[Binding]) -> Option<Self> {
        let rows: Vec<_> = rows
            .iter()
            .filter(|b| b.stage.includes(stage))
            .cloned()
            .collect();
        if rows.is_empty() || !valid(&rows) {
            return None;
        }
        Some(Self {
            to: to.clone(),
            workspace: to.workspace.clone()?,
            shell: ruca_terminal::default_shell(),
            stage,
            rows,
        })
    }

    fn description(&self) -> String {
        let mut lines = format!(
            "This local terminal and all commands, startup scripts and agents it runs can read the values. Programs can print or send them. Ruca hides literal values in terminal output. Programs can still transform or store them. Stop the terminal when finished.\n\nProject {:?}\nWorkspace {:?}\nShell {:?}\n{} variables",
            self.to.project.path,
            self.workspace,
            self.shell,
            self.stage.label()
        );
        for row in &self.rows {
            lines.push('\n');
            lines.push_str(&row.label());
        }
        lines
    }

    fn check(&self, store: &Store) -> io::Result<()> {
        let project = store.get(&self.to.project.path)?;
        let current = Destination::new(&project, &store.groups()?, Some(&self.workspace));
        if current != self.to
            || ruca_workspace::program::replaced()
            || !self.shell.is_absolute()
            || self.shell != ruca_terminal::default_shell()
            || !self.shell.is_file()
            || ruca_workspace::canonical_path(&self.shell)?.starts_with(&project.path)
            || ruca_workspace::canonical_path(&self.shell)?.starts_with(&self.workspace)
            || ruca_workspace::canonical_path(&self.workspace)? != self.workspace
            || !store
                .workspaces(&project, false)?
                .iter()
                .any(|w| w.path == self.workspace)
        {
            return Err(io::Error::other(CHANGED));
        }
        Ok(())
    }

    fn open(
        self,
        store: &Store,
        sessions: &ruca_sessions::Store,
        scrollback: usize,
    ) -> io::Result<Terminal> {
        self.check(store)?;
        let worker = ruca_workspace::program::path()?;
        // No variable in argv, an editor state, a command template or a tab.
        // In particular Terminal::open normally retains launch variables
        // for a split or restart, which would repeat this consent.
        let session = resolve(
            &self.rows,
            |name| shell_env::variable(name).or_else(|| std::env::var_os(name)),
            |variables| sessions.start_project_shell(&self.workspace, variables, &worker),
        )?;
        Terminal::attach_with_scrollback(session, scrollback)
    }
}

fn resolve<T>(
    rows: &[Binding],
    mut lookup: impl FnMut(&str) -> Option<OsString>,
    start: impl FnOnce(&[(OsString, OsString)]) -> io::Result<T>,
) -> io::Result<T> {
    if rows.is_empty() || !valid(rows) {
        return Err(io::Error::other("Check the shared variable names."));
    }
    let mut variables = Vec::new();
    for row in rows {
        if let Some(value) = lookup(&row.source).filter(|v| !v.is_empty()) {
            let bytes = value.as_encoded_bytes();
            if bytes.len() > 16 * 1024 || bytes.iter().any(u8::is_ascii_control) {
                return Err(io::Error::other(format!(
                    "Use a single line up to 16 KiB without control characters for {}.",
                    row.source
                )));
            }
            variables.push((OsString::from(&row.target), value));
        } else if row.required {
            return Err(io::Error::other(format!(
                "Required variable {} is missing or empty on this computer.",
                row.source
            )));
        }
    }
    if variables.is_empty() {
        return Err(io::Error::other(
            "None of the selected variables is set on this computer.",
        ));
    }
    start(&variables)
}

impl Desktop {
    pub(super) fn open_secret_terminal(&mut self, ctx: &egui::Context, grant: Grant) {
        if self.workspace.as_ref() != Some(&grant.workspace)
            || self.project.as_ref() != Some(&grant.to.project)
        {
            self.error = Some(CHANGED.to_string());
            return;
        }
        let workspace = grant.workspace.clone();
        let (store, sessions, rows) = (
            self.store.clone(),
            self.sessions.clone(),
            self.settings.scrollback_rows,
        );
        let job = Job::start(ctx, move || grant.open(&store, &sessions, rows));
        self.queue_local_terminal(workspace, job);
        self.close_settings(ctx);
        self.page = crate::Page::Workbench;
    }
}

mod editor;
pub(super) use editor::Editor;
#[cfg(test)]
mod tests;
