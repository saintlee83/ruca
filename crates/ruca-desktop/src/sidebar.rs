//! The left sidebar: app header, navigation, projects with their worktree cards, and the toolbar.

mod agents;
mod along;
mod card_drop;
pub(crate) mod cleanup;
pub(crate) mod display;
mod options;
pub(crate) mod picked;
mod sections;
mod visibility;
pub(crate) use along::KeptBranch;
pub(crate) use card_drop::Placement;
pub(crate) use deletion::{Deletion, Look};
use sections::{Lane, Section};
#[cfg(test)]
mod child_tests;
mod deletion;
#[cfg(test)]
mod drop_tests;
mod folder;
mod force_delete;
mod lineage;
mod listings;
pub(crate) mod marks;
pub(crate) mod project_badges;
mod recent_tabs;
mod saves;
pub(crate) mod sleeping;
use lineage::nest;
use project_badges::monogram;
pub(crate) use recent_tabs::{RecentTabs, TabTarget};
pub(crate) use saves::{AfterSave, END_LIMIT, Save};

use crate::activity::ThreadKey;
use crate::controls::{self, RowFill};
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::navigation::Navigation;
use crate::shortcuts::{self, Command};
use crate::state::workspaces::{Group, Sort};
use crate::tabs::Tab;
use crate::theme::{self, HEADER_HEIGHT, Palette};
use crate::updates;
use crate::{Desktop, Form};
use eframe::egui::{
    self, Align, Align2, Color32, Frame, Key, Label, Layout, Margin, Rect, Response, RichText,
    Sense, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use ruca_workspace::formatter::Formatter;
use ruca_workspace::github::PullRequest;
use ruca_workspace::lineage::Removal;
use ruca_workspace::workspace_meta::Metadata;
use ruca_workspace::workspace_meta::Patch;
use ruca_workspace::workspace_meta::PullLink;
use ruca_workspace::{Project, ProjectKind, Store, Workspace};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// Orca's settings page of one project as it is edited: its name, the branch new worktrees
/// start from, its formatter and its sparse checkout presets, each name with its directories
/// one per line.
pub(crate) struct ProjectPage {
    pub icon: marks::Editor,
    pub setup: crate::settings::setup::Editor,
    pub mcp: crate::settings::mcp::Configs,
    pub project: Project,
    pub name: String,
    pub base: String,
    pub base_picker: crate::settings::worktree_base::Picker,
    pub formatter: FormatterFields,
    pub presets: Vec<(String, String)>,
    /// Orca's worktree shared paths, saved as each is added or removed, and the one typed.
    pub shared: Vec<String>,
    pub adding: String,
    /// The fields as they were read or last saved.
    pub saved: Option<crate::settings::project::Fields>,
    /// Orca's Agent folder trust, saved as it is chosen.
    #[cfg(unix)]
    pub agents_ask_trust: bool,
}

/// A project's formatter as its settings page edits it. The arguments are separated by
/// spaces, the patterns of the files it is for by lines.
#[derive(Clone, Default)]
pub(crate) struct FormatterFields {
    pub program: String,
    pub arguments: String,
    pub include: String,
    /// The program on disk is not the one that was chosen.
    pub changed: bool,
}

impl FormatterFields {
    pub(crate) fn of(chosen: Formatter) -> Self {
        let now = std::fs::File::open(&chosen.program).and_then(|file| Formatter::hash(&file));
        Self {
            program: chosen.program.display().to_string(),
            arguments: chosen.args.join(" "),
            include: chosen.include.join("\n"),
            changed: now.ok().as_ref() != Some(&chosen.sha256),
        }
    }

    /// The formatter the fields ask for, with the program as it is on disk now.
    // shortcut: arguments and patterns are split at spaces, give them quoting when one needs a space.
    pub(crate) fn chosen(&self) -> io::Result<Option<Formatter>> {
        let words = |text: &str| {
            text.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let (program, include) = (self.program.trim(), words(&self.include));
        if program.is_empty() {
            return Ok(None);
        }
        if include.is_empty() {
            return Err(io::Error::other(
                "Name the files the formatter is for, such as **/*.rs.",
            ));
        }
        Formatter::selected(Path::new(program), words(&self.arguments), include).map(Some)
    }
}

/// A question the sidebar asks before it changes a workspace or a project.
pub(crate) enum Prompt {
    Sleep(sleeping::Plan),
    Folder(Box<folder::FolderForm>),
    Visibility(Box<visibility::Visibility>),
    Notes(Box<crate::activity::Notes>),
    Details {
        workspace: Workspace,
        name: String,
        status: String,
        comment: String,
    },
    /// The removal as planned by the store. One that is not removable explains why, with a
    /// forced deletion where that may override it. Then what may go along.
    Delete(
        Removal,
        Option<Box<force_delete::ForceDelete>>,
        Box<along::Along>,
    ),
    RemoveProject(Project),
    DeleteQuickCommand(crate::state::QuickCommand),
    /// A file or a folder to create in `directory` of `workspace`. A file for the plus menu
    /// opens in the `second` group or the first.
    Create {
        workspace: PathBuf,
        second: Option<bool>,
        directory: PathBuf,
        folder: bool,
        name: String,
    },
    /// An entry of `workspace` to give another name.
    Rename {
        workspace: PathBuf,
        path: PathBuf,
        name: String,
    },
    /// Orca's Rename group, by the group's id.
    RenameGroup {
        id: String,
        name: String,
    },
    /// An entry of `workspace` to move into another of its folders.
    Move {
        workspace: PathBuf,
        path: PathBuf,
        folder: String,
    },
    /// An entry of `workspace` to move to the system trash.
    Trash {
        workspace: PathBuf,
        path: PathBuf,
    },
    /// Orca's batch delete: the selected entries, to the system trash together.
    TrashMany {
        workspace: PathBuf,
        paths: Vec<PathBuf>,
    },
}

/// What a card's or a project's menu asked for, carried out after the list is drawn.
enum Request {
    Details(Workspace),
    Delete(PathBuf),
    RemoveProject(Project),
    Settings(Project),
}

pub(crate) const REVEAL: &str = if cfg!(target_os = "macos") {
    "Reveal in Finder"
} else {
    "Show in file manager"
};

/// Shows the folder, or the file in its folder, in the system's file manager.
pub(crate) fn reveal(ctx: &egui::Context, path: &Path) {
    let file = path.is_file();
    let mut command;
    if cfg!(target_os = "macos") {
        command = std::process::Command::new("open");
        if file {
            command.arg("-R");
        }
        command.arg(path);
    } else if cfg!(windows) {
        command = std::process::Command::new("explorer");
        if file {
            command.arg(format!("/select,{}", path.display()));
        } else {
            command.arg(path);
        }
    } else {
        // Nothing portable selects a file there: its folder opens.
        command = std::process::Command::new("xdg-open");
        command.arg(path.parent().filter(|_| file).unwrap_or(path));
    }
    // Explorer reports a failure even when it opened the folder.
    launch(ctx, command, path, cfg!(windows));
}

/// A command that runs this long did open what it was given, however it ends.
const OPENS: std::time::Duration = std::time::Duration::from_secs(5);

/// Runs `command` off the UI thread, reaps it and says why when it could not open `path`.
pub(crate) fn launch(
    ctx: &egui::Context,
    mut command: std::process::Command,
    path: &Path,
    spawned: bool,
) {
    let ctx = ctx.clone();
    let name = path.file_name().unwrap_or(path.as_os_str());
    let failed = format!("Could not open {}", name.to_string_lossy());
    std::thread::spawn(move || {
        let mut drain = drain();
        command.stderr(match drain.as_mut().and_then(|drain| drain.stdin.take()) {
            Some(input) => input.into(),
            None => std::process::Stdio::null(),
        });
        let started = std::time::Instant::now();
        let ended = command.status();
        // With this end of the pipe open, the drain would not end.
        drop(command);
        let said = drain.as_mut().and_then(|drain| drain.stdout.take());
        let why = match ended {
            Ok(status) if status.success() || spawned || started.elapsed() >= OPENS => None,
            Ok(status) => Some(
                said.and_then(first_line)
                    .unwrap_or_else(|| format!("The command ended with {status}.")),
            ),
            Err(error) => Some(error.to_string()),
        };
        if let Some(why) = why {
            crate::toast::info(&ctx, format!("{failed}. {why}"));
        }
        if let Some(mut drain) = drain {
            let _ = drain.wait();
        }
    });
}

/// Takes what a command and the apps it starts write to standard error, and hands on its start.
/// A process of its own: an app can outlive Ruca, and must then neither fill the disk nor end
/// by a closed pipe. None on Windows, where the exit status is all that is shown.
fn drain() -> Option<std::process::Child> {
    use std::process::{Command, Stdio};
    if cfg!(windows) {
        return None;
    }
    Command::new("/bin/sh")
        .args(["-c", "head -c 4096; exec cat >/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// The first line of `said`, if there is one that can be read.
fn first_line(mut said: std::process::ChildStdout) -> Option<String> {
    let (send, bytes) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = vec![];
        let _ = std::io::Read::read_to_end(&mut said, &mut bytes);
        let _ = send.send(bytes);
    });
    // Something the failed command left behind can keep it open.
    let bytes = bytes.recv_timeout(2 * OPENS).ok()?;
    let text = crate::review::clean(&String::from_utf8_lossy(&bytes));
    let line: String = text.lines().next()?.chars().take(200).collect();
    (!line.contains(char::REPLACEMENT_CHARACTER)).then_some(line)
}

/// The editors a location can be opened in, each by the name of its command-line launcher.
const EDITORS: [(&str, &str); 3] = [("VS Code", "code"), ("Cursor", "cursor"), ("Zed", "zed")];

/// The editors whose launcher is on `search`.
fn editors_on(search: &std::ffi::OsStr) -> Vec<(&'static str, PathBuf)> {
    let found = |(name, tool): &(&'static str, &str)| {
        Some((*name, ruca_workspace::diagnostics::locate(tool, search)?))
    };
    EDITORS.iter().filter_map(found).collect()
}

/// The editors installed on this machine. Looked up once: a running app's PATH stays as it is.
pub(crate) fn editors() -> &'static [(&'static str, PathBuf)] {
    static FOUND: std::sync::OnceLock<Vec<(&'static str, PathBuf)>> = std::sync::OnceLock::new();
    FOUND
        .get_or_init(|| editors_on(&ruca_workspace::diagnostics::search_path().unwrap_or_default()))
}

/// Orca's Open in apps as the settings choose them, handed to the menus through the context.
#[derive(Clone, Default)]
pub(crate) struct OpenIn {
    pub hidden: Vec<String>,
    pub custom: Vec<(String, String)>,
}

/// Where the context keeps [`OpenIn`], and the flag Customize apps... raises for the settings.
pub(crate) const OPEN_IN: &str = "open-in";
pub(crate) const CUSTOMIZE_APPS: &str = "open-in-customize";

/// Runs a custom app's Terminal command with the path after it, as a shell would.
fn launch_command(ctx: &egui::Context, command: &str, path: &Path) {
    let shell = if cfg!(windows) {
        let mut shell = std::process::Command::new("cmd");
        shell
            .arg("/C")
            .arg(format!("{command} \"{}\"", path.display()));
        shell
    } else {
        let mut shell = std::process::Command::new("sh");
        shell
            .arg("-c")
            .arg(format!("{command} \"$1\""))
            .arg("sh")
            .arg(path);
        shell
    };
    launch(ctx, shell, path, false);
}

/// Orca's Open in submenu: the file manager, the chosen apps, then Customize apps....
pub(crate) fn open_in_menu(ui: &mut Ui, path: &Path) {
    let apps: OpenIn = ui
        .data(|d| d.get_temp(egui::Id::new(OPEN_IN)))
        .unwrap_or_default();
    let manager = if cfg!(target_os = "macos") {
        "Finder"
    } else {
        "File Manager"
    };
    if controls::menu_item(ui, Icon::FolderOpen, manager).clicked() {
        reveal(ui.ctx(), path);
        ui.close();
    }
    ui.separator();
    for (name, launcher) in editors() {
        if apps.hidden.iter().any(|h| h == name) {
            continue;
        }
        if controls::menu_item(ui, Icon::ExternalLink, name).clicked() {
            let mut command = std::process::Command::new(launcher);
            command.arg(path);
            launch(ui.ctx(), command, path, false);
            ui.close();
        }
    }
    for (name, command) in &apps.custom {
        if controls::menu_item(ui, Icon::ExternalLink, name).clicked() {
            launch_command(ui.ctx(), command, path);
            ui.close();
        }
    }
    ui.separator();
    if ui.button("Customize apps...").clicked() {
        ui.data_mut(|d| d.insert_temp(egui::Id::new(CUSTOMIZE_APPS), true));
        ui.close();
    }
}

/// The entries every card, project row and file shares: where it is, Open in, its path.
pub(crate) fn location_menu(ui: &mut Ui, path: &Path) {
    if ui.button(REVEAL).clicked() {
        reveal(ui.ctx(), path);
        ui.close();
    }
    ui.menu_button("Open in", |ui| open_in_menu(ui, path));
    if ui.button("Copy Path").clicked() {
        crate::toast::copy(ui.ctx(), path.display().to_string(), "path");
        ui.close();
    }
}

/// How long a project's open pull requests are taken as read.
const PULLS_FRESH: std::time::Duration = std::time::Duration::from_secs(300);

/// A project's active worktrees and its archived ones.
pub(crate) type Rows = (Vec<Workspace>, Vec<Workspace>);

/// The worktrees of a project other than the open one, read in the background.
#[derive(Default)]
pub(crate) struct Listing {
    pub(crate) workspaces: Vec<Workspace>,
    pub(crate) archived: Vec<Workspace>,
    pub(crate) metadata: BTreeMap<PathBuf, Metadata>,
    /// The open pull requests of the project's GitHub repository and when they were read.
    /// A project without one, or one that could not be asked, has none.
    pub(crate) pulls: std::sync::Arc<ruca_workspace::github::sidebar::Reviews>,
    with_history: bool,
    details: BTreeMap<PathBuf, ruca_workspace::lineage::WorkspaceDetails>,
    pulls_at: Option<std::time::Instant>,
    pulls_job: Option<Job<ruca_workspace::github::sidebar::Reviews>>,
    /// Why the project's worktrees could not be read, when they could not.
    failed: Option<String>,
    /// The worktrees the list leaves out, because their path is not UTF-8.
    unnamed: Vec<PathBuf>,
}

/// The open pull request that offers `branch`. One from a fork's branch of the same name as
/// its target, `main` into `main`, is not this checkout's.
pub(crate) fn pull_for<'a>(
    pulls: &'a [PullRequest],
    branch: Option<&str>,
) -> Option<&'a PullRequest> {
    pulls.iter().find(|pull| offers(pull, branch))
}

fn offers(pull: &PullRequest, branch: Option<&str>) -> bool {
    branch.is_some_and(|branch| pull.head_ref_name == branch && pull.base_ref_name != branch)
}

/// The pull request of a workspace: the one the user linked, or else the open one that
/// offers its branch and was not unlinked. A linked one may not have been read yet.
pub(crate) fn workspace_pull<'a>(
    reviews: Option<&'a ruca_workspace::github::sidebar::Reviews>,
    branch: Option<&str>,
    link: Option<&PullLink>,
) -> Option<(u64, Option<&'a PullRequest>)> {
    let repo = reviews.and_then(|reviews| reviews.repo.as_deref());
    if let Some(number) = link.and_then(|link| link.linked(repo)) {
        let known = reviews.and_then(|reviews| {
            let linked = reviews.linked.iter().map(|row| &row.pull);
            let finished = reviews.finished.iter().map(|row| &row.pull);
            let mut all = reviews.open.iter().chain(linked).chain(finished);
            all.find(|pull| pull.number == number)
        });
        return Some((number, known));
    }
    let hidden = |pull: &PullRequest| link.is_some_and(|link| link.hides(repo, pull.number));
    let mut open = reviews?.open.iter();
    let pull = open.find(|pull| offers(pull, branch) && !hidden(pull))?;
    Some((pull.number, Some(pull)))
}

fn card_checks(
    panel: &crate::checks_panel::Checks,
    workspace: &Workspace,
    number: u64,
    badge: Option<&ruca_workspace::github::badges::Badge>,
) -> Option<crate::checks_panel::Status> {
    use crate::checks_panel::Status;
    use ruca_workspace::github::badges::Outcome;
    panel.for_card(workspace, number).or_else(|| {
        let badge = badge?;
        // A branch can advance locally before the sidebar is refreshed.
        if !badge.head.eq_ignore_ascii_case(workspace.head.as_deref()?) {
            return None;
        }
        match badge.outcome {
            Outcome::Passing => Some(Status::Passing),
            Outcome::Failing => Some(Status::Failing),
            Outcome::Pending => Some(Status::Pending),
            Outcome::None => None,
        }
    })
}

pub(crate) static NO_METADATA: BTreeMap<PathBuf, Metadata> = BTreeMap::new();

/// Whether a card belongs in a list narrowed to `filter`.
fn matches(filter: &str, project: &Project, card: &Card) -> bool {
    let filter = filter.trim().to_lowercase();
    filter.is_empty()
        || [Some(project.name.as_str()), Some(card.title), card.detail]
            .into_iter()
            .flatten()
            .any(|text| text.to_lowercase().contains(&filter))
}

/// Where a card dragged from `from` lands among `rows`, the cards' rectangles from the top,
/// with the pointer at height `y`: the place it takes once it is out of its own, and the
/// height of the line that shows the place. None while it would stay where it is.
fn landing(rows: &[Rect], from: usize, y: f32) -> Option<(usize, f32)> {
    // The cards whose middle is above the pointer stay above the dragged one.
    let above = rows.iter().filter(|row| row.center().y < y).count();
    let line = match rows.get(above) {
        Some(row) => row.top(),
        None => rows.last()?.bottom(),
    };
    // Its own place and the one right below it are the same place.
    let to = if above > from { above - 1 } else { above };
    (to != from).then_some((to, line))
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_millis() as u64)
}

/// Keep the catalog order for ties and preserve sibling order when nesting.
fn arrange<'a, T>(cards: &mut [(T, Card)], sort: Sort, project: impl Fn(&T) -> &'a str) {
    cards.sort_by(|(left, a), (right, b)| {
        let names = || a.title.to_lowercase().cmp(&b.title.to_lowercase());
        let recent = || b.last_activity.cmp(&a.last_activity);
        (b.pinned && !b.repeated)
            .cmp(&(a.pinned && !a.repeated))
            .then_with(|| match sort {
                Sort::Activity => b
                    .unread
                    .cmp(&a.unread)
                    .then_with(|| b.working.cmp(&a.working))
                    .then_with(recent),
                Sort::Name => names(),
                Sort::Recent => recent(),
                Sort::Project => project(left)
                    .to_lowercase()
                    .cmp(&project(right).to_lowercase())
                    .then_with(names),
                Sort::Manual => std::cmp::Ordering::Equal,
            })
    });
}

#[derive(Clone)]
struct Card<'a> {
    repeated: bool,
    asleep: bool,
    last_activity: Option<u64>,
    title: &'a str,
    /// The branch under a custom name, or the directory the checkout lives in.
    detail: Option<&'a str>,
    note: Option<String>,
    main: bool,
    pinned: bool,
    unread: bool,
    /// A terminal session of this window is attached.
    live: bool,
    /// A program is at work in one of those sessions.
    working: bool,
    current: bool,
    /// The open pull request of the branch, as `#12` or `Draft #12`.
    pull: Option<String>,
    /// Open terminal agents and native conversations in this workspace.
    agents: Vec<AgentLine>,
    /// How many parents up the card's lineage goes, so it sits indented under its parent.
    depth: usize,
    /// Its notifications are muted: Orca marks the card with a crossed bell.
    muted: bool,
    /// How many child workspaces sit right under it, and whether they are folded away.
    children: lineage::Children,
    folded: bool,
    /// Its worktree can be deleted, which Orca offers on the card while Alt is held.
    deletable: bool,
    /// Why its deletion failed, shown on the card with Retry and Dismiss.
    notice: Option<&'a str>,
    /// Its agent rows are folded under their summary.
    agents_folded: bool,
    /// How many ports listen from inside it, as last read.
    ports: usize,
}

/// What a click on one of a card's own controls asked for.
enum CardHit {
    Project,
    Link(String),
    Conflicts,
    Agent(ThreadKey),
    MarkAgent(ThreadKey, bool),
    CopyAgent(ThreadKey),
    ContinueAgent(ruca_sessions::TerminalChat),
    AgentMenuDismissed,
    /// The fold toggle of its child workspaces.
    Children,
    Delete,
    /// The notice's Retry and Dismiss.
    Retry,
    Dismiss,
    /// The summary that folds its agents.
    Agents,
}

/// Puts each run of project rows between group headers in order of `rank`, lowest first,
/// keeping the order of those that rank alike.
fn by_recency(rows: &mut [ProjectRow], rank: impl Fn(usize) -> u64) {
    for run in rows.split_mut(|row| matches!(row, ProjectRow::Group(_))) {
        run.sort_by_key(|row| match row {
            ProjectRow::Project(index) => rank(*index),
            ProjectRow::Group(_) => 0,
        });
    }
}

/// Whether `path` sits somewhere under `ancestor` in the lineage, so it cannot be its parent.
fn descends_from(path: &Path, ancestor: &Path, parents: &BTreeMap<&Path, &Path>) -> bool {
    let mut at = path;
    // At most one step per link, so a cycle in stored lineage ends the walk.
    for _ in 0..=parents.len() {
        match parents.get(at) {
            Some(parent) if *parent == ancestor => return true,
            Some(parent) => at = parent,
            None => return false,
        }
    }
    false
}

