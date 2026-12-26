mod base_ref;
mod commit_scope;
mod create_pull;
pub(crate) mod custom_command;
pub(crate) mod file;
mod file_rows;
mod force_push;
mod pull_policy;
mod recovery;
pub(crate) mod sections;
mod shared_commit;
mod submodules;
mod totals;
use crate::controls::{self, RowFill};
use crate::diff::{DiffView, Note, Preview, Stack, pointer_held, preview_of};
use crate::history::History;
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::pulls::Pulls;
use crate::theme::{self, Palette};
pub(crate) use base_ref::Selection;
use base_ref::Target;
use eframe::egui::{self, Align, Color32, Layout, Margin, Rect, Ui, pos2, vec2};
pub(crate) use recovery::clean;
use ruca_sessions::Uuid;
use ruca_workspace::comparison::{self, Revision, Scope, history, numstat::Against};
use ruca_workspace::folders::{AttachedWorktree, FolderRegistration};
use ruca_workspace::index::conflict::Resolution;
use ruca_workspace::index::remote::{Online, Operation, transfer_online};
use ruca_workspace::index::{
    BranchAction, GitInspect, SequenceOperation, change_branch, inspect_git,
};
use ruca_workspace::{ChangeView, Changes, Store, commit_staged, read_changes, stage_paths};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

/// A section with more files than this lays out only the rows in view.
const MANY_ROWS: usize = 400;

/// Whether to leave out a row of a section with `rows` files, as it is out of view. Its room
/// stays, and a few rows on either side are drawn for the keyboard to go on to.
fn out_of_view(ui: &mut Ui, rows: usize, height: f32) -> bool {
    if rows <= MANY_ROWS {
        return false;
    }
    let size = vec2(ui.available_width(), height);
    let room = Rect::from_min_size(ui.next_widget_position(), size);
    let out = !ui.is_rect_visible(room.expand2(vec2(0.0, 4.0 * height)));
    if out {
        ui.allocate_space(size);
    }
    out
}

type RequestKey = (PathBuf, ChangeView, Target);

/// A folder's Source Control row is a specific attachment, even if a
/// different checkout subsequently takes the same absolute path.
#[derive(Clone, Copy)]
pub(crate) enum PanelTarget<'a> {
    Direct(&'a Path),
    Attached(&'a FolderRegistration, &'a AttachedWorktree),
    /// The same among the sections of the folder's other repositories.
    Section(&'a FolderRegistration, &'a AttachedWorktree),
}

impl<'a> PanelTarget<'a> {
    fn path(self) -> &'a Path {
        match self {
            Self::Direct(path) => path,
            Self::Attached(_, item) | Self::Section(_, item) => &item.workspace.path,
        }
    }

    fn for_action(self) -> impl FnOnce(&Store) -> io::Result<PathBuf> + use<> {
        let path = self.path().to_owned();
        let owner = match self {
            Self::Direct(_) => None,
            Self::Attached(folder, item) | Self::Section(folder, item) => {
                Some((folder.clone(), item.clone()))
            }
        };
        move |store| {
            if let Some((folder, item)) = owner {
                store.verify_attachment(&folder, &item)?;
            }
            Ok(path)
        }
    }
}

struct DisplayedPatch {
    generation: u64,
    request: Option<RequestKey>,
    revision: Option<Revision>,
    stack: Stack,
}

/// What is read of a comparison: its commits, if it has a base, and the rest.
type Compared<T> = io::Result<(Option<Revision>, T)>;

struct Load<T> {
    requested: Option<RequestKey>,
    pending: Option<Job<(Option<Revision>, T)>>,
    revision: Option<Revision>,
    result: Option<io::Result<T>>,
    /// Counts finished reads, so a view built from a result knows when it was replaced.
    generation: u64,
    stale: bool,
}

impl<T> Default for Load<T> {
    fn default() -> Self {
        Self {
            requested: None,
            pending: None,
            revision: None,
            result: None,
            generation: 0,
            stale: false,
        }
    }
}

impl<T: Send + 'static> Load<T> {
    fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Include the reference and endpoint when matching in-flight branch reads.
    fn poll(
        &mut self,
        ctx: &egui::Context,
        worktree: &Path,
        view: ChangeView,
        target: Target,
        read: fn(&Path, ChangeView, &Target) -> Compared<T>,
    ) {
        let current = (worktree.to_owned(), view, target);
        let moved = self.requested.as_ref() != Some(&current);
        // A refresh keeps the last result on screen. Another worktree's or view's result
        // must go at once, and with it a read still running: its rows would act on this one.
        if moved {
            self.revision = None;
            self.result = None;
            self.pending = None;
        }
        if let Some(job) = &self.pending {
            let Some(result) = job.poll() else { return };
            let resolved = result.as_ref().ok().and_then(|(name, _)| name.clone());
            if self.revision != resolved {
                // The header displaying this result is drawn before the rows.
                self.revision = resolved;
                ctx.request_repaint();
            }
            self.result = Some(result.map(|(_, data)| data));
            self.pending = None;
            self.generation += 1;
        }
        if std::mem::take(&mut self.stale) || moved {
            self.requested = Some(current.clone());
            self.pending = Some(Job::start(ctx, move || {
                let (path, view, target) = current;
                read(&path, view, &target)
            }));
        }
    }
}

/// Orca's Source Control agent, which writes commit messages: its id, its program and the
/// model it is asked for, none for Orca's default of each.
#[derive(Clone)]
pub struct CommitAgent {
    pub id: &'static str,
    pub program: PathBuf,
    pub model: Option<String>,
    /// The custom command, which runs instead of a program Ruca knows.
    pub command: Option<String>,
    pub runs: Arc<Runs>,
}

/// The agents one window has at work, so that they end with it.
#[derive(Default)]
pub struct Runs {
    closing: Mutex<bool>,
    /// Each run holds another one.
    live: Arc<()>,
}

