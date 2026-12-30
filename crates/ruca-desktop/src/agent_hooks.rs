//! Orca's Agent status hooks: entries in a terminal agent's own config that say when it works,
//! waits for the user or is done. [`ruca_sessions::agent_report`] is what they run and how a
//! terminal hears of it.
// Another agent needs its events here, its config's place, and its name in `AGENTS` there.

mod codex;
mod config;
mod copilot;
mod gemini;
pub(crate) mod trust;

use crate::{Desktop, egui, job::Job, settings};
use ruca_sessions::agent_report::{self, State};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) const LABEL: &str = "Agent status hooks";
pub(crate) const CODEX_NAMES: &str = codex::LABEL;
const CLAUDE: &str = "claude";
const COPILOT: &str = "copilot";
const GEMINI: &str = "gemini";
const CODEX: &str = "codex";
/// Those whose config Ruca adds hooks to, in the order of the arrays below.
const HOOKED: [&str; 4] = [CLAUDE, COPILOT, GEMINI, CODEX];
const OPENCODE: &str = "opencode";

type Version = (u32, u32, u32);

struct Event {
    agent: &'static str,
    name: &'static str,
    /// The first release that knows it. Older ones refuse the whole file over it.
    since: Version,
    matcher: Option<&'static str>,
    state: State,
}

const fn claude(
    name: &'static str,
    since: Version,
    matcher: Option<&'static str>,
    state: State,
) -> Event {
    Event {
        agent: CLAUDE,
        name,
        since,
        matcher,
        state,
    }
}

const CLAUDE_EVENTS: &[Event] = &[
    // Not after a compaction, which happens in the middle of a turn. `/branch` is a fork.
    claude(
        "SessionStart",
        (1, 0, 62),
        Some("startup|resume|clear|fork"),
        State::Idle,
    ),
    claude("UserPromptSubmit", (1, 0, 53), None, State::Working),
    claude(
        "PreToolUse",
        (1, 0, 23),
        Some("AskUserQuestion|ExitPlanMode"),
        State::Waiting,
    ),
    claude("PermissionRequest", (2, 0, 45), Some("*"), State::Waiting),
    claude("Elicitation", (2, 1, 63), Some("*"), State::Waiting),
    claude("ElicitationResult", (2, 1, 63), Some("*"), State::Working),
    // Asked again while nobody answers: a tool that ran beside the question hid it.
    claude(
        "Notification",
        (2, 1, 0),
        Some("permission_prompt|elicitation_dialog"),
        State::Waiting,
    ),
    claude("PostToolUse", (1, 0, 23), Some("*"), State::Working),
    // Also after a request Claude refused itself or a tool that failed.
    claude("PostToolBatch", (2, 1, 118), None, State::Working),
    claude("Stop", (1, 0, 31), None, State::Done),
    claude("StopFailure", (2, 1, 78), None, State::Done),
];

/// Orca's floor for a release that does not say which it is.
const UNKNOWN: Version = (1, 0, 64);

/// Puts the hooks for this release into `root`'s config, or takes them all out.
fn apply(root: &Path, on: bool, version: Option<Version>) -> io::Result<()> {
    let path = root.join("settings.json");
    let edited = config::update(&path, |text| {
        config::edit(text, CLAUDE_EVENTS, |event| {
            let known = event.since <= version.unwrap_or(UNKNOWN);
            // What a release that did say got stays when it cannot be asked.
            (!on || known || version.is_some()).then_some(on && known)
        })
    });
    explain(edited, &path, on)
}

fn explain(edited: io::Result<()>, path: &Path, on: bool) -> io::Result<()> {
    edited.map_err(|e| {
        let path = path.display();
        let kind = if on { "added to" } else { "taken out of" };
        io::Error::other(format!(
            "The hooks were not {kind} {path}, which was left as it is: {e}. Repair the file \
             or take its comments out, then turn this off and on again."
        ))
    })
}