/// The key the Sort changed to Manual toast's Back is read back under.
pub(crate) const BACK_TO_SORT: &str = "sidebar-manual-sort-switch";

/// What a row of the jump palette goes to.
enum Jump {
    Workspace(Project, PathBuf),
    /// A tab can move or close before a dirty editor has been saved.
    Tab(TabTarget),
    Bot(crate::bots::Visit),
    Task(crate::issues::jump::Target),
    MoreTabs,
    Command(Command),
    Settings(crate::settings::Pane),
    Project(Project),
    /// A new worktree named after the query.
    Create(String),
    /// Orca's See more, which lists every workspace that matches.
    More,
}

/// How well `query` names something, best first: its title starts with it, a word of the
/// title does, the title holds it, or one of `others` does. `None` is no match; an empty
/// query matches everything alike.
fn rank(query: &str, title: &str, others: &[&str]) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    let title = title.to_lowercase();
    if title.starts_with(query) {
        Some(0)
    } else if title
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(query))
    {
        Some(1)
    } else if title.contains(query) {
        Some(2)
    } else if others.iter().any(|o| o.to_lowercase().contains(query)) {
        Some(3)
    } else {
        None
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The confirmation Delete group asks, by the key Don't ask again keeps.
pub(crate) const DELETE_GROUP_KEY: &str = "delete-group";

/// How many groups a group sits inside.
fn group_depth(
    group: &ruca_workspace::groups::Group,
    groups: &[ruca_workspace::groups::Group],
) -> usize {
    let mut depth = 0;
    let mut parent = group.parent_group_id.clone();
    while let Some(id) = parent.filter(|_| depth < groups.len()) {
        depth += 1;
        parent = groups
            .iter()
            .find(|g| g.id == id)
            .and_then(|g| g.parent_group_id.clone());
    }
    depth
}

/// Where the fold of a workspace's agent rows is kept among the folded rows.
fn agents_key(path: &Path, compact: bool) -> PathBuf {
    // Full cards start expanded; the one-line card has a separate disclosure.
    let prefix = if compact {
        "compact-agents-expanded"
    } else {
        "agents"
    };
    PathBuf::from(format!("{prefix}:{}", path.display()))
}

/// Where the fold of a workspace's children is kept among the folded rows.
fn children_key(path: &Path) -> PathBuf {
    let mut key = std::ffi::OsString::from("children:");
    key.push(path.as_os_str());
    PathBuf::from(key)
}

/// An agent session listed under its workspace's card, as Orca's inline agents are.
#[derive(Clone)]
struct AgentLine {
    agent: &'static str,
    label: String,
    status: &'static str,
    unread: bool,
    key: ThreadKey,
    markable: bool,
    terminal: Option<ruca_sessions::TerminalChat>,
    /// Orca's prompt cache timer: how long a quiet Claude agent's cache has left.
    cache_left: Option<std::time::Duration>,
}

const AGENT_LINE: f32 = 22.0;

/// The lines a card's agents take: their rows unless folded, and a summary when several.
fn agent_lines(card: &Card) -> usize {
    match card.agents.len() {
        0 => 0,
        1 => 1,
        _ if card.agents_folded => 1,
        count => count + 1,
    }
}

/// Orca's summary of a card's agents: all in one state, or how many are in each.
fn agents_summary(statuses: impl Iterator<Item = &'static str>) -> String {
    describe_agents(agent_counts(statuses))
}

fn agent_counts(statuses: impl Iterator<Item = &'static str>) -> [usize; 4] {
    let mut counts = [0usize; 4];
    for status in statuses {
        counts[match status {
            "Needs attention" => 0,
            "Working" => 1,
            "Done" => 2,
            _ => 3,
        }] += 1;
    }
    counts
}

fn describe_agents(counts: [usize; 4]) -> String {
    let labels = ["need attention", "working", "done", "idle"];
    let total: usize = counts.iter().sum();
    if let Some(at) = counts.iter().position(|&count| count == total) {
        if total == 1 {
            let status = if at == 0 {
                "needs attention"
            } else {
                labels[at]
            };
            return format!("1 agent {status}");
        }
        return format!("All {total} agents {}", labels[at]);
    }
    let parts: Vec<_> = counts
        .into_iter()
        .zip(labels)
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| match (count, label) {
            (1, "need attention") => "1 needs attention".into(),
            _ => format!("{count} {label}"),
        })
        .collect();
    format!("{total} agents: {}", parts.join(", "))
}

/// Orca's nested import while its dialog is open: the folder, its scan, what it found, the
/// repositories picked and the name of the group they would form.
pub(crate) struct NestedImport {
    root: PathBuf,
    scan: Option<crate::job::Job<ruca_workspace::groups::Scan>>,
    found: Option<ruca_workspace::groups::Scan>,
    selected: std::collections::BTreeSet<PathBuf>,
    group: String,
}

/// A row of the project list: a group's header, or a project by its place in the list.
enum ProjectRow {
    Group(usize),
    Project(usize),
}

/// Orca's project group items, shared by the project's menu and a card's Project Group.
fn group_items(
    ui: &mut Ui,
    project: &Project,
    groups: &[ruca_workspace::groups::Group],
) -> Option<GroupChange> {
    let mut chosen = None;
    if ui.button("New group from project").clicked() {
        chosen = Some(GroupChange::New(project.clone()));
    }
    if !groups.is_empty() {
        ui.menu_button("Move to group", |ui| {
            for group in groups {
                let here = group.projects.contains(&project.path);
                if ui.selectable_label(here, &group.name).clicked() {
                    chosen = Some(GroupChange::Move(
                        project.path.clone(),
                        Some(group.id.clone()),
                    ));
                }
            }
        });
    }
    if groups.iter().any(|g| g.projects.contains(&project.path))
        && ui.button("Remove from group").clicked()
    {
        chosen = Some(GroupChange::Move(project.path.clone(), None));
    }
    chosen
}

/// What a project's menu asked for.
enum ProjectAction {
    Settings,
    Visibility,
    Hide,
    Remove,
    Group(GroupChange),
}

/// Orca's project menu, in its order: settings, hide, the group, where it lives, remove.
fn project_menu(
    ui: &mut Ui,
    project: &Project,
    groups: &[ruca_workspace::groups::Group],
) -> Option<ProjectAction> {
    let mut chosen = None;
    if ui.button("Project Settings").clicked() {
        chosen = Some(ProjectAction::Settings);
    }
    if project.kind == ProjectKind::Git && ui.button("Worktree visibility…").clicked() {
        chosen = Some(ProjectAction::Visibility);
    }
    if ui.button("Hide from Sidebar").clicked() {
        chosen = Some(ProjectAction::Hide);
    }
    ui.separator();
    if let Some(change) = group_items(ui, project, groups) {
        chosen = Some(ProjectAction::Group(change));
    }
    ui.separator();
    location_menu(ui, &project.path);
    ui.separator();
    if ui.button("Remove Project").clicked() {
        chosen = Some(ProjectAction::Remove);
    }
    chosen
}

/// A change to Orca's project groups asked for from a menu.
enum GroupChange {
    New(Project),
    Move(PathBuf, Option<String>),
    Delete(String),
}

/// The key a group's folding is kept under, beside the folded projects' paths.
fn group_key(id: &str) -> PathBuf {
    PathBuf::from(format!("group:{id}"))
}

/// Each group's header followed by its projects, unless it is folded, then the projects in no
/// group, all in the projects' own order.
fn project_rows(
    projects: &[Project],
    groups: &[ruca_workspace::groups::Group],
    collapsed: &std::collections::BTreeSet<PathBuf>,
    hidden: &[String],
) -> Vec<ProjectRow> {
    let shown = |index: usize| {
        let path = projects[index].path.to_string_lossy();
        !hidden.iter().any(|h| *h == path)
    };
    let mut rows = vec![];
    // A group inside a folded one is folded away with it.
    let folded_above = |group: &ruca_workspace::groups::Group| {
        let mut parent = group.parent_group_id.clone();
        for _ in 0..groups.len() {
            let Some(id) = parent else { return false };
            if collapsed.contains(&group_key(&id)) {
                return true;
            }
            parent = groups
                .iter()
                .find(|g| g.id == id)
                .and_then(|g| g.parent_group_id.clone());
        }
        false
    };
    for (at, group) in groups.iter().enumerate() {
        if folded_above(group) {
            continue;
        }
        rows.push(ProjectRow::Group(at));
        if collapsed.contains(&group_key(&group.id)) {
            continue;
        }
        for path in &group.projects {
            if let Some(index) = projects.iter().position(|p| &p.path == path)
                && shown(index)
            {
                rows.push(ProjectRow::Project(index));
            }
        }
    }
    for (index, project) in projects.iter().enumerate() {
        if !groups.iter().any(|g| g.projects.contains(&project.path)) && shown(index) {
            rows.push(ProjectRow::Project(index));
        }
    }
    rows
}

/// Orca's colors for project marks, after its neutral gray, in the order it hands them out.
const MARK_COLORS: [u32; 7] = [
    0xef4444, 0xf97316, 0xeab308, 0x22c55e, 0x14b8a6, 0x8b5cf6, 0xec4899,
];

/// Each project's letters and color, in the projects' order, as Orca hands them out. They
/// are handed out by path, so that moving a project in the list keeps its mark.
pub(crate) fn project_marks(projects: &[Project]) -> Vec<(String, Color32)> {
    let mut by_path: Vec<usize> = (0..projects.len()).collect();
    by_path.sort_by(|a, b| projects[*a].path.cmp(&projects[*b].path));
    let mut marks = vec![(String::new(), Color32::TRANSPARENT); projects.len()];
    let mut taken = vec![];
    for (turn, index) in by_path.into_iter().enumerate() {
        let letters = monogram(&projects[index].name, &taken);
        taken.push(letters.clone());
        let rgb = MARK_COLORS[turn % MARK_COLORS.len()];
        let color = Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
        marks[index] = (letters, color);
    }
    marks
}

impl Listing {
    /// How the scan ended when the list is not whole, then the title and the details of
    /// [`scan_failure`]'s card.
    fn trouble(&self) -> Option<(&'static str, &'static str, String)> {
        if let Some(failed) = &self.failed {
            return Some(("failed", "Couldn't scan worktrees", failed.clone()));
        }
        let lines: Vec<_> = self
            .unnamed
            .iter()
            .map(|path| {
                format!(
                    "{}: its path is not valid UTF-8. Move it with `git worktree move` to use it in Ruca.",
                    path.display()
                )
            })
            .collect();
        let title = "Some worktrees are not shown";
        (!lines.is_empty()).then(|| ("incomplete", title, lines.join("\n")))
    }
}

/// Orca's mark of a failed worktree scan at `at`, after the project's name: a click scans
/// again, and a hover shows its card, whose Details hold Git's words and their copy button.
/// Whether a scan was asked for.
fn scan_failure(
    ui: &mut Ui,
    at: Rect,
    project: &Project,
    (end, title, failed): &(&str, &str, String),
    scanning: bool,
) -> bool {
    let p = theme::palette(ui.ctx());
    let label = format!("Worktree scan {end} for {}. Retry scan", project.name);
    let id = egui::Id::new(("scan-failed", &project.path));
    let mark = ui.interact(at, id, Sense::click());
    mark.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &label));
    // Faded while a scan runs.
    let ink = if scanning {
        p.destructive.gamma_multiply(0.6)
    } else {
        p.destructive
    };
    let icon = Rect::from_center_size(at.center(), vec2(14.0, 14.0));
    icons::paint(ui.painter(), icon, Icon::AlertTriangle, ink);
    let mut retry = mark.clicked();
    // Each hover starts from the short card.
    let open_id = id.with("details");
    if !mark.hovered() && !mark.is_tooltip_open() {
        ui.data_mut(|d| d.remove::<bool>(open_id));
    }
    mark.on_hover_ui(|ui| {
        let mut open = ui.data(|d| d.get_temp(open_id)).unwrap_or(false);
        ui.set_width(232.0);
        ui.label(RichText::new(*title).size(13.0).strong());
        ui.horizontal(|ui| {
            let chevron = if open {
                Icon::ChevronUp
            } else {
                Icon::ChevronDown
            };
            let icon = icons::widget(chevron, 12.0, p.muted_foreground);
            let details = RichText::new("Details")
                .size(12.0)
                .color(p.muted_foreground);
            if ui
                .add(egui::Button::new((details, icon)).frame(false))
                .clicked()
            {
                open = !open;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = egui::Button::new("Retry").small();
                retry |= ui.add_enabled(!scanning, button).clicked();
            });
        });
        if open {
            // Git's words in a box, their copy button in its corner.
            let words = RichText::new(failed)
                .monospace()
                .size(11.0)
                .color(p.muted_foreground);
            let boxed = Frame::new()
                .stroke((1.0, p.border))
                .corner_radius(6)
                .inner_margin(Margin {
                    left: 6,
                    right: 24,
                    top: 6,
                    bottom: 6,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(words);
                });
            let corner = boxed.response.rect.right_top() + vec2(-21.0, 1.0);
            let copy = ui.put(
                Rect::from_min_size(corner, vec2(20.0, 20.0)),
                |ui: &mut Ui| controls::small_icon_button(ui, Icon::Copy, "Copy details"),
            );
            if copy.clicked() {
                let host = if cfg!(target_os = "macos") {
                    format!("Path: {}\nClient platform: macOS", project.path.display())
                } else {
                    "Execution host: local".to_owned()
                };
                let diagnostics =
                    format!("Repository: {}\n{host}\nFailure: {failed}", project.name);
                crate::toast::copy(ui.ctx(), diagnostics, "details");
            }
        }
        ui.data_mut(|d| d.insert_temp(open_id, open));
    });
    retry && !scanning
}

/// What a workspace goes by: the name it was given, its branch, or its directory.
pub(crate) fn card_title<'a>(w: &'a Workspace, meta: Option<&'a Metadata>) -> &'a str {
    let directory = w.path.file_name().and_then(|n| n.to_str());
    let custom = meta.and_then(|m| m.name.as_deref());
    custom
        .or(w.branch.as_deref())
        .or(directory)
        .unwrap_or("Workspace")
}

impl<'a> Card<'a> {
    fn control_id(&self, key: impl std::hash::Hash) -> egui::Id {
        let id = egui::Id::new(key);
        if self.repeated {
            id.with("in-group")
        } else {
            id
        }
    }

    /// What the card says about a workspace; `live` and `current` are the caller's to set.
    fn of(w: &'a Workspace, meta: Option<&'a Metadata>, git: bool) -> Self {
        let directory = w.path.file_name().and_then(|n| n.to_str());
        let custom = meta.and_then(|m| m.name.as_deref());
        let title = card_title(w, meta);
        let detail = match (custom, w.branch.as_deref()) {
            (Some(_), Some(branch)) => Some(branch),
            // Orca names a checkout on no branch where the branch would be.
            (_, None) if git => Some("Detached HEAD"),
            _ => directory.filter(|d| *d != title),
        };
        let note = meta.and_then(|m| {
            let comment = m.comment.lines().next().unwrap_or_default().trim();
            let status = m.status.as_deref().map(crate::board::status_label);
            match (status, comment.is_empty()) {
                (Some(status), true) => Some(status.to_owned()),
                (Some(status), false) => Some(format!("{status} · {comment}")),
                (None, false) => Some(comment.to_owned()),
                (None, true) => None,
            }
        });
        Self {
            title,
            last_activity: None,
            repeated: false,
            asleep: false,
            detail,
            note,
            main: w.is_main && git,
            pinned: meta.is_some_and(|m| m.pinned),
            unread: meta.is_some_and(|m| m.unread),
            live: false,
            working: false,
            current: false,
            pull: None,
            agents: vec![],
            depth: 0,
            muted: false,
            children: Default::default(),
            folded: false,
            deletable: false,
            notice: None,
            agents_folded: false,
            ports: 0,
        }
    }
}