impl Runs {
    fn closing(&self) -> bool {
        *self.closing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin(&self) -> io::Result<Arc<()>> {
        // Held until it counts, so that `finish` either waits for it or keeps it from starting.
        let closing = self.closing.lock().unwrap_or_else(PoisonError::into_inner);
        if *closing {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(self.live.clone())
    }

    /// Ends them, as the app is about to exit. None starts after this.
    pub(crate) fn finish(&self) {
        *self.closing.lock().unwrap_or_else(PoisonError::into_inner) = true;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while Arc::strong_count(&self.live) > 1 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

/// Orca's prompt for a commit message; the staged diff takes the place of `{{DIFF}}`.
const COMMIT_PROMPT: &str = "You are generating a single git commit message.
Read the staged diff below and produce the message.

Rules:
- First line: imperative mood, <= 72 chars, no trailing period.
- Optional body: blank line, then wrapped at 72 chars explaining WHY.
- Output ONLY the commit message - no preamble, no code fences, no quotes.
- Do not include \"Co-authored-by\" or other git trailers.

Staged diff:
```diff
{{DIFF}}
```
";

/// How Orca runs an agent once, headless, its prompt read on stdin: Claude printing text
/// with its hooks off, Codex in a read-only sandbox. None for an agent it does not run so.
pub fn headless_args(id: &str, model: Option<&str>) -> Option<Vec<String>> {
    let args: Vec<&str> = match id {
        "claude" => vec![
            "-p",
            "--output-format",
            "text",
            "--model",
            model.unwrap_or("sonnet"),
            "--strict-mcp-config",
            "--settings",
            "{\"disableAllHooks\":true}",
        ],
        "codex" => vec![
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "-s",
            "read-only",
            "--model",
            model.unwrap_or("gpt-5.6-terra"),
        ],
        _ => return None,
    };
    Some(args.into_iter().map(str::to_owned).collect())
}

/// The message an agent printed, without the fences or trailers it was asked to leave out.
pub(crate) fn cleaned(out: &str) -> String {
    let text = out.trim();
    let text = match text.strip_prefix("```") {
        Some(fenced) => fenced.split_once('\n').map_or("", |(_, rest)| rest),
        None => text,
    };
    let text = text.trim_end();
    let text = text.strip_suffix("```").unwrap_or(text);
    text.lines()
        .filter(|line| !line.to_ascii_lowercase().starts_with("co-authored-by:"))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

/// Asks the Source Control agent for a message for what is staged in `worktree`.
fn write_message(worktree: &Path, agent: &CommitAgent) -> io::Result<String> {
    let staged = read_changes(worktree, ChangeView::Staged)?;
    if staged.text.trim().is_empty() {
        return Err(io::Error::other("Stage changes to write a message for."));
    }
    let prompt = COMMIT_PROMPT.replace("{{DIFF}}", &staged.text);
    let args = crate::chat::naming::run_args(agent.id);
    let message = cleaned(&run_headless(worktree, agent, args, prompt, "a message")?);
    if message.is_empty() {
        return Err(io::Error::other(format!("{} wrote no message.", agent.id)));
    }
    Ok(message)
}

/// What the Source Control agent prints when run once in `worktree` on `prompt`, to write
/// `what`. It is given three minutes.
pub(crate) fn run_headless(
    worktree: &Path,
    agent: &CommitAgent,
    extra: &[&str],
    prompt: String,
    what: &str,
) -> io::Result<String> {
    run_headless_until(
        worktree,
        agent,
        extra,
        prompt,
        what,
        &AtomicBool::new(false),
    )
}

/// Codex's read-only sandbox covers neither the owner's MCP servers nor apps and plugins, and
/// what a one-off run reads can hold instructions for them. Nor does it cover hooks, whose
/// scripts can come from the repository. In it a shell command can still read every file of the
/// owner, whose text would then stand in what the run writes.
const NOTHING_OUTSIDE: [&str; 8] = [
    "-c",
    "features.shell_tool=false",
    "-c",
    "features.apps=false",
    "-c",
    "features.plugins=false",
    "-c",
    "features.hooks=false",
];

/// The setting that keeps Codex from starting the servers `mcp list --json` named. The owner's
/// other settings stay: the model may come from a provider set up there.
fn servers_off(listed: &str) -> io::Result<String> {
    #[derive(serde::Deserialize)]
    struct Server {
        name: String,
    }
    let servers: Vec<Server> = serde_json::from_str(listed)?;
    // A table, as a name can hold a dot, which a dotted path would split. Codex merges it.
    let off: Vec<_> = servers
        .iter()
        .map(|server| format!("{}={{enabled=false}}", serde_json::json!(server.name)))
        .collect();
    Ok(format!("mcp_servers={{{}}}", off.join(",")))
}

/// The same, ended with the processes it started once `stop` is set.
pub(crate) fn run_headless_until(
    worktree: &Path,
    agent: &CommitAgent,
    extra: &[&str],
    prompt: String,
    what: &str,
    stop: &AtomicBool,
) -> io::Result<String> {
    if let Some(line) = &agent.command {
        let (command, prompt) = custom_command::plan(line, prompt)?;
        return run_agent(worktree, agent, command, prompt, what, stop);
    }
    let with = |args: &[String]| {
        let mut command = program(&agent.program);
        command.args(args);
        command
    };
    let mut args = headless_args(agent.id, agent.model.as_deref())
        .ok_or_else(|| io::Error::other(format!("{} cannot write {what}.", agent.id)))?;
    args.extend(extra.iter().map(|arg| (*arg).to_owned()));
    if agent.id == "codex" {
        let list = [&NOTHING_OUTSIDE[..], &["mcp", "list", "--json"]].concat();
        let list: Vec<String> = list.into_iter().map(str::to_owned).collect();
        let what = "the list of its MCP servers";
        let listed = run_agent(worktree, agent, with(&list), String::new(), what, stop)?;
        args.extend(NOTHING_OUTSIDE.map(str::to_owned));
        args.extend(["-c".to_owned(), servers_off(&listed)?]);
    }
    run_agent(worktree, agent, with(&args), prompt, what, stop)
}

/// `program` with the PATH of the login shell.
fn program(program: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    if let Some(path) = ruca_terminal::agents::search_path() {
        command.env("PATH", path);
    }
    command
}

/// More than any text asked for here.
const MOST_OUTPUT: usize = 4 << 20;

/// Reads `pipe` on a thread of its own, as the agent may write while it still reads, and keeps
/// at least the last `MOST_OUTPUT` bytes.
fn gather(
    mut pipe: impl io::Read + Send + 'static,
) -> (Arc<Mutex<Vec<u8>>>, std::thread::JoinHandle<()>) {
    let kept = Arc::new(Mutex::new(Vec::new()));
    let to = kept.clone();
    let reader = std::thread::spawn(move || {
        let mut part = [0; 8192];
        loop {
            match pipe.read(&mut part) {
                Ok(0) => break,
                Ok(read) => {
                    let mut to = to.lock().unwrap_or_else(PoisonError::into_inner);
                    to.extend_from_slice(&part[..read]);
                    if to.len() > 2 * MOST_OUTPUT {
                        to.drain(..MOST_OUTPUT);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    });
    (kept, reader)
}

fn run_agent(
    worktree: &Path,
    agent: &CommitAgent,
    mut command: std::process::Command,
    prompt: String,
    what: &str,
    stop: &AtomicBool,
) -> io::Result<String> {
    use std::{
        io::Write,
        thread::sleep,
        time::{Duration, Instant},
    };
    let _live = agent.runs.begin()?;
    command
        .current_dir(worktree)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // Codex's launcher runs the agent as a child of its own, which has to end with it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().map_err(custom_command::explain)?;
    let mut stdin = child.stdin.take().unwrap();
    std::thread::spawn(move || stdin.write_all(prompt.as_bytes()));
    let out = gather(child.stdout.take().unwrap());
    let err = gather(child.stderr.take().unwrap());
    let written = || out.0.lock().unwrap_or_else(PoisonError::into_inner).len();
    let too_much = || {
        let said = format!(
            "{} wrote far more than {what}, so it was stopped.",
            agent.id
        );
        io::Error::other(said)
    };
    let deadline = Instant::now() + Duration::from_secs(180);
    let stopped = loop {
        match ruca_sessions::chat::schedule::child_ended(&mut child) {
            Ok(true) => break None,
            Ok(false) => {}
            Err(error) => break Some(error),
        }
        if stop.load(Ordering::Relaxed) || agent.runs.closing() {
            break Some(io::ErrorKind::Interrupted.into());
        }
        if written() > MOST_OUTPUT {
            break Some(too_much());
        }
        if Instant::now() > deadline {
            let said = format!("{} took too long to write {what}.", agent.id);
            break Some(io::Error::other(said));
        }
        sleep(Duration::from_millis(100));
    };
    // SAFETY: the child is not reaped yet, so its group ID is still its own.
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL)
    };
    let _ = child.kill();
    let status = child.wait()?;
    if let Some(error) = stopped {
        return Err(error);
    }
    // A process that left the group can hold a pipe open. What came by then counts.
    let deadline = Instant::now() + Duration::from_secs(2);
    while !(out.1.is_finished() && err.1.is_finished()) && Instant::now() < deadline {
        sleep(Duration::from_millis(5));
    }
    if written() > MOST_OUTPUT {
        return Err(too_much());
    }
    let [out, err] = [out, err]
        .map(|(kept, _)| std::mem::take(&mut *kept.lock().unwrap_or_else(PoisonError::into_inner)));
    if !status.success() {
        // Claude says on standard output that it is not signed in.
        let said = if err.trim_ascii().is_empty() {
            out
        } else {
            err
        };
        let said = String::from_utf8_lossy(&said);
        let last = said
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map_or_else(|| status.to_string(), str::to_owned);
        return Err(io::Error::other(format!(
            "{} could not write {what}: {last}",
            agent.id
        )));
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    code: char,
    path: String,
    /// The literal source of a staged rename, separate from its display label.
    old_path: Option<String>,
    /// A regular file that still exists, so the editor can open it.
    openable: bool,
    /// The two letters Git gives an unmerged path, such as `UU` or `UD`.
    conflict: Option<String>,
}

impl Entry {
    fn target(&self) -> Option<PathBuf> {
        comparison::file::valid_path(&self.path).then(|| PathBuf::from(&self.path))
    }

    fn paths(&self) -> Vec<PathBuf> {
        self.old_path
            .iter()
            .map(PathBuf::from)
            .chain(self.target())
            .collect()
    }

    fn label(&self) -> std::borrow::Cow<'_, str> {
        self.old_path.as_ref().map_or_else(
            || self.path.as_str().into(),
            |old| format!("{old} -> {}", self.path).into(),
        )
    }
}

/// A change to the repository asked for from the panel.
enum Op {
    Stage(Vec<PathBuf>),
    Unstage(Vec<PathBuf>),
    /// Everything, or these files, without the links the project shares between worktrees.
    StageAll(Option<Vec<PathBuf>>),
    /// Settles the conflict of one path by what is kept of it.
    Resolve(PathBuf, Resolution),
    Discard(Vec<PathBuf>),
    Commit,
    /// Orca's Commit & Push and Commit & Sync: the commit, then each remote operation.
    CommitThen(Vec<Operation>),
    /// Orca's one remote action, which may take two operations, as Sync does.
    Remote(Vec<Operation>),
    /// A force push as it was shown and agreed to, and what is staged to be committed first.
    ForcePush(
        Box<ruca_workspace::index::remote::force::Plan>,
        Option<Vec<u8>>,
    ),
    /// Orca's Rebase from Base: onto the base chosen for the workspace, or without one the
    /// remote's default branch.
    RebaseFromBase(Option<String>),
    Switch(SwitchTo),
    /// Merges the named branch, given with its commit, into the checked-out one.
    Merge(String, String),
    /// Replays the checked-out branch onto the named one.
    Rebase(String, String),
    Continue(SequenceOperation),
    Abort(SequenceOperation),
}

/// The branch a checkout is switched to.
#[derive(Clone)]
pub(crate) enum SwitchTo {
    Local(String),
    /// A local branch started at a remote branch's commit.
    Track(String, String),
    /// A new branch at the checked-out commit.
    New(String),
}

impl SwitchTo {
    pub(crate) fn name(&self) -> &str {
        let (Self::Local(name) | Self::Track(name, _) | Self::New(name)) = self;
        name
    }

    /// Switches `path` to the branch and says so. Git refuses to overwrite uncommitted changes.
    pub(crate) fn switch(&self, path: &Path) -> io::Result<String> {
        let name = self.name();
        let mut done = format!("Switched to {name}.");
        match self {
            Self::Local(_) => change_branch(path, BranchAction::Switch { name })?,
            Self::Track(_, start) => {
                change_branch(path, BranchAction::CreateAndSwitch { name, start })?
            }
            Self::New(_) => {
                let head = GitInspect::History {
                    limit: 1,
                    skip: 0,
                    path: None,
                };
                let log = inspect_git(path, head)?;
                let start = log.text.split(' ').next().unwrap_or_default();
                done = format!("Created {name}.");
                change_branch(path, BranchAction::CreateAndSwitch { name, start })?
            }
        };
        Ok(done)
    }
}

/// Why `path` must not be switched to another branch, as Orca says it, and whether uncommitted
/// changes are the only reason. Before the user chose to switch it can miss changes.
pub(crate) fn switch_blocker(path: &Path, chosen: bool) -> io::Result<Option<(String, bool)>> {
    let operation = ruca_workspace::index::activity::conflict_operation(path)?;
    if operation != "unknown" {
        let why = format!("Finish or abort the {operation} before switching branches.");
        return Ok(Some((why, false)));
    }
    let status = if chosen {
        comparison::file::filtered_status(path)?
    } else if !comparison::filters::off(path, true)?.filters.is_empty() {
        // Only a filter that is not to start yet can tell.
        return Ok(None);
    } else {
        comparison::file::status(path)?
    };
    let status = parse_status(&status.text);
    let changed: std::collections::BTreeSet<_> = status
        .staged
        .iter()
        .chain(&status.unstaged)
        .map(|entry| &entry.path)
        .collect();
    let count = changed.len();
    let files = if count == 1 { "file" } else { "files" };
    let why = format!("Commit or discard {count} changed {files} before switching branches.");
    Ok((count > 0).then_some((why, true)))
}

/// What choosing a branch in the branch menu does.
#[derive(Clone, Copy, PartialEq)]
enum Pick {
    Switch,
    Merge,
    Rebase,
}

/// The merge, rebase, cherry-pick or revert Git stopped in the middle of, as
/// `conflict_operation` names it.
fn sequence(name: &str) -> Option<(&'static str, SequenceOperation)> {
    match name {
        "merge" => Some(("Merge", SequenceOperation::Merge)),
        "rebase" => Some(("Rebase", SequenceOperation::Rebase)),
        "cherry-pick" => Some(("Cherry-pick", SequenceOperation::CherryPick)),
        "revert" => Some(("Revert", SequenceOperation::Revert)),
        _ => None,
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct Branch {
    pub name: String,
    /// The commit the branch points at.
    head: String,
    pub current: bool,
    /// Checked out in another worktree, where Git refuses a second checkout.
    pub elsewhere: bool,
    /// A remote's branch, named with its remote, such as `origin/main`.
    pub remote: bool,
}

impl Branch {
    /// Its local name: a remote's branch becomes a local one.
    pub(crate) fn local_name(&self) -> &str {
        match self.name.split_once('/') {
            Some((_, short)) if self.remote => short,
            _ => &self.name,
        }
    }

    pub(crate) fn target(&self, branches: &[Self]) -> SwitchTo {
        let name = self.local_name();
        if self.remote && !branches.iter().any(|b| !b.remote && b.name == name) {
            SwitchTo::Track(name.to_owned(), self.head.clone())
        } else {
            SwitchTo::Local(name.to_owned())
        }
    }
}

pub(crate) fn branches(path: &Path) -> io::Result<Vec<Branch>> {
    inspect_git(path, GitInspect::AllBranches).map(|data| parse_branches(&data.text))
}

/// Reads `git branch --list --verbose`. A detached HEAD is not a branch.
fn parse_branches(text: &str) -> Vec<Branch> {
    text.lines()
        .filter_map(|line| {
            let (mark, rest) = (line.get(..1)?, line.get(2..)?);
            let mut fields = rest.split_whitespace();
            let (name, head) = (fields.next()?, fields.next()?);
            // A remote's HEAD only points at one of its branches.
            if head == "->" {
                return None;
            }
            let remote = name.strip_prefix("remotes/");
            (!name.starts_with('(')).then(|| Branch {
                name: remote.unwrap_or(name).to_owned(),
                head: head.to_owned(),
                current: mark == "*",
                elsewhere: mark == "+",
                remote: remote.is_some(),
            })
        })
        .collect()
}

#[derive(Debug, Default, PartialEq)]
struct Status {
    branch: String,
    tracking: String,
    staged: Vec<Entry>,
    unstaged: Vec<Entry>,
    /// Untracked repositories, which Git names without the files in them.
    nested: Vec<String>,
}

/// What a discard is asked about.
#[derive(Default)]
struct Discard {
    paths: Vec<PathBuf>,
    /// Other repositories among the files, which stay as they are.
    kept: std::collections::BTreeSet<String>,
    /// The files that go back to what Git has, and which of them have a filter that did not run.
    modified: Vec<PathBuf>,
    asking: Option<Job<Vec<PathBuf>>>,
    unfiltered: Option<Result<Vec<PathBuf>, String>>,
}

/// Why the list can name more files than `git status`.
const FILTER_OFF: &str = "This repository's configuration sets up a Git filter. Ruca does not start \
    it to look for changes, so files that use it can be listed here without a change. Discarding \
    one still writes it again. To use the filter, set it up with git config --global.";

/// What a discard also does to the files named below it.
const FILTER_LOSS: &str = "The repository sets up a Git filter for the files below, which Ruca does \
    not start. They may be listed only because of that. Discarding writes them again without what \
    the filter removes, for example the outputs of a notebook:";

/// Lines added and deleted, by path and whether staged.
type LineCounts = std::collections::HashMap<(String, bool), (u32, u32)>;

/// Lines added and deleted by each changed file, unstaged and staged, as `git diff --numstat`
/// counts them; binary files are left out. And whether a filter of the repository did not run.
fn line_counts(worktree: &Path) -> io::Result<(LineCounts, bool)> {
    let off = comparison::filters::off(worktree, true)?;
    let mut counts = std::collections::HashMap::new();
    for staged in [false, true] {
        let mut git = crate::explorer::sparse::command(worktree);
        if !staged {
            git.args(&off.options);
        }
        let out = git
            .args(["diff", "--no-ext-diff", "--no-textconv"])
            .args(["--numstat", "-z", "--find-renames"])
            .args(staged.then_some("--cached"))
            .output();
        let Ok(out) = out else { continue };
        for file in comparison::numstat::files(&String::from_utf8_lossy(&out.stdout)) {
            if let Some(lines) = file.lines {
                counts.insert((file.path.to_owned(), staged), lines);
            }
        }
    }
    Ok((counts, !off.filters.is_empty()))
}

/// What a row of the Commits section asked for.
enum CommitAsk {
    Open(String),
    Explain(String),
}

impl Review {
    /// Orca's Commits section: the latest commits of the checked-out branch, filtered, each
    /// opening in the history, with Orca's commit menu.
    fn commits_section(&mut self, ui: &mut Ui, worktree: &Path) -> Option<CommitAsk> {
        // Read again with the status: a commit, a pull or a switch changes the list.
        let wanted = (worktree.to_owned(), self.status.generation);
        if self.commits_for.as_ref() != Some(&wanted) && self.commits_job.is_none() {
            self.commits_for = Some(wanted);
            let path = worktree.to_owned();
            self.commits_job = Some(Job::start(ui.ctx(), move || history::recent(&path, 30)));
        }
        if let Some(result) = self.commits_job.as_ref().and_then(Job::poll) {
            self.commits_job = None;
            self.commits = result.unwrap_or_default();
        }
        let folded = self.folded.contains("Commits");
        let label = format!("Commits, {}", self.commits.len());
        let p = theme::palette(ui.ctx());
        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        let (rect, response) = controls::row(ui, 26.0, false, true, fill, &label);
        if response.clicked() {
            if folded {
                self.folded.remove("Commits");
            } else {
                self.folded.insert("Commits");
            }
        }
        icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(rect.left() + 8.0, rect.center().y), vec2(10.0, 10.0)),
            if folded {
                Icon::ChevronRight
            } else {
                Icon::ChevronDown
            },
            p.muted_foreground,
        );
        let mut header = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(vec2(8.0, 0.0)).with_min_x(rect.left() + 16.0))
                .layout(Layout::left_to_right(Align::Center)),
        );
        controls::category(&mut header, "Commits");
        if folded {
            return None;
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.commit_filter)
                .hint_text("Filter commits")
                .desired_width(f32::INFINITY),
        );
        let wanted = self.commit_filter.trim().to_lowercase();
        let shown: Vec<_> = self
            .commits
            .iter()
            .filter(|row| crate::history::matches(row, &wanted))
            .collect();
        if self.commits_job.is_some() && self.commits.is_empty() {
            ui.label(egui::RichText::new("Loading commits…").size(12.0).weak());
        } else if self.commits.is_empty() {
            ui.label(egui::RichText::new("No commits yet").size(12.0).weak());
        } else if shown.is_empty() {
            ui.label(egui::RichText::new("No matching commits").size(12.0).weak());
        }
        let mut asked = None;
        for row in shown {
            let (id, subject) = (&row.id, &row.subject);
            let (short, day) = (&id[..8], row.date.get(..10).unwrap_or(&row.date));
            let summary = format!("{} {subject}", row.author);
            let (rect, response) =
                controls::row(ui, 24.0, false, true, fill, &format!("{short} {summary}"));
            let middle = rect.center().y;
            let used = controls::text(
                ui,
                pos2(rect.left() + 8.0, middle),
                70.0,
                short,
                theme::mono(12.0),
                p.link,
            );
            controls::text(
                ui,
                pos2(rect.left() + 16.0 + used, middle),
                rect.width() - used - 24.0,
                &summary,
                theme::sans(12.5),
                p.foreground,
            );
            response.context_menu(|ui| {
                if ui.button("Copy commit hash").clicked() {
                    crate::toast::copy(ui.ctx(), id.clone(), "commit hash");
                    ui.close();
                }
                if ui.button("Copy commit message").clicked() {
                    crate::toast::copy(ui.ctx(), subject.clone(), "commit message");
                    ui.close();
                }
                if ui.button("Explain changes").clicked() {
                    asked = Some(CommitAsk::Explain(crate::recipes::explain_commit(
                        id, subject,
                    )));
                    ui.close();
                }
            });
            if response.on_hover_text(format!("{day} · {id}")).clicked() {
                asked = Some(CommitAsk::Open(id.clone()));
            }
        }
        asked
    }
}

/// Runs remote operations in turn and says what each did; the first that fails stops the rest.
fn remote(
    path: &Path,
    operations: &[Operation],
    committed: Option<String>,
    online: &Online,
) -> recovery::Outcome {
    let mut said = committed.into_iter().collect::<Vec<_>>();
    for operation in operations {
        let verb = match operation {
            Operation::Fetch => "Fetched",
            Operation::Pull { .. } => "Pulled",
            Operation::Push { .. } => "Pushed",
        };
        let target = transfer_online(path, *operation, None, None, Some(online));
        let target = match target {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                return recovery::Outcome::Stopped(error.to_string());
            }
            Err(error) => return recovery::Outcome::RemoteError(*operation, error.to_string()),
        };
        said.push(match target.branch {
            Some(branch) => format!("{verb} {}/{branch}.", target.remote),
            None => format!("{verb} {}.", target.remote),
        });
    }
    recovery::Outcome::Done(said.join(" "))
}

/// The branch to rebase onto, by name, and the commit it points at once its remote was fetched.
fn base_commit(
    path: &Path,
    pinned: Option<String>,
    online: &Online,
) -> io::Result<(String, String)> {
    let git = |args: &[&str]| -> Option<String> {
        let out = ruca_workspace::git_program(path)
            .arg("-C")
            .arg(path)
            .args(args)
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        (out.status.success() && !text.is_empty()).then_some(text)
    };
    let commit = |name: &str| git(&["rev-parse", "--verify", &format!("{name}^{{commit}}")]);
    let automatic = || {
        // Left behind when the default branch was renamed on the remote, it names nothing.
        git(&["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])
            .filter(|name| commit(name).is_some())
            .or_else(|| {
                [
                    "refs/remotes/origin/main",
                    "refs/remotes/origin/master",
                    "refs/heads/main",
                    "refs/heads/master",
                ]
                .into_iter()
                .find(|name| commit(name).is_some())
                .map(str::to_owned)
            })
            .ok_or_else(|| io::Error::other("No base branch to rebase onto."))
    };
    let chosen = pinned.is_some();
    let mut name = pinned.map_or_else(automatic, Ok)?;
    // A remote's name may itself hold a slash.
    let remotes = git(&["remote"]).unwrap_or_default();
    let remote = name.strip_prefix("refs/remotes/").and_then(|rest| {
        let owns = |r: &&str| rest.strip_prefix(r).is_some_and(|b| b.starts_with('/'));
        remotes.lines().filter(owns).max_by_key(|r| r.len())
    });
    if let Some(remote) = remote {
        transfer_online(path, Operation::Fetch, Some(remote), None, Some(online))?;
        // The fetch drops a default branch that was renamed since the last one.
        if !chosen {
            name = automatic()?;
        }
    }
    let short = base_ref::short(&name).to_owned();
    let commit = commit(&name).ok_or_else(|| {
        io::Error::other(format!(
            "The base branch {short} no longer exists. Choose another with Change Base Ref."
        ))
    })?;
    Ok((short, commit))
}

/// The upstream of `## branch...upstream [ahead 1, behind 2]`, and how far ahead and behind.
fn tracking_of(tracking: &str) -> (Option<&str>, usize, usize) {
    let (upstream, counts) = tracking.split_once(" [").unwrap_or((tracking, ""));
    // An upstream deleted on its remote leaves only its configuration behind.
    if counts == "gone]" {
        return (None, 0, 0);
    }
    let count = |word: &str| {
        counts
            .trim_end_matches(']')
            .split(", ")
            .find_map(|part| part.strip_prefix(word)?.trim().parse().ok())
            .unwrap_or(0)
    };
    let upstream = upstream.trim();
    (
        (!upstream.is_empty()).then_some(upstream),
        count("ahead "),
        count("behind "),
    )
}

/// The records of a status. A capped read may end partway through a pathname.
fn complete(text: &str) -> &str {
    text.rsplit_once('\0').map_or("", |(complete, _)| complete)
}

/// Reads `git status --short --branch`.
/// Parse Git porcelain v1 -z. A rename lists the new name first and the old
/// one as an extra record. Only the staged half of an RM uses that old name.
fn parse_status(text: &str) -> Status {
    let mut status = Status::default();
    let mut lines = text.split('\0');
    while let Some(line) = lines.next() {
        if let Some(head) = line.strip_prefix("## ") {
            let (branch, tracking) = head.split_once("...").unwrap_or((head, ""));
            status.branch = branch.to_owned();
            status.tracking = tracking.to_owned();
            continue;
        }
        let bytes = line.as_bytes();
        if bytes.len() < 4 || !bytes[..2].is_ascii() || bytes[2] != b' ' {
            continue;
        }
        let (index, tree) = (bytes[0] as char, bytes[1] as char);
        let path = &line[3..];
        let old = if matches!(index, 'R' | 'C') || matches!(tree, 'R' | 'C') {
            let Some(path) = lines.next() else { break };
            if !comparison::file::valid_path(path) {
                continue;
            }
            Some(path)
        } else {
            None
        };
        if index == '?'
            && let Some(folder) = path.strip_suffix('/')
        {
            status.nested.push(folder.to_owned());
        }
        if !comparison::file::valid_path(path) {
            continue;
        }
        let conflict = index == 'U' || tree == 'U' || (index == tree && matches!(index, 'A' | 'D'));
        let entry = |code: char| Entry {
            code,
            path: path.to_owned(),
            old_path: old.filter(|_| code == 'R').map(str::to_owned),
            openable: index != 'D' && tree != 'D',
            conflict: conflict.then(|| line[..2].to_owned()),
        };
        if index == '?' {
            status.unstaged.push(entry('U'));
        } else if conflict {
            status.unstaged.push(entry('!'));
        } else {
            if index != ' ' {
                status.staged.push(entry(index));
            }
            if tree != ' ' {
                status.unstaged.push(entry(tree));
            }
        }
    }
    status
}

fn code_color(p: &Palette, code: char) -> Color32 {
    match code {
        'A' => p.git_added,
        'D' => p.git_deleted,
        'U' | 'R' | 'C' => p.git_untracked,
        '!' => p.destructive,
        _ => p.git_modified,
    }
}

/// What a click in the source control panel asks the workbench to show.
pub enum Activation {
    Changes,
    Diff(file::Request),
    File(PathBuf),
    /// Orca's Open in Orca Browser, for a changed page, by its full path.
    Browser(PathBuf),
    /// Orca's Open Markdown Preview, for a changed Markdown file.
    Preview(PathBuf),
    /// The checkout moved to this branch.
    Branch(String),
    /// A folder selection must be revalidated before a review action.
    ReviewHelp(Box<crate::pulls::actions::Request>),
    /// Orca's Source Control AI action, by its recipe's key, with Orca's prompt for it.
    Agent(&'static str, String),
    /// Orca's Git Graph tab.
    Graph,
    /// Orca's Conflict Review tab.
    Conflicts,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Unstaged,
    Staged,
    /// Orca's All changes: everything since the branch left its base.
    Branch,
    History,
    Pulls,
}

pub struct Review {
    /// The worktree everything below was read, chosen or asked for.
    worktree: Option<PathBuf>,
    github: Option<Pulls>,
    /// Forms for a new pull request left before they were done, by worktree.
    unfinished_pulls: HashMap<PathBuf, Pulls>,
    offer: create_pull::Offer,
    /// The project's open pull requests, as the workspace list last read them.
    pub(crate) known_pulls: std::sync::Arc<ruca_workspace::github::sidebar::Reviews>,
    pub(crate) pull_link: Option<ruca_workspace::workspace_meta::PullLink>,
    /// The worktree whose pull request was just sent, for the window to read again.
    pub(crate) pulls_changed: Option<PathBuf>,
    history: Option<History>,
    view: ChangeView,
    status: Load<Changes>,
    parsed: Option<(u64, Status)>,
    diff: Load<comparison::whole::List>,
    patch: Option<DisplayedPatch>,
    /// The draft, submission and recovery context belong to a single worktree.
    actions: recovery::Actions,
    parked: HashMap<PathBuf, recovery::Actions>,
    /// The folder's other repositories, each put away whole while another one is drawn.
    sections: HashMap<PathBuf, Box<Review>>,
    /// The attachment this is the section of, and whether the user or its first status
    /// unfolded it.
    attached: Option<AttachedWorktree>,
    unfolded: Option<bool>,
    pub commit_agent: Option<CommitAgent>,
    /// Orca's folded sections, by title.
    folded: std::collections::HashSet<&'static str>,
    /// Orca's Clear Notes waits to be confirmed.
    clearing_notes: bool,
    /// Local review choices never change the project or a Git branch.
    pub(crate) comparisons: HashMap<PathBuf, Selection>,
    base_picker: Option<base_ref::Picker>,
    committed_only: bool,
    branch_scope: Load<Changes>,
    /// Invalidate independent file tabs even while they are hidden.
    pub(crate) file_generation: u64,
    /// Orca's line counts by path and whether staged, whether a filter of the repository did not
    /// run for them, the read in flight, and the status generation they were read for.
    counts: LineCounts,
    filter_off: bool,
    counts_job: Option<Job<(LineCounts, bool)>>,
    counts_for: Option<u64>,
    submodules: submodules::Modules,
    commit_scope: commit_scope::CommitScope,
    totals: totals::Counting,
    force_push: force_push::ForcePush,
    /// The commits all repositories of a folder workspace share, by the folder's ID.
    shared: HashMap<String, shared_commit::Shared>,
    /// Orca's multi-select: the changes picked, by path and section, and the last one picked.
    picked: Vec<(String, ChangeView)>,
    picked_anchor: Option<(String, ChangeView)>,
    /// Orca's Commits section: the commits read, the read in flight and what it was for,
    /// and the filter typed.
    commits: Vec<history::Row>,
    commits_job: Option<Job<Vec<history::Row>>>,
    commits_for: Option<(PathBuf, u64)>,
    commit_filter: String,
    /// Orca's branch search in the branch picker.
    branch_query: String,
    /// When Abort was pressed once: Orca's Abort asks for a second press.
    abort_armed: Option<std::time::Instant>,
    /// Orca's Filter files.
    filter: String,
    /// A discard waiting for the user to confirm it.
    discarding: Option<Discard>,
    /// The local branches, read when the branch menu opens.
    branches: Option<Job<Vec<Branch>>>,
    branch_list: Result<Vec<Branch>, String>,
    new_branch: String,
    pick: Pick,
    /// The operation Git stopped in the middle of, read after every status.
    sequence: Option<Job<&'static str>>,
    stopped: Option<(&'static str, SequenceOperation)>,
    /// Remarks on lines of the diff by worktree, kept until they are sent to an agent or
    /// cleared. Another worktree's lines and sessions are not theirs.
    pub notes: HashMap<PathBuf, Vec<Note>>,
    /// Patches left while a note on them had text, by worktree.
    noted: HashMap<PathBuf, DiffView>,
    /// Diffs show the old and the new side in two columns.
    pub split: bool,
    /// Orca's Default compare base: the branch's upstream instead of the default branch.
    pub upstream: bool,
    /// Orca's Source control group order: Staged changes before Changes.
    pub staged_first: bool,
}

/// What the changes tab asks the window for.
pub enum Ask {
    /// Text to paste at the prompt of a session.
    Paste(Uuid, Delivery),
    /// A page to open in the browser.
    Browse(String),
    /// Orca's Source Control AI action, by its recipe's key, with Orca's prompt for it.
    Agent(&'static str, String),
    /// Text for the workspace's chat composer.
    Chat(Delivery),
    ReviewAgent(Delivery),
    /// Orca's preview of a changed page or Markdown file beside the diff.
    Preview(PathBuf),
}

/// Capture the exact submitted note versions. A later edit or removal must
/// not inherit the Sent marker of a previous agent request.
pub(crate) struct Delivery(Vec<Note>);

impl Delivery {
    pub(crate) fn new(notes: &[Note]) -> Self {
        Self(to_send(notes))
    }

    pub fn message(&self) -> String {
        message(&self.0)
    }

    pub fn included(mut self, prompt: &str) -> Self {
        let lines = prompt.lines().collect::<std::collections::HashSet<_>>();
        self.0
            .retain(|note| lines.contains(format!("- {}", note.formatted()).as_str()));
        self
    }
}

impl Review {
    pub(crate) fn delivered(&mut self, workspace: &Path, batch: Delivery) {
        let Some(current) = self.notes.get_mut(workspace) else {
            return;
        };
        for snapshot in batch.0 {
            if let Some(note) = current.iter_mut().find(|note| **note == snapshot) {
                note.sent = true;
            }
        }
    }
}

/// The notes an agent is sent: those not yet sent, or all of them once every one was.
fn to_send(notes: &[Note]) -> Vec<Note> {
    let fresh: Vec<Note> = notes.iter().filter(|n| !n.sent).cloned().collect();
    if fresh.is_empty() {
        notes.to_vec()
    } else {
        fresh
    }
}

/// The notes as one message for an agent's prompt.
fn message(notes: &[Note]) -> String {
    let general = notes.iter().any(|note| {
        note.selected_text.is_some()
            || matches!(
                note.source,
                Some(file::Source::Commit(_) | file::Source::Committed(_))
            )
    });
    let mut text = String::from(if general {
        "Review notes:\n"
    } else {
        "Review notes on the current changes:\n"
    });
    for note in notes {
        text += &format!("- {}\n", note.formatted());
    }
    text
}

impl Default for Review {
    fn default() -> Self {
        Self {
            worktree: None,
            github: None,
            unfinished_pulls: HashMap::new(),
            offer: Default::default(),
            known_pulls: Default::default(),
            pull_link: None,
            pulls_changed: None,
            history: None,
            view: ChangeView::Unstaged,
            status: Load::default(),
            parsed: None,
            diff: Load::default(),
            patch: None,
            actions: Default::default(),
            parked: Default::default(),
            sections: HashMap::new(),
            attached: None,
            unfolded: None,
            discarding: None,
            branches: None,
            branch_list: Ok(vec![]),
            new_branch: String::new(),
            pick: Pick::Switch,
            sequence: None,
            stopped: None,
            notes: HashMap::new(),
            noted: HashMap::new(),
            split: false,
            upstream: false,
            staged_first: false,
            commit_agent: None,
            folded: Default::default(),
            abort_armed: None,
            branch_query: String::new(),
            commits: vec![],
            picked: vec![],
            counts: Default::default(),
            filter_off: false,
            comparisons: HashMap::new(),
            base_picker: None,
            committed_only: false,
            clearing_notes: false,
            branch_scope: Load::default(),
            file_generation: 0,
            counts_job: None,
            counts_for: None,
            submodules: Default::default(),
            commit_scope: Default::default(),
            totals: Default::default(),
            force_push: Default::default(),
            shared: HashMap::new(),
            picked_anchor: None,
            commits_job: None,
            commits_for: None,
            commit_filter: String::new(),
            filter: String::new(),
        }
    }
}

impl Review {
    /// Never show stale conflicts for a different workspace or an invalidated status.
    pub(crate) fn conflict_count(&self, path: &Path) -> usize {
        let Some((generation, status)) = self.parsed.as_ref() else {
            return 0;
        };
        if self.worktree.as_deref() != Some(path)
            || *generation != self.status.generation
            || !matches!(self.status.result, Some(Ok(_)))
        {
            return 0;
        }
        status
            .staged
            .iter()
            .chain(&status.unstaged)
            .filter(|entry| entry.conflict.is_some())
            .map(|entry| &entry.path)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    }

    /// Forgets what belongs to another worktree: left on screen, its rows, buttons and
    /// questions would act on this one.
    fn enter(&mut self, worktree: &Path) {
        if self.worktree.as_deref() == Some(worktree) {
            return;
        }
        self.leave_pulls();
        self.leave_note();
        if let Some(owner) = self.worktree.take() {
            self.actions.park();
            if !self.actions.is_empty() {
                self.parked.insert(owner, std::mem::take(&mut self.actions));
            }
        }
        // A section opened as a workspace brings along what it was asked to show.
        let mut next = self.sections.remove(worktree).map_or_else(
            || Self {
                worktree: Some(worktree.to_owned()),
                actions: self.parked.remove(worktree).unwrap_or_default(),
                ..Self::default()
            },
            |section| *section,
        );
        self.keep_sections(&[]);
        self.hand_over(&mut next);
        next.known_pulls = std::mem::take(&mut self.known_pulls);
        next.pull_link = self.pull_link.take();
        next.file_generation = next.file_generation.wrapping_add(1);
        *self = next;
    }

    /// Takes the patch off the page, keeping a note that is being written on it.
    fn leave_note(&mut self) {
        if let Some(note) = self.patch.take().and_then(|patch| patch.stack.leave())
            && let Some(owner) = &self.worktree
        {
            self.noted.insert(owner.clone(), *note);
        }
    }

    /// The notes being written on the changes, by worktree.
    pub(crate) fn unfinished(&self) -> impl Iterator<Item = (&Path, Note)> {
        let shown = self.worktree.as_ref().zip(self.patch.as_ref());
        let shown = shown.and_then(|(path, patch)| Some((path, patch.stack.unfinished()?)));
        let noted = self.noted.iter();
        (noted.filter_map(|(path, view)| Some((path, view.unfinished()?))))
            .chain(shown)
            .map(|(path, note)| (path.as_path(), note))
    }

    /// Drops what is kept of a worktree that is gone.
    pub(crate) fn forget(&mut self, worktree: &Path) {
        self.notes.remove(worktree);
        self.noted.remove(worktree);
        self.comparisons.remove(worktree);
        // Leaving it would keep the note on it once more.
        if self.worktree.as_deref() == Some(worktree) {
            self.patch = None;
        }
    }

    pub(crate) fn unsent_notes(&self, worktree: &Path) -> bool {
        let notes = self.notes.get(worktree);
        notes.is_some_and(|notes| notes.iter().any(|note| !note.sent))
    }

    /// Whether `worktree` has notes not sent yet, which the changes tab then shows with where
    /// to send them, in place of its pull requests or history.
    pub fn reveal_notes(&mut self, worktree: &Path) -> bool {
        let unsent = self.unsent_notes(worktree);
        if unsent {
            self.leave_pulls();
            self.history = None;
        }
        unsent
    }

    /// Refresh status, the open patch and committed rows after a worktree change.
    pub fn invalidate(&mut self) {
        self.outdate();
        for section in self.sections.values_mut() {
            section.outdate();
        }
    }

    /// The same for this worktree alone.
    fn outdate(&mut self) {
        self.status.stale = true;
        self.diff.stale = true;
        self.branch_scope.stale = true;
        self.file_generation = self.file_generation.wrapping_add(1);
    }

    /// Takes in what finished for this worktree, and the branch it was moved to.
    fn settle(&mut self, ctx: &egui::Context, worktree: &Path) -> Option<Activation> {
        let mut switched = None;
        // The message to commit with stays the one on screen while a force push is asked about.
        if !self.force_push.asks() {
            self.actions.poll_draft();
        }
        if let Some(done) = self.actions.poll() {
            if let Some(branch) = done.branch {
                self.new_branch.clear();
                switched = Some(Activation::Branch(branch));
            }
            self.outdate();
        }
        self.settle_shared();
        self.poll_pull(ctx, worktree);
        switched
    }

    /// The right sidebar panel: branch, pull requests and the changed files.
    /// Starts a change to the repository on a worker thread.
    fn start(&mut self, ctx: &egui::Context, target: PanelTarget<'_>, store: &Store, op: Op) {
        if self.actions.busy()
            || self.shares_commit(target.path())
            || self.worktree.as_deref() != Some(target.path())
        {
            return;
        }
        let context = recovery::Context::capture(
            &op,
            &self.actions.message,
            self.parsed.as_ref().map(|(_, status)| status),
        );
        let resolve = target.for_action();
        let store = store.clone();
        let online = context.online.clone();
        let message = self.actions.message.clone();
        let job = Job::start(ctx, move || {
            let path = resolve(&store)?;
            let result = match op {
                Op::Stage(paths) => stage_paths(&path, &paths, true).map(|()| String::new()),
                Op::Unstage(paths) => stage_paths(&path, &paths, false).map(|()| String::new()),
                Op::StageAll(only) => {
                    ruca_workspace::index::stage_worktree(&store, &path, only.as_deref())
                        .map(|()| String::new())
                }
                Op::Resolve(file, resolution) => {
                    ruca_workspace::index::conflict::resolve(&store, &path, &file, resolution)
                        .map(|()| String::new())
                }
                Op::Discard(paths) => {
                    ruca_workspace::index::local_files::discard(&store, &path, &paths)
                        .map(|()| String::new())
                }
                Op::Commit => commit_staged(&path, &message),
                Op::CommitThen(then) => {
                    let committed = commit_staged(&path, &message)?;
                    return Ok(remote(&path, &then, Some(committed), &online));
                }
                Op::Remote(operations) => return Ok(remote(&path, &operations, None, &online)),
                Op::ForcePush(plan, staged) => {
                    return force_push::run(&path, &plan, staged.as_deref(), &message, &online);
                }
                Op::RebaseFromBase(pinned) => {
                    let base = match base_commit(&path, pinned, &online) {
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                            return Ok(recovery::Outcome::Stopped(e.to_string()));
                        }
                        base => base?,
                    };
                    change_branch(&path, BranchAction::Rebase { base: &base.1 })
                        .map(|_| format!("Rebased onto {}.", base.0))
                }
                Op::Switch(target) => target.switch(&path),
                Op::Merge(name, head) => {
                    change_branch(&path, BranchAction::Merge { commit: &head })
                        .map(|_| format!("Merged {name}."))
                }
                Op::Rebase(name, head) => {
                    change_branch(&path, BranchAction::Rebase { base: &head })
                        .map(|_| format!("Rebased onto {name}."))
                }
                Op::Continue(kind) => {
                    change_branch(&path, BranchAction::Continue(kind)).map(|_| "Continued.".into())
                }
                Op::Abort(kind) => {
                    change_branch(&path, BranchAction::Abort(kind)).map(|_| "Aborted.".into())
                }
            };
            result.map(recovery::Outcome::Done)
        });
        self.actions.start(context, job);
    }

    /// Lets a conflict that is being settled in any repository end when the window closes.
    pub(crate) fn finish_resolving(&self) {
        self.shared.values().for_each(shared_commit::Shared::stop);
        self.actions.finish_resolving();
        self.parked
            .values()
            .for_each(recovery::Actions::finish_resolving);
        self.sections
            .values()
            .for_each(|section| section.finish_resolving());
    }

    /// Asks before changes are thrown away.
    fn discard_dialog(&mut self, ctx: &egui::Context, target: PanelTarget<'_>, store: &Store) {
        let Some(Discard {
            paths,
            kept,
            modified,
            asking,
            unfiltered,
        }) = &mut self.discarding
        else {
            return;
        };
        if unfiltered.is_none() {
            let asked = asking.get_or_insert_with(|| {
                let (path, files) = (target.path().to_owned(), std::mem::take(modified));
                Job::start(ctx, move || comparison::filters::unfiltered(&path, &files))
            });
            *unfiltered = asked.poll().map(|read| read.map_err(|e| e.to_string()));
        }
        let p = theme::palette(ctx);
        let mut confirmed = false;
        let modal = egui::Modal::new("discard-changes".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading("Discard changes?");
                if let PanelTarget::Section(_, item) = target {
                    ui.label(sections::title(item));
                }
                controls::path_list(ui, paths);
                ui.label(
                    egui::RichText::new(
                        "Edits to tracked files are reverted and untracked files are deleted. \
                         This cannot be undone.",
                    )
                    .size(13.0)
                    .color(p.muted_foreground),
                );
                if !kept.is_empty() {
                    let mut names: Vec<_> = kept.iter().take(8).map(String::as_str).collect();
                    let more = format!("{} more", kept.len() - names.len());
                    if kept.len() > names.len() {
                        names.push(&more);
                    }
                    ui.label(format!(
                        "Left as they are, because they are Git repositories of their own: {}.",
                        names.join(", ")
                    ));
                }
                match unfiltered {
                    Some(Ok(files)) if !files.is_empty() => {
                        ui.push_id("unfiltered", |ui| {
                            ui.label(FILTER_LOSS);
                            controls::path_list(ui, files);
                        });
                    }
                    Some(Err(why)) => {
                        ui.label(format!(
                            "Ruca could not find out whether a Git filter that the repository \
                             sets up is for one of these files. Discarding also takes out what \
                             such a filter removes, for example the outputs of a notebook. {why}"
                        ));
                    }
                    _ => {}
                }
                ui.add_space(8.0);
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 28.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        let known = unfiltered.is_some();
                        confirmed = controls::destructive_button(ui, known, "Discard").clicked();
                        if controls::ghost_button(ui, true, "Cancel").clicked() {
                            ui.close();
                        }
                        if !known {
                            ui.spinner();
                        }
                    },
                );
            });
        if confirmed && let Some(Discard { paths, .. }) = self.discarding.take() {
            self.start(ctx, target, store, Op::Discard(paths));
        } else if modal.should_close() {
            self.discarding = None;
        }
    }

    /// Refresh the details once for each successful status read. A job wakes the window
    /// when it finishes, so starting one on every frame of an error would keep it awake.
    fn poll_status_details(&mut self, ctx: &egui::Context, worktree: &Path) {
        let Some(Ok(data)) = &self.status.result else {
            self.parsed = None;
            self.sequence = None;
            self.stopped = None;
            self.abort_armed = None;
            self.counts_job = None;
            self.counts_for = None;
            self.counts.clear();
            self.filter_off = false;
            self.submodules = Default::default();
            return;
        };
        let generation = self.status.generation;
        if self.parsed.as_ref().map(|(at, _)| *at) != Some(generation) {
            self.parsed = Some((generation, parse_status(complete(&data.text))));
            // A status that changed may mean a merge or a rebase stopped, or went on.
            let path = worktree.to_owned();
            self.sequence = Some(Job::start(ctx, move || {
                ruca_workspace::index::activity::conflict_operation(&path)
            }));
        }
        if let Some((_, status)) = &self.parsed {
            self.submodules.poll(ctx, worktree, generation, status);
        }
        if let Some(result) = self.sequence.as_ref().and_then(Job::poll) {
            self.sequence = None;
            self.stopped = result.ok().and_then(sequence);
        }
        // Leave at most one line count read in flight. If it finishes after a newer
        // status arrived, request that generation now instead of waiting for a repaint.
        if let Some(result) = self.counts_job.as_ref().and_then(Job::poll) {
            self.counts_job = None;
            if self.counts_for == Some(generation) {
                (self.counts, self.filter_off) = result.unwrap_or_default();
            }
        }
        if self.counts_for != Some(generation) && self.counts_job.is_none() {
            self.counts_for = Some(generation);
            let path = worktree.to_owned();
            self.counts_job = Some(Job::start(ctx, move || line_counts(&path)));
        }
    }

    pub fn panel(
        &mut self,
        ui: &mut Ui,
        target: PanelTarget<'_>,
        store: &Store,
        show_tree: &mut bool,
        active_file: Option<&file::View>,
    ) -> Option<Activation> {
        let worktree = target.path();
        let stacked = matches!(target, PanelTarget::Section(..));
        self.enter(worktree);
        let p = theme::palette(ui.ctx());
        let mut ask_agent: Option<(&'static str, String)> = None;
        let mut commit_open = false;
        let mut review_conflicts = false;
        let mut clear_picked = false;
        let mut committed_all = false;
        let mut open_view = None;
        let switched = self.settle(ui.ctx(), worktree);
        let working =
            self.actions.busy() || self.submitting_pull(worktree) || self.shares_commit(worktree);
        // A force push asks first; whether it commits before.
        let mut force = None;
        let mut ask_pull = None;
        let mut request = None;
        let mut draft = false;
        let busy = self.status.busy();
        let (mut graph, mut compare) = (false, false);
        let mut selection = self.comparisons.get(worktree).cloned().unwrap_or_default();
        let mut choose_base = false;
        let mut show_notes = false;
        let mut uncommitted_matches = false;
        let note_count = self.notes.get(worktree).map_or(0, Vec::len);
        let refresh = controls::bar(ui, 28.0, 12.0, p.sidebar, |ui| {
            // A section's own header names its repository.
            if !stacked {
                controls::category(ui, "Source Control");
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Orca's More source control actions.
                let more =
                    controls::small_icon_button(ui, Icon::Ellipsis, "More source control actions");
                egui::Popup::menu(&more).show(|ui| {
                    if controls::menu_item(ui, Icon::named("GitGraph"), "Graph").clicked() {
                        graph = true;
                        ui.close();
                    }
                    if controls::menu_item(ui, Icon::named("Settings2"), "Change Base Ref…")
                        .clicked()
                    {
                        choose_base = true;
                        ui.close();
                    }
                    let item = controls::menu_row(ui, Icon::Refresh, "Refresh branch compare");
                    let comparing = self.parsed.is_some() && self.branch_scope.busy();
                    if ui.add_enabled(!comparing, item).clicked() {
                        compare = true;
                        ui.close();
                    }
                    if note_count > 0 {
                        ui.separator();
                        let notes = controls::menu_row(ui, Icon::Chat, "Notes")
                            .right_text(note_count.to_string());
                        if ui.add(notes).clicked() {
                            self.folded.remove("Notes");
                            show_notes = true;
                            ui.close();
                        }
                    }
                });
                // Orca's view mode toggle: a header button beside the menu, no longer in it.
                let (icon, view) = if *show_tree {
                    (Icon::List, "View as list")
                } else {
                    (Icon::ListTree, "View as tree")
                };
                if controls::small_icon_button(ui, icon, view).clicked() {
                    *show_tree = !*show_tree;
                }
                ui.add_enabled_ui(!busy, |ui| {
                    controls::small_icon_button(ui, Icon::Refresh, "Refresh changes").clicked()
                })
                .inner
            })
            .inner
        });

        if compare || refresh {
            self.outdate();
        }
        self.poll_status(ui.ctx(), worktree);

        // Committing and syncing sit above the list, where they stay in view.
        let staged = self
            .parsed
            .as_ref()
            .is_some_and(|(_, status)| !status.staged.is_empty());
        egui::Frame::new()
            .inner_margin(Margin {
                left: 8,
                right: 8,
                top: 8,
                bottom: 0,
            })
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 6.0);
                let field = ui.add(
                    egui::TextEdit::multiline(&mut self.actions.message)
                        .id_salt(("commit-message", worktree))
                        .hint_text("Message")
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
                // Orca's Command-Enter commits from the message.
                let command_enter = field.has_focus() && !self.actions.has_dialog()
                    && ui.memory(|memory| memory.top_modal_layer().is_none())
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
                // Orca's Generate commit message, by the Source Control agent.
                if let Some(agent) = &self.commit_agent {
                    ui.horizontal(|ui| {
                        if self.actions.drafting.is_some() {
                            ui.add(egui::Spinner::new().size(12.0));
                            let writing = format!("{} is writing…", agent.id);
                            ui.label(egui::RichText::new(writing).size(12.0).weak());
                        } else {
                            let generate = controls::small_icon_button_tip(
                                ui,
                                Icon::Skills,
                                "Generate commit message",
                                &format!("Generate commit message with {}", agent.id),
                            );
                            draft = staged && !working && generate.clicked();
                        }
                    });
                }
                // Orca's commit blockers, the reason given where Commit cannot go.
                let parsed = self.parsed.as_ref().map(|(_, s)| s);
                let conflicts = parsed.is_some_and(|s| {
                    s.staged
                        .iter()
                        .chain(&s.unstaged)
                        .any(|e| e.conflict.is_some())
                });
                let blocked = if conflicts {
                    Some("Resolve conflicts before committing")
                } else if !staged {
                    Some("Stage at least one file to commit")
                } else if self.actions.message.trim().is_empty() {
                    Some("Enter a commit message")
                } else {
                    None
                };
                let (upstream, ahead, behind) = parsed
                    .map(|s| tracking_of(&s.tracking))
                    .map(|(u, a, b)| (u.map(str::to_owned), a, b))
                    .unwrap_or((None, 0, 0));
                let detached = parsed.is_some_and(|s| s.branch.starts_with("HEAD (no branch)"));
                ui.add_enabled_ui(!working, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let commit = controls::primary_button(ui, blocked.is_none(), "Commit");
                        let commit = match blocked {
                            Some(why) => commit.on_disabled_hover_text(why),
                            None => commit,
                        };
                        if !working && (commit.clicked() || (command_enter && blocked.is_none())) {
                            request = Some(Op::Commit);
                        }
                        // Orca's split button: commit, then push or sync.
                        let more = controls::small_icon_button(
                            ui,
                            Icon::ChevronDown,
                            "More commit and remote actions",
                        );
                        egui::Popup::menu(&more).show(|ui| {
                            let push = upstream.is_some() && !detached;
                            for (label, then, needs) in [
                                (
                                    "Commit & Push",
                                    vec![Operation::Push {
                                        force_with_lease: false,
                                    }],
                                    push,
                                ),
                                (
                                    "Commit & Sync",
                                    vec![
                                        Operation::Pull { ff_only: true },
                                        Operation::Push {
                                            force_with_lease: false,
                                        },
                                    ],
                                    push,
                                ),
                            ] {
                                let item = ui.add_enabled(
                                    blocked.is_none() && needs,
                                    egui::Button::new(label),
                                );
                                let item = if !needs {
                                    item.on_disabled_hover_text(
                                        "Publish the branch first to push commits",
                                    )
                                } else {
                                    item
                                };
                                if item.clicked() {
                                    request = Some(Op::CommitThen(then));
                                    ui.close();
                                }
                            }
                            // Orca's Commit & Force Push, where the remote has commits that
                            // the branch dropped or rewrote.
                            let generation = self.status.generation;
                            if push
                                && behind > 0
                                && self.force_push.offered(ui.ctx(), worktree, generation)
                            {
                                let item = egui::Button::new("Commit & Force Push…")
                                    .wrap_mode(egui::TextWrapMode::Extend);
                                if ui.add_enabled(blocked.is_none(), item).clicked() {
                                    force = Some(true);
                                    ui.close();
                                }
                            }
                        });
                        // Orca's one remote action, picked by where the branch stands.
                        let (label, operation, why) = if detached {
                            (
                                "Fetch",
                                vec![Operation::Fetch],
                                "Check out a branch before pushing commits".to_owned(),
                            )
                        } else if upstream.is_none() {
                            (
                                "Publish Branch",
                                vec![Operation::Push {
                                    force_with_lease: false,
                                }],
                                "Publish the branch to its remote".to_owned(),
                            )
                        } else if ahead > 0 && behind > 0 {
                            (
                                "Sync",
                                vec![
                                    Operation::Pull { ff_only: true },
                                    Operation::Push {
                                        force_with_lease: false,
                                    },
                                ],
                                format!("{behind} to pull and {ahead} to push"),
                            )
                        } else if behind > 0 {
                            (
                                "Pull",
                                vec![Operation::Pull { ff_only: true }],
                                format!("{behind} commits to pull"),
                            )
                        } else if ahead > 0 {
                            (
                                "Push",
                                vec![Operation::Push {
                                    force_with_lease: false,
                                }],
                                format!("{ahead} commits to push"),
                            )
                        } else {
                            (
                                "Fetch",
                                vec![Operation::Fetch],
                                "Up to date with its upstream".to_owned(),
                            )
                        };
                        if controls::ghost_button(ui, true, label)
                            .on_hover_text(why)
                            .clicked()
                        {
                            request = Some(Op::Remote(operation));
                        }
                        let remote =
                            controls::small_icon_button(ui, Icon::Ellipsis, "More remote actions");
                        egui::Popup::menu(&remote).show(|ui| {
                            for (label, operation) in [
                                (
                                    "Push",
                                    vec![Operation::Push {
                                        force_with_lease: false,
                                    }],
                                ),
                                (
                                    "Force Push…",
                                    vec![Operation::Push {
                                        force_with_lease: true,
                                    }],
                                ),
                                ("Pull", vec![Operation::Pull { ff_only: true }]),
                                (
                                    "Sync",
                                    vec![
                                        Operation::Pull { ff_only: true },
                                        Operation::Push {
                                            force_with_lease: false,
                                        },
                                    ],
                                ),
                                ("Fetch", vec![Operation::Fetch]),
                            ] {
                                if ui.button(label).clicked() {
                                    request = Some(Op::Remote(operation));
                                    ui.close();
                                }
                            }
                            ui.separator();
                            if ui.button("Rebase from Base").clicked() {
                                request = Some(Op::RebaseFromBase(selection.reference.clone()));
                                ui.close();
                            }
                        });
                        if working {
                            ui.add(egui::Spinner::new().size(12.0));
                        }
                    });
                });
                self.actions.stop_offer(ui);
                ask_pull = self.pull_offer(ui, worktree, !working);
                if let Some((name, kind)) = self.stopped {
                    // Orca's operation row: what is under way, its conflicts, and the way on.
                    let doing = match name {
                        "Merge" => "Merging",
                        "Rebase" => "Rebasing",
                        "Cherry-pick" => "Cherry-picking",
                        "Revert" => "Reverting",
                        other => other,
                    };
                    let conflicted: Vec<(String, String)> = self
                        .parsed
                        .iter()
                        .flat_map(|(_, s)| s.staged.iter().chain(&s.unstaged))
                        .filter_map(|e| Some((e.path.clone(), e.conflict.clone()?)))
                        .collect();
                    ui.label(egui::RichText::new(doing).size(13.0).strong());
                    if !conflicted.is_empty() {
                        egui::Frame::new()
                            .stroke((1.0, p.status_warning))
                            .corner_radius(6)
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new("Conflicts").size(12.5).strong());
                                ui.label(
                                    egui::RichText::new(format!("{name}: {} unresolved", conflicted.len()))
                                        .size(12.0),
                                );
                                ui.label(
                                    egui::RichText::new(
                                        "Resolved files move back to normal changes after they leave the live conflict state.",
                                    )
                                    .size(11.5)
                                    .weak(),
                                );
                                ui.horizontal(|ui| {
                                    if controls::ghost_button(ui, !working, "Resolve with AI").clicked() {
                                        let prompt = crate::recipes::resolve_conflicts(
                                            &worktree.display().to_string(),
                                            &name.to_lowercase(),
                                            &conflicted,
                                        );
                                        ask_agent = Some(("resolveConflicts", prompt));
                                    }
                                    if controls::ghost_button(ui, true, "Review conflicts").clicked() {
                                        review_conflicts = true;
                                    }
                                });
                            });
                    }
                    ui.add_enabled_ui(!working, |ui| {
                        ui.horizontal(|ui| {
                            if conflicted.is_empty() && controls::ghost_button(ui, true, "Continue").clicked() {
                                request = Some(Op::Continue(kind));
                            }
                            // Orca's Abort asks for a second press.
                            let armed = self
                                .abort_armed
                                .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(4));
                            let label = if armed {
                                "Select again to abort".to_owned()
                            } else {
                                format!("Abort {}", name.to_lowercase())
                            };
                            if controls::ghost_button(ui, true, &label).clicked() {
                                if armed {
                                    self.abort_armed = None;
                                    request = Some(Op::Abort(kind));
                                } else {
                                    self.abort_armed = Some(std::time::Instant::now());
                                }
                            }
                            if armed {
                                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
                            }
                        });
                    });
                }
                self.actions.notice(ui, worktree);
            });

        let fill = RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        // Orca's Graph opens the Git Graph tab.
        let mut activation = graph.then_some(Activation::Graph);
        let mut open_pulls = false;
        let mut retry = false;
        // The sections of a folder scroll together.
        egui::ScrollArea::new([false, !stacked])
            .id_salt("source-control")
            .auto_shrink([false, stacked])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        let status = match (&self.status.result, &self.parsed) {
                            (Some(Ok(data)), Some((_, status))) => {
                                if data.truncated && !self.commit_scope.shown() {
                                    // Orca's banner for a status too long to read whole.
                                    let shown = status.staged.len() + status.unstaged.len();
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Too many changes detected. Only the first {shown} changes are shown."
                                        ))
                                        .size(12.0)
                                        .weak(),
                                    );
                                    if ui.add_enabled(!working, egui::Button::new("Stage All")).clicked() {
                                        request = Some(Op::StageAll(None));
                                    }
                                }
                                if self.filter_off && status.unstaged.iter().any(|e| e.code == 'M') {
                                    ui.label(egui::RichText::new(FILTER_OFF).size(12.0).weak());
                                }
                                status
                            }
                            (Some(Err(error)), _) => {
                                ui.colored_label(p.destructive, "Could not refresh Source Control. Try again.");
                                ui.label(egui::RichText::new(error.to_string()).size(12.0).weak());
                                if ui.button("Retry").clicked() {
                                    retry = true;
                                }
                                return;
                            }
                            _ => {
                                ui.add_space(8.0);
                                ui.vertical_centered(|ui| ui.spinner());
                                return;
                            }
                        };

                        let label = format!("Branch {}", status.branch);
                        let (rect, branch_row) = controls::row(ui, 26.0, false, true, fill, &label);
                        if branch_row.clicked() {
                            let path = worktree.to_owned();
                            self.branches = Some(Job::start(ui.ctx(), move || {
                                branches(&path)
                            }));
                        }
                        // The menu holds a text field, so a click inside must not close it.
                        egui::Popup::menu(&branch_row)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            .show(|ui| {
                                ui.set_min_width(240.0);
                                if let Some(job) = &self.branches
                                    && let Some(result) = job.poll()
                                {
                                    self.branch_list = result.map_err(|e| e.to_string());
                                    self.branches = None;
                                }
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.new_branch)
                                            .hint_text("New branch")
                                            .desired_width(150.0),
                                    );
                                    let name = self.new_branch.trim();
                                    let ready = !working && !name.is_empty();
                                    if controls::ghost_button(ui, ready, "Create").clicked() {
                                        request = Some(Op::Switch(SwitchTo::New(name.to_owned())));
                                        ui.close();
                                    }
                                });
                                // What choosing a branch below does.
                                let picks = [
                                    (Pick::Switch, "Switch"),
                                    (Pick::Merge, "Merge"),
                                    (Pick::Rebase, "Rebase onto"),
                                ];
                                if let Some(pick) = controls::segmented(ui, self.pick, &picks) {
                                    self.pick = pick;
                                }
                                ui.separator();
                                // Orca's branch search.
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.branch_query)
                                        .hint_text("Search branches…")
                                        .desired_width(230.0),
                                );
                                let wanted = self.branch_query.trim().to_lowercase();
                                let branches = match &self.branch_list {
                                    Ok(branches) => branches,
                                    Err(error) => {
                                        ui.colored_label(p.destructive, error);
                                        return;
                                    }
                                };
                                // A menu sizes itself from the frame before, so the list says
                                // how tall it may get before it scrolls.
                                egui::ScrollArea::vertical()
                                    .max_height(280.0)
                                    .min_scrolled_height(280.0)
                                    .show(ui, |ui| {
                                        let shown = branches
                                            .iter()
                                            .filter(|b| wanted.is_empty() || b.name.to_lowercase().contains(&wanted));
                                        let mut remote_heading = false;
                                        for branch in shown {
                                            if branch.remote && !remote_heading {
                                                remote_heading = true;
                                                ui.label(egui::RichText::new("Remote").size(11.0).weak());
                                            }
                                            // Only a switch needs the branch to be free:
                                            // Git refuses a second checkout of it.
                                            let taken =
                                                branch.elsewhere && self.pick == Pick::Switch;
                                            let free = !working && !branch.current && !taken;
                                            let button = egui::Button::new(&branch.name)
                                                .selected(branch.current);
                                            let chosen = ui.add_enabled(free, button);
                                            if taken {
                                                chosen.on_disabled_hover_text(
                                                    "Checked out in another worktree",
                                                );
                                            } else if chosen.clicked() {
                                                let (name, head) =
                                                    (branch.name.clone(), branch.head.clone());
                                                request = Some(match self.pick {
                                                    Pick::Switch => Op::Switch(branch.target(branches)),
                                                    Pick::Merge => Op::Merge(name, head),
                                                    Pick::Rebase => Op::Rebase(name, head),
                                                });
                                                self.pick = Pick::Switch;
                                                ui.close();
                                            }
                                        }
                                    });
                            });
                        let mut x = rect.left() + 8.0;
                        icons::paint(
                            ui.painter(),
                            Rect::from_center_size(
                                pos2(x + 7.0, rect.center().y),
                                vec2(14.0, 14.0),
                            ),
                            Icon::GitBranch,
                            p.muted_foreground,
                        );
                        x += 22.0;
                        // Orca's branch line: the name, then Detached, Not published, or how far
                        // it is from its upstream.
                        let (upstream, ahead, behind) = tracking_of(&status.tracking);
                        let detached = status.branch.starts_with("HEAD (no branch)");
                        let name = if detached { "HEAD" } else { status.branch.as_str() };
                        x += controls::text(
                            ui,
                            pos2(x, rect.center().y),
                            rect.right() - x,
                            name,
                            theme::sans(13.0),
                            p.foreground,
                        ) + 8.0;
                        let badge = if detached {
                            "Detached".to_owned()
                        } else if upstream.is_none() {
                            "Not published".to_owned()
                        } else {
                            [(ahead, "↑"), (behind, "↓")]
                                .iter()
                                .filter(|(n, _)| *n > 0)
                                .map(|(n, arrow)| format!("{arrow}{n}"))
                                .collect::<Vec<_>>()
                                .join(" ")
                        };
                        controls::text(
                            ui,
                            pos2(x, rect.center().y),
                            rect.right() - x,
                            &badge,
                            theme::sans(12.0),
                            p.muted_foreground,
                        );
                        if let Some(upstream) = upstream {
                            ui.interact(rect, ui.id().with("tracking"), egui::Sense::hover())
                                .on_hover_text(format!("Tracks {upstream}"));
                        }

                        let (rect, response) =
                            controls::row(ui, 26.0, false, true, fill, "Pull requests");
                        icons::paint(
                            ui.painter(),
                            Rect::from_center_size(
                                pos2(rect.left() + 15.0, rect.center().y),
                                vec2(14.0, 14.0),
                            ),
                            Icon::GitPullRequest,
                            p.muted_foreground,
                        );
                        controls::text(
                            ui,
                            pos2(rect.left() + 30.0, rect.center().y),
                            rect.width() - 38.0,
                            "Pull requests",
                            theme::sans(13.0),
                            p.foreground,
                        );
                        open_pulls = response.clicked();

                        // Orca's scope: the uncommitted changes, or all changes since the branch
                        // left its base.
                        ui.add_space(6.0);
                        let scopes = [(Some(false), "Uncommitted"), (Some(true), "All changes")];
                        let base = selection.target(self.upstream, Scope::CommittedFiles).base;
                        let truncated = matches!(&self.status.result, Some(Ok(data)) if data.truncated);
                        let generation = self.status.generation;
                        let current = (!self.commit_scope.shown()).then_some(selection.all_changes);
                        let chosen = controls::segmented(ui, current, &scopes).flatten();
                        ui.horizontal(|ui| {
                            if self.commit_scope.button(ui, worktree, generation, &status.branch, &base) {
                                activation = Some(Activation::Graph);
                            }
                            let totals = if self.commit_scope.shown() {
                                self.commit_scope.totals()
                            } else if truncated {
                                // Files that are not listed would be missing from the count.
                                None
                            } else {
                                let against = if selection.all_changes {
                                    Against::Base(base)
                                } else {
                                    Against::Head
                                };
                                self.totals.poll(ui.ctx(), worktree, (generation, status), against)
                            };
                            if let Some(totals) = totals {
                                totals::chip(ui, totals);
                            }
                        });
                        if let Some(all) = chosen {
                            self.commit_scope.leave();
                            selection.all_changes = all;
                            self.comparisons
                                .entry(worktree.to_owned())
                                .or_default()
                                .all_changes = all;
                            if !all {
                                self.branch_scope = Load::default();
                            }
                            self.picked.clear();
                            self.picked_anchor = None;
                        }
                        let one_commit = self.commit_scope.shown();
                        self.commit_scope.heading(ui);
                        if !one_commit && selection.compare_button(ui, self.upstream, &self.branch_scope) {
                            choose_base = true;
                        }
                        let clean = status.staged.is_empty() && status.unstaged.is_empty();
                        if clean && !selection.all_changes && !one_commit {
                            controls::empty_state(ui, "No uncommitted changes.");
                            return;
                        }
                        // Orca's Filter files…
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            let clear = !self.filter.is_empty();
                            ui.add(
                                egui::TextEdit::singleline(&mut self.filter)
                                    .hint_text("Filter files…")
                                    .desired_width(ui.available_width() - if clear { 28.0 } else { 0.0 }),
                            );
                            if clear && controls::small_icon_button(ui, Icon::Close, "Clear and close filter").clicked() {
                                self.filter.clear();
                            }
                        });
                        // One commit has files of its own, and nothing to stage or discard.
                        if clean || one_commit {
                            return;
                        }
                        // Orca's Conflicts lead; the files in them leave the other sections.
                        let conflicted: Vec<Entry> = status
                            .staged
                            .iter()
                            .chain(&status.unstaged)
                            .filter(|e| e.conflict.is_some())
                            .cloned()
                            .collect();
                        let rest = |list: &[Entry]| -> Vec<Entry> {
                            list.iter().filter(|e| e.conflict.is_none()).cloned().collect()
                        };
                        let (staged_rest, unstaged_rest) = (rest(&status.staged), rest(&status.unstaged));
                        let wanted = self.filter.trim().to_lowercase();
                        let keep = |list: Vec<Entry>| -> Vec<Entry> {
                            list.into_iter()
                                .filter(|e| wanted.is_empty() || e.path.to_lowercase().contains(&wanted))
                                .collect()
                        };
                        let (conflicted, staged_rest, unstaged_rest) =
                            (keep(conflicted), keep(staged_rest), keep(unstaged_rest));
                        uncommitted_matches = !conflicted.is_empty()
                            || !staged_rest.is_empty()
                            || !unstaged_rest.is_empty();
                        if !wanted.is_empty() && !uncommitted_matches {
                            // All changes waits for committed rows before declaring no match.
                            if !selection.all_changes {
                                self.no_matches(ui);
                            }
                            return;
                        }
                        let mut groups = vec![
                            ("Staged changes", ChangeView::Staged, &staged_rest),
                            ("Changes", ChangeView::Unstaged, &unstaged_rest),
                        ];
                        // Orca's order puts Changes first unless the settings say otherwise.
                        if !self.staged_first {
                            groups.reverse();
                        }
                        groups.insert(0, ("Conflicts", ChangeView::Unstaged, &conflicted));
                        // Orca's bulk bar for the changes picked.
                        if !self.picked.is_empty() {
                            let paths_of = |wanted: ChangeView| -> Vec<PathBuf> {
                                self.picked
                                    .iter()
                                    .filter(|(_, v)| *v == wanted)
                                    .flat_map(|(path, _)| {
                                        let section = if wanted == ChangeView::Staged {
                                            &status.staged
                                        } else {
                                            &status.unstaged
                                        };
                                        section.iter().find(|e| e.path == *path)
                                            .map(Entry::paths)
                                            .unwrap_or_default()
                                    })
                                    .collect()
                            };
                            let (to_stage, to_unstage) = (paths_of(ChangeView::Unstaged), paths_of(ChangeView::Staged));
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(format!("{} selected", self.picked.len())).size(12.0));
                                if !to_stage.is_empty()
                                    && ui.add_enabled(!working, egui::Button::new(format!("Stage ({})", to_stage.len()))).clicked()
                                {
                                    request = Some(Op::Stage(to_stage.clone()));
                                    clear_picked = true;
                                }
                                if !to_unstage.is_empty()
                                    && ui.add_enabled(!working, egui::Button::new(format!("Unstage ({})", to_unstage.len()))).clicked()
                                {
                                    request = Some(Op::Unstage(to_unstage.clone()));
                                    clear_picked = true;
                                }
                                if controls::small_icon_button(ui, Icon::Close, "Clear selection").clicked() {
                                    clear_picked = true;
                                }
                            });
                        }
                        for (title, view, entries) in groups {
                            if entries.is_empty() {
                                continue;
                            }
                            ui.add_space(8.0);
                            let label = format!("{title}, {} files", entries.len());
                            let (rect, response) =
                                controls::row(ui, 26.0, false, true, fill, &label);
                            // Orca's sections fold from their header.
                            let folded = self.folded.contains(title);
                            if response.clicked() {
                                if folded {
                                    self.folded.remove(title);
                                } else {
                                    self.folded.insert(title);
                                }
                            }
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(pos2(rect.left() + 8.0, rect.center().y), vec2(10.0, 10.0)),
                                if folded { Icon::ChevronRight } else { Icon::ChevronDown },
                                p.muted_foreground,
                            );
                            let mut header = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect.shrink2(vec2(8.0, 0.0)).with_min_x(rect.left() + 16.0))
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            controls::category(&mut header, title);
                            header.label(
                                egui::RichText::new(entries.len().to_string())
                                    .size(11.0)
                                    .weak(),
                            );
                            let staged_section = view == ChangeView::Staged;
                            let mut actions = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(Rect::from_min_max(
                                        pos2(rect.right() - 76.0, rect.top()),
                                        pos2(rect.right() - 4.0, rect.bottom()),
                                    ))
                                    .layout(Layout::right_to_left(Align::Center)),
                            );
                            // Orca's View all: the section's diff.
                            if controls::small_icon_button(&mut actions, Icon::Diff, "View all").clicked() {
                                open_view = Some(view);
                            }
                            if working {
                                actions.disable();
                            }
                            if title == "Conflicts" {
                                // Settled row by row.
                            } else if staged_section {
                                if controls::small_icon_button(
                                    &mut actions,
                                    Icon::Minus,
                                    "Unstage all",
                                )
                                .clicked()
                                {
                                    // Path by path: a reset of the whole index would also
                                    // end a merge that is under way.
                                    let paths = entries.iter().flat_map(Entry::paths);
                                    request = Some(Op::Unstage(paths.collect()));
                                }
                            } else {
                                if controls::small_icon_button(&mut actions, Icon::Plus, "Stage all")
                                    .clicked()
                                {
                                    // A filter hides files, and what is hidden stays as it is.
                                    request = Some(Op::StageAll((!wanted.is_empty()).then(|| {
                                        entries.iter().flat_map(Entry::paths).collect()
                                    })));
                                }
                                // Orca's Discard all, asked first.
                                if entries.iter().any(|e| self.submodules.discardable(e))
                                    && controls::small_icon_button(&mut actions, Icon::Undo, "Discard all")
                                        .clicked()
                                {
                                    let mut discard = self.submodules.discard(entries.iter());
                                    let named = |name: &&String| name.to_lowercase().contains(&wanted);
                                    discard.kept.extend(status.nested.iter().filter(named).cloned());
                                    self.discarding = Some(discard);
                                }
                            }
                            if folded {
                                continue;
                            }
                            let mut last_folder: Option<&str> = None;
                            for entry in entries {
                                // Orca's tree: a row for each folder ahead of its files.
                                let folder = entry.path.rsplit_once('/').map_or("", |(d, _)| d);
                                if *show_tree && !folder.is_empty() && last_folder != Some(folder) {
                                    last_folder = Some(folder);
                                    let rect = if out_of_view(ui, entries.len(), 22.0) {
                                        Rect::NOTHING
                                    } else {
                                        Self::folder_row(ui, folder, fill, &p)
                                    };
                                    if crate::focus::within(ui, rect) && !working {
                                        let within = format!("{folder}/");
                                        let rows = || entries.iter().filter(|e| e.path.starts_with(&within));
                                        let inside: Vec<PathBuf> = rows().flat_map(Entry::paths).collect();
                                        let mut actions = ui.new_child(
                                            egui::UiBuilder::new()
                                                .max_rect(Rect::from_min_max(
                                                    pos2(rect.right() - 70.0, rect.top()),
                                                    pos2(rect.right() - 4.0, rect.bottom()),
                                                ))
                                                .layout(Layout::right_to_left(Align::Center)),
                                        );
                                        if view == ChangeView::Staged {
                                            if controls::small_icon_button(&mut actions, Icon::Minus, "Unstage folder").clicked() {
                                                request = Some(Op::Unstage(inside));
                                            }
                                        } else if title != "Conflicts" {
                                            if controls::small_icon_button(&mut actions, Icon::Plus, "Stage folder").clicked() {
                                                request = Some(Op::StageAll(Some(inside)));
                                            }
                                            if rows().any(|e| self.submodules.discardable(e))
                                                && controls::small_icon_button(&mut actions, Icon::Undo, "Discard folder").clicked()
                                            {
                                                let mut discard = self.submodules.discard(rows());
                                                let within = |name: &&String| name.starts_with(&within);
                                                discard.kept.extend(status.nested.iter().filter(within).cloned());
                                                self.discarding = Some(discard);
                                            }
                                        }
                                    }
                                }
                                let module = self.submodules.key(entry, view);
                                if module.is_none() && out_of_view(ui, entries.len(), 24.0) {
                                    continue;
                                }
                                // A tracked change has a diff to show even when its file is gone.
                                let picked = self.picked.iter().any(|(p, v)| *p == entry.path && *v == view);
                                let active = active_file.filter(|tab| {
                                    entry.path == tab.target.path && entry.source(view) == tab.target.source
                                        && entry.old_path == tab.target.old_path
                                });
                                let label = entry.label();
                                // A refresh can replace a row between pointer-down and
                                // release. The same coordinates must not target another path.
                                let identity = (worktree, title, &entry.path, &entry.old_path, entry.code);
                                let (rect, response) = ui.push_id(identity, |ui| {
                                    controls::row(ui, 24.0, picked || active.is_some(), true, fill, &label)
                                }).inner;
                                let response = if entry.openable && comparison::file::valid_path(&entry.path) {
                                    crate::workbench::file_drop::row(response, worktree, Path::new(&entry.path), None)
                                } else { response };
                                let middle = rect.center().y;
                                ui.painter().text(
                                    pos2(rect.right() - 14.0, middle),
                                    egui::Align2::CENTER_CENTER,
                                    entry.code,
                                    theme::mono(12.0),
                                    code_color(&p, entry.code),
                                );
                                let (directory, name) = match entry.path.rsplit_once('/') {
                                    Some((directory, name)) if !name.is_empty() => {
                                        (directory, name)
                                    }
                                    _ => ("", entry.path.as_str()),
                                };
                                let nested = *show_tree && !directory.is_empty();
                                let left = rect.left() + 8.0 + if nested { 18.0 } else { 0.0 };
                                let left = if let Some(key) = &module {
                                    self.submodules.disclosure(ui, key, rect, left);
                                    left + 18.0
                                } else {
                                    left
                                };
                                // The row's own actions appear while the pointer or the keyboard is on it.
                                let hot = crate::focus::within(ui, rect);
                                let refused = Some(entry)
                                    .filter(|e| hot && !staged_section && e.conflict.is_none())
                                    .and_then(|e| self.submodules.undiscardable(e));
                                let limit = rect.right() - if hot { 94.0 } else { 28.0 };
                                if hot && let Some(target) = entry.target() {
                                    let mut actions = ui.new_child(
                                        egui::UiBuilder::new()
                                            .id_salt(identity)
                                            .max_rect(Rect::from_min_max(
                                                pos2(rect.right() - 92.0, rect.top()),
                                                pos2(rect.right() - 26.0, rect.bottom()),
                                            ))
                                            .layout(Layout::right_to_left(Align::Center)),
                                    );
                                    actions.spacing_mut().item_spacing.x = 2.0;
                                    let name = &label;
                                    // Opening a file changes nothing, so it stays available.
                                    if entry.openable
                                        && controls::small_icon_button(
                                            &mut actions,
                                            Icon::File,
                                            &format!("Open {name}"),
                                        )
                                        .clicked()
                                    {
                                        activation = Some(Activation::File(target.clone()));
                                    }
                                    if working {
                                        actions.disable();
                                    }
                                    if staged_section {
                                        let label = format!("Unstage {name}");
                                        if controls::small_icon_button(
                                            &mut actions,
                                            Icon::Minus,
                                            &label,
                                        )
                                        .clicked()
                                        {
                                            request = Some(Op::Unstage(entry.paths()));
                                        }
                                    } else if let Some(letters) = &entry.conflict {
                                        // A conflict is settled by what is kept: the file as
                                        // it stands now, or its removal.
                                        let present =
                                            worktree.join(&target).symlink_metadata().is_ok();
                                        let choices = [
                                            (
                                                Resolution::MarkResolved,
                                                Icon::Plus,
                                                "Mark",
                                                "resolved",
                                            ),
                                            (Resolution::KeepFile, Icon::Plus, "Keep", "as it is"),
                                            (
                                                Resolution::KeepDeletion,
                                                Icon::Minus,
                                                "Keep",
                                                "deleted",
                                            ),
                                        ];
                                        for (resolution, icon, verb, how) in choices {
                                            let label = format!("{verb} {name} {how}");
                                            if resolution.allowed_for(letters, present)
                                                && controls::small_icon_button(
                                                    &mut actions,
                                                    icon,
                                                    &label,
                                                )
                                                .clicked()
                                            {
                                                request =
                                                    Some(Op::Resolve(target.clone(), resolution));
                                            }
                                        }
                                    } else {
                                        let label = format!("Stage {name}");
                                        if controls::small_icon_button(
                                            &mut actions,
                                            Icon::Plus,
                                            &label,
                                        )
                                        .clicked()
                                        {
                                            request = Some(Op::Stage(vec![target.clone()]));
                                        }
                                        let label = format!("Discard {name}");
                                        let discard = actions.add_enabled_ui(refused.is_none(), |ui| {
                                            controls::small_icon_button(ui, Icon::Undo, &label)
                                        }).inner;
                                        if let Some(why) = refused {
                                            ui.ctx().accesskit_node_builder(discard.id, |n| n.set_description(why));
                                        }
                                        if discard.clicked() {
                                            self.discarding = Some(Discard {
                                                paths: vec![target],
                                                ..self.submodules.discard(std::iter::once(entry))
                                            });
                                        }
                                    }
                                }
                                // Orca's file icon, then the name.
                                icons::paint(
                                    ui.painter(),
                                    Rect::from_center_size(pos2(left + 6.0, middle), vec2(13.0, 13.0)),
                                    crate::file_icons::for_path(name),
                                    p.muted_foreground,
                                );
                                let left = left + 18.0;
                                // Orca's line counts, before the status letter.
                                let counts = self.counts.get(&(entry.path.clone(), view == ChangeView::Staged));
                                let limit = match counts {
                                    Some((added, deleted)) if !hot => {
                                        let said = format!("+{added} −{deleted}");
                                        ui.painter().text(
                                            pos2(rect.right() - 26.0, middle),
                                            egui::Align2::RIGHT_CENTER,
                                            said,
                                            theme::mono(10.5),
                                            p.muted_foreground,
                                        );
                                        limit - 64.0
                                    }
                                    _ => limit,
                                };
                                let count = self.notes.get(worktree).into_iter().flatten()
                                    .filter(|note| note.path == entry.path && note.source.as_ref()
                                        .is_none_or(|source| *source == entry.source(view)))
                                    .count();
                                let limit = file::review_marks(
                                    ui, &entry.path, count, active.is_some_and(file::View::viewed), limit, middle,
                                );
                                let used = controls::text(
                                    ui,
                                    pos2(left, middle),
                                    limit - left,
                                    name,
                                    theme::sans(13.0),
                                    code_color(&p, entry.code),
                                );
                                // Orca's row menu.
                                response.context_menu(|ui| {
                                    if entry.conflict.is_some() {
                                        if ui.button("Review conflicts").clicked() {
                                            activation = Some(Activation::Conflicts);
                                            ui.close();
                                        }
                                    } else if let Some(mode) = file::view_menu(ui) {
                                        activation = Some(entry.open(view, mode));
                                    }
                                    // Orca's opens of a changed page or Markdown file, while the
                                    // working tree has it.
                                    if let Some(target) = entry.target().filter(|_| entry.openable) {
                                        let open = match preview_of(&target) {
                                            Some(Preview::Page) => Some(("Open in Ruca Browser", Activation::Browser(worktree.join(&target)))),
                                            Some(Preview::Markdown) => Some(("Open Markdown Preview", Activation::Preview(target))),
                                            None => None,
                                        };
                                        if let Some((label, open)) = open
                                            && ui.button(label).clicked()
                                        {
                                            activation = Some(open);
                                            ui.close();
                                        }
                                    }
                                    file::path_menu(ui, worktree, &entry.path);
                                });
                                // The tree names the folder on its own row.
                                if !nested {
                                    controls::text(
                                        ui,
                                        pos2(left + used + 8.0, middle),
                                        limit - left - used - 8.0,
                                        directory,
                                        theme::sans(12.0),
                                        p.muted_foreground,
                                    );
                                }
                                // Orca's conflict badge, by the kind Git gives.
                                let hover = match &entry.conflict {
                                    Some(code) => format!(
                                        "{}\nUnresolved conflict ({})",
                                        entry.path,
                                        crate::recipes::conflict_kind(code)
                                    ),
                                    // Also what shows over a button that is off.
                                    None => refused.map_or_else(
                                        || label.to_string(),
                                        |why| format!("{label}\n{why}"),
                                    ),
                                };
                                let held = ui.input(|i| i.modifiers);
                                let response = response.on_hover_text(hover);
                                let clicked = response.clicked();
                                // Orca's multi-select: Command adds or takes away, Shift takes a run.
                                if clicked && !held.alt && (held.command || held.shift) {
                                    let key = (entry.path.clone(), view);
                                    if held.shift
                                        && let Some(from) = self.picked_anchor.as_ref().filter(|(_, v)| *v == view)
                                        && let Some(a) = entries.iter().position(|e| e.path == from.0)
                                        && let Some(b) = entries.iter().position(|e| e.path == entry.path)
                                    {
                                        let (a, b) = (a.min(b), a.max(b));
                                        for e in &entries[a..=b] {
                                            if !self.picked.iter().any(|(p, v)| *p == e.path && *v == view) {
                                                self.picked.push((e.path.clone(), view));
                                            }
                                        }
                                    } else if let Some(at) = self.picked.iter().position(|k| *k == key) {
                                        self.picked.remove(at);
                                    } else {
                                        self.picked.push(key.clone());
                                    }
                                    self.picked_anchor = Some(key);
                                } else if clicked {
                                    self.picked.clear();
                                    self.picked_anchor = Some((entry.path.clone(), view));
                                    activation = Some(entry.open(view, file::Mode::from_click(&response, false)));
                                }
                                if let Some(key) = &module
                                    && let Some(child) = self.submodules.children(ui, key, worktree, active_file, fill)
                                {
                                    activation = Some(child);
                                }
                            }
                        }
                    });
                if self.commit_scope.shown() {
                    match self.commit_files(ui, worktree, *show_tree, active_file) {
                        Some(commit_scope::Ask::Commit(id)) => {
                            self.history = Some(History::open_at(worktree, &id, ui.ctx()));
                            commit_open = true;
                        }
                        Some(commit_scope::Ask::Row(row)) => activation = Some(row),
                        None => {}
                    }
                } else if selection.all_changes
                    && self.parsed.is_some()
                    && let Some(row) = self.committed_section(
                        ui,
                        worktree,
                        &selection,
                        *show_tree,
                        uncommitted_matches,
                        active_file,
                    )
                {
                    committed_all = matches!(row, Activation::Changes);
                    activation = Some(row);
                }
                if let Some(notes) = self.notes.get(worktree).filter(|notes| !notes.is_empty()) {
                    let section = egui::Frame::new()
                        .inner_margin(Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            Self::panel_notes(ui, notes, &mut self.folded, &mut self.clearing_notes);
                        });
                    if show_notes {
                        section.response.scroll_to_me(Some(Align::TOP));
                    }
                }
                // Orca's Commits: the branch's recent commits, under the changes.
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| match self.commits_section(ui, worktree) {
                        Some(CommitAsk::Open(id)) => {
                            self.history = Some(History::open_at(worktree, &id, ui.ctx()));
                            commit_open = true;
                        }
                        Some(CommitAsk::Explain(prompt)) => {
                            ask_agent = Some(("explainChanges", prompt));
                        }
                        None => {}
                    });
            });
        if choose_base {
            self.change_base(ui.ctx(), worktree);
        }
        if commit_open {
            activation = Some(Activation::Changes);
        }
        if clear_picked {
            self.picked.clear();
        }
        // Orca's Review conflicts opens the Conflict Review tab.
        if review_conflicts {
            activation = Some(Activation::Conflicts);
        }
        if committed_all {
            self.committed_only = true;
            self.leave_pulls();
            self.history = None;
            self.view = ChangeView::Branch;
        }
        if retry {
            self.outdate();
        }
        if let Some(Op::Remote(operations)) = &request
            && let [
                Operation::Push {
                    force_with_lease: true,
                },
            ] = operations[..]
        {
            request = None;
            force = Some(false);
        }
        if let Some(op) = request {
            self.start(ui.ctx(), target, store, op);
        }
        if let Some(commits) = force {
            self.ask_force_push(ui.ctx(), target, store, commits);
        }
        if draft
            && !self.actions.busy()
            && let Some(agent) = self.commit_agent.clone()
        {
            let resolve = target.for_action();
            let store = store.clone();
            self.actions.drafting = Some((
                self.actions.message.clone(),
                Job::start(ui.ctx(), move || write_message(&resolve(&store)?, &agent)),
            ));
        }
        self.discard_dialog(ui.ctx(), target, store);
        self.force_push_dialog(ui.ctx(), target, store);
        // Orca's Clear Notes, asked first.
        if self.clearing_notes {
            let count = self.notes.get(worktree).map_or(0, Vec::len);
            match ask_to_clear(ui.ctx(), count, None) {
                Some(controls::Answer::Confirm { .. }) => {
                    self.clearing_notes = false;
                    self.notes.remove(worktree);
                }
                Some(controls::Answer::Cancel) => self.clearing_notes = false,
                None => {}
            }
        }
        if open_pulls {
            self.enter_pulls(worktree, || Pulls::open(worktree, ui.ctx()));
            activation = Some(Activation::Changes);
        }
        match ask_pull {
            Some(create_pull::Ask::Compose) => {
                self.enter_pulls(worktree, || Pulls::compose(worktree, ui.ctx()));
                activation = Some(Activation::Changes);
            }
            Some(create_pull::Ask::Open(number)) => {
                self.leave_pulls();
                self.history = None;
                self.github = Some(Pulls::opened(worktree, None, number, ui.ctx()));
                activation = Some(Activation::Changes);
            }
            None => {}
        }
        if let Some(view) = open_view {
            self.committed_only = false;
            self.leave_pulls();
            self.history = None;
            self.view = view;
            activation = Some(Activation::Changes);
        }
        // The moved checkout is reported even when a click landed in the same frame.
        switched
            .or(activation)
            .or(ask_agent.map(|(action, prompt)| Activation::Agent(action, prompt)))
    }

    /// The workbench tab: one diff at a time, or the pull requests of the origin.
    /// The changes tab. `terminals` are the running sessions notes can be sent to; a send is
    /// reported as the session and the text to paste into it.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        worktree: &Path,
        terminals: &[(Uuid, String)],
        focused: bool,
    ) -> Option<Ask> {
        self.enter(worktree);
        self.poll_pull(ui.ctx(), worktree);
        let p = theme::palette(ui.ctx());
        let current = match (&self.github, &self.history, self.view) {
            (Some(_), ..) => Tab::Pulls,
            (_, Some(_), _) => Tab::History,
            (.., ChangeView::Staged) => Tab::Staged,
            (.., ChangeView::Branch) => Tab::Branch,
            _ => Tab::Unstaged,
        };
        let busy = match (&self.github, &self.history) {
            (Some(pulls), _) => pulls.busy(),
            (_, Some(history)) => history.busy(),
            _ => self.diff.busy(),
        };
        let (chosen, refresh) = controls::toolbar(ui, p.card, |ui| {
            let chosen = controls::segmented(
                ui,
                current,
                &[
                    (Tab::Unstaged, "Unstaged"),
                    (Tab::Staged, "Staged"),
                    (Tab::Branch, "All changes"),
                    (Tab::History, "History"),
                    (Tab::Pulls, "Pull requests"),
                ],
            );
            let refresh = ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let refresh = ui
                        .add_enabled_ui(!busy, |ui| {
                            controls::icon_button(ui, Icon::Refresh, "Refresh").clicked()
                        })
                        .inner;
                    let label = if self.split { "Inline" } else { "Side by side" };
                    if controls::ghost_button(ui, true, label).clicked() {
                        self.split = !self.split;
                    }
                    refresh
                })
                .inner;
            (chosen, refresh)
        });
        if chosen.is_some() {
            self.committed_only = false;
            self.leave_pulls();
            self.history = None;
        }
        match chosen {
            Some(Tab::Pulls) => self.enter_pulls(worktree, || Pulls::open(worktree, ui.ctx())),
            Some(Tab::History) => self.history = Some(History::open(worktree, ui.ctx())),
            Some(Tab::Staged) => self.view = ChangeView::Staged,
            Some(Tab::Unstaged) => self.view = ChangeView::Unstaged,
            Some(Tab::Branch) => self.view = ChangeView::Branch,
            None => {}
        }
        if let Some(pulls) = &mut self.github {
            if refresh {
                pulls.reload(ui.ctx());
            }
            return pulls.show(ui, self.split, None).map(Ask::Browse);
        }
        if let Some(history) = &mut self.history {
            if refresh {
                history.reload(ui.ctx());
            }
            history.show(ui, self.split);
            return history
                .take_explain()
                .map(|prompt| Ask::Agent("explainChanges", prompt));
        }
        let mut sent = self
            .notes
            .get_mut(worktree)
            .and_then(|notes| Self::notes_strip(ui, worktree, notes, terminals, None));
        if refresh {
            self.diff.stale = true;
            if let Some(patch) = &mut self.patch {
                patch.stack.outdate();
            }
        }
        let mut target = Target::default();
        if self.view == ChangeView::Branch {
            let selection = self.comparisons.get(worktree).cloned().unwrap_or_default();
            ui.horizontal_wrapped(|ui| {
                let mut include = !self.committed_only;
                if ui
                    .checkbox(&mut include, "Include uncommitted changes")
                    .changed()
                {
                    self.committed_only = !include;
                }
                if selection.compare_button(ui, self.upstream, &self.diff) {
                    self.change_base(ui.ctx(), worktree);
                }
            });
            let scope = if self.committed_only {
                Scope::Committed
            } else {
                Scope::WorkingTree
            };
            target = selection.target(self.upstream, scope);
        }
        self.diff.poll(
            ui.ctx(),
            worktree,
            self.view,
            target,
            |path, view, target| {
                let list = comparison::whole::list(path, view, &target.base, target.scope)?;
                Ok((list.whole.revision().cloned(), list))
            },
        );
        match &self.diff.result {
            Some(Ok(list)) => {
                let shown = self.patch.as_ref();
                let current = shown.is_some_and(|old| old.generation == self.diff.generation);
                // Lines must not move under a drag, nor a note land on another one.
                let waits = shown.is_some_and(|old| old.request == self.diff.requested)
                    && !current
                    && pointer_held(ui.ctx());
                if !current && !waits {
                    let previous = self.patch.take_if(|old| {
                        old.request == self.diff.requested && old.revision == self.diff.revision
                    });
                    let stack = if let Some(mut old) = previous {
                        old.stack.refresh(list.clone());
                        old.stack
                    } else {
                        let mut stack = Stack::new(worktree, list.clone());
                        if let Some(old) = self.patch.take() {
                            stack.follow(old.stack);
                        }
                        if stack.unfinished().is_none() {
                            stack.carry_note(self.noted.remove(worktree));
                        }
                        stack.notes = true;
                        // A local preview would show working edits absent from a HEAD patch.
                        stack.previews = (!self.committed_only).then(|| worktree.to_owned());
                        stack
                    };
                    self.patch = Some(DisplayedPatch {
                        generation: self.diff.generation,
                        request: self.diff.requested.clone(),
                        revision: self.diff.revision.clone(),
                        stack,
                    });
                }
                // The files still shown, not those that wait.
                if self
                    .patch
                    .as_ref()
                    .is_some_and(|patch| patch.stack.is_empty())
                {
                    controls::empty_state(
                        ui,
                        match self.view {
                            ChangeView::Staged => "No staged changes.",
                            ChangeView::Branch => "No changes since the branch left its base.",
                            _ => "No unstaged changes.",
                        },
                    );
                } else if let Some(DisplayedPatch {
                    stack, revision, ..
                }) = &mut self.patch
                {
                    stack.split = self.split;
                    let revision = revision
                        .as_ref()
                        .map(|r| (&r.reference, &r.merge_base, &r.head));
                    let key = (
                        worktree,
                        std::mem::discriminant(&self.view),
                        self.committed_only,
                        revision,
                    );
                    let note = ui.push_id(key, |ui| stack.show(ui, focused)).inner;
                    if let Some(note) = note {
                        self.notes
                            .entry(worktree.to_owned())
                            .or_default()
                            .push(note);
                    }
                    if let Some(file) = stack.previewed.take() {
                        sent = sent.or(Some(Ask::Preview(PathBuf::from(file))));
                    }
                }
            }
            Some(Err(error)) => {
                egui::Frame::new().inner_margin(12).show(ui, |ui| {
                    ui.colored_label(p.destructive, error.to_string());
                });
            }
            None => {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| ui.spinner());
            }
        }
        sent
    }

    fn no_matches(&self, ui: &mut Ui) {
        let q = self.filter.trim();
        controls::empty_state(ui, &format!("No changed files match \"{q}\""));
    }

    fn folder_row(ui: &mut Ui, folder: &str, fill: RowFill, p: &Palette) -> Rect {
        let (rect, _) = controls::row(ui, 22.0, false, true, fill, folder);
        let middle = rect.center().y;
        icons::paint(
            ui.painter(),
            Rect::from_center_size(pos2(rect.left() + 14.0, middle), vec2(13.0, 13.0)),
            Icon::Folder,
            p.muted_foreground,
        );
        controls::text(
            ui,
            pos2(rect.left() + 26.0, middle),
            rect.width() - 100.0,
            folder,
            theme::sans(12.5),
            p.muted_foreground,
        );
        rect
    }

    fn fold_button(
        ui: &mut Ui,
        folded: &mut std::collections::HashSet<&'static str>,
        section: &'static str,
        label: &str,
    ) {
        let (icon, action) = if folded.contains(section) {
            (Icon::ChevronRight, "Expand")
        } else {
            (Icon::ChevronDown, "Collapse")
        };
        if controls::small_icon_button(ui, icon, &format!("{action} {label}")).clicked()
            && !folded.remove(section)
        {
            folded.insert(section);
        }
    }

    fn panel_notes(
        ui: &mut Ui,
        notes: &[Note],
        folded: &mut std::collections::HashSet<&'static str>,
        clearing: &mut bool,
    ) {
        ui.horizontal(|ui| {
            Self::fold_button(ui, folded, "Notes", "notes");
            controls::category(ui, "Notes");
            ui.label(
                egui::RichText::new(notes.len().to_string())
                    .size(11.0)
                    .weak(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if controls::small_icon_button(ui, Icon::Trash2, "Clear Notes").clicked() {
                    *clearing = true;
                }
                if controls::small_icon_button(ui, Icon::Copy, "Copy notes").clicked() {
                    crate::toast::copy(ui.ctx(), message(notes), "notes");
                }
            });
        });
        if !folded.contains("Notes") {
            for note in notes {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(note.location())
                            .font(theme::mono(11.5))
                            .weak(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if controls::small_icon_button(
                            ui,
                            Icon::Copy,
                            &format!("Copy note on {}", note.location()),
                        )
                        .clicked()
                        {
                            crate::toast::copy(ui.ctx(), note.formatted(), "note");
                        }
                    });
                });
                if let Some(quote) = note.quote() {
                    ui.add(egui::Label::new(egui::RichText::new(quote).weak()).wrap());
                }
                ui.add(egui::Label::new(egui::RichText::new(&note.text).size(12.5)).wrap());
            }
        }
    }

    /// The notes written so far, above the diff, with where to send them.
    fn notes_strip(
        ui: &mut Ui,
        worktree: &Path,
        notes: &mut Vec<Note>,
        terminals: &[(Uuid, String)],
        target: Option<&file::Target>,
    ) -> Option<Ask> {
        let belongs = |note: &Note| {
            target.is_none_or(|target| {
                note.path == target.path && note.source.as_ref() == Some(&target.source)
            })
        };
        if !notes.iter().any(belongs) {
            return None;
        }
        let p = theme::palette(ui.ctx());
        let mut sent = None;
        let mut removed = None;
        egui::Frame::new()
            .fill(p.card)
            .inner_margin(Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                for (index, note) in notes.iter_mut().enumerate().filter(|(_, n)| belongs(n)) {
                    ui.horizontal(|ui| {
                        let label = format!("Remove note {}", index + 1);
                        if controls::small_icon_button(ui, Icon::Close, &label).clicked() {
                            removed = Some(index);
                        }
                        ui.label(
                            egui::RichText::new(note.location())
                                .font(theme::mono(12.0))
                                .color(p.muted_foreground),
                        );
                        if controls::small_icon_button(
                            ui,
                            Icon::Copy,
                            &format!("Copy note {}", index + 1),
                        )
                        .clicked()
                        {
                            crate::toast::copy(ui.ctx(), note.formatted(), "note");
                        }
                        let editing = ui.id().with((
                            "editing-note",
                            worktree,
                            index,
                            &note.path,
                            &note.selected_text,
                            note.start_line,
                            note.line,
                            &note.text,
                        ));
                        let draft =
                            ui.data_mut(|d| d.remove_temp::<crate::diff::NoteEditor>(editing));
                        if let Some(mut draft) = draft {
                            use crate::diff::Edit;
                            match draft.show(
                                ui,
                                editing.with("body"),
                                ui.available_width().clamp(90.0, 320.0),
                            ) {
                                Edit::Submit | Edit::Blurred => {
                                    let body = draft.text.trim();
                                    if !body.is_empty() && body != note.text {
                                        note.text = body.to_owned();
                                        note.sent = false;
                                    }
                                }
                                Edit::Cancel => {}
                                Edit::Pending => ui.data_mut(|d| d.insert_temp(editing, draft)),
                            }
                        } else {
                            let edit = ui
                                .add(
                                    egui::Label::new(egui::RichText::new(&note.text).size(12.5))
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                )
                                .on_hover_text("Edit note");
                            controls::name_button(&edit, &note.text, "Edit note");
                            if edit.clicked() {
                                ui.data_mut(|d| {
                                    d.insert_temp(
                                        editing,
                                        crate::diff::NoteEditor::new(note.text.clone()),
                                    )
                                });
                            }
                        }
                        if note.sent {
                            ui.label(egui::RichText::new("Sent").size(11.0).weak());
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    if terminals.is_empty() {
                        ui.label(
                            egui::RichText::new("Start an agent in a terminal to send these.")
                                .size(12.0)
                                .weak(),
                        );
                    }
                    let batch = || {
                        let visible: Vec<_> =
                            notes.iter().filter(|n| belongs(n)).cloned().collect();
                        Delivery::new(&visible)
                    };
                    for (id, title) in terminals {
                        if controls::ghost_button(ui, true, &format!("Send to {title}")).clicked() {
                            sent = Some(Ask::Paste(*id, batch()));
                        }
                    }
                    // Orca's other ways to send them: the workspace's chat, or a new agent.
                    if controls::ghost_button(ui, true, "Send to Chat").clicked() {
                        sent = Some(Ask::Chat(batch()));
                    }
                    if controls::ghost_button(ui, true, "Send to new agent").clicked() {
                        sent = Some(Ask::ReviewAgent(batch()));
                    }
                    let clearing = ui.id().with(("clearing-notes", worktree));
                    if controls::ghost_button(ui, true, "Clear Notes").clicked() {
                        ui.data_mut(|d| d.insert_temp(clearing, true));
                    }
                    if ui.data(|d| d.get_temp::<bool>(clearing)).is_some() {
                        let count = notes.iter().filter(|n| belongs(n)).count();
                        let file = target.map(|target| &*target.path);
                        if let Some(answer) = ask_to_clear(ui.ctx(), count, file) {
                            ui.data_mut(|d| d.remove::<bool>(clearing));
                            if answer != controls::Answer::Cancel {
                                notes.retain(|note| !belongs(note));
                            }
                        }
                    }
                });
            });
        if let Some(index) = removed {
            notes.remove(index);
        }
        sent
    }
}