fn version(program: &Path) -> Option<Version> {
    let mut command = Command::new(program);
    // As in a terminal: its launcher may look for its runtime there.
    if let Some(path) = ruca_terminal::agents::search_path() {
        command.env("PATH", path);
    }
    let mut child = command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // macOS checks a new program for many seconds before it first runs.
    let until = Instant::now() + Duration::from_secs(30);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut said = String::new();
    let out = child.stdout.take()?;
    out.take(4096).read_to_string(&mut said).ok()?;
    parse(&said)
}

/// Only from Claude's own line: a launcher in its place says its own version.
fn parse(said: &str) -> Option<Version> {
    let own = regex::Regex::new(r"(\d+)\.(\d+)\.(\d+)\S* \(Claude Code\)").unwrap();
    let found = own.captures(said)?;
    let part = |at: usize| found[at].parse().ok();
    Some((part(1)?, part(2)?, part(3)?))
}

/// Tests must never reach the config of the machine they run on.
#[cfg(test)]
fn refuse_real(path: &Path) -> io::Result<()> {
    let real = [".claude", ".claude.json", ".codex", ".copilot", ".gemini"]
        .iter()
        .filter_map(|name| Some(std::env::home_dir()?.join(name)));
    let moved = [
        "CLAUDE_CONFIG_DIR",
        "CODEX_HOME",
        "COPILOT_HOME",
        "GEMINI_CLI_HOME",
    ]
    .iter()
    .filter_map(|name| std::env::var_os(name).map(PathBuf::from));
    if real.chain(moved).any(|root| path.starts_with(root)) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct Hooks {
    /// The config folders of the [`HOOKED`] agents. Nothing is written before the window
    /// opened, nor in a test that names none.
    roots: [Option<PathBuf>; 4],
    applied: [Option<bool>; 4],
    /// Whether the plugin of OpenCode was last put into the profile or taken out.
    plugin: Option<bool>,
    job: Option<Job<()>>,
    problem: Option<String>,
}

impl Hooks {
    /// Off at the start leaves the config alone, as another profile may use the hooks, unless
    /// this one was closed before it had taken them out.
    pub(crate) fn start(&mut self, on: [bool; 4], profile: &Path) {
        use crate::terminal::home_folder;
        self.roots = [
            home_folder(Some("CLAUDE_CONFIG_DIR"), ".claude"),
            home_folder(Some("COPILOT_HOME"), ".copilot"),
            // Gemini takes this one for the home folder.
            home_folder(Some("GEMINI_CLI_HOME"), "").map(|home| home.join(".gemini")),
            home_folder(Some("CODEX_HOME"), ".codex"),
        ];
        let left = !on.contains(&true) && agent_report::has_script(profile);
        self.applied = on.map(|on| (!on && !left).then_some(false));
        // Turning off unrelated hooks never rewrites a Codex config that
        // this profile did not opt into.
        if !on[3] {
            self.applied[3] = Some(false);
        }
    }

    /// Lets a change that was just asked for end before the app does.
    pub(crate) fn finish(&self) {
        if let Some(job) = &self.job {
            job.settle(Duration::from_secs(2));
        }
    }
}

impl Desktop {
    pub(crate) fn wants_agent_hooks(&self) -> [bool; 4] {
        let hidden = &self.agent_preferences.disabled_tui_agents;
        HOOKED.map(|agent| {
            self.settings.agent_status_hooks
                && !hidden.contains(agent)
                && (agent != CODEX || self.settings.follow_codex_threads)
        })
    }

    /// Brings the agents' config in line with the setting, off the UI thread.
    pub(crate) fn sync_agent_hooks(&mut self, ctx: &egui::Context) {
        let on = self.wants_agent_hooks();
        let hooks = &mut self.agent_hooks;
        if hooks.roots.iter().all(Option::is_none) {
            return;
        }
        if let Some(job) = &hooks.job {
            let Some(done) = job.poll() else { return };
            hooks.job = None;
            hooks.problem = done.err().map(|e| e.to_string());
        }
        let plugin = self.settings.agent_status_hooks
            && !self
                .agent_preferences
                .disabled_tui_agents
                .contains(OPENCODE);
        if hooks.plugin != Some(plugin) {
            hooks.plugin = Some(plugin);
            let profile = self.store.profile_dir().to_owned();
            hooks.job = Some(Job::start(ctx, move || {
                agent_report::set_plugin(&profile, plugin)
            }));
            return;
        }
        let mut due = Vec::new();
        for (at, agent) in HOOKED.into_iter().enumerate() {
            if hooks.applied[at] == Some(on[at]) {
                continue;
            }
            let named = self.settings.agent_paths.get(agent).map(|path| path.trim());
            let named = named.filter(|path| !path.is_empty()).map(PathBuf::from);
            let program = named.or_else(|| {
                let found = self.installed_agents.iter().find(|a| a.id == agent)?;
                Some(found.executable.clone())
            });
            // Orca adds no hooks for an agent that is not there. It can turn up later.
            if on[at] && program.is_none() {
                continue;
            }
            if let Some(root) = hooks.roots[at].clone() {
                hooks.applied[at] = Some(on[at]);
                due.push((agent, root, on[at], program));
            }
        }
        if due.is_empty() {
            return;
        }
        let script = hooks.applied.contains(&Some(true));
        let profile = self.store.profile_dir().to_owned();
        hooks.job = Some(Job::start(ctx, move || {
            // First: without it the hooks do nothing, whatever becomes of the config.
            agent_report::set_script(&profile, script)?;
            // One agent's broken config is no reason to leave out the next.
            let problems: Vec<String> = due
                .into_iter()
                .filter_map(|(agent, root, on, program)| {
                    let done = match (agent, program) {
                        _ if !on && matches!(fs::exists(&root), Ok(false)) => Ok(()),
                        (COPILOT, _) => copilot::apply(&root, on),
                        (GEMINI, _) => gemini::apply(&root, on),
                        (CODEX, _) => codex::apply(&root, on),
                        (_, Some(claude)) if on => apply(&root, true, version(&claude)),
                        _ => apply(&root, false, None),
                    };
                    done.err().map(|e| e.to_string())
                })
                .collect();
            if problems.is_empty() {
                Ok(())
            } else {
                Err(io::Error::other(problems.join("\n")))
            }
        }));
    }

    pub(crate) fn agent_hook_settings(&mut self, ui: &mut egui::Ui) {
        crate::controls::switch_row(ui, &mut self.settings.agent_status_hooks, LABEL);
        let [claude, copilot, gemini, codex] = &self.agent_hooks.roots;
        let folder = |root: &Option<PathBuf>, usual: &str| {
            root.as_ref()
                .map_or(usual.to_owned(), |root| root.display().to_string())
        };
        let claude = folder(claude, "~/.claude");
        let copilot = folder(copilot, "~/.copilot");
        let gemini = folder(gemini, "~/.gemini");
        settings::quiet(
            ui,
            &format!(
                "Show when agents are working, waiting or done. For this Ruca adds its own \
                 entries to the hooks in {claude}/settings.json and {gemini}/settings.json, and \
                 a file of its own, {copilot}/hooks/ruca.json. In Ruca’s terminals they tell \
                 Ruca what Claude Code, Gemini and Copilot are doing and in which conversation, \
                 never what you or they wrote. Elsewhere they do nothing. Turning this off \
                 removes them for every Ruca profile. OpenCode started in a new terminal gets a \
                 plugin of Ruca’s that does the same, without a config change. Codex says it by \
                 itself, also with this off."
            ),
        );
        let codex = folder(codex, "~/.codex");
        ui.add_enabled_ui(self.settings.agent_status_hooks, |ui| {
            crate::controls::switch_row(ui, &mut self.settings.follow_codex_threads, codex::LABEL);
            settings::quiet(ui, &format!(
                "To follow titles and show the last conversation in a terminal, Ruca adds its own hooks to {codex}/hooks.json. They report the session ID. Review them in Codex if asked. Turn this off to remove those entries."
            ));
        });
        if let Some(problem) = &self.agent_hooks.problem {
            ui.colored_label(ui.visuals().warn_fg_color, problem);
        }
    }
}

#[cfg(test)]
mod tests;