/// Draw one visible occurrence of the workspace. The optional pinned copy
/// has its own interaction IDs and shares the underlying workspace state.
fn worktree_card(
    ui: &mut Ui,
    p: &Palette,
    card: &Card,
    owner: &Path,
    workspace: &Path,
    content: display::Content<'_>,
) -> (Response, Option<CardHit>) {
    let compact = content.options.compact_cards;
    let options = &content.options.cards;
    let focused = content
        .pull
        .filter(|_| options.pulls && options.style == display::Style::Review);
    let title = focused.map_or(card.title, |pr| pr.title.as_str());
    let detail = (!compact && options.detail)
        .then(|| {
            if focused.is_some() {
                Some(card.title)
            } else {
                card.detail
            }
        })
        .flatten();
    let project_name = content.project_name.filter(|_| !compact);
    let note = card.note.as_ref().filter(|_| !compact && options.notes);
    let activity = (!compact && options.summary)
        .then(|| display::activity(card))
        .flatten();
    let links: Vec<_> = content
        .links
        .iter()
        .filter(|link| {
            !compact
                && if link.kind == "issue" {
                    options.issues
                } else {
                    options.pulls
                }
        })
        .collect();
    let has_detail = detail.is_some() || project_name.is_some();
    let has_conflicts = content.conflicts > 0 || content.conflicting_pull.is_some();
    let extra = if has_detail { 17. } else { 0. }
        + if note.is_some() { 17. } else { 0. }
        + if activity.is_some() { 17. } else { 0. }
        + if !links.is_empty() { 21. } else { 0. }
        + if has_conflicts { 21. } else { 0. };
    let height = 32.0
        + extra
        + if card.notice.is_some() { 20.0 } else { 0.0 }
        + if card.agents.is_empty() { 0.0 } else { 4.0 }
        + AGENT_LINE * agent_lines(card) as f32;
    // Rows can move while a pointer is down. Capture the card, not the slot.
    let (_, whole) = ui.allocate_space(vec2(ui.available_width(), height));
    let response = ui.interact(
        whole,
        ui.id()
            .with(("workspace-card", owner, workspace, card.repeated)),
        Sense::click_and_drag(),
    );
    // A child sits under its parent, indented, with Orca's guide at its leading edge.
    let indent = lineage::indent(whole, card.depth);
    let rect = whole.with_min_x(whole.left() + indent);
    if card.depth > 0 && ui.is_rect_visible(whole) {
        let x = rect.left() - 7.0;
        ui.painter()
            .vline(x, whole.top()..=whole.center().y, p.hairline());
        ui.painter()
            .hline(x..=rect.left() - 2.0, whole.center().y, p.hairline());
    }
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, true, card.current, card.title)
    });
    if !ui.is_rect_visible(rect) {
        return (response, None);
    }
    // Added after the card so they sit on top and take their own clicks.
    let mut chosen = None;
    let lines_top = rect.bottom() - 4.0 - AGENT_LINE * agent_lines(card) as f32;
    // Orca's summary of several agents, which folds their rows, leads them.
    let folded = card.agents.len() > 1 && card.agents_folded;
    let one_line = options.compact_agents(compact) && folded;
    let summary = (card.agents.len() >= 2 && !one_line)
        .then(|| agents_summary(card.agents.iter().map(|a| a.status)));
    let summary_hit = summary.as_ref().map(|text| {
        let row = Rect::from_min_max(
            pos2(rect.left() + 18.0, lines_top),
            pos2(rect.right() - 4.0, lines_top + AGENT_LINE),
        );
        let hit = ui.interact(row, response.id.with("agents"), Sense::click());
        hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, text));
        ui.ctx()
            .accesskit_node_builder(hit.id, |node| node.set_expanded(!folded));
        if hit.hovered() {
            ui.painter()
                .rect_filled(row, 4, p.hover(p.worktree_sidebar_accent));
        }
        if hit.clicked() {
            chosen = Some(CardHit::Agents);
        }
        hit
    });
    let rows_top = lines_top + if summary.is_some() { AGENT_LINE } else { 0.0 };
    let more = one_line.then(|| {
        let count = card.agents.len() - 1;
        let area = Rect::from_min_max(
            pos2(rect.right() - 44., rows_top),
            pos2(rect.right() - 4., rows_top + AGENT_LINE),
        );
        let hit = ui.interact(
            area,
            card.control_id(("more-agents", workspace)),
            Sense::click(),
        );
        let label = if count == 1 {
            "1 more agent".into()
        } else {
            format!("{count} more agents")
        };
        hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &label));
        if hit.clicked() {
            chosen = Some(CardHit::Agents);
        }
        let summary = agents_summary(card.agents.iter().map(|a| a.status));
        ui.ctx().accesskit_node_builder(hit.id, |node| {
            node.set_expanded(false);
            node.set_description(summary.clone());
        });
        hit.on_hover_text(summary)
    });
    let rows_end = more.as_ref().map_or(rect.right() - 4., |m| m.rect.left());
    let shown = if one_line {
        1
    } else if folded {
        0
    } else {
        card.agents.len()
    };
    for (index, line) in card.agents.iter().take(shown).enumerate() {
        let top = rows_top + AGENT_LINE * index as f32;
        let row = Rect::from_min_max(
            pos2(rect.left() + 18.0, top),
            pos2(rows_end, top + AGENT_LINE),
        );
        let hit = ui.interact(
            row,
            card.control_id(("workspace-agent", workspace, line.key)),
            Sense::click(),
        );
        hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &line.label));
        if hit.hovered() {
            ui.painter()
                .rect_filled(row, 4, p.hover(p.worktree_sidebar_accent));
        }
        if hit.clicked() {
            chosen = Some(CardHit::Agent(line.key));
        }
        let menu = hit.context_menu(|ui| {
            let open = if matches!(line.key, ThreadKey::Chat(_)) {
                "Open"
            } else {
                "Open session"
            };
            if controls::menu_item(ui, Icon::ExternalLink, open).clicked() {
                chosen = Some(CardHit::Agent(line.key));
                ui.close();
            }
            let label = if line.unread {
                "Mark Read"
            } else {
                "Mark Unread"
            };
            let bell = if line.unread {
                Icon::BellOff
            } else {
                Icon::Bell
            };
            if line.markable && controls::menu_item(ui, bell, label).clicked() {
                chosen = Some(CardHit::MarkAgent(line.key, line.unread));
                ui.close();
            }
            if controls::menu_item(ui, Icon::Copy, "Copy ID").clicked() {
                chosen = Some(CardHit::CopyAgent(line.key));
                ui.close();
            }
            if let Some(source) = line.terminal
                && controls::menu_item(ui, Icon::Terminal, "Continue in terminal").clicked()
            {
                chosen = Some(CardHit::ContinueAgent(source));
                ui.close();
            }
            ui.separator();
            let location = ui.menu_button("Workspace", |ui| {
                location_menu(ui, workspace);
                if ui.should_close() {
                    chosen = Some(CardHit::AgentMenuDismissed);
                }
            });
            ui.ctx()
                .accesskit_node_builder(location.response.id, |node| node.set_label("Workspace"));
        });
        if menu.is_some_and(|reply| reply.response.should_close())
            && chosen.is_none()
            && ui.input(|i| i.key_pressed(Key::Escape))
        {
            chosen = Some(CardHit::AgentMenuDismissed);
        }
        let kind = if matches!(line.key, ThreadKey::Chat(_)) {
            "Chat"
        } else {
            "Terminal"
        };
        let unread = if line.unread { " · Unread" } else { "" };
        let description = format!("{kind} · {} · {}{unread}", line.agent, line.status);
        ui.ctx()
            .accesskit_node_builder(hit.id, |node| node.set_description(description.clone()));
        hit.on_hover_text(format!("{description}\n{}", line.label));
    }
    // Orca's trailing controls, on top of the card: Delete workspace while Alt is held over
    // it, and a parent's toggle of its children.
    let mut trailing = rect.right() - 10.0;
    let over = ui
        .ctx()
        .pointer_hover_pos()
        .is_some_and(|pos| rect.contains(pos));
    let delete = (card.deletable && over && ui.input(|i| i.modifiers.alt)).then(|| {
        let at = Rect::from_min_size(pos2(trailing - 18., rect.top() + 7.), vec2(18., 18.));
        trailing -= 22.;
        let hit = ui
            .interact(at, response.id.with("delete"), Sense::click())
            .on_hover_text("Delete workspace");
        hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Delete workspace"));
        (at, hit)
    });
    let fold = lineage::Toggle::show(ui, workspace, card, rect, &mut trailing);
    if delete.as_ref().is_some_and(|(_, hit)| hit.clicked()) {
        chosen = Some(CardHit::Delete);
    }
    if fold.as_ref().is_some_and(|toggle| toggle.hit.clicked()) {
        chosen = Some(CardHit::Children);
    }
    // Orca's notice line under the text: what failed, then Retry and Dismiss at its end.
    let notice_y = rect.top() + 35. + extra;
    let mut notice_end = rect.right() - 10.0;
    let mut notice_hits = vec![];
    if card.notice.is_some() {
        for (name, hit_kind) in [("Dismiss", CardHit::Dismiss), ("Retry", CardHit::Retry)] {
            let width =
                controls::truncated(ui, name, theme::sans(11.5), p.foreground, f32::INFINITY)
                    .size()
                    .x
                    + 8.0;
            let at = Rect::from_min_max(
                pos2(notice_end - width, notice_y - 8.0),
                pos2(notice_end, notice_y + 8.0),
            );
            notice_end -= width + 4.0;
            let hit = ui.interact(at, response.id.with(name), Sense::click());
            hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
            if hit.clicked() {
                chosen = Some(hit_kind);
            }
            notice_hits.push((at, hit, name));
        }
    }
    let painter = ui.painter().clone();
    if card.current || (card.folded && card.children.contains_current()) {
        painter.rect(
            rect,
            8,
            p.worktree_sidebar_accent,
            (1.0, p.divider(p.worktree_sidebar_accent)),
            egui::StrokeKind::Inside,
        );
    } else if response.hovered() || response.has_focus() {
        painter.rect_filled(rect, 8, p.hover(p.worktree_sidebar));
    }
    let left = rect.left() + 26.0;
    let mut right = trailing + 4.0;
    let mut y = rect.top() + 16.0;
    if let Some((at, hit)) = &delete {
        let ink = if hit.hovered() {
            p.destructive
        } else {
            p.muted_foreground
        };
        icons::paint(&painter, at.shrink(3.0), Icon::Trash2, ink);
    }
    if let Some(toggle) = fold {
        toggle.paint(ui, p);
    }

    let dot = pos2(rect.left() + 14.0, y);
    if card.unread {
        painter.circle_filled(dot, 3.5, p.unread);
    } else if card.working {
        painter.circle_filled(dot, 3.5, p.status_warning);
    } else if card.asleep {
        icons::paint(
            &painter,
            Rect::from_center_size(dot, vec2(13., 13.)),
            Icon::Coffee,
            p.muted_foreground,
        );
    } else if card.live {
        painter.circle_filled(dot, 3.5, p.status_success);
    } else {
        painter.circle_stroke(dot, 3.0, (1.2, p.wash(0.35)));
    }
    if let Some(pull) = &card.pull
        && right - left > 85.
    {
        // Orca's pull request chip: the icon and the number, green while open, gray as a draft.
        let draft = pull.starts_with("Draft");
        let ink = if draft {
            p.muted_foreground
        } else {
            p.status_success
        };
        let number = pull.trim_start_matches("Draft ");
        let text = controls::truncated(
            ui,
            number,
            theme::mono(11.0),
            ink,
            (right - left - 54.).min(70.),
        );
        if let Some(checks) = content.checks {
            let center = pos2(right - 4., y);
            painter.circle_filled(center, 3.5, checks.color(p));
            let hit = ui.interact(
                Rect::from_center_size(center, vec2(12., 16.)),
                response.id.with("checks"),
                Sense::hover(),
            );
            hit.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, checks.label()));
            hit.on_hover_text(checks.label());
            right -= 13.;
        }
        right -= text.size().x;
        painter.galley(pos2(right, y - text.size().y / 2.0), text, ink);
        right -= 14.0;
        icons::paint(
            &painter,
            Rect::from_center_size(pos2(right + 5.0, y), vec2(11.0, 11.0)),
            Icon::GitPullRequest,
            ink,
        );
        right -= 8.0;
    }
    if card.pinned {
        icons::paint(
            &painter,
            Rect::from_center_size(pos2(right - 6.0, y), vec2(12.0, 12.0)),
            Icon::Pin,
            p.muted_foreground,
        );
        right -= 18.0;
    }
    if card.muted {
        icons::paint(
            &painter,
            Rect::from_center_size(pos2(right - 6.0, y), vec2(12.0, 12.0)),
            Icon::BellOff,
            p.muted_foreground,
        );
        right -= 18.0;
    }
    if card.ports > 0 && right - left > 82. {
        // Orca's live ports: a plug and how many.
        let count = card.ports.to_string();
        let text = controls::truncated(
            ui,
            &count,
            theme::sans(11.0),
            p.muted_foreground,
            f32::INFINITY,
        );
        right -= text.size().x;
        painter.galley(
            pos2(right, y - text.size().y / 2.0),
            text,
            p.muted_foreground,
        );
        right -= 14.0;
        icons::paint(
            &painter,
            Rect::from_center_size(pos2(right + 5.0, y), vec2(11.0, 11.0)),
            Icon::Plug,
            p.muted_foreground,
        );
        right -= 8.0;
    }
    let badge = (card.main && right - left > 92.).then(|| {
        controls::truncated(
            ui,
            "primary",
            theme::sans(10.5),
            p.muted_foreground,
            f32::INFINITY,
        )
    });
    let badge_width = badge.as_ref().map_or(0.0, |b| b.size().x + 18.0);
    let mut title_left = left;
    // An indented card with many controls still needs room for its title.
    if let Some((name, mark)) = content.project
        && right - left - badge_width >= 48.0
    {
        let tile = Rect::from_min_size(pos2(left, y - 8.0), vec2(16.0, 16.0));
        if project_badges::icon(ui, &response, tile, name, mark, content.options.mark(owner)) {
            chosen = Some(CardHit::Project);
        }
        title_left += 22.0;
    }
    let used = controls::text(
        ui,
        pos2(title_left, y),
        right - title_left - badge_width,
        title,
        theme::sans(13.5),
        if card.asleep && !card.unread && !response.hovered() && !response.has_focus() {
            p.muted_foreground
        } else if options.dim_read
            && !card.unread
            && !card.current
            && !card.working
            && !response.hovered()
            && !response.has_focus()
        {
            theme::mix(p.foreground, 0.73, p.worktree_sidebar)
        } else {
            p.foreground
        },
    );
    if let Some(badge) = badge {
        let size = badge.size() + vec2(10.0, 3.0);
        let frame = Rect::from_min_size(pos2(title_left + used + 8.0, y - size.y / 2.0), size);
        painter.rect_filled(frame, 4, p.wash(0.09));
        painter.galley(
            frame.center() - badge.size() / 2.0,
            badge,
            p.muted_foreground,
        );
    }
    let width = rect.right() - 10.0 - left;
    if has_detail {
        y += 18.;
        let row = Rect::from_min_size(pos2(left, y - 8.), vec2(width, 16.));
        if project_badges::metadata(ui, &response, row, project_name, detail) {
            chosen = Some(CardHit::Project);
        }
    }
    for line in [note, activity.as_ref()].into_iter().flatten() {
        y += 17.;
        controls::text(
            ui,
            pos2(left, y),
            width,
            line,
            theme::sans(12.),
            p.muted_foreground,
        );
    }
    if !links.is_empty() {
        y += 21.;
        let row = Rect::from_min_size(pos2(left, y - 9.), vec2(width, 18.));
        chosen = display::links_row(ui, &response, row, &links).or(chosen);
    }
    if has_conflicts {
        y += 21.;
        let row = Rect::from_min_size(pos2(left, y - 9.), vec2(width, 18.));
        let hit = ui.interact(
            row,
            response.id.with("review-conflicts"),
            Sense::click_and_drag(),
        );
        let label = if content.conflicts > 0 {
            format!("Review conflicts ({})", content.conflicts)
        } else {
            "Branch conflicts · View PR".to_owned()
        };
        hit.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &label));
        painter.rect_filled(
            row,
            4,
            p.status_warning
                .gamma_multiply(if hit.hovered() { 0.18 } else { 0.09 }),
        );
        controls::text(
            ui,
            pos2(left + 6., y),
            width - 12.,
            &label,
            theme::sans(12.),
            p.status_warning,
        );
        if hit.clicked() {
            chosen = Some(if content.conflicts > 0 {
                CardHit::Conflicts
            } else {
                CardHit::Link(content.conflicting_pull.unwrap())
            });
        }
    }
    if let Some(pr) = focused {
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_description(format!("PR #{} {}", pr.number, pr.title))
        });
    }
    if let Some(notice) = card.notice {
        let used = controls::text(
            ui,
            pos2(left, notice_y),
            notice_end - left,
            "Delete failed",
            theme::sans(11.5),
            p.destructive,
        );
        controls::text(
            ui,
            pos2(left + used + 6.0, notice_y),
            notice_end - left - used - 6.0,
            notice,
            theme::sans(11.5),
            p.muted_foreground,
        );
        for (at, hit, name) in &notice_hits {
            if hit.hovered() {
                ui.painter()
                    .rect_filled(*at, 4, p.hover(p.worktree_sidebar_accent));
            }
            ui.painter().text(
                at.center(),
                Align2::CENTER_CENTER,
                *name,
                theme::sans(11.5),
                p.foreground,
            );
        }
    }
    if let (Some(text), Some(hit)) = (&summary, &summary_hit) {
        let middle = hit.rect.center().y;
        let arrow = if card.agents_folded {
            Icon::ChevronRight
        } else {
            Icon::ChevronDown
        };
        let mark = Rect::from_center_size(pos2(left + 2.0, middle), vec2(12.0, 12.0));
        icons::paint(&painter, mark, arrow, p.muted_foreground);
        controls::text(
            ui,
            pos2(left + 12.0, middle),
            rect.right() - 10.0 - left - 12.0,
            text,
            theme::sans(12.0),
            p.muted_foreground,
        );
    }
    if let Some(more) = more {
        let hidden = &card.agents[1..];
        let color = if hidden.iter().any(|a| a.status == "Needs attention") {
            p.status_warning
        } else if hidden.iter().any(|a| a.unread) {
            p.unread
        } else {
            p.muted_foreground
        };
        if more.hovered() {
            painter.rect_filled(more.rect, 4, p.hover(p.worktree_sidebar_accent));
        }
        painter.text(
            more.rect.center(),
            Align2::CENTER_CENTER,
            format!("+{}", hidden.len()),
            theme::sans(12.),
            color,
        );
    }
    for (index, line) in card.agents.iter().take(shown).enumerate() {
        let middle = rows_top + AGENT_LINE * (index as f32 + 0.5);
        let status = Rect::from_center_size(pos2(left + 2.0, middle), vec2(10.0, 10.0));
        if line.status == "Working" {
            // A turning arc, as Orca's spinner.
            let turn = ui.input(|i| i.time) as f32 * 4.0;
            let points: Vec<_> = (0..=12)
                .map(|step| {
                    let angle = turn + step as f32 / 12.0 * 4.5;
                    status.center() + vec2(angle.cos(), angle.sin()) * 4.0
                })
                .collect();
            painter.add(egui::Shape::line(points, (1.4, p.status_warning)));
            // An agent works for minutes: do not draw the whole window at the display's rate.
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        } else if line.status == "Needs attention" {
            icons::paint(&painter, status, Icon::Bell, p.status_warning);
        } else if line.status == "Idle" {
            painter.circle_stroke(status.center(), 3., (1., p.muted_foreground));
        } else {
            icons::paint(&painter, status, Icon::CircleCheck, p.status_success);
        }
        let mark = Rect::from_center_size(pos2(left + 18.0, middle), vec2(14.0, 14.0));
        icons::paint_agent(&painter, mark, line.agent, p.foreground);
        // Orca's cache timer, at the line's end.
        let mut room = rows_end - 6.0 - left - 30.0;
        if line.unread {
            painter.circle_filled(pos2(left + 23., middle - 5.), 3., p.unread);
        }
        if let Some(left_now) = line.cache_left {
            let secs = left_now.as_secs();
            let clock = format!("{}:{:02}", secs / 60, secs % 60);
            let at = pos2(rows_end - 6.0, middle);
            let shown = painter.text(
                at,
                egui::Align2::RIGHT_CENTER,
                &clock,
                theme::mono(11.0),
                p.muted_foreground,
            );
            ui.interact(
                shown,
                response.id.with(("cache-timer", index)),
                Sense::hover(),
            )
            .on_hover_text(format!("Prompt cache expires in {clock}"));
            room -= shown.width() + 6.0;
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        controls::text(
            ui,
            pos2(left + 30.0, middle),
            room,
            &line.label,
            theme::sans(12.5),
            theme::mix(p.foreground, 0.85, p.worktree_sidebar),
        );
    }
    (response, chosen)
}

impl Desktop {
    pub(crate) fn sidebar(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        // Orca's E′: no seam beside the sidebar, nor under its title bar, and none under the
        // pointer either: only the cursor says the edge resizes.
        controls::quiet_top_edge(ctx, |own| {
            egui::SidePanel::left("project-navigation")
                .frame(controls::surface(p.worktree_sidebar))
                .show_separator_line(false)
                .default_width(self.saved.sidebar_width.unwrap_or(280.0))
                .width_range(220.0..=500.0)
                .show(ctx, |ui| {
                    own(ui);
                    egui::TopBottomPanel::top("sidebar-header")
                        .frame(Frame::NONE)
                        .show_separator_line(false)
                        .exact_height(HEADER_HEIGHT)
                        .show_inside(ui, |ui| self.sidebar_header(ui));
                    egui::TopBottomPanel::bottom("sidebar-toolbar")
                        .frame(Frame::NONE)
                        .exact_height(HEADER_HEIGHT)
                        .show_inside(ui, |ui| self.sidebar_toolbar(ui));
                    egui::CentralPanel::default()
                        .frame(Frame::NONE)
                        .show_inside(ui, |ui| self.sidebar_body(ui));
                });
        });
    }