/// Orca's question before Clear Notes, asked every time: nothing brings the notes back.
fn ask_to_clear(ctx: &egui::Context, count: usize, file: Option<&str>) -> Option<controls::Answer> {
    let notes = if count == 1 { "note" } else { "notes" };
    let place = file.map_or("this workspace", |path| {
        path.rsplit('/').next().unwrap_or(path)
    });
    let body = format!("Clear {count} {notes} from {place}?");
    controls::confirm_always(ctx, "clear-notes", "Clear Notes", &body, "Clear Notes")
}

/// A one-line note above a pane's content.
pub(crate) fn notice(ui: &mut Ui, message: &str) {
    egui::Frame::new()
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(message).size(12.0).weak());
        });
}

#[cfg(test)]
mod notes_tests {
    use super::{message, to_send};
    use crate::diff::Note;

    #[test]
    fn notes_name_their_line_or_the_whole_file_and_unsent_ones_go_first() {
        let note = |line, sent| Note {
            selected_text: None,
            start_line: None,
            source: None,
            path: "a.rs".into(),
            line,
            text: "fix".into(),
            sent,
        };
        let notes = [note(0, true), note(3, false)];
        let said = message(&notes);
        assert!(said.contains("- a.rs (whole file): fix") && said.contains("- a.rs:3: fix"));
        assert_eq!(to_send(&notes).len(), 1);
        assert_eq!(to_send(&[note(1, true)]).len(), 1);
    }
}

#[cfg(test)]
mod tracking_tests {
    use super::tracking_of;

    #[test]
    fn the_upstream_and_how_far_from_it_are_read() {
        assert_eq!(
            tracking_of("origin/main [ahead 1, behind 2]"),
            (Some("origin/main"), 1, 2)
        );
        assert_eq!(
            tracking_of("origin/main [behind 3]"),
            (Some("origin/main"), 0, 3)
        );
        assert_eq!(tracking_of("origin/main"), (Some("origin/main"), 0, 0));
        assert_eq!(tracking_of(""), (None, 0, 0));
        assert_eq!(tracking_of("origin/topic [gone]"), (None, 0, 0));
    }
}

#[cfg(test)]
mod commit_message_tests {
    use super::{cleaned, headless_args};

    #[test]
    fn an_agent_s_message_is_taken_without_fences_or_trailers() {
        let said =
            "```text\nFix the parser\n\nIt dropped the last line.\nCo-authored-by: A <a@b>\n```\n";
        assert_eq!(cleaned(said), "Fix the parser\n\nIt dropped the last line.");
        assert_eq!(cleaned("  Add a test \n"), "Add a test");
        assert_eq!(
            headless_args("claude", None).unwrap()[..2],
            ["-p", "--output-format"]
        );
        assert!(
            headless_args("codex", Some("gpt-5.5"))
                .unwrap()
                .contains(&"gpt-5.5".to_owned())
        );
        assert!(headless_args("aider", None).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_codex_run_starts_no_server_app_plugin_or_hook() -> std::io::Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt};
        let dir = tempfile::tempdir()?;
        let program = dir.path().join("codex");
        let script = r#"#!/bin/sh
case "$*" in
  *'mcp list --json') [ -f broken ] && { echo 'no such command' >&2; exit 2; }
    echo '[{"name":"mail","enabled":true},{"name":"notes.example","enabled":false}]' ;;
  *) cat; echo; echo "$*"; echo x >> runs ;;