    /// Orca's Import repositories from folder: the folder is scanned off the UI thread, then
    /// the dialog lists what it found to import, grouped or not.
    pub(crate) fn import_nested(&mut self, ctx: &egui::Context, root: &Path) {
        let scanned = root.to_owned();
        let name = root.file_name().map_or_else(
            || "Projects".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        self.nested = Some(NestedImport {
            root: root.to_owned(),
            scan: Some(crate::job::Job::start(ctx, move || {
                ruca_workspace::groups::scan_nested(&scanned)
            })),
            found: None,
            selected: Default::default(),
            group: name,
        });
    }

    pub(crate) fn nested_import_dialog(&mut self, ctx: &egui::Context) {
        let Some(import) = &mut self.nested else {
            return;
        };
        if let Some(result) = import.scan.as_ref().and_then(crate::job::Job::poll) {
            import.scan = None;
            match result {
                Ok(scan) => {
                    import.selected = scan.repositories.iter().cloned().collect();
                    import.found = Some(scan);
                }
                Err(e) => {
                    self.error = Some(e.to_string());
                    self.nested = None;
                    return;
                }
            }
        }
        let mut answer: Option<Option<bool>> = None;
        let modal = egui::Modal::new("nested-import".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(480.0);
                ui.label(RichText::new("Import repositories from folder").size(16.0).strong());
                let Some(found) = &import.found else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Scanning... {}", import.root.display()));
                    });
                    if ui.button("Stop scan").clicked() {
                        answer = Some(None);
                    }
                    return;
                };
                let count = found.repositories.len();
                let noun = if count == 1 { "repository" } else { "repositories" };
                ui.label(format!("Found {count} {noun} in {}.", import.root.display()));
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    for repo in &found.repositories {
                        let shown = repo.strip_prefix(&import.root).unwrap_or(repo);
                        let mut on = import.selected.contains(repo);
                        if ui.checkbox(&mut on, shown.display().to_string()).changed() {
                            if on {
                                import.selected.insert(repo.clone());
                            } else {
                                import.selected.remove(repo);
                            }
                        }
                    }
                });
                if found.truncated {
                    ui.label(RichText::new("The scan stopped early: the folder holds more.").size(12.0).weak());
                }
                if import.selected.is_empty() {
                    ui.label(
                        RichText::new(
                            "No repositories are selected. Open the parent folder instead to use editor, terminal, and search without Git features.",
                        )
                        .size(12.5)
                        .weak(),
                    );
                } else {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Group these repositories?").strong());
                    ui.label(
                        RichText::new(
                            "Choose this if these projects belong together — a monorepo, or just a set of related repos. Ruca will group them and let you work from the parent folder.",
                        )
                        .size(12.5)
                        .weak(),
                    );
                    ui.horizontal(|ui| {
                        ui.label("Group name");
                        ui.text_edit_singleline(&mut import.group);
                    });
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if import.selected.is_empty() {
                        if controls::primary_button(ui, true, "Open as Folder").clicked() {
                            answer = Some(Some(false));
                        }
                    } else {
                        let grouped = !import.group.trim().is_empty();
                        if controls::primary_button(ui, grouped, "Yes, import as group").clicked() {
                            answer = Some(Some(true));
                        }
                        if ui.button("Import separately").clicked() {
                            answer = Some(Some(false));
                        }
                    }
                    if controls::ghost_button(ui, true, "Cancel").clicked() {
                        answer = Some(None);
                    }
                });
            });
        if modal.should_close() {
            answer.get_or_insert(None);
        }
        let Some(answer) = answer else {
            return;
        };
        let Some(import) = self.nested.take() else {
            return;
        };
        let Some(grouped) = answer else {
            return;
        };
        let paths: Vec<PathBuf> = import.selected.into_iter().collect();
        if paths.is_empty() {
            // Nothing picked: the folder itself, as a folder.
            self.next = Some(Navigation::AddProject(import.root));
            return;
        }
        let group = grouped.then(|| import.group.trim().to_owned());
        match self
            .store
            .import_nested(&import.root, &paths, group.as_deref())
        {
            Ok(_) => self.next = Some(Navigation::Refresh),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn sidebar_header(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        controls::window_drag(ui);
        ui.horizontal_centered(|ui| {
            ui.add_space((theme::TRAFFIC_LIGHTS - self.rail_width()).max(0.0) + 14.0);
            self.app_menu_in_row(ui);
            // Orca's app name, which its menu can hide.
            if self.settings.show_app_name {
                let name = ui.add(
                    Label::new(
                        RichText::new("Ruca")
                            .size(13.0)
                            .color(p.foreground)
                            .strong(),
                    )
                    .selectable(false)
                    .sense(Sense::click()),
                );
                name.context_menu(|ui| {
                    if ui.button("Hide App Name").clicked() {
                        self.settings.show_app_name = false;
                    }
                });
            }
            ui.add_space(2.0);
            let chords = &self.settings.shortcuts;
            let tip = |label, command| shortcuts::tip(ui.ctx(), chords, label, command);
            let (toggle_tip, back_tip, forward_tip) = (
                tip("Toggle sidebar", Command::ToggleSidebar),
                tip("Go back", Command::HistoryBack),
                tip("Go forward", Command::HistoryForward),
            );
            if controls::icon_button_tip(ui, Icon::PanelLeft, "Toggle sidebar", &toggle_tip)
                .clicked()
            {
                self.sidebar_open = false;
            }
            // Orca's Go back and Go forward through the workspaces opened.
            let back = self.visited_at > 0;
            let forward = self.visited_at + 1 < self.visited.len();
            let went_back = ui
                .add_enabled_ui(back, |ui| {
                    controls::small_icon_button_tip(ui, Icon::ArrowLeft, "Go back", &back_tip)
                })
                .inner
                .clicked();
            let went_forward = ui
                .add_enabled_ui(forward, |ui| {
                    controls::small_icon_button_tip(
                        ui,
                        Icon::ArrowRight,
                        "Go forward",
                        &forward_tip,
                    )
                })
                .inner
                .clicked();
            if went_back {
                self.step_history(true);
            }
            if went_forward {
                self.step_history(false);
            }
        });
    }

    /// Search, then the pages the sidebar leads to.
    fn sidebar_nav(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let dim = theme::mix(p.foreground, 0.6, p.worktree_sidebar);
        Frame::new()
            .inner_margin(Margin {
                left: 8,
                right: 8,
                top: 8,
                bottom: 4,
            })
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let (rect, search) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                search.widget_info(|| {
                    WidgetInfo::labeled(
                        WidgetType::Button,
                        true,
                        "Search worktrees and browser tabs",
                    )
                });
                let hot = search.hovered() || search.has_focus();
                let shade = if hot { 0.08 } else { 0.05 };
                ui.painter().rect_filled(
                    rect,
                    theme::RADIUS,
                    theme::mix(p.foreground, shade, p.worktree_sidebar),
                );
                self.nav_row_content(ui, rect, Icon::Search, "Search", dim);
                if hot
                    && let Some(keys) =
                        shortcuts::keys(ui.ctx(), &self.settings.shortcuts, Command::JumpPalette)
                {
                    ui.painter().text(
                        pos2(rect.right() - 8.0, rect.center().y),
                        Align2::RIGHT_CENTER,
                        keys,
                        theme::sans(10.0),
                        theme::mix(p.foreground, 0.55, p.worktree_sidebar),
                    );
                }
                if search.clicked() {
                    self.palette = Some(String::new());
                }

                let fill = RowFill {
                    hover: theme::mix(p.foreground, 0.08, p.worktree_sidebar),
                    current: p.worktree_sidebar_accent,
                };
                // With Orca's app rail, the pages are reached from the rail instead.
                if self.settings.app_rail {
                    return;
                }
                // Each row can be hidden from its menu, as Orca's; the rail's Customize, the same
                // settings, brings them back.
                let hide = |ui: &mut Ui, shown: &mut bool| {
                    if ui.button("Hide from sidebar").clicked() {
                        *shown = false;
                        ui.close();
                    }
                };
                if self.settings.rail_tasks {
                    let tasks_open = self.page == crate::Page::Tasks;
                    let (rect, tasks) = controls::row(ui, 30.0, tasks_open, true, fill, "Tasks");
                    let color = if tasks_open { p.foreground } else { dim };
                    self.nav_row_content(ui, rect, Icon::List, "Tasks", color);
                    icons::paint_brand(
                        ui.painter(),
                        Rect::from_center_size(
                            pos2(rect.right() - 16.0, rect.center().y),
                            vec2(13.0, 13.0),
                        ),
                        "github",
                        theme::mix(p.foreground, 0.45, p.worktree_sidebar),
                    );
                    if tasks.clicked() {
                        self.page = crate::Page::Tasks;
                    }
                    tasks.context_menu(|ui| hide(ui, &mut self.settings.rail_tasks));
                }
                if self.settings.rail_automations {
                    let automations_open = self.page == crate::Page::Automations;
                    let (rect, automations) =
                        controls::row(ui, 30.0, automations_open, true, fill, "Automations");
                    let color = if automations_open { p.foreground } else { dim };
                    self.nav_row_content(ui, rect, Icon::Automations, "Automations", color);
                    if automations.clicked() {
                        self.page = crate::Page::Automations;
                    }
                    automations.context_menu(|ui| hide(ui, &mut self.settings.rail_automations));
                }
                // Orca's Skills row, hidden by default.
                if self.settings.rail_skills {
                    let skills_open = self.page == crate::Page::Skills;
                    let (rect, skills) = controls::row(ui, 30.0, skills_open, true, fill, "Skills");
                    let color = if skills_open { p.foreground } else { dim };
                    self.nav_row_content(ui, rect, Icon::Skills, "Skills", color);
                    if skills.clicked() {
                        self.page = crate::Page::Skills;
                    }
                    skills.context_menu(|ui| hide(ui, &mut self.settings.rail_skills));
                }
                // Orca's Artifacts row, hidden by default too.
                if self.settings.rail_artifacts {
                    let open = self.page == crate::Page::Artifacts;
                    let (rect, row) = controls::row(ui, 30.0, open, true, fill, "Artifacts");
                    let color = if open { p.foreground } else { dim };
                    self.nav_row_content(ui, rect, Icon::FileText, "Artifacts", color);
                    if row.clicked() {
                        self.page = crate::Page::Artifacts;
                    }
                    row.context_menu(|ui| hide(ui, &mut self.settings.rail_artifacts));
                }
            });
    }

    fn nav_row_content(&self, ui: &Ui, rect: Rect, icon: Icon, label: &str, color: Color32) {
        let middle = rect.center().y;
        icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(rect.left() + 16.0, middle), vec2(16.0, 16.0)),
            icon,
            color,
        );
        controls::text(
            ui,
            pos2(rect.left() + 32.0, middle),
            rect.width() - 40.0,
            label,
            theme::sans(13.0),
            color,
        );
    }

    /// The help menu's items, in the sidebar's foot or the rail's account menu.
    pub(crate) fn help_items(&mut self, ui: &mut Ui) {
        if ui.button("Keyboard Shortcuts").clicked() {
            self.open_settings(ui.ctx(), Some(crate::settings::Pane::Shortcuts));
            ui.close();
        }
        ui.separator();
        // Orca's links, to Ruca's own pages.
        if ui.button("Docs").clicked() {
            crate::browser::open_external(ui.ctx(), "https://github.com/saintlee83/ruca#readme");
        }
        if ui.button("Changelog").clicked() {
            crate::browser::open_external(
                ui.ctx(),
                "https://github.com/saintlee83/ruca/commits/main",
            );
        }
        if ui.button("GitHub").clicked() {
            crate::browser::open_external(ui.ctx(), "https://github.com/saintlee83/ruca");
        }
        ui.separator();
        if updates::Updates::configured() && ui.button("Check for Updates").clicked() {
            self.updates.open(ui.ctx());
        }
        if ui.button("Restart Ruca").clicked() && self.next.is_none() {
            self.next = Some(Navigation::Restart);
            ui.close();
        }
    }

    fn sidebar_toolbar(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let top = ui.max_rect().top();
        ui.painter()
            .hline(ui.max_rect().x_range(), top, p.hairline());
        // With Orca's app rail, settings and help live in the rail's account menu, and Reveal
        // current and the board on the rail itself.
        let rail = self.settings.app_rail;
        ui.horizontal_centered(|ui| {
            ui.add_space(8.0);
            ui.spacing_mut().item_spacing.x = 4.0;
            if !rail {
                if controls::small_icon_button(ui, Icon::Settings, "Settings").clicked() {
                    self.open_settings(ui.ctx(), None);
                }
                let help = controls::small_icon_button(ui, Icon::Help, "Help");
                egui::Popup::menu(&help).show(|ui| self.help_items(ui));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
                if !rail {
                    if self.settings.workspace_board {
                        let board_label = if self.board_open {
                            "Close workspace board"
                        } else {
                            "Workspace board"
                        };
                        if controls::small_icon_button(ui, Icon::Kanban, board_label).clicked() {
                            self.board_open = !self.board_open;
                            self.page = crate::Page::Workbench;
                        }
                    }
                    let current = self.workspace.is_some();
                    // Orca's Reveal current, which says why it cannot when nothing is open.
                    let scroll = ui
                        .add_enabled_ui(current, |ui| {
                            controls::small_icon_button(ui, Icon::Crosshair, "Reveal current")
                        })
                        .inner
                        .on_disabled_hover_text("Nothing is open");
                    if scroll.clicked() {
                        self.scroll_to_current = true;
                    }
                }
                if controls::small_icon_button(ui, Icon::ChevronsUp, "Jump to top").clicked() {
                    self.jump_to_top = true;
                }
                if let Some(url) = self.active_page_address() {
                    ui.push_id(("open-web-page", url), |ui| {
                        if controls::small_icon_button(
                            ui,
                            Icon::ExternalLink,
                            "Open Page In Default Browser",
                        )
                        .clicked()
                        {
                            crate::browser::open_external(ui.ctx(), url);
                        }
                    });
                }
            });
        });
    }

    fn sidebar_body(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        // A folder dropped on the sidebar is added as a project, through the guard that asks
        // about unsaved files first.
        let over = ui
            .ctx()
            .pointer_latest_pos()
            .is_some_and(|pos| ui.max_rect().contains(pos));
        // Orca's drop overlay while something is dragged over the sidebar.
        let hovering = ui.input(|i| !i.raw.hovered_files.is_empty());
        if over && hovering {
            let p = theme::palette(ui.ctx());
            let area = ui.max_rect().shrink(6.0);
            ui.painter().rect(
                area,
                8,
                theme::mix(p.primary, 0.08, p.worktree_sidebar),
                (1.5, theme::mix(p.primary, 0.6, p.worktree_sidebar)),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                "Drop folder to add project",
                theme::sans(14.0),
                p.foreground,
            );
        }
        if over
            && let Some(folder) = ui.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|file| file.path.clone())
                    .find(|path| path.is_dir())
            })
        {
            self.next = Some(Navigation::AddProject(folder));
        }
        let fill = RowFill {
            hover: theme::mix(p.foreground, 0.08, p.worktree_sidebar),
            current: p.worktree_sidebar_accent,
        };
        ui.spacing_mut().item_spacing.y = 0.0;
        if self.scroll_to_current {
            // As in Orca, revealing a workspace brings their list back.
            self.activity_view = false;
        }
        let rail = self.settings.app_rail;
        if rail && self.activity_view {
            // Opened from the rail, Activity has the sidebar and its title to itself.
            ui.add_space(8.0);
            self.activity_list(ui);
            return;
        }
        self.sidebar_nav(ui);
        let bots_first = self.settings.bots.enabled && self.settings.bots.above_projects;
        if bots_first && !self.activity_view {
            // Keep the workspace toolbar reachable with long bot lists.
            egui::ScrollArea::vertical()
                .id_salt("bots-before-projects")
                .max_height((ui.available_height() * 0.4).max(42.))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    Frame::new()
                        .inner_margin(Margin::symmetric(8, 2))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.;
                            self.bots_section(ui, &p);
                        });
                });
        }

        ui.add_space(8.0);
        let can_branch = self.creation.is_none()
            && (self.is_git()
                || self
                    .project
                    .as_ref()
                    .and_then(|p| self.folder_group(p))
                    .is_some());
        controls::strip(ui, 32.0, 8.0, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let new_worktree = ui
                    .add_enabled_ui(can_branch, |ui| {
                        let tip = shortcuts::tip(
                            ui.ctx(),
                            &self.settings.shortcuts,
                            "New workspace",
                            Command::NewWorkspace,
                        );
                        controls::small_icon_button_tip(ui, Icon::Plus, "New workspace", &tip)
                    })
                    .inner;
                if new_worktree.clicked() {
                    self.open_worktree_form();
                }
                let add = controls::small_icon_button(ui, Icon::FolderPlus, "Add project");
                egui::Popup::menu(&add).show(|ui| {
                    // Orca's three ways to add, each its own entry.
                    if ui.button("Browse folder…").clicked() {
                        self.open_project_step(crate::AddStep::Start);
                        ui.close();
                    }
                    if ui.button("Clone from URL…").clicked() {
                        self.open_project_step(crate::AddStep::Clone);
                        ui.close();
                    }
                    if ui.button("Create new project…").clicked() {
                        self.open_project_step(crate::AddStep::Create);
                    }
                    if !self.groups.is_empty() {
                        let mut target = None;
                        ui.menu_button("New folder workspace", |ui| {
                            for group in &self.groups {
                                if ui.button(&group.name).clicked() {
                                    target = Some(group.id.clone());
                                    ui.close();
                                }
                            }
                        });
                        if let Some(target) = target {
                            self.new_folder_in(&target);
                            ui.close();
                        }
                    }
                    if ui.button("Remote runtime…").clicked() {
                        self.remote.open(&self.store);
                    }
                    if ui.button("Import repositories from folder…").clicked() {
                        crate::picker::import(ui.ctx());
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Refresh projects").clicked() {
                        self.next = Some(Navigation::Refresh);
                    }
                });
                self.workspace_options(ui, &p);
                self.collapse_button(ui);
                // Orca's Activity bell: the agents of every workspace in the list's place,
                // with a dot while some hold something unread. The rail has its own.
                if !rail {
                    let unread = self.unread_threads();
                    let tip = if unread > 0 {
                        format!("{unread} unread")
                    } else {
                        "Activity".to_owned()
                    };
                    let bell = controls::small_icon_button_tip(ui, Icon::Bell, "Activity", &tip);
                    if unread > 0 {
                        let dot = bell.rect.right_top() + egui::vec2(-4.0, 4.0);
                        ui.painter().circle_filled(dot, 3.0, p.unread);
                    }
                    if bell.clicked() {
                        self.activity_view = !self.activity_view;
                        self.inbox.toggle(self.activity_view);
                    }
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add_space(8.0);
                    ui.add(
                        Label::new(
                            RichText::new(if self.settings.view.group == Group::Project {
                                "Projects"
                            } else {
                                "Workspaces"
                            })
                            .size(12.0)
                            .color(p.muted_foreground),
                        )
                        .selectable(false),
                    );
                });
            });
        });

        if self.provision.is_some() {
            controls::strip(ui, 28.0, 8.0, |ui| {
                ui.add_space(8.0);
                ui.add(egui::Spinner::new().size(12.0));
                ui.add(
                    Label::new(RichText::new("Setting up repository…").size(12.0).weak())
                        .selectable(false),
                );
            });
        }
        self.getting_started(ui);
        if self.activity_view {
            self.activity_list(ui);
            return;
        }
        self.cards_intro(ui);
        let mut list = egui::ScrollArea::vertical()
            .id_salt("workspace-list")
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.jump_to_top) {
            list = list.vertical_scroll_offset(0.0);
        }
        list.show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin {
                    left: 8,
                    right: 8,
                    top: 2,
                    bottom: 8,
                })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    self.project_list(ui, &p, fill);
                    if !bots_first {
                        self.bots_section(ui, &p);
                    }
                });
        });
    }

    pub(crate) fn open_project_form(&mut self) {
        self.open_project_step(crate::AddStep::Start);
    }

    /// Orca's add project dialog, at one of its steps.
    pub(crate) fn open_project_step(&mut self, step: crate::AddStep) {
        self.project_picker = None;
        self.error = None;
        self.form = Some(Form::Project {
            step,
            path: String::new(),
            url: String::new(),
            name: String::new(),
        });
    }

    /// A project's workspaces and what is noted about them: the live ones for the open
    /// project, the last read for any other.
    pub(crate) fn listed(&self, project: &Project) -> (&[Workspace], &BTreeMap<PathBuf, Metadata>) {
        match self.listings.get(&project.path) {
            _ if self.project.as_ref() == Some(project) => (&self.workspaces[..], &self.metadata),
            Some(listing) => (&listing.workspaces[..], &listing.metadata),
            None => (&[][..], &NO_METADATA),
        }
    }

    /// Takes in what changed in a project's notes: at once for the open project, with the
    /// next read for any other.
    pub(crate) fn reload_metadata(&mut self, project: &Project) {
        // By path: a change can end after its project was renamed.
        if self.project.as_ref().is_none_or(|p| p.path != project.path) {
            self.listings_stale = true;
            return;
        }
        match self.store.project_metadata(project) {
            Ok(entries) => self.metadata = entries,
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn project_list(&mut self, ui: &mut Ui, p: &Palette, fill: RowFill) {
        self.finish_card_drop(ui.ctx());
        let scroll_to_current = std::mem::take(&mut self.scroll_to_current);
        if scroll_to_current {
            self.reveal_card_ancestors();
        }
        if self.projects.is_empty() && self.catalog_recovery.unreadable() {
            controls::empty_state(ui, "Ruca cannot read its project list.");
            ui.add_space(10.0);
            ui.vertical_centered(|ui| {
                if controls::primary_button(ui, true, "Recover project list").clicked() {
                    self.catalog_recovery.review(ui.ctx(), &self.store);
                }
            });
            return;
        }
        if self.projects.is_empty() && self.groups.is_empty() {
            controls::empty_state(ui, "No projects yet.");
            ui.add_space(10.0);
            ui.vertical_centered(|ui| {
                if controls::primary_button(ui, true, "Add project").clicked() {
                    self.open_project_form();
                }
            });
            return;
        }
        let mut open = None;
        let mut toggle = None;
        let mut order = Vec::new();
        let mut shown = vec![];
        let mut pick = None;
        let mut delete_picked = false;
        let mut ordered_paths = std::collections::BTreeSet::new();
        let mut review_conflicts = None;
        let mut open_link = None;
        // The toast's Back, unless the sort was changed again since.
        if crate::toast::acted(ui.ctx(), BACK_TO_SORT)
            && let Some(sorted) = self.manual_switch.take()
            && self.settings.view.sort == Sort::Manual
        {
            self.settings.view.sort = sorted;
        }
        let mut drag = card_drop::Drag::default();
        let mut open_workspace = None;
        let mut agent_line = None;
        let mut continue_agent = None;
        let mut mark_agent = None;
        let mut return_to_input = false;
        let mut parent_change: Option<(PathBuf, Option<PathBuf>)> = None;
        let mut child_of: Option<Workspace> = None;
        let mut hand_over = None;
        let mut wake = false;
        let mut fold_children: Option<PathBuf> = None;
        let mut dismissed: Option<PathBuf> = None;
        let (mut retry_scan, mut revealed) = (false, false);
        let mut mute_change: Option<(String, bool)> = None;
        let mut leave_page = false;
        let mut archive_change = None;
        let mut meta_change = None;
        let mut request = None;
        // Orca's keyboard in the list: arrows, Home and End move between cards, Enter opens
        // one and Command+Backspace deletes it. A click or another field ends it.
        // The keys belong to a dialog over the list, such as the one that deletes a card.
        if self.list_cursor.is_some() && ui.memory(|m| m.top_modal_layer().is_none()) {
            let count = self.card_order.len();
            let ctx = ui.ctx().clone();
            let elsewhere =
                ctx.memory(|m| m.focused().is_some()) || ctx.input(|i| i.pointer.any_pressed());
            let on = self.list_position().filter(|_| !elsewhere);
            // A row that left the list takes the cursor with it: the keys never act on the
            // workspace that took its place.
            if on.is_none() {
                self.list_cursor = None;
            }
            if let Some(mut at) = on {
                let none = egui::Modifiers::NONE;
                let [up, down, home, end, enter, escape] = ctx.input_mut(|i| {
                    [
                        Key::ArrowUp,
                        Key::ArrowDown,
                        Key::Home,
                        Key::End,
                        Key::Enter,
                        Key::Escape,
                    ]
                    .map(|key| i.consume_key(none, key))
                });
                let delete = ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::COMMAND, Key::Backspace)
                        || i.consume_key(none, Key::Delete)
                });
                if up {
                    at = (at + count - 1) % count;
                }
                if down {
                    at = (at + 1) % count;
                }
                if home {
                    at = 0;
                }
                if end {
                    at = count - 1;
                }
                let (project, path) = self.card_order[at].clone();
                self.list_cursor = Some((project.clone(), path.clone()));
                if delete && self.project.as_ref() == Some(&project) {
                    request = Some(Request::Delete(path.clone()));
                } else if delete {
                    let first =
                        format!("Open a workspace of {} before deleting one.", project.name);
                    crate::toast::info(&ctx, first);
                }
                if enter {
                    self.list_cursor = None;
                    self.next = Some(if self.project.as_ref() == Some(&project) {
                        Navigation::Workspace(path)
                    } else {
                        Navigation::Open(project, path)
                    });
                }
                if escape {
                    self.list_cursor = None;
                }
            }
        }
        let marks = project_marks(&self.projects);
        let multiple = project_badges::multiple(&self.projects, &self.settings.hidden_projects);
        // Out of `self` while the cards borrow it; put back after them.
        let mut renaming = self.renaming.take();
        let mut stop_renaming = false;
        let mut group_change: Option<GroupChange> = None;
        let mut project_action: Option<(Project, ProjectAction)> = None;
        let mut create_in = None;
        let mut unhide: Option<String> = None;
        let mut any_card = false;
        // The project headers drawn, by project and place, and the one being dragged.
        let mut headers: Vec<(usize, Rect)> = vec![];
        let mut header_drag: Option<(usize, bool)> = None;
        let hidden = self.settings.hidden_projects.clone();
        // Left out of the rows: hidden projects, and those the Projects filter does not pick.
        let mut excluded = hidden.clone();
        let picked = &self.settings.project_filter;
        if !picked.is_empty() {
            excluded.extend(
                self.projects
                    .iter()
                    .map(|p| p.path.to_string_lossy().into_owned())
                    .filter(|key| !picked.contains(key)),
            );
        }
        let mut rows = project_rows(&self.projects, &self.groups, &self.collapsed, &excluded);
        if self.settings.project_order_recent {
            by_recency(&mut rows, |index| {
                let latest = self
                    .listed(&self.projects[index])
                    .0
                    .iter()
                    .filter_map(|w| self.last_activity(&w.path))
                    .max()
                    .unwrap_or_default();
                u64::MAX - latest
            });
        }
        let mut group_rects: Vec<(String, Rect)> = vec![];
        let (mut request_prompt, mut new_subgroup, mut refresh) = (None, None, false);
        let mut delete_group = None;
        let parents = card_drop::parents(&self.metadata);
        for section in self.card_sections(rows, &excluded) {
            let (lane, mut cards) = match section {
                Section::Group(group) => {
                    let group = &self.groups[group];
                    let key = group_key(&group.id);
                    let expanded = !self.collapsed.contains(&key);
                    let id = ui.id().with(("project-group", &group.id));
                    let (rect, response) = controls::keyed_row(ui, id, 28.0, fill, &group.name);
                    group_rects.push((group.id.clone(), rect));
                    let middle = rect.center().y;
                    // A group inside another sits under it, indented.
                    let depth = group_depth(group, &self.groups);
                    let left = rect.left() + 14.0 * depth as f32;
                    icons::paint(
                        ui.painter(),
                        Rect::from_center_size(pos2(left + 14.0, middle), vec2(14.0, 14.0)),
                        Icon::FolderTree,
                        p.muted_foreground,
                    );
                    let used = controls::text(
                        ui,
                        pos2(left + 28.0, middle),
                        rect.right() - left - 76.0,
                        &group.name,
                        theme::sans(13.0),
                        p.foreground,
                    );
                    // Orca's count of the group's projects.
                    controls::text(
                        ui,
                        pos2(left + 36.0 + used, middle),
                        40.0,
                        &group.projects.len().to_string(),
                        theme::sans(11.0),
                        p.muted_foreground,
                    );
                    icons::paint(
                        ui.painter(),
                        Rect::from_center_size(pos2(rect.right() - 14.0, middle), vec2(14.0, 14.0)),
                        if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        p.muted_foreground,
                    );
                    if response.clicked() {
                        toggle = Some(key);
                    }
                    // Orca's group menu.
                    response.context_menu(|ui| {
                        if ui.button("Rename group").clicked() {
                            request_prompt = Some(Prompt::RenameGroup {
                                id: group.id.clone(),
                                name: group.name.clone(),
                            });
                            ui.close();
                        }
                        if ui.button("New folder workspace…").clicked() {
                            request_prompt =
                                Some(Prompt::Folder(Box::new(folder::FolderForm::new(group))));
                            ui.close();
                        }
                        if ui.button("New subgroup").clicked() {
                            new_subgroup = Some(group.id.clone());
                            ui.close();
                        }
                        if ui.button("Refresh projects").clicked() {
                            refresh = true;
                            ui.close();
                        }
                        ui.separator();
                        let delete = RichText::new("Delete group").color(p.destructive);
                        if ui.button(delete).clicked() {
                            delete_group = Some((group.id.clone(), group.name.clone()));
                            ui.close();
                        }
                    });
                    continue;
                }
                Section::Cards(lane, cards) => (lane, cards),
            };
            any_card = true;
            if let Lane::Project(index) = lane {
                let project = &self.projects[index];
                let current = self.project.as_ref() == Some(project);
                let git = project.kind == ProjectKind::Git;
                let expanded = !self.collapsed.contains(&project.path);
                let id = ui.id().with(("project-header", &project.path));
                let (rect, response) = controls::keyed_row(ui, id, 28.0, fill, &project.name);
                // Orca's project order: a header is dragged to its place among the others.
                let response = response.interact(Sense::click_and_drag());
                if response.drag_started() || response.dragged() || response.drag_stopped() {
                    header_drag = Some((headers.len(), response.drag_stopped()));
                }
                headers.push((index, rect));
                let middle = rect.center().y;
                if marks::header(
                    ui,
                    Rect::from_center_size(pos2(rect.left() + 14.0, middle), vec2(16., 16.)),
                    project,
                    &marks[index],
                    self.settings.mark(&project.path),
                    self.listed(project).0.len(),
                ) {
                    request = Some(Request::Settings(project.clone()));
                }
                // A failed scan's mark follows the name, clear of the hover actions.
                let failed = self.listings.get(&project.path).and_then(Listing::trouble);
                let used = controls::text(
                    ui,
                    pos2(rect.left() + 28.0, middle),
                    rect.width() - if failed.is_some() { 122.0 } else { 56.0 },
                    &project.name,
                    theme::sans(13.0),
                    if current {
                        p.foreground
                    } else {
                        theme::mix(p.foreground, 0.85, p.worktree_sidebar)
                    },
                );
                // The fold arrow sits at the trailing edge, turned while the project is folded.
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(pos2(rect.right() - 14.0, middle), vec2(14.0, 14.0)),
                    if expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    p.muted_foreground,
                );
                // One tooltip at a time: on the scan's mark, its card rather than the path.
                let scan_mark = Rect::from_center_size(
                    pos2(rect.left() + 42.0 + used, middle),
                    vec2(16.0, 16.0),
                );
                let response = if failed.is_some() && ui.rect_contains_pointer(scan_mark) {
                    response
                } else {
                    response.on_hover_text(project.path.display().to_string())
                };
                if let Some(failed) = &failed {
                    let scanning = self.listings_job.is_some();
                    retry_scan |= scan_failure(ui, scan_mark, project, failed, scanning);
                }
                // Orca's hover actions: the project's menu and a new workspace in it, before the
                // arrow. They stay while the menu is open, with the pointer on it.
                let menu_id = id.with("actions");
                let hovering = egui::Popup::is_id_open(ui.ctx(), menu_id)
                    || crate::focus::within(ui, rect)
                    || ui
                        .ctx()
                        .pointer_hover_pos()
                        .is_some_and(|pos| rect.contains(pos));
                let mut menu_button = None;
                if hovering {
                    let actions =
                        Rect::from_center_size(pos2(rect.right() - 36.0, middle), vec2(20.0, 20.0));
                    let create =
                        Rect::from_center_size(pos2(rect.right() - 58.0, middle), vec2(20.0, 20.0));
                    let menu = ui.put(actions, |ui: &mut Ui| {
                        controls::small_icon_button(ui, Icon::Ellipsis, "Project actions")
                    });
                    let can_create =
                        (git || self.folder_group(project).is_some()) && self.creation.is_none();
                    let new = ui.put(create, |ui: &mut Ui| {
                        ui.add_enabled_ui(can_create, |ui| {
                            controls::small_icon_button(ui, Icon::Plus, "Create workspace")
                        })
                        .inner
                    });
                    if new.clicked() {
                        create_in = Some(project.clone());
                    }
                    menu_button = Some(menu);
                }
                if response.clicked() {
                    toggle = Some(project.path.clone());
                }
                let mut items = |ui: &mut Ui| {
                    if let Some(action) = project_menu(ui, project, &self.groups) {
                        project_action = Some((project.clone(), action));
                        ui.close();
                    }
                };
                response.context_menu(&mut items);
                if let Some(menu) = &menu_button {
                    egui::Popup::menu(menu).id(menu_id).show(&mut items);
                }
                if !expanded {
                    continue;
                }
                // Orca's Loading workspaces… while another project's list is first read.
                if !current
                    && self.listings_job.is_some()
                    && !self.listings.contains_key(&project.path)
                {
                    controls::strip(ui, 26.0, 0.0, |ui| {
                        ui.add_space(26.0);
                        ui.add(egui::Spinner::new().size(11.0));
                        ui.label(RichText::new("Loading workspaces…").size(12.0).weak());
                    });
                }
            } else if lane != Lane::All {
                let key = lane.fold_key(self);
                let expanded = !self.collapsed.contains(&key);
                let (rect, response) =
                    self.status_header(ui, p, fill, &lane, cards.len(), expanded);
                drag.header(&lane, rect);
                if response.clicked() {
                    toggle = Some(key);
                }
                if !expanded {
                    continue;
                }
            }
            // Populate each card once, including folded descendants. These are
            // the same cached rows drawn below, never another session read.
            let lineage = lineage::rows(cards.iter_mut().map(|((index, w), card)| {
                card.agents = self.card_agents(&w.path);
                card.current = self.project.as_ref() == Some(&self.projects[*index])
                    && self.workspace.as_ref() == Some(&w.path);
                (
                    card.depth,
                    self.collapsed.contains(&children_key(&w.path)),
                    lineage::Signal::of(card),
                )
            }));
            for (((index, w), mut card), row) in cards.into_iter().zip(lineage) {
                if !row.visible {
                    drag.row(&lane, index, w, card.depth, None);
                    continue;
                }
                let project = &self.projects[index];
                let current = self.project.as_ref() == Some(project);
                let git = project.kind == ProjectKind::Git;
                let (workspaces, metadata) = self.listed(project);
                row.apply(&mut card);
                card.deletable = current && git && !w.is_main;
                card.notice = self.card_notices.get(&w.path).map(String::as_str);
                let preferences = self.settings.cards;
                let compact = preferences.compact_agents(self.settings.compact_cards);
                card.agents_folded =
                    self.collapsed.contains(&agents_key(&w.path, compact)) != compact;
                if preferences.ports {
                    card.ports = self.ports.live(&w.path).len();
                }
                let meta = metadata.get(&w.path);
                let first = ordered_paths.insert((index, w.path.as_path()));
                if first {
                    order.push((project.clone(), w.path.clone()));
                }
                let repeated = card.repeated;
                shown.push(picked::Shown {
                    project,
                    workspace: w,
                    repeated,
                });
                let selected = card.current;
                let asleep = self.asleep(&w.path);
                card.asleep = asleep;
                card.live = self.has_sessions(&w.path);
                let reviews = self.listings.get(&project.path).map(|l| &*l.pulls);
                let link = meta.and_then(|m| m.pull.as_ref());
                let chosen_pull = workspace_pull(reviews, w.branch.as_deref(), link);
                let pull = chosen_pull.and_then(|(_, pull)| pull);
                card.pull = chosen_pull
                    .filter(|_| preferences.pulls)
                    .map(
                        |(number, pull)| match pull.is_some_and(|pull| pull.is_draft) {
                            true => format!("Draft #{number}"),
                            false => format!("#{number}"),
                        },
                    );
                card.live |= card
                    .agents
                    .iter()
                    .any(|a| matches!(a.key, ThreadKey::Chat(_)));
                let depth = card.depth;
                if !preferences.activity {
                    card.agents.clear();
                }
                // The owner of a card in a shared lane is independent of the open project.
                let badge = (self.settings.card_project_icon
                    && !matches!(lane, Lane::Project(_))
                    && renaming.as_ref().is_none_or(|(path, occurrence, _)| {
                        *path != w.path || *occurrence != repeated
                    }))
                .then_some((project.name.as_str(), &marks[index]));
                let links = self
                    .workspace_details(project, &w.path)
                    .map_or(&[][..], |d| d.links.as_slice());
                let shared = !matches!(lane, Lane::Project(_))
                    && multiple
                    && self.settings.card_project_name;
                let rollup = pull.and_then(|pr| reviews?.badges.get(&pr.number));
                let checks = pull.and_then(|pr| card_checks(&self.checks, w, pr.number, rollup));
                let conflicting_pull = rollup
                    .filter(|result| preferences.pulls && result.conflicting)
                    .and_then(|_| {
                        let repo = reviews?.repo.as_ref()?;
                        Some(format!("https://github.com/{repo}/pull/{}", pull?.number))
                    });
                let conflicts = if selected {
                    self.review.conflict_count(&w.path)
                } else {
                    0
                };
                let content = display::Content {
                    options: &self.settings,
                    project: badge,
                    project_name: shared.then_some(project.name.as_str()),
                    links,
                    pull,
                    checks,
                    conflicts,
                    conflicting_pull,
                };
                let (card, hit) = worktree_card(ui, p, &card, &project.path, &w.path, content);
                let control_clicked = hit.is_some();
                let gesture = picked::Gesture::of(ui);
                // Command or Ctrl and Shift only select.
                let selects = gesture != picked::Gesture::Plain;
                let this = picked::Shown {
                    project,
                    workspace: w,
                    repeated,
                };
                let is_picked = self.picked.has(&this);
                if card.clicked() && !control_clicked {
                    pick = Some((this.place(), gesture));
                } else if card.secondary_clicked() && !is_picked {
                    pick = Some((this.place(), picked::Gesture::Plain));
                }
                return_to_input |= matches!(
                    hit,
                    Some(
                        CardHit::MarkAgent(..)
                            | CardHit::CopyAgent(..)
                            | CardHit::AgentMenuDismissed
                            | CardHit::Children
                            | CardHit::Agents
                    )
                );
                match hit {
                    Some(CardHit::AgentMenuDismissed) => {}
                    Some(CardHit::Conflicts) => review_conflicts = Some(w.path.clone()),
                    Some(CardHit::Link(url)) => open_link = Some(url),
                    Some(CardHit::Project) => request = Some(Request::Settings(project.clone())),
                    Some(CardHit::Agent(key)) => {
                        agent_line = Some((w.path.clone(), key));
                    }
                    Some(CardHit::ContinueAgent(source)) => {
                        continue_agent = Some((w.path.clone(), source))
                    }
                    Some(CardHit::MarkAgent(key, read)) => mark_agent = Some((key, read)),
                    Some(CardHit::CopyAgent(key)) => {
                        self.copy_agent_reference(ui.ctx(), &w.path, key)
                    }
                    Some(CardHit::Children) => fold_children = Some(children_key(&w.path)),
                    Some(CardHit::Delete) => request = Some(Request::Delete(w.path.clone())),
                    // Retry asks again through the dialog, which checks the worktree afresh.
                    Some(CardHit::Retry) => {
                        request = Some(Request::Delete(w.path.clone()));
                        dismissed = Some(w.path.clone());
                    }
                    Some(CardHit::Dismiss) => dismissed = Some(w.path.clone()),
                    Some(CardHit::Agents) => fold_children = Some(agents_key(&w.path, compact)),
                    None => {}
                }
                // Orca's rename in place: a double-click on the open project's card edits its
                // title; Enter or leaving the field saves, Escape keeps the old name.
                if current
                    && !control_clicked
                    && !selects
                    && card.double_clicked()
                    // It would start from, and save again, the name before that change.
                    && !self.saves_notes()
                {
                    renaming = Some((w.path.clone(), repeated, card_title(w, meta).to_owned()));
                }
                if let Some((path, occurrence, text)) = &mut renaming
                    && *path == w.path
                    && *occurrence == repeated
                {
                    let indent = lineage::indent(card.rect, depth);
                    let at = Rect::from_min_max(
                        pos2(card.rect.left() + indent + 20.0, card.rect.top() + 5.0),
                        pos2(card.rect.right() - 8.0, card.rect.top() + 27.0),
                    );
                    let edit = ui.put(
                        at,
                        egui::TextEdit::singleline(text)
                            .font(theme::sans(13.5))
                            .desired_width(at.width()),
                    );
                    controls::name(&edit, "Workspace name");
                    if !edit.has_focus() && !edit.lost_focus() {
                        edit.request_focus();
                    }
                    if let Some(converted) = controls::shortcodes(text) {
                        *text = converted;
                    }
                    if edit.lost_focus() {
                        if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            meta_change = Some((
                                w.clone(),
                                Patch {
                                    name: Some(text.trim().to_owned()),
                                    ..Default::default()
                                },
                            ));
                        }
                        stop_renaming = true;
                    }
                }
                if selected && scroll_to_current && !revealed {
                    card.scroll_to_me(Some(Align::Center));
                    revealed = true;
                }
                // Orca's flash on the card Reveal current found, and the ring of the card the
                // list's keyboard is on.
                if selected {
                    let flash = self
                        .revealed_at
                        .map(|at| at.elapsed().as_secs_f32())
                        .filter(|seconds| *seconds < 0.9);
                    if let Some(seconds) = flash {
                        let fade = p.primary.gamma_multiply(1.0 - seconds / 0.9);
                        ui.painter().rect_stroke(
                            card.rect,
                            8,
                            (2.0, fade),
                            egui::StrokeKind::Inside,
                        );
                        ui.ctx().request_repaint();
                    }
                }
                if is_picked {
                    let left = card.rect.left() + lineage::indent(card.rect, depth);
                    ui.painter().rect(
                        card.rect.with_min_x(left),
                        8,
                        p.ring.gamma_multiply(0.14),
                        (1.0, p.ring),
                        egui::StrokeKind::Inside,
                    );
                    ui.ctx()
                        .accesskit_node_builder(card.id, |node| node.set_description("Selected"));
                }
                if first && self.list_cursor.as_ref() == order.last() {
                    ui.painter()
                        .rect_stroke(card.rect, 8, (1.5, p.ring), egui::StrokeKind::Inside);
                }
                // Orca's hover card: who the workspace is, then its notes and linked work.
                let card = card.on_hover_ui(|ui| {
                    ui.set_max_width(320.0);
                    ui.label(RichText::new(card_title(w, meta)).strong());
                    if asleep {
                        ui.weak("Sleeping · Open for a fresh shell");
                    }
                    if w.is_main && git {
                        ui.label(RichText::new("Primary worktree").size(11.5).weak());
                    }
                    if let Some(creation) = self
                        .workspace_details(project, &w.path)
                        .and_then(|d| d.creation)
                    {
                        use ruca_workspace::lineage::CreationSource;
                        ui.weak(match creation.source {
                            CreationSource::Desktop => "Created in Ruca",
                            CreationSource::Cli => "Created with the Ruca CLI",
                            CreationSource::Paired => "Created by a paired client",
                            CreationSource::Automation => "Created by an automation",
                            CreationSource::Unknown => "Source unavailable",
                        });
                    }
                    if let Some(branch) = &w.branch {
                        ui.label(RichText::new(branch).size(12.0));
                    }
                    ui.label(
                        RichText::new(w.path.display().to_string())
                            .font(theme::mono(11.0))
                            .weak(),
                    );
                    if let Some(m) = meta {
                        if let Some(status) = &m.status {
                            ui.label(RichText::new(crate::board::status_label(status)).size(12.0));
                        }
                        if let Some(parent) = &m.parent {
                            ui.label(
                                RichText::new(format!("Parent: {}", parent.display()))
                                    .size(12.0)
                                    .weak(),
                            );
                        }
                        if !m.comment.trim().is_empty() {
                            ui.separator();
                            ui.label(RichText::new("Notes").size(11.0).weak());
                            ui.label(&m.comment);
                        }
                    }
                    if pull.is_some() || !links.is_empty() {
                        ui.separator();
                        ui.label(RichText::new("Linked work").size(11.0).weak());
                        if let Some(pull) = pull {
                            ui.label(format!("#{} {}", pull.number, pull.title));
                            if let Some(status) = checks {
                                ui.colored_label(status.color(p), status.label());
                            }
                        }
                        for link in links.iter().take(6) {
                            ui.label(display::link_label(link));
                        }
                    }
                    let live = self.ports.live(&w.path);
                    if !live.is_empty() {
                        ui.separator();
                        let heading = match live.len() {
                            1 => "1 live port".to_owned(),
                            n => format!("{n} live ports"),
                        };
                        ui.label(RichText::new(heading).size(11.0).weak());
                        for listener in live {
                            ui.label(
                                RichText::new(format!("{}:{}", listener.address, listener.port))
                                    .font(theme::mono(11.5)),
                            );
                        }
                    }
                });
                drag.row(&lane, index, w, depth, Some(&card));
                // A card leads back to the workbench, as in Orca.
                if card.clicked() && !control_clicked && !selects {
                    leave_page = true;
                    wake |= selected && asleep;
                }
                // Reopening the current workspace would drop its open editor tabs.
                if card.clicked() && !control_clicked && !selects && !selected {
                    if current {
                        open_workspace = Some(w.path.clone());
                    } else {
                        open = Some((project.clone(), w.path.clone()));
                    }
                }
                if self.picked.several_with(&this) {
                    let label = format!("Delete {} Workspaces", self.picked.count());
                    card.context_menu(|ui| {
                        let button = ui.button(RichText::new(label).color(p.destructive));
                        if button.clicked() {
                            delete_picked = true;
                            ui.close();
                        }
                    });
                    continue;
                }
                if !current {
                    // The other actions go through the open project.
                    card.context_menu(|ui| location_menu(ui, &w.path));
                    continue;
                }
                let (pinned, unread) = meta.map_or((false, false), |m| (m.pinned, m.unread));
                let status = meta.and_then(|m| m.status.clone()).unwrap_or_default();
                // Orca's menu, in its order.
                card.context_menu(|ui| {
                    let patch = |patch: Patch| Some((w.clone(), patch));
                    if asleep {
                        if ui.button("Wake workspace").clicked() {
                            if selected {wake=true;} else {open_workspace=Some(w.path.clone());}
                            ui.close();
                        }
                    }else{
                        let plan=self.sleep_plan(&w.path);
                        if ui.add_enabled(plan.is_some(),egui::Button::new("Sleep")).clicked() {
                            request_prompt=plan.map(Prompt::Sleep);
                            ui.close();
                        }
                    }
                    if ui
                        .button(if unread { "Mark Read" } else { "Mark Unread" })
                        .clicked()
                    {
                        meta_change = patch(Patch {
                            unread: Some(!unread),
                            ..Default::default()
                        });
                        ui.close();
                    }
                    let key = w.path.to_string_lossy().into_owned();
                    let muted = self.settings.muted_workspaces.contains(&key);
                    let mute = if muted {
                        "Unmute Notifications"
                    } else {
                        "Mute Notifications"
                    };
                    if ui.button(mute).clicked() {
                        mute_change = Some((key, !muted));
                        ui.close();
                    }
                    if !w.is_main && project.kind == ProjectKind::Git {
                        if ui.button(RichText::new("Delete").color(p.destructive)).clicked() {
                            request = Some(Request::Delete(w.path.clone()));
                            ui.close();
                        }
                    } else {
                        // Git cannot remove the primary checkout; Orca offers the project instead.
                        if git {
                            ui.add_enabled(false, egui::Button::new("Delete Worktree"))
                                .on_disabled_hover_text(
                                    "Primary worktree — can't be deleted. Remove the project instead.",
                                );
                        }
                        let remove = RichText::new("Remove Project from Ruca").color(p.destructive);
                        if ui.button(remove).clicked() {
                            request = Some(Request::RemoveProject(project.clone()));
                            ui.close();
                        }
                    }
                    if (!w.is_main || project.kind == ProjectKind::Folder)
                        && ui.button("Archive Worktree").clicked()
                    {
                        archive_change = Some((w.path.clone(), true));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Edit Details…").clicked() {
                        request = Some(Request::Details(w.clone()));
                        ui.close();
                    }
                    if ui.button(if pinned { "Unpin" } else { "Pin" }).clicked() {
                        meta_change = patch(Patch {
                            pinned: Some(!pinned),
                            ..Default::default()
                        });
                        ui.close();
                    }
                    ui.menu_button("Status", |ui| {
                        let choices = std::iter::once((String::new(), "No status".to_owned()))
                            .chain(crate::board::statuses());
                        for (id, label) in choices {
                            if ui.selectable_label(status == id, label).clicked() {
                                meta_change = patch(Patch {
                                    // An empty status clears it.
                                    status: Some(id.to_owned()),
                                    ..Default::default()
                                });
                                ui.close();
                            }
                        }
                    });
                    if git && self.settings.bots.enabled {
                        ui.separator();
                        if ui.button("Hand to bot…").clicked() {
                            hand_over = Some((w.path.clone(), card_title(w, meta).to_owned()));
                            ui.close();
                        }
                    }
                    ui.separator();
                    ui.menu_button("Open in", |ui| open_in_menu(ui, &w.path));
                    let parent = meta.and_then(|m| m.parent.clone());
                    if git {
                        ui.menu_button("Parent & Children", |ui| {
                            if ui.button("New Child Worktree...").clicked() {
                                child_of = Some(w.clone());
                                ui.close();
                            }
                            // The main checkout can have children but no parent.
                            if w.is_main {
                                return;
                            }
                            ui.menu_button("Set Parent Worktree...", |ui| {
                                // Orca's picker: searchable, and only parents that close no loop.
                                let id = ui.id().with(("parent-search", &w.path));
                                let mut search: String =
                                    ui.data(|d| d.get_temp(id)).unwrap_or_default();
                                let field = ui.add(
                                    egui::TextEdit::singleline(&mut search)
                                        .hint_text("Search worktrees...")
                                        .desired_width(220.0),
                                );
                                crate::settings::named(field, "Search worktrees");
                                let needle = search.to_lowercase();
                                let mut any = false;
                                for other in workspaces.iter().filter(|o| {
                                    o.path != w.path && !descends_from(&o.path, &w.path, &parents)
                                }) {
                                    let title = card_title(other, metadata.get(&other.path));
                                    if !title.to_lowercase().contains(&needle) {
                                        continue;
                                    }
                                    any = true;
                                    let on = parent.as_ref() == Some(&other.path);
                                    let label = if on {
                                        format!("{title}  ·  Current")
                                    } else {
                                        title.to_owned()
                                    };
                                    if ui.selectable_label(on, label).clicked() {
                                        parent_change =
                                            Some((w.path.clone(), Some(other.path.clone())));
                                        ui.close();
                                    }
                                }
                                if !any {
                                    ui.label(
                                        RichText::new("No matching eligible worktrees.")
                                            .size(12.0)
                                            .weak(),
                                    );
                                }
                                ui.data_mut(|d| d.insert_temp(id, search));
                            });
                            if let Some(parent) = &parent {
                                if ui.button("Open Parent Worktree").clicked() {
                                    open_workspace = Some(parent.clone());
                                    ui.close();
                                }
                                if ui.button("Remove from Parent").clicked() {
                                    parent_change = Some((w.path.clone(), None));
                                    ui.close();
                                }
                            }
                        });
                    }
                    ui.menu_button("Copy", |ui| {
                        if ui.button("Path").clicked() {
                            crate::toast::copy(ui.ctx(), w.path.display().to_string(), "path");
                            ui.close();
                        }
                        if ui.button("Worktree Name").clicked() {
                            crate::toast::copy(ui.ctx(), card_title(w, meta), "worktree name");
                            ui.close();
                        }
                    });
                    ui.menu_button("Project Group", |ui| {
                        if let Some(change) = group_items(ui, project, &self.groups) {
                            group_change = Some(change);
                            ui.close();
                        }
                    });
                });
            }
            if let Lane::Project(index) = lane {
                self.sidebar_extras(ui, p, fill, &self.projects[index], &mut archive_change);
            }
        }
        if self.settings.view.group != Group::Project
            && let Some(project) = &self.project
            && !excluded.iter().any(|path| Path::new(path) == project.path)
        {
            self.sidebar_extras(ui, p, fill, project, &mut archive_change);
        }
        let placement = drag.finish(ui, p, self);
        let mut picked = self.picked.clone();
        if picked::left(ui) {
            picked.clear();
        }
        picked.follow(&shown, pick);
        self.picked = picked;
        if delete_picked {
            self.open_cleanup_of(ui.ctx(), self.picked.chosen());
        }
        if let Some(url) = open_link
            && let Err(error) = self.browser.open(&url, ui.ctx())
        {
            self.error = Some(error.to_string());
        }
        if let Some(path) = review_conflicts {
            self.open_conflicts(&path);
            leave_page = true;
        }
        if let Some(group) = delete_group {
            self.deleting_group = Some(group);
        }
        match placement {
            Ok(Some(card_drop::Drop::Parent(child, parent))) => {
                parent_change = Some((child, Some(parent)))
            }
            Ok(Some(card_drop::Drop::Save {
                rows,
                ordered,
                reveal,
            })) => self.save_card_drop(ui.ctx(), rows, ordered, reveal),
            Err(error) => self.error = Some(error.to_string()),
            Ok(None) => (),
        }
        if let Some(prompt) = request_prompt {
            self.prompt = Some(prompt);
        }
        if let Some(parent) = new_subgroup {
            match self
                .store
                .create_group("New group", Some(parent), None)
                .and_then(|_| self.store.groups())
            {
                Ok(groups) => self.groups = groups,
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if refresh {
            self.next = Some(Navigation::Refresh);
        }
        // Orca's Delete group, asked first unless Don't ask again was ticked: the projects
        // stay, out of the group.
        let skipped = self
            .settings
            .skipped_confirmations
            .iter()
            .any(|k| k == DELETE_GROUP_KEY);
        if skipped && let Some((id, _)) = self.deleting_group.take() {
            group_change = Some(GroupChange::Delete(id));
        }
        if let Some((id, name)) = self.deleting_group.clone() {
            let body = format!("{name} goes away; its projects stay, out of the group.");
            match controls::confirm(
                ui.ctx(),
                DELETE_GROUP_KEY,
                "Delete group?",
                &body,
                "Delete group",
            ) {
                Some(controls::Answer::Confirm { remember }) => {
                    if remember {
                        self.settings
                            .skipped_confirmations
                            .push(DELETE_GROUP_KEY.to_owned());
                    }
                    self.deleting_group = None;
                    group_change = Some(GroupChange::Delete(id));
                }
                Some(controls::Answer::Cancel) => self.deleting_group = None,
                None => {}
            }
        }
        // A dragged header lands between the headers around the pointer.
        let mut reordered = None;
        let rects: Vec<Rect> = headers.iter().map(|(_, rect)| *rect).collect();
        // Onto a group's header, the project joins that group.
        let onto_group = header_drag.and_then(|_| {
            let pointer = ui.ctx().pointer_latest_pos()?;
            group_rects
                .iter()
                .find(|(_, rect)| rect.contains(pointer))
                .cloned()
        });
        if let (Some((from, dropped)), Some((group, rect))) = (header_drag, &onto_group) {
            if dropped {
                let path = self.projects[headers[from].0].path.clone();
                group_change = Some(GroupChange::Move(path, Some(group.clone())));
            } else {
                ui.painter()
                    .rect_stroke(*rect, 6, (1.5, p.primary), egui::StrokeKind::Inside);
            }
        } else if let Some((from, dropped)) = header_drag
            && !self.settings.project_order_recent
            && let Some(pointer) = ui.ctx().pointer_latest_pos()
            && let Some((to, line)) = landing(&rects, from, pointer.y)
        {
            if dropped {
                let mut order: Vec<usize> = headers.iter().map(|(index, _)| *index).collect();
                let moved = order.remove(from);
                order.insert(to, moved);
                // The projects the list did not show keep their places after these.
                let rest: Vec<usize> = (0..self.projects.len())
                    .filter(|i| !order.contains(i))
                    .collect();
                let paths: Vec<PathBuf> = order
                    .into_iter()
                    .chain(rest)
                    .map(|i| self.projects[i].path.clone())
                    .collect();
                reordered = Some(paths);
            } else {
                ui.painter()
                    .hline(rects[from].x_range(), line, (2.0, p.foreground));
            }
        }
        if let Some(paths) = reordered {
            match self.store.reorder_projects(&paths) {
                Ok(projects) => self.projects = projects,
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        // Orca's empty result: nothing matched the filter, with the way back.
        if !any_card && self.active_filters() > 0 {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No workspaces found").size(13.0));
                if ui.button("Clear Filters").clicked() {
                    self.clear_workspace_filters();
                }
            });
        }
        self.hidden_worktree_rows(ui, &excluded);
        // Orca's Hidden projects, folded at the foot of the list, each with Show in Sidebar.
        if !hidden.is_empty() {
            ui.add_space(6.0);
            let label = format!("Hidden projects  {}", hidden.len());
            let title = RichText::new(label).size(12.0).color(p.muted_foreground);
            let header = egui::CollapsingHeader::new(title);
            controls::section(ui, header, "hidden-projects", |ui| {
                for path in &hidden {
                    let name = self
                        .projects
                        .iter()
                        .find(|project| project.path.to_string_lossy() == *path)
                        .map_or(path.as_str(), |project| project.name.as_str());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).size(13.0));
                        if ui.small_button("Show in Sidebar").clicked() {
                            unhide = Some(path.clone());
                        }
                    });
                }
            });
        }
        if let Some(path) = unhide {
            self.settings.hidden_projects.retain(|h| *h != path);
        }
        if let Some(project) = create_in {
            self.open_worktree_form_in(Some(project));
        }
        if let Some((path, name)) = hand_over {
            self.open_hand_over(path, name);
        }
        if let Some((project, action)) = project_action {
            match action {
                ProjectAction::Settings => request = Some(Request::Settings(project)),
                ProjectAction::Visibility => self.worktree_visibility(project),
                ProjectAction::Remove => request = Some(Request::RemoveProject(project)),
                ProjectAction::Hide => self
                    .settings
                    .hidden_projects
                    .push(project.path.to_string_lossy().into_owned()),
                ProjectAction::Group(change) => group_change = Some(change),
            }
        }
        match request {
            Some(Request::Details(workspace)) => self.open_details(workspace),
            Some(Request::Delete(path)) => {
                self.error = None;
                self.look_before_deleting(ui.ctx(), path);
            }
            Some(Request::RemoveProject(project)) => {
                self.error = None;
                self.prompt = Some(Prompt::RemoveProject(project));
            }
            Some(Request::Settings(project)) => {
                self.error = None;
                self.open_settings(ui.ctx(), None);
                self.open_project_page(ui.ctx(), project);
            }
            None => {}
        }
        if wake {
            self.wake_workspace(ui.ctx());
        }
        if let Some(path) = dismissed {
            self.card_notices.remove(&path);
        }
        if retry_scan {
            self.listings_stale = true;
        }
        if revealed {
            self.revealed_at = Some(std::time::Instant::now());
        }
        if let Some(key) = fold_children
            && !self.collapsed.remove(&key)
        {
            self.collapsed.insert(key);
        }
        if let Some(change) = group_change {
            let store = &self.store;
            let done = match change {
                GroupChange::New(project) => store
                    .create_group(&project.name, None, None)
                    .and_then(|group| {
                        store.move_group_project(&project.path, Some(&group.id), None)
                    })
                    .map(drop),
                GroupChange::Move(path, group) => store
                    .move_group_project(&path, group.as_deref(), None)
                    .map(drop),
                GroupChange::Delete(id) => store.delete_group(&id),
            };
            match done.and_then(|()| store.groups()) {
                Ok(groups) => self.groups = groups,
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if leave_page {
            self.page = crate::Page::Workbench;
        }
        if let Some((key, read)) = mark_agent {
            self.mark_items(&[key], read);
        }
        if return_to_input {
            // Sidebar controls can surrender the composer on pointer down.
            // The saved input is scoped to the original page, workspace and tab.
            self.settings_visit.restore_after_modal();
            ui.ctx().request_repaint();
        }
        if let Some((key, mute)) = mute_change {
            let muted = &mut self.settings.muted_workspaces;
            muted.retain(|m| *m != key);
            if mute {
                muted.push(key);
            }
        }
        if let Some(parent) = child_of {
            // A child starts from its parent's branch and is recorded under it.
            self.open_worktree_form();
            if let Some(Form::Worktree {
                base, parent: p, ..
            }) = &mut self.form
            {
                *base = parent.branch.clone().unwrap_or_default();
                *p = Some(parent.path);
            }
        }
        if let Some((child, parent)) = parent_change
            && let Some(project) = self.project.clone()
        {
            self.save_change(AfterSave::Notes(project.clone()), move |store| {
                store.set_parent(&project, &child, parent.as_deref())
            });
        }
        self.renaming = renaming.filter(|_| !stop_renaming);
        if let Some((workspace, patch)) = meta_change
            && let Some(project) = self.project.clone()
        {
            self.save_notes(project, workspace, patch);
        }
        if let Some((target, archived)) = archive_change
            && let Some(project) = self.project.clone()
        {
            self.save_change(AfterSave::Rows(project.clone()), move |store| {
                store.set_archived(&project, &target, archived).map(drop)
            });
        }
        if let Some(path) = toggle
            && !self.collapsed.remove(&path)
        {
            self.collapsed.insert(path);
        }
        if let Some((project, path)) = open {
            self.next = Some(Navigation::Open(project, path));
        }
        if let Some(path) = open_workspace {
            self.next = Some(Navigation::Workspace(path));
        }
        if let Some((path, key)) = agent_line {
            self.open_thread(path, key);
        }
        if let Some((path, source)) = continue_agent {
            if self.workspace.as_ref() == Some(&path) {
                self.visit_chat_terminal(ui.ctx(), path, source);
            } else {
                self.next = Some(Navigation::ChatActivity(
                    path,
                    crate::navigation::ChatTarget::Terminal(source),
                ));
            }
        }
        self.card_order = order;
    }

    /// `workspace.rename`: asks for the workspace's name, status and comment.
    pub(crate) fn open_details(&mut self, workspace: Workspace) {
        // The dialog would show, and save again, what was there before that change.
        if self.saves_notes() {
            self.error = Some(
                "A change to a workspace is still being saved. Try again in a moment.".to_owned(),
            );
            return;
        }
        let meta = self.metadata.get(&workspace.path);
        self.error = None;
        self.prompt = Some(Prompt::Details {
            name: meta.and_then(|m| m.name.clone()).unwrap_or_default(),
            status: meta.and_then(|m| m.status.clone()).unwrap_or_default(),
            comment: meta.map(|m| m.comment.clone()).unwrap_or_default(),
            workspace,
        });
    }

    /// `sidebar.projects.toggleCollapse`: folds every project, or unfolds them all when
    /// none is open.
    pub(crate) fn collapse_projects(&mut self) {
        if self.settings.view.group != Group::Project {
            let keys = self.card_group_keys();
            if keys.iter().all(|key| self.collapsed.contains(key)) {
                for key in keys {
                    self.collapsed.remove(&key);
                }
            } else {
                self.collapsed.extend(keys);
            }
            return;
        }
        let all = self.projects.iter().map(|project| project.path.clone());
        if self
            .projects
            .iter()
            .all(|p| self.collapsed.contains(&p.path))
        {
            // Expand project headers without losing nested workspace or
            // agent disclosures, which share the same set of keys.
            for path in all {
                self.collapsed.remove(&path);
            }
            for group in &self.groups {
                self.collapsed.remove(&group_key(&group.id));
            }
        } else {
            self.collapsed.extend(all);
        }
    }

    /// Asks for a new worktree of the open project, which has to be a Git repository.
    pub(crate) fn open_worktree_form(&mut self) {
        self.open_worktree_form_in(self.project.clone());
    }

    /// Asks for a new worktree of `project`, which has to be a Git repository.
    pub(crate) fn open_worktree_form_in(&mut self, project: Option<Project>) {
        if let Some(group) = project
            .as_ref()
            .filter(|p| p.kind == ProjectKind::Folder)
            .and_then(|p| self.folder_group(p))
            .map(|g| g.id.clone())
        {
            self.new_folder_in(&group);
            return;
        }
        self.open_worktree_form_with_shell(project, cfg!(unix));
    }

    pub(crate) fn open_worktree_form_with_shell(&mut self, project: Option<Project>, has_sh: bool) {
        self.create_status = None;
        // One worktree is created at a time.
        let Some(target) = project.filter(|p| p.kind == ProjectKind::Git) else {
            return;
        };
        if self.creation.is_some() {
            return;
        }
        self.error = None;
        self.creation_lookup = Default::default();
        let prefix = self.branch_prefix();
        // The default agent leads the offered ones; without one a shell starts.
        let default = self.agent_preferences.default_tui_agent.as_deref();
        let first = self
            .agents
            .first()
            .filter(|agent| Some(agent.id) == default);
        // A setup script is a shell script, read here so that what runs is what was shown.
        let setup = has_sh
            .then(|| {
                crate::settings::setup::Editor::read(&self.store, &self.settings, &target).choice()
            })
            .flatten();
        self.form = Some(Form::Worktree {
            project: target.clone(),
            name: String::new(),
            // Orca's branch prefix leads the name, to be finished by the user.
            branch: prefix,
            path: String::new(),
            agent: first.map(|agent| agent.id),
            base: String::new(),
            prompt: String::new(),
            setup,
            parent: None,
            sparse: None,
            note: String::new(),
            full_access: true,
            from_issue: false,
            source: Default::default(),
            existing_branch: false,
            more: (false, false),
        });
    }

    /// `worktree.history.back` and `.forward`: the workspaces in the order they were opened.
    pub(crate) fn step_history(&mut self, back: bool) {
        let to = if back {
            self.visited_at.checked_sub(1)
        } else {
            Some(self.visited_at + 1)
        };
        if let Some((project, path)) = to.and_then(|to| self.visited.get(to)).cloned() {
            // Moved first, so opening the workspace is not taken for a new visit.
            self.visited_at = to.unwrap_or_default();
            // The project as it is listed now: it may have been renamed since the visit.
            let listed = self.projects.iter().find(|p| p.path == project.path);
            self.next = Some(Navigation::Open(listed.cloned().unwrap_or(project), path));
        }
    }

    /// Opens the workspace before or after the open one, in the order the sidebar lists them.
    pub(crate) fn step_workspace(&mut self, forward: bool) {
        let count = self.card_order.len();
        let Some(at) = self.visible_workspace_position() else {
            return;
        };
        if count > 1 {
            let (project, path) =
                self.card_order[(at + if forward { 1 } else { count - 1 }) % count].clone();
            self.next = Some(Navigation::Open(project, path));
        }
    }

    /// Where the card the list's keyboard is on is now.
    pub(crate) fn list_position(&self) -> Option<usize> {
        let on = self.list_cursor.as_ref()?;
        self.card_order.iter().position(|card| card == on)
    }

    /// `worktree.palette`: type part of a name, pick a workspace of any project.
    pub(crate) fn jump_palette(&mut self, ctx: &egui::Context) {
        if self.page == crate::Page::Workbench
            && self.palette.is_none()
            && let Some(workspace) = &self.workspace
            && let Some(tab) = self.benches.get(workspace).and_then(|tabs| tabs.front())
        {
            self.recent_tabs.visit(workspace, tab);
        }
        if self.palette.is_some() && self.settings.bots.enabled {
            self.bot_list.refresh(ctx, &self.sessions);
        }
        let changes_available = self.palette.is_some() && self.changes_file().is_some();
        let Some(query) = &mut self.palette else {
            return;
        };
        let git = |project: &Project| project.kind == ProjectKind::Git;
        let mut found: Vec<Jump> = vec![];
        let more = self.palette_more;
        // Orca's skeleton stands in while the projects' worktree lists are first read: till
        // they come, finding nothing is no answer yet.
        let read = |project: &Project| self.listings.contains_key(&project.path);
        let loading = self.listings_job.is_some() && !self.projects.iter().all(read);
        let (chosen, closed) = controls::palette(
            ctx,
            "jump-palette",
            "Jump to...",
            "No matches",
            Some(loading),
            query,
            |query| {
                let wanted = query.trim().to_lowercase();
                let mut rows: Vec<controls::PaletteRow> = vec![];
                let mut add = |rows: &mut Vec<controls::PaletteRow>,
                               jump: Jump,
                               section: &'static str,
                               title: String,
                               detail: String,
                               tag: Option<&'static str>| {
                    found.push(jump);
                    rows.push(controls::PaletteRow {
                        title,
                        detail,
                        section: Some(section),
                        tag,
                    });
                };
                // Every project's worktrees: the open project's are live, the rest as last read.
                let entries: Vec<(&Project, &Workspace, Card)> = self
                    .projects
                    .iter()
                    .flat_map(|project| {
                        // Spelled out: the palette's text is borrowed from the window too.
                        let (workspaces, metadata) = match self.listings.get(&project.path) {
                            _ if self.project.as_ref() == Some(project) => {
                                (&self.workspaces[..], &self.metadata)
                            }
                            Some(listing) => (&listing.workspaces[..], &listing.metadata),
                            None => (&[][..], &NO_METADATA),
                        };
                        workspaces.iter().map(move |w| {
                            (project, w, Card::of(w, metadata.get(&w.path), git(project)))
                        })
                    })
                    .collect();
                let section = if wanted.is_empty() {
                    "Recent Chats & Terminals"
                } else {
                    "Open Tabs"
                };
                let tabs = self.recent_tabs.matches(
                    &self.benches,
                    &entries,
                    self.workspace.as_deref(),
                    &wanted,
                );
                let cap = if self.recent_tabs.expanded.as_deref() == Some(&wanted) {
                    usize::MAX
                } else if wanted.is_empty() {
                    6
                } else {
                    8
                };
                let rest = tabs.len().saturating_sub(cap);
                for tab in tabs.into_iter().take(cap) {
                    add(
                        &mut rows,
                        Jump::Tab(tab.target),
                        section,
                        tab.title,
                        tab.detail,
                        tab.current.then_some("Current Tab"),
                    );
                }
                if rest > 0 {
                    add(
                        &mut rows,
                        Jump::MoreTabs,
                        section,
                        "See more tabs".to_owned(),
                        format!("{rest} more"),
                        None,
                    );
                }
                let tag = |w: &Workspace, project: &Project| {
                    if self.workspace.as_ref() == Some(&w.path) {
                        Some("Current")
                    } else if w.is_main && git(project) {
                        Some("primary")
                    } else {
                        None
                    }
                };
                // Orca's Recent Workspaces lead an empty query: the last visited, newest first.
                let mut recent: Vec<&PathBuf> = vec![];
                if wanted.is_empty() {
                    for (_, path) in self.visited.iter().rev() {
                        if self.workspace.as_ref() != Some(path)
                            && !recent.contains(&path)
                            && recent.len() < 5
                        {
                            recent.push(path);
                        }
                    }
                    for path in &recent {
                        if let Some((project, w, card)) =
                            entries.iter().find(|(_, w, _)| &&w.path == path)
                        {
                            let jump = Jump::Workspace((*project).clone(), w.path.clone());
                            let title = card.title.to_owned();
                            let tag = tag(w, project);
                            add(
                                &mut rows,
                                jump,
                                "Recent Workspaces",
                                title,
                                project.name.clone(),
                                tag,
                            );
                        }
                    }
                }
                // The rest, best matches first, until See more shows them all.
                let mut ranked: Vec<(u8, &(&Project, &Workspace, Card))> = entries
                    .iter()
                    .filter(|(_, w, _)| !recent.contains(&&w.path))
                    .filter_map(|entry| {
                        let (project, w, card) = entry;
                        let others = [
                            w.branch.as_deref().unwrap_or_default(),
                            project.name.as_str(),
                        ];
                        Some((rank(&wanted, card.title, &others)?, entry))
                    })
                    .collect();
                ranked.sort_by_key(|(score, _)| *score);
                let cap = if more { usize::MAX } else { 8 };
                for (_, (project, w, card)) in ranked.iter().take(cap) {
                    let jump = Jump::Workspace((*project).clone(), w.path.clone());
                    let tag = tag(w, project);
                    add(
                        &mut rows,
                        jump,
                        "Workspaces",
                        card.title.to_owned(),
                        project.name.clone(),
                        tag,
                    );
                }
                if ranked.len() > cap {
                    let rest = format!("{} more", ranked.len() - cap);
                    add(
                        &mut rows,
                        Jump::More,
                        "Workspaces",
                        "See more".to_owned(),
                        rest,
                        None,
                    );
                }
                if !wanted.is_empty() {
                    if let Some(path) = self.workspace.as_deref()
                        && self.project.as_ref().is_some_and(git)
                    {
                        for hit in self.tasks.palette_hits(path, query) {
                            add(
                                &mut rows,
                                Jump::Task(hit.target),
                                "Tasks",
                                hit.title,
                                hit.detail,
                                None,
                            );
                        }
                    }
                    let mut bots = self
                        .bot_list
                        .visible(&self.settings)
                        .filter_map(|item| {
                            let detail = item.description();
                            let score = rank(
                                &wanted,
                                &item.bot.role.name,
                                &[&item.bot.role.purpose, &detail, "bot"],
                            )?;
                            Some((score, item, detail))
                        })
                        .collect::<Vec<_>>();
                    bots.sort_by_key(|(score, _, _)| *score);
                    for (_, item, detail) in bots {
                        let detail = match item.new_suggestions() {
                            Some(new) => format!("{new} · {detail}"),
                            None => detail,
                        };
                        let visit = crate::bots::Visit::home(item.bot.id, item.bot.cwd.clone());
                        add(
                            &mut rows,
                            Jump::Bot(visit),
                            "Bots",
                            item.bot.role.name.clone(),
                            detail,
                            item.status(),
                        );
                    }
                    // Orca's Actions & Settings: commands with their keys, then settings pages.
                    for (command, keys) in shortcuts::listed(&self.settings.shortcuts) {
                        // Keys the system acts on, and a board this profile lacks, run nothing.
                        let runs = match command {
                            Command::SwitchInputSource => false,
                            Command::ToggleChangesView => changes_available,
                            Command::ToggleBoard => self.settings.workspace_board,
                            _ => true,
                        };
                        if runs && rank(&wanted, command.title(), &[]).is_some() {
                            let keys = keys
                                .first()
                                .map(|keys| shortcuts::said(ctx, keys))
                                .unwrap_or_default();
                            let title = command.title().to_owned();
                            add(
                                &mut rows,
                                Jump::Command(command),
                                "Actions & Settings",
                                title,
                                keys,
                                None,
                            );
                        }
                    }
                    for pane in crate::settings::Pane::all() {
                        if rank(&wanted, pane.title(), &["settings"]).is_some() {
                            let title = format!("Settings: {}", pane.title());
                            add(
                                &mut rows,
                                Jump::Settings(pane),
                                "Actions & Settings",
                                title,
                                String::new(),
                                None,
                            );
                        }
                    }
                    // Orca's Go to rows for projects, and a worktree named after the query.
                    for project in &self.projects {
                        if rank(&wanted, &project.name, &[]).is_some() {
                            let title = format!("Go to {}", project.name);
                            let jump = Jump::Project(project.clone());
                            add(&mut rows, jump, "Projects", title, String::new(), None);
                        }
                    }
                    if self.project.as_ref().is_some_and(git) {
                        let title = format!("Create worktree \"{}\"", query.trim());
                        let jump = Jump::Create(query.trim().to_owned());
                        add(
                            &mut rows,
                            jump,
                            "Create workspace",
                            title,
                            String::new(),
                            None,
                        );
                    }
                }
                rows
            },
        );
        let chosen = chosen.and_then(|index| found.into_iter().nth(index));
        if let Some(Jump::MoreTabs) = chosen {
            self.recent_tabs.expanded = Some(query.trim().to_lowercase());
            ctx.request_repaint();
            return;
        }
        if let Some(Jump::More) = chosen {
            // Stays open, with every match.
            self.palette_more = true;
            return;
        }
        if chosen.is_some() || closed {
            self.palette = None;
            self.palette_more = false;
            self.recent_tabs.expanded = None;
            ctx.data_mut(|d| d.remove::<usize>(egui::Id::new("jump-palette")));
        }
        match chosen {
            Some(Jump::More | Jump::MoreTabs) | None => {}
            Some(Jump::Workspace(project, path)) => {
                if self.workspace.as_ref() != Some(&path) {
                    self.next = Some(Navigation::Open(project, path));
                }
            }
            Some(Jump::Task(target)) => self.open_palette_task(ctx, target),
            Some(Jump::Bot(visit)) => self.request_bot(visit),
            Some(Jump::Tab(target)) => self.request_open_tab(target),
            Some(Jump::Command(command)) => {
                self.run_command(ctx, command);
                self.palette_handoff(egui::Id::new("jump-palette"));
            }
            Some(Jump::Settings(pane)) => {
                self.open_settings(ctx, Some(pane));
            }
            Some(Jump::Project(project)) => {
                let path = project.path.clone();
                self.next = Some(Navigation::Open(project, path));
            }
            Some(Jump::Create(name)) => {
                self.open_worktree_form();
                if let Some(Form::Worktree { branch, .. }) = &mut self.form {
                    *branch = name;
                }
            }
        }
    }

    /// Shows the open prompt and carries out its answer.
    pub(crate) fn prompt_dialog(&mut self, ctx: &egui::Context) {
        if self.deletion_dialog(ctx) {
            return;
        }
        self.ask_deletion(ctx);
        // What removing a project leaves behind, counted before the dialog borrows the prompt.
        let removal = match &self.prompt {
            Some(Prompt::RemoveProject(project)) => {
                let (workspaces, _) = self.listed(project);
                let terminals: usize = workspaces
                    .iter()
                    .filter_map(|w| self.benches.get(&w.path))
                    .flat_map(|tabs| tabs.terminals())
                    .map(|split| split.leaves().len())
                    .sum();
                Some((workspaces.len(), terminals))
            }
            _ => None,
        };
        let mut held = force_delete::Held::default();
        let mut terminals_below = 0;
        if let Some(Prompt::Delete(plan, force, along)) = &self.prompt {
            let path = plan.workspace.path.clone();
            held = self.held_in(&path);
            let below = along.below.iter().map(|w| self.held_in(&w.workspace.path));
            terminals_below = below.map(|held| held.terminals.len()).sum();
            // Only once the ordinary deletion is known to be refused, and by more than children.
            if force.is_none() && (!plan.removable_without_children || !held.unsaved.is_empty()) {
                let opened = force_delete::ForceDelete::open(ctx, self, &path, &held);
                if let Some(Prompt::Delete(_, force, _)) = &mut self.prompt {
                    *force = opened;
                }
            }
            if let Some(Prompt::Delete(_, Some(force), along)) = &mut self.prompt
                && let Some(ended) = force.poll(ctx, &held, along)
            {
                self.prompt = None;
                match ended {
                    Ok(gone) => self.force_deleted(ctx, &path, gone),
                    Err(failed) => self.script_failed(ctx, path, failed),
                }
                return;
            }
        }
        let Some(prompt) = &mut self.prompt else {
            return;
        };
        let p = theme::palette(ctx);
        let (force_offered, force_ready, deleting) = match prompt {
            Prompt::Delete(_, Some(force), _) => (force.offered(), force.ready(), force.deleting()),
            _ => (false, false, false),
        };
        let mut forced = false;
        let mut confirmed = false;
        // Orca's choice for a worktree with children: delete them too, or keep them detached.
        let mut lineage = None::<bool>;
        let modal = egui::Modal::new("sidebar-prompt".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                let quiet = |ui: &mut Ui, text: String| {
                    ui.label(RichText::new(text).size(13.0).color(p.muted_foreground));
                };
                let field = |ui: &mut Ui, label: &str, text: &mut String, hint: &str| {
                    let label =
                        ui.add(Label::new(RichText::new(label).size(13.0)).selectable(false));
                    ui.add(
                        egui::TextEdit::singleline(text)
                            .hint_text(hint)
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(label.id)
                };
                // A dialog that asks for one name takes the keyboard and confirms on Enter.
                let name_field = |ui: &mut Ui, name: &mut String| {
                    let field = field(ui, "Name", name, "");
                    if ui.memory(|memory| memory.focused().is_none()) {
                        field.request_focus();
                    }
                    ui.input(|i| i.key_pressed(egui::Key::Enter))
                };
                // What the affirmative button says, and whether it deletes.
                let (action, destructive) = match prompt {
                    Prompt::Sleep(plan) => {
                        ui.heading("Put workspace to sleep?");
                        ui.monospace(plan.path.display().to_string());
                        let count=plan.count();
                        ui.label(format!("Stop {count} terminal pane{} and any running commands? Other tabs stay open. Reopening starts one fresh shell.", if count==1 {""}else{"s"}));
                        (Some("Stop and sleep"),true)
                    }
                    Prompt::Folder(draft) => {
                        (draft.show(ui).then_some("Add workspace"),false)
                    }
                    Prompt::Visibility(draft) => {
                        draft.show(ui);
                        (Some("Save"),false)
                    }
                    Prompt::Notes(notes) => {
                        notes.show(ui);
                        (Some("Save"),false)
                    }
                    Prompt::Details {
                        workspace,
                        name,
                        status,
                        comment,
                    } => {
                        ui.heading("Workspace details");
                        ui.monospace(workspace.path.display().to_string());
                        let display = field(
                            ui,
                            "Display Name",
                            name,
                            workspace.branch.as_deref().unwrap_or_default(),
                        );
                        ui.horizontal(|ui| {
                            controls::emoji_picker(ui, name);
                            quiet(
                                ui,
                                "Shown in the sidebar. The folder name stays the same.".into(),
                            );
                        });
                        if let Some(converted) = controls::shortcodes(name) {
                            *name = converted;
                        }
                        if ui.memory(|memory| memory.focused().is_none()) {
                            display.request_focus();
                        }
                        // Enter in the name saves; the notes take it as a new line.
                        confirmed |=
                            display.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        // The board's statuses, and the one in use when it is another.
                        let label = ui
                            .add(Label::new(RichText::new("Status").size(13.0)).selectable(false));
                        let shown = match status.as_str() {
                            "" => "No status".to_owned(),
                            id => crate::board::status_label(id),
                        };
                        let combo = egui::ComboBox::from_id_salt("workspace-status")
                            .selected_text(shown)
                            .show_ui(ui, |ui| {
                                let known = crate::board::statuses();
                                let other = (!status.is_empty()
                                    && !known.iter().any(|(id, _)| id == status))
                                .then(|| status.clone());
                                ui.selectable_value(status, String::new(), "No status");
                                for (id, name) in known {
                                    ui.selectable_value(status, id, name);
                                }
                                if let Some(other) = other {
                                    ui.selectable_value(status, other.clone(), other);
                                }
                            })
                            .response;
                        controls::label_combo(&combo, label.id);
                        let label = ui.horizontal(|ui| {
                            let label = ui.add(
                                Label::new(RichText::new("Notes").size(13.0)).selectable(false),
                            );
                            ui.label(
                                RichText::new("Optional · Markdown")
                                    .size(11.5)
                                    .color(p.muted_foreground),
                            );
                            label
                        });
                        ui.add(
                            egui::TextEdit::multiline(comment)
                                .hint_text("Add notes")
                                .desired_rows(3)
                                .desired_width(f32::INFINITY),
                        )
                        .labelled_by(label.inner.id);
                        quiet(ui, "Changes apply when you save".into());
                        (Some("Save"), false)
                    }
                    Prompt::Delete(plan, force, along) => {
                        let meta = self.metadata.get(&plan.workspace.path);
                        ui.heading(format!("Delete {}?", card_title(&plan.workspace, meta)));
                        ui.monospace(plan.workspace.path.display().to_string());
                        along.show_back(ui);
                        if plan.removable && force.is_none() {
                            let stay = match along.also() {
                                Some(_) => "Its commits stay",
                                None => "Its branch and commits stay",
                            };
                            quiet(
                                ui,
                                format!(
                                    "The checkout is removed from disk. {stay} in the repository."
                                ),
                            );
                            if !held.terminals.is_empty() {
                                quiet(ui, deletion::stopped(held.terminals.len()));
                            }
                            for line in deletion::logs(plan, &[]) {
                                ui.colored_label(p.destructive, line);
                            }
                            along.show(ui);
                            (Some("Delete"), true)
                        } else {
                            if plan.dirty_or_ignored {
                                quiet(ui, "It holds uncommitted or ignored files.".into());
                            }
                            if plan.locked {
                                quiet(ui, "It is locked.".into());
                            }
                            if plan.pinned {
                                quiet(ui, "It is pinned.".into());
                            }
                            if plan.workspace.branch.is_none() {
                                quiet(ui, "It is on no branch.".into());
                            }
                            if plan.submodules {
                                quiet(
                                    ui,
                                    "It holds submodules, and Git does not remove such a worktree."
                                        .into(),
                                );
                            }
                            if !plan.children.is_empty() {
                                quiet(
                                    ui,
                                    format!(
                                        "{} nested under it.",
                                        plural(along.nested, "workspace is", "workspaces are")
                                    ),
                                );
                            }
                            if !plan.nested.is_empty() {
                                quiet(
                                    ui,
                                    format!("It contains {} other checkouts.", plan.nested.len()),
                                );
                            }
                            if !held.unsaved.is_empty() {
                                quiet(ui, "It has unsaved edits in open tabs.".into());
                            }
                            // Only when the children are all that hold it, as the store judges:
                            // otherwise it would refuse after they were deleted or detached.
                            let only_children =
                                !plan.children.is_empty()
                                    && plan.removable_without_children
                                    && force.is_none();
                            if only_children {
                                if !held.terminals.is_empty() {
                                    quiet(ui, deletion::stopped(held.terminals.len()));
                                }
                                quiet(ui, deletion::go_too(along, terminals_below));
                                along.show_below(ui);
                                for line in deletion::logs(plan, &along.below) {
                                    ui.colored_label(p.destructive, line);
                                }
                                along.show(ui);
                                // Orca's two ways on: its children go with it, or stay as their own.
                                ui.horizontal(|ui| {
                                    if controls::destructive_button(ui, true, "Delete all").clicked() {
                                        lineage = Some(true);
                                    }
                                    if controls::ghost_button(ui, true, "Detach and keep child workspaces").clicked() {
                                        lineage = Some(false);
                                    }
                                });
                            } else {
                                quiet(ui, "Resolve this, then delete it.".into());
                            }
                            if let Some(force) = force {
                                ui.separator();
                                force.show(ui, &held, along);
                            }
                            (None, false)
                        }
                    }
                    Prompt::Create {
                        directory,
                        folder,
                        name,
                        ..
                    } => {
                        ui.heading(if *folder { "New folder" } else { "New file" });
                        if !directory.as_os_str().is_empty() {
                            ui.monospace(directory.display().to_string());
                        }
                        confirmed |= name_field(ui, name);
                        (Some("Create"), false)
                    }
                    Prompt::RenameGroup { name, .. } => {
                        ui.heading("Rename group");
                        confirmed |= name_field(ui, name);
                        (Some("Rename"), false)
                    }
                    Prompt::Rename { path, name, .. } => {
                        ui.heading("Rename");
                        ui.monospace(path.display().to_string());
                        confirmed |= name_field(ui, name);
                        (Some("Rename"), false)
                    }
                    Prompt::Move { path, folder, .. } => {
                        ui.heading("Move");
                        ui.monospace(path.display().to_string());
                        let into = field(ui, "Into folder", folder, "the top of the workspace");
                        if ui.memory(|memory| memory.focused().is_none()) {
                            into.request_focus();
                        }
                        confirmed |= ui.input(|i| i.key_pressed(egui::Key::Enter));
                        (Some("Move"), false)
                    }
                    Prompt::TrashMany { paths, .. } => {
                        ui.heading(format!("Move {} items to trash?", paths.len()));
                        for path in paths.iter().take(6) {
                            ui.monospace(path.display().to_string());
                        }
                        if paths.len() > 6 {
                            quiet(ui, format!("and {} more", paths.len() - 6));
                        }
                        quiet(ui, "They can be put back from the system trash.".into());
                        (Some("Move to trash"), true)
                    }
                    Prompt::Trash { path, .. } => {
                        ui.heading("Move to trash?");
                        ui.monospace(path.display().to_string());
                        quiet(ui, "It can be put back from the system trash.".into());
                        (Some("Move to trash"), true)
                    }
                    Prompt::DeleteQuickCommand(command) => {
                        ui.heading(format!("Delete {}?", command.name()));
                        let gone = "This quick command will be removed from your saved list.";
                        quiet(ui, gone.into());
                        (Some("Delete"), true)
                    }
                    Prompt::RemoveProject(project) => {
                        ui.heading(format!("Remove {}?", project.name));
                        ui.monospace(project.path.display().to_string());
                        let (workspaces, terminals) = removal.unwrap_or_default();
                        quiet(
                            ui,
                            format!(
                                "Ruca forgets the project and its {}; their files and branches stay on disk. {} keep running.",
                                plural(workspaces, "workspace", "workspaces"),
                                plural(terminals, "open terminal", "open terminals"),
                            ),
                        );
                        (Some("Remove"), false)
                    }
                };
                if let Some(error) = &self.error {
                    ui.colored_label(p.destructive, error);
                }
                ui.add_space(8.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 28.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        if let Some(action) = action {
                            confirmed |= if destructive {
                                controls::destructive_button(ui, true, action).clicked()
                            } else {
                                controls::primary_button(ui, true, action).clicked()
                            };
                        }
                        if force_offered {
                            // Enter on the focused button is not a confirmation of this one.
                            forced = controls::destructive_button(ui, force_ready, "Force delete")
                                .clicked()
                                && !ui.input(|i| i.key_pressed(egui::Key::Enter));
                        }
                        let back = if action.is_some() { "Cancel" } else { "Close" };
                        if controls::ghost_button(ui, !deleting, back).clicked() {
                            ui.close();
                        }
                    },
                );
            });
        if deleting {
            return;
        }
        if modal.should_close() {
            self.prompt = None;
            self.error = None;
            return;
        }
        if forced && let Some(Prompt::Delete(_, Some(force), along)) = &mut self.prompt {
            self.error = None;
            force.confirm(ctx, &held, along, &mut self.settings);
            return;
        }
        if let Some(delete_all) = lineage
            && let Some(Prompt::Delete(plan, _, along)) = self.prompt.take()
        {
            let path = plan.workspace.path.clone();
            if let Err(e) = self.delete_worktree(ctx, plan, Some(delete_all), along) {
                self.card_notices.insert(path, e.to_string());
            }
            return;
        }
        if !confirmed {
            return;
        }
        let result = match self.prompt.take() {
            Some(Prompt::Notes(notes)) => self.save_activity_notes(notes),
            Some(Prompt::Sleep(plan)) => self.confirm_sleep(plan),
            Some(Prompt::Folder(draft)) => draft.submit(self),
            Some(Prompt::Visibility(draft)) => {
                draft.save(self);
                Ok(())
            }
            Some(Prompt::Details {
                workspace,
                name,
                status,
                comment,
            }) => {
                let patch = Patch {
                    name: Some(name.clone()),
                    status: Some(status.clone()),
                    comment: Some(comment.clone()),
                    ..Default::default()
                };
                let saved = self.project.as_ref().map_or(Ok(()), |project| {
                    self.store
                        .workspace_metadata(project, &workspace, patch)
                        .and_then(|_| self.store.project_metadata(project))
                        .map(|entries| self.metadata = entries)
                });
                // A refused edit keeps the dialog and what was typed.
                saved.inspect_err(|_| {
                    self.prompt = Some(Prompt::Details {
                        workspace,
                        name,
                        status,
                        comment,
                    });
                })
            }
            Some(Prompt::Delete(plan, _, along)) => {
                let path = plan.workspace.path.clone();
                match self.delete_worktree(ctx, plan, None, along) {
                    // A removal that failed once the dialog closed is told on its card, as Orca's.
                    Err(e) if self.prompt.is_none() => {
                        self.card_notices.insert(path, e.to_string());
                        Ok(())
                    }
                    done => done,
                }
            }
            Some(Prompt::RenameGroup { id, name }) => {
                let update = ruca_workspace::groups::Update {
                    group_id: id,
                    name: Some(name.trim().to_owned()),
                    is_collapsed: None,
                    tab_order: None,
                    color: None,
                    hook_settings: None,
                    root_project_order: None,
                };
                self.store
                    .update_groups(vec![update])
                    .and_then(|_| self.store.groups())
                    .map(|groups| self.groups = groups)
            }
            Some(Prompt::DeleteQuickCommand(command)) => {
                let saved = &mut self.settings.quick_commands;
                if let Some(at) = saved.iter().position(|c| *c == command) {
                    saved.remove(at);
                }
                Ok(())
            }
            Some(Prompt::RemoveProject(project)) => self.store.remove(&project.path).map(|_| {
                self.settings
                    .external_worktrees
                    .remove(project.path.to_string_lossy().as_ref());
                let key = project.path.to_string_lossy();
                self.settings.project_marks.remove(key.as_ref());
                self.settings.setup_scripts.remove(key.as_ref());
                self.settings.archive_scripts.remove(key.as_ref());
                self.settings.local_setup.remove(key.as_ref());
                self.settings.skip_setup.remove(key.as_ref());
                self.settings.parallel_setup.remove(key.as_ref());
                // Added again it must show, and the filter must not keep an empty list.
                self.settings.hidden_projects.retain(|p| *p != key);
                self.settings.project_filter.retain(|p| *p != key);
                self.search.forget(&project.path);
                self.next = Some(Navigation::Refresh);
            }),
            Some(prompt) => self.change_entry(prompt),
            None => Ok(()),
        };
        self.error = result.err().map(|e| e.to_string());
    }

    /// A project's settings as they are now, for its settings page.
    pub(crate) fn project_page(&self, project: Project) -> ProjectPage {
        // A folder has no base branch, and reading one's settings is refused.
        let base = self.store.repo_settings(&project.path).ok();
        let formatter = self.store.formatter(&project.path).ok().flatten();
        let presets = base
            .as_ref()
            .map(|s| {
                s.sparse_presets
                    .iter()
                    .map(|(name, dirs)| (name.clone(), dirs.join("\n")))
                    .collect()
            })
            .unwrap_or_default();
        let mut page = ProjectPage {
            icon: marks::Editor::read(&self.settings, &project),
            setup: crate::settings::setup::Editor::read(&self.store, &self.settings, &project),
            mcp: Default::default(),
            shared: base
                .as_ref()
                .map(|s| s.symlink_paths.clone())
                .unwrap_or_default(),
            adding: String::new(),
            name: project.name.clone(),
            base: base.and_then(|s| s.base_ref).unwrap_or_default(),
            base_picker: Default::default(),
            formatter: formatter.map(FormatterFields::of).unwrap_or_default(),
            presets,
            #[cfg(unix)]
            agents_ask_trust: self
                .store
                .agents_ask_trust(&project.path)
                .unwrap_or_default(),
            project,
            saved: None,
        };
        page.saved = Some(page.fields());
        page
    }

    /// Without a `formatter`, the one chosen before stays. It runs Git.
    pub(crate) fn save_project(
        store: &Store,
        project: &Project,
        name: &str,
        base: &str,
        formatter: Option<Option<Formatter>>,
        presets: &[(String, String)],
    ) -> io::Result<()> {
        if project.kind == ProjectKind::Git {
            let settings = store.repo_settings(&project.path)?;
            let stored = settings.sparse_presets;
            let wanted: BTreeMap<String, Vec<String>> = presets
                .iter()
                .filter(|(name, _)| !name.trim().is_empty())
                .map(|(name, dirs)| {
                    let dirs = dirs
                        .lines()
                        .map(str::trim)
                        .filter(|d| !d.is_empty())
                        .map(str::to_owned)
                        .collect();
                    (name.trim().to_owned(), dirs)
                })
                .collect();
            let typed = |(name, dirs): &&(String, String)| {
                !name.trim().is_empty() || !dirs.trim().is_empty()
            };
            if wanted.len() < presets.iter().filter(typed).count() {
                return Err(io::Error::other(
                    "Give each sparse checkout preset a name of its own.",
                ));
            }
            let base = (!base.is_empty()).then_some(base);
            if settings.base_ref.as_deref() != base {
                store.set_base(&project.path, base)?;
            }
            for name in stored.keys().filter(|name| !wanted.contains_key(*name)) {
                store.sparse_preset(&project.path, name, None)?;
            }
            for (name, dirs) in wanted
                .iter()
                .filter(|(name, dirs)| stored.get(*name) != Some(dirs))
            {
                store.sparse_preset(&project.path, name, Some(dirs))?;
            }
        }
        if let Some(formatter) = formatter
            && store.formatter(&project.path)? != formatter
        {
            store.set_formatter(&project.path, formatter)?;
        }
        if name.trim() != project.name {
            store.rename_project(&project.path, name)?;
        }
        Ok(())
    }

    /// Whether `workspace` is the open one and its editor holds unsaved edits, which the store
    /// cannot see.
    fn unsaved_in(&self, workspace: &Path) -> bool {
        self.workspace.as_deref() == Some(workspace) && self.has_edits()
    }

    /// Lets go of a worktree whose checkout is gone, and reads the workspaces again.
    fn forget_worktree(&mut self, path: &Path) {
        self.let_go(path);
        // What waited for the deletion, such as closing, stays.
        self.next.get_or_insert(Navigation::Refresh);
    }

    pub(crate) fn let_go(&mut self, path: &Path) {
        self.workspaces.retain(|w| w.path != path);
        self.archived.retain(|w| w.path != path);
        for listing in self.listings.values_mut() {
            listing.workspaces.retain(|w| w.path != path);
            listing.archived.retain(|w| w.path != path);
        }
        // A read that began before still has it.
        self.rows_stale |= self.rows_job.is_some();
        self.search.forget(path);
        self.forget_workspace(path);
        // Only after the checkout is gone: a refused removal leaves its sessions running.
        if let Some(tabs) = self.benches.remove(path) {
            for terminal in tabs.terminals().flat_map(|split| split.leaves()) {
                if !terminal.ended {
                    let _ = terminal.stop();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_projects_follow_their_groups_header_unless_it_is_folded() {
        let project = |name: &str| Project {
            path: PathBuf::from(format!("/{name}")),
            name: name.to_owned(),
            kind: ProjectKind::Git,
        };
        let projects = vec![project("a"), project("b"), project("c")];
        let group = |id: &str, members: &[&str]| -> ruca_workspace::groups::Group {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": id, "parentGroupId": null, "parentPath": null,
                "isCollapsed": false, "tabOrder": 0, "color": null,
                "projects": members.iter().map(|m| format!("/{m}")).collect::<Vec<_>>(),
            }))
            .unwrap()
        };
        let groups = vec![group("g", &["c", "a"]), group("h", &["b"])];
        let shown = |collapsed: &std::collections::BTreeSet<PathBuf>| {
            project_rows(&projects, &groups, collapsed, &[])
                .into_iter()
                .map(|row| match row {
                    ProjectRow::Group(at) => format!("[{}]", groups[at].id),
                    ProjectRow::Project(at) => projects[at].name.clone(),
                })
                .collect::<Vec<_>>()
        };
        let none = Default::default();
        assert_eq!(shown(&none), ["[g]", "c", "a", "[h]", "b"]);
        let folded = std::collections::BTreeSet::from([group_key("g")]);
        assert_eq!(shown(&folded), ["[g]", "[h]", "b"]);
        // A group inside a folded one folds away with it.
        let mut nested = groups.clone();
        nested[1].parent_group_id = Some("g".into());
        let rows = project_rows(&projects, &nested, &folded, &[]);
        assert!(!rows.iter().any(|r| matches!(r, ProjectRow::Group(1))));
        assert_eq!(group_depth(&nested[1], &nested), 1);
        // Orca's Recent project order sorts within each group and among the ungrouped.
        let mut rows = project_rows(&projects, &groups, &none, &[]);
        by_recency(&mut rows, |index| [2, 1, 3][index]);
        let names: Vec<String> = rows
            .iter()
            .map(|row| match *row {
                ProjectRow::Group(at) => format!("[{}]", groups[at].id),
                ProjectRow::Project(at) => projects[at].name.clone(),
            })
            .collect();
        assert_eq!(names, ["[g]", "a", "c", "[h]", "b"]);
        // A workspace under another, however deep, cannot become its parent; a cycle ends.
        let parents = BTreeMap::from([
            (Path::new("/c"), Path::new("/b")),
            (Path::new("/b"), Path::new("/a")),
            (Path::new("/x"), Path::new("/y")),
            (Path::new("/y"), Path::new("/x")),
        ]);
        assert!(descends_from(Path::new("/c"), Path::new("/a"), &parents));
        assert!(!descends_from(Path::new("/a"), Path::new("/c"), &parents));
        assert!(!descends_from(Path::new("/x"), Path::new("/a"), &parents));
        assert_eq!(rank("", "anything", &[]), Some(0));
        assert_eq!(rank("fe", "feature", &[]), Some(0));
        assert_eq!(rank("lo", "fix login", &[]), Some(1));
        assert_eq!(rank("gin", "fix login", &[]), Some(2));
        assert_eq!(rank("api", "fix login", &["api-server"]), Some(3));
        assert_eq!(rank("zz", "fix login", &["api"]), None);
        assert_eq!(
            agents_summary(["Working"; 3].into_iter()),
            "All 3 agents working"
        );
        assert_eq!(agents_summary(["Done"; 2].into_iter()), "All 2 agents done");
        assert_eq!(
            agents_summary(["Working", "Working", "Done"].into_iter()),
            "3 agents: 2 working, 1 done"
        );
        assert_eq!(
            agents_summary(["Idle", "Needs attention"].into_iter()),
            "2 agents: 1 needs attention, 1 idle"
        );
        // A folded parent hides its whole line of descendants and nothing after it.
        let depths = [0, 1, 2, 1, 0];
        let shown = |folded: [bool; 5]| {
            lineage::rows(
                depths
                    .into_iter()
                    .zip(folded)
                    .map(|(depth, folded)| (depth, folded, Default::default())),
            )
            .into_iter()
            .map(|r| (r.children.count, r.visible))
            .collect::<Vec<_>>()
        };
        assert_eq!(
            shown([false; 5]),
            [(2, true), (1, true), (0, true), (0, true), (0, true)]
        );
        assert_eq!(
            shown([false, true, false, false, false]),
            [(2, true), (1, true), (0, false), (0, true), (0, true)]
        );
        // A fold on a card with no children, or under a folded parent, changes nothing more.
        assert_eq!(
            shown([true, true, false, false, true]),
            [(2, true), (1, false), (0, false), (0, false), (0, true)]
        );
        // A project hidden from the sidebar leaves its group's rows, header kept.
        let hidden = ["/a".to_owned()];
        let rows = project_rows(&projects, &groups, &none, &hidden);
        assert!(!rows.iter().any(|r| matches!(r, ProjectRow::Project(0))));
        assert!(rows.iter().any(|r| matches!(r, ProjectRow::Group(0))));
    }

    #[test]
    fn a_child_card_follows_its_parent_indented() {
        let card = |title: &'static str| Card {
            title,
            detail: None,
            last_activity: None,
            repeated: false,
            asleep: false,
            note: None,
            main: false,
            pinned: false,
            unread: false,
            live: false,
            working: false,
            current: false,
            pull: None,
            agents: vec![],
            depth: 0,
            muted: false,
            children: Default::default(),
            folded: false,
            deletable: false,
            notice: None,
            agents_folded: false,
            ports: 0,
        };
        let paths = ["/a", "/b", "/c", "/d", "/x", "/y"].map(Path::new);
        let cards: Vec<_> = paths
            .iter()
            .zip(["a", "b", "c", "d", "x", "y"])
            .map(|(path, title)| (*path, card(title)))
            .collect();
        // c under a, b under c, d's parent is not listed, x and y each other's parent.
        let parents = BTreeMap::from([
            (paths[2], paths[0]),
            (paths[1], paths[2]),
            (paths[3], Path::new("/gone")),
            (paths[4], paths[5]),
            (paths[5], paths[4]),
        ]);
        let nested = nest(cards, |p| *p, &parents);
        let shown: Vec<_> = nested.iter().map(|(_, c)| (c.title, c.depth)).collect();
        assert_eq!(
            shown,
            [("a", 0), ("c", 1), ("b", 2), ("d", 0), ("x", 0), ("y", 1)]
        );
    }

    #[test]
    fn projects_get_orcas_letters_unlike_those_before_them() {
        assert_eq!(monogram("acme-web", &[]), "AW");
        assert_eq!(monogram("checkoutFlow", &[]), "CF");
        assert_eq!(monogram("ruca", &[]), "RU");
        assert_eq!(monogram("ruca", &["RU".into()]), "RC");
        assert_eq!(monogram("the-git", &[]), "TG");
        assert_eq!(monogram("v2", &[]), "V2");
        assert_eq!(monogram("--", &[]), "?");
    }

    #[test]
    fn a_dragged_card_lands_between_the_cards_around_the_pointer() {
        let rows: Vec<Rect> = [0.0, 30.0, 60.0]
            .into_iter()
            .map(|top| Rect::from_min_size(pos2(0.0, top), vec2(200.0, 30.0)))
            .collect();
        // Over its own half, or the half of a neighbor that faces it, a card stays put.
        for (from, y) in [
            (0, 10.0),
            (0, 20.0),
            (0, 40.0),
            (2, 50.0),
            (2, 70.0),
            (2, 99.0),
        ] {
            assert_eq!(landing(&rows, from, y), None, "{from} at {y}");
        }
        // Past a neighbor's middle it takes that place, and the line is drawn at the gap.
        assert_eq!(landing(&rows, 0, 50.0), Some((1, 60.0)));
        assert_eq!(landing(&rows, 0, 99.0), Some((2, 90.0)));
        assert_eq!(landing(&rows, 2, 40.0), Some((1, 30.0)));
        assert_eq!(landing(&rows, 1, -5.0), Some((0, 0.0)));
        assert_eq!(landing(&rows, 1, 80.0), Some((2, 90.0)));
        assert_eq!(landing(&[], 0, 10.0), None);
    }

    #[cfg(unix)]
    #[test]
    fn only_editors_with_a_launcher_on_the_path_are_offered() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let bin = tempfile::tempdir()?;
        for tool in ["zed", "code", "vim"] {
            let launcher = bin.path().join(tool);
            std::fs::write(&launcher, "#!/bin/sh\n")?;
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))?;
        }
        // In the order they are offered, each with the launcher found.
        let found = editors_on(bin.path().as_os_str());
        let names: Vec<_> = found.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["VS Code", "Zed"]);
        assert_eq!(found[0].1, bin.path().join("code"));
        assert!(editors_on(std::ffi::OsStr::new("")).is_empty());
        Ok(())
    }

    #[test]
    fn background_checks_follow_the_card_commit_without_opening_the_checks_panel() {
        use crate::checks_panel::{Checks, Status};
        use ruca_workspace::github::badges::{Badge, Outcome};
        let panel = Checks::default();
        let mut workspace = Workspace {
            path: "/background".into(),
            branch: Some("topic".into()),
            head: Some("a".repeat(40)),
            is_main: false,
        };
        let mut badge = Badge {
            head: "A".repeat(40),
            outcome: Outcome::Failing,
            conflicting: false,
        };
        assert_eq!(card_checks(&panel, &workspace, 7, None), None);
        for (outcome, expected) in [
            (Outcome::Failing, Some(Status::Failing)),
            (Outcome::Passing, Some(Status::Passing)),
            (Outcome::Pending, Some(Status::Pending)),
            (Outcome::None, None),
        ] {
            badge.outcome = outcome;
            assert_eq!(card_checks(&panel, &workspace, 7, Some(&badge)), expected);
        }
        badge.outcome = Outcome::Passing;
        for head in [Some("b".repeat(40)), None] {
            workspace.head = head;
            assert_eq!(card_checks(&panel, &workspace, 7, Some(&badge)), None);
        }
    }

    #[test]
    fn a_branch_finds_its_pull_request_but_not_a_forks_trunk() {
        let pull = |number, head: &str, base: &str| PullRequest {
            number,
            title: String::new(),
            head_ref_name: head.into(),
            base_ref_name: base.into(),
            is_draft: false,
        };
        // A fork offers its own `main`; it is not the pull request of this `main`.
        let pulls = [pull(7, "main", "main"), pull(8, "feature", "main")];
        assert_eq!(pull_for(&pulls, Some("feature")).map(|p| p.number), Some(8));
        assert!(pull_for(&pulls, Some("main")).is_none());
        assert!(pull_for(&pulls, Some("other")).is_none());
        assert!(pull_for(&pulls, None).is_none());
    }

    #[test]
    fn pinned_cards_lead_and_the_rest_go_by_name_when_asked() {
        let card = |title: &'static str, pinned| Card {
            title,
            detail: None,
            last_activity: None,
            repeated: false,
            asleep: false,
            note: None,
            main: false,
            pinned,
            unread: false,
            live: false,
            working: false,
            current: false,
            pull: None,
            agents: vec![],
            depth: 0,
            muted: false,
            children: Default::default(),
            folded: false,
            deletable: false,
            notice: None,
            agents_folded: false,
            ports: 0,
        };
        let listed = || {
            vec![
                ((), card("main", false)),
                ((), card("Beta", false)),
                ((), card("zeta", true)),
                ((), card("alpha", false)),
            ]
        };
        fn titles(cards: &[((), Card<'static>)]) -> Vec<&'static str> {
            cards.iter().map(|(_, c)| c.title).collect()
        }
        let mut cards = listed();
        arrange(&mut cards, Sort::Manual, |_| "");
        assert_eq!(titles(&cards), ["zeta", "main", "Beta", "alpha"]);
        arrange(&mut cards, Sort::Name, |_| "");
        assert_eq!(titles(&cards), ["zeta", "alpha", "Beta", "main"]);
        // Wanting attention outranks being at work; the rest keep their places.
        let mut cards = listed();
        cards[1].1.working = true;
        cards[3].1.unread = true;
        arrange(&mut cards, Sort::Activity, |_| "");
        assert_eq!(titles(&cards), ["zeta", "alpha", "Beta", "main"]);
    }
}