esac
"#;
        fs::write(&program, script)?;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
        let agent = super::CommitAgent {
            id: "codex",
            program,
            model: None,
            command: None,
            runs: Default::default(),
        };
        let run = || super::run_headless(dir.path(), &agent, &[], "Diff".into(), "a message");
        let said = run()?;
        let (prompt, args) = said.trim().split_once('\n').unwrap();
        assert_eq!(prompt, "Diff");
        assert!(args.starts_with("exec --ephemeral"), "{args}");
        for off in [
            "features.shell_tool=false",
            "features.apps=false",
            "features.plugins=false",
            "features.hooks=false",
            r#"mcp_servers={"mail"={enabled=false},"notes.example"={enabled=false}}"#,
        ] {
            assert!(args.contains(&format!("-c {off}")), "{args}");
        }
        // Without the list, it is not known what the run would start.
        fs::write(dir.path().join("broken"), "")?;
        assert!(run().unwrap_err().to_string().contains("no such command"));
        assert_eq!(fs::read_to_string(dir.path().join("runs"))?, "x\n");
        Ok(())
    }
}

/// Waits until the question about a discard can be answered.
#[cfg(test)]
pub(crate) fn wait_for_discard<S>(h: &mut egui_kittest::Harness<'_, S>) {
    use egui_kittest::kittest::{NodeT, Queryable};
    let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
    while h.get_by_label("Discard").accesskit_node().is_disabled() {
        assert!(std::time::Instant::now() < until, "Discard stays disabled");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.run_steps(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_branch_is_only_made_when_the_checkout_moves_to_it() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = ruca_workspace::canonical_path(root.path())?;
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(&path)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output()
                .unwrap();
            (out.status.success(), String::from_utf8(out.stdout).unwrap())
        };
        let commit = |text: &str| {
            std::fs::write(path.join("file"), text).unwrap();
            assert!(git(&["add", "."]).0 && git(&["commit", "-qm", "step"]).0);
        };
        assert!(git(&["init", "-q", "-b", "main"]).0);
        commit("base\n");
        assert!(git(&["switch", "-qc", "side"]).0);
        commit("side\n");
        let side = git(&["rev-parse", "HEAD"]).1.trim().to_owned();
        assert!(git(&["switch", "-q", "main"]).0);
        std::fs::write(path.join("file"), "edited\n")?;
        let track = SwitchTo::Track("tracked".into(), side);
        assert!(track.switch(&path).is_err());
        commit("main\n");
        assert!(!git(&["merge", "side"]).0);
        let new = SwitchTo::New("new".into());
        assert!(new.switch(&path).is_err());
        let names = || git(&["branch", "--format=%(refname:short)"]).1;
        assert_eq!(names(), "main\nside\n");
        assert!(git(&["merge", "--abort"]).0);
        assert_eq!(new.switch(&path)?, "Created new.");
        assert_eq!(track.switch(&path)?, "Switched to tracked.");
        assert_eq!(git(&["branch", "--show-current"]).1, "tracked\n");
        Ok(())
    }

    #[test]
    fn the_lines_of_a_renamed_file_are_counted_as_on_the_page() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = ruca_workspace::canonical_path(root.path())?;
        let git = |args: &[&str]| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
            let mut git = std::process::Command::new("git");
            let out = git.current_dir(&path).args(who).args(args).output();
            assert!(out.unwrap().status.success(), "{args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(path.join("old"), "line\n".repeat(20))?;
        git(&["add", "."]);
        git(&["commit", "-qm", "base"]);
        git(&["mv", "old", "한글"]);
        std::fs::write(path.join("한글"), "line\n".repeat(21))?;
        git(&["add", "."]);
        let (counts, _) = line_counts(&path)?;
        assert_eq!(counts, [(("한글".into(), true), (1, 0))].into());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn lines_are_counted_without_a_program_of_the_repository() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let ran = crate::explorer::sparse::tests::spied(root.path())?;
        let (counts, _) = line_counts(root.path())?;
        assert_eq!(counts.get(&("a".into(), false)), Some(&(1, 1)));
        assert!(!ran.exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_list_says_that_a_filter_of_the_repository_did_not_run() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let path = ruca_workspace::canonical_path(root.path())?;
        let ran = crate::explorer::sparse::tests::spied(&path)?;
        let store = Store::new(path.join(".git/state"));
        let repo = path.clone();
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            move |ui, review: &mut Review| {
                review.panel(ui, PanelTarget::Direct(&repo), &store, &mut false, None);
            },
            Review::default(),
        );
        let settled = |h: &mut egui_kittest::Harness<'_, Review>| {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
            h.run_steps(1);
            while h.state().counts_job.is_some() || h.state().counts_for.is_none() {
                assert!(std::time::Instant::now() < until);
                std::thread::sleep(std::time::Duration::from_millis(5));
                h.run_steps(1);
            }
            h.run_steps(1);
            h.query_by_label(FILTER_OFF).is_some()
        };
        assert!(settled(&mut h));
        // The discard names it before it takes the file.
        h.get_by_label("Discard all").click();
        h.run_steps(3);
        wait_for_discard(&mut h);
        h.get_by_label(FILTER_LOSS);
        assert_eq!(h.query_all_by_label("a").count(), 3);
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert!(!ran.exists());
        // With no such file in the list there is nothing to explain.
        std::fs::write(path.join("b"), "new\n")?;
        std::fs::remove_file(path.join("a"))?;
        *h.state_mut() = Review::default();
        assert!(!settled(&mut h));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_filter_of_the_repository_does_not_hold_back_a_switch() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = ruca_workspace::canonical_path(root.path())?;
        let ran = crate::explorer::sparse::tests::spied(&path)?;
        // The menu asks before anything is chosen.
        assert_eq!(switch_blocker(&path, false)?, None);
        assert!(!ran.exists());
        assert!(switch_blocker(&path, true)?.is_some_and(|(_, dirty)| dirty));
        let clean = ["config", "filter.spy.clean", "echo one"];
        let mut git = std::process::Command::new("git");
        assert!(git.current_dir(&path).args(clean).status()?.success());
        assert_eq!(switch_blocker(&path, true)?, None);
        Ok(())
    }

    #[test]
    fn source_control_only_refreshes_details_for_a_new_successful_status() -> io::Result<()> {
        let ctx = egui::Context::default();
        let root = tempfile::tempdir()?;
        let path = root.path();
        let mut review = Review::default();

        // The first read is pending. Repainting cannot produce more background work.
        for _ in 0..4 {
            review.poll_status_details(&ctx, path);
            assert!(review.sequence.is_none() && review.counts_job.is_none());
        }

        let init = std::process::Command::new("git")
            .current_dir(path)
            .args(["init", "-q", "-b", "main"])
            .output()?;
        assert!(init.status.success());
        std::fs::write(path.join(".git/MERGE_HEAD"), "pending")?;
        review.status.generation = 1;
        review.status.result = Some(Ok(Changes {
            text: "## main\0".into(),
            truncated: false,
        }));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            review.poll_status_details(&ctx, path);
            if review.sequence.is_none() && review.counts_job.is_none() {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(review.stopped.map(|(name, _)| name), Some("Merge"));
        review.poll_status_details(&ctx, path);
        assert!(review.sequence.is_none() && review.counts_job.is_none());

        // An error must hide the old merge actions and settle until a retry.
        review.status.generation += 1;
        review.status.result = Some(Err(io::Error::other("status unavailable")));
        for _ in 0..4 {
            review.poll_status_details(&ctx, path);
            assert!(review.sequence.is_none() && review.counts_job.is_none());
            assert!(review.parsed.is_none() && review.stopped.is_none());
        }
        Ok(())
    }

    #[test]
    fn a_read_for_another_worktree_or_view_drops_what_is_shown_and_what_is_running() {
        let ctx = egui::Context::default();
        let shown = Changes {
            text: "M  file".into(),
            truncated: false,
        };
        let mut load = Load {
            requested: Some(("/a".into(), ChangeView::Summary, Target::default())),
            // A refresh of the first worktree that is still running.
            pending: Some(Job::start(&ctx, || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                Ok((
                    None,
                    Changes {
                        text: "M  late".into(),
                        truncated: false,
                    },
                ))
            })),
            result: Some(Ok(shown)),
            ..Default::default()
        };
        let read = |path: &Path, _, _: &Target| Ok((None, comparison::file::status(path)?));
        // The same worktree keeps its last result on screen while the refresh runs.
        load.poll(
            &ctx,
            Path::new("/a"),
            ChangeView::Summary,
            Target::default(),
            read,
        );
        assert!(load.result.is_some());
        // Another one must not: its rows would act on this worktree.
        load.poll(
            &ctx,
            Path::new("/b"),
            ChangeView::Summary,
            Target::default(),
            read,
        );
        assert!(load.result.is_none());
        assert_eq!(
            load.requested,
            Some(("/b".into(), ChangeView::Summary, Target::default()))
        );
        // The read of "/b" fails at once, there being no such worktree, and is what arrives.
        for _ in 0..200 {
            load.poll(
                &ctx,
                Path::new("/b"),
                ChangeView::Summary,
                Target::default(),
                read,
            );
            if load.result.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(load.result, Some(Err(_))));
    }

    #[test]
    fn short_status_splits_index_and_worktree_changes() {
        // Joined line by line: a `\` continuation would eat the leading space of " M".
        let status = parse_status(
            &[
                "## feature/x...origin/feature/x [ahead 2]",
                "M  staged.rs",
                " M src/tree.rs",
                "MM both.rs",
                "D  gone.rs",
                "R  new.rs",
                "old.rs",
                "UU conflict.rs",
                "?? notes/one.txt",
                "?? sp ace.txt",
                "?? 한글.md",
                "",
            ]
            .join("\0"),
        );
        assert_eq!(status.branch, "feature/x");
        assert_eq!(status.tracking, "origin/feature/x [ahead 2]");
        let staged: Vec<_> = status
            .staged
            .iter()
            .map(|e| (e.code, e.path.as_str(), e.openable))
            .collect();
        assert_eq!(
            staged,
            [
                ('M', "staged.rs", true),
                ('M', "both.rs", true),
                ('D', "gone.rs", false),
                ('R', "new.rs", true),
            ]
        );
        let unstaged: Vec<_> = status
            .unstaged
            .iter()
            .map(|e| (e.code, e.path.as_str(), e.openable))
            .collect();
        assert_eq!(
            unstaged,
            [
                ('M', "src/tree.rs", true),
                ('M', "both.rs", true),
                ('!', "conflict.rs", true),
                ('U', "notes/one.txt", true),
                ('U', "sp ace.txt", true),
                ('U', "한글.md", true),
            ]
        );
        assert_eq!(
            parse_status("## No commits yet on main\0").branch,
            "No commits yet on main"
        );
    }

    #[test]
    fn the_branch_list_marks_the_current_branch_and_skips_a_detached_head() {
        let branches = parse_branches(
            &[
                "* (HEAD detached at 1a2b3c4) 1a2b3c4d5e6f init",
                "  feature/x 1a2b3c4d5e6f [ahead 1] work",
                "* main      1a2b3c4d5e6f init",
                "+ other     1a2b3c4d5e6f (/tmp/other) init",
                "  remotes/origin/HEAD -> origin/main",
                "  remotes/origin/main 1a2b3c4d5e6f init",
            ]
            .join("\n"),
        );
        // A remote's branch is named with its remote, and its HEAD is no branch.
        let remote: Vec<_> = branches
            .iter()
            .filter(|b| b.remote)
            .map(|b| b.name.as_str())
            .collect();
        assert_eq!(remote, ["origin/main"]);
        let branches: Vec<_> = branches.into_iter().filter(|b| !b.remote).collect();
        assert!(branches.iter().all(|b| b.head == "1a2b3c4d5e6f"));
        assert!(sequence("unknown").is_none());
        assert_eq!(
            sequence("cherry-pick").map(|(name, _)| name),
            Some("Cherry-pick")
        );
        let seen: Vec<_> = branches
            .iter()
            .map(|b| (b.name.as_str(), b.current, b.elsewhere))
            .collect();
        assert_eq!(
            seen,
            [
                ("feature/x", false, false),
                ("main", true, false),
                ("other", false, true),
            ]
        );
    }
}

#[cfg(test)]
mod fold_tests;
#[cfg(test)]
mod note_tests;
#[cfg(test)]
mod picture_tests;
