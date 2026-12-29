//! Checks for the GitHub pull request offering the active workspace's branch.

mod conflicts;
mod details;
mod link;
#[cfg(test)]
mod tests;

use crate::Desktop;
use crate::controls;
use crate::icons::{self, Icon};
use crate::issues::workspaces::Links;
use crate::job::Job;
use crate::pulls::Pulls;
use crate::review::Activation;
use crate::right_sidebar::Activity;
use crate::theme::{self, Palette};
use eframe::egui::{self, Align, Color32, Frame, Layout, Margin, RichText, Ui};
use ruca_workspace::github::{checks, lookup, pull_details::Header, remote_of, upstream_url};
use ruca_workspace::{
    ProjectKind, canonical_path, folders::AttachedWorktree, workspace_meta::PullLink,
};
use serde_json::Value;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const ACTIVE: Duration = Duration::from_secs(30);
// An idle badge is refreshed far less often than the open panel. Even a
// small report may require six GitHub reads.
const BACKGROUND: Duration = Duration::from_secs(600);
const PAGE: usize = 100;

#[derive(Clone, PartialEq, Eq)]
struct Branch {
    root: PathBuf,
    name: String,
    head: Option<String>,
    /// The repository and number of the one on the card. A different open review there invalidates
    /// cached data immediately.
    card_pull: Option<(Option<String>, u64)>,
    /// The pull request the user linked to the workspace or unlinked from it.
    link: Option<PullLink>,
    /// A linked worktree of the open project, which its dialog can delete.
    removable: bool,
}

struct Pull {
    number: u64,
    title: String,
    state: &'static str,
    repo: String,
    /// The remote that is `repo`.
    remote: &'static str,
    /// The project has an upstream, so the number alone does not tell where a comment goes.
    named: bool,
    head: String,
    /// Comments and reviews change it.
    updated: String,
    auto_merge: bool,
    base: String,
    sha: String,
    url: Option<String>,
    /// Why another one of this branch, which would be shown before it, can be missing.
    unread: Option<String>,
}

struct Report {
    summary: checks::Summary,
    rows: Vec<Row>,
}

struct Row {
    kind: &'static str,
    id: u64,
    workflow: Option<u64>,
    name: String,
    status: &'static str,
    url: Option<String>,
    started: Option<String>,
    completed: Option<String>,
    details: Option<details::Details>,
}

enum View {
    /// With why upstream was not searched, in a project that has one.
    NoPull(Option<String>),
    Failed(io::Error),
    Pull(Box<Pull>, io::Result<Report>),
}

/// The repository and number of a pull request. The origin can change under a checkout.
type Shown = (String, u64);

/// What the last periodic read said about the things only the pane shows.
#[derive(PartialEq)]
struct Seen {
    updated: String,
    auto_merge: bool,
    checks: Vec<(&'static str, u64, &'static str)>,
}

fn unfinished(status: &str) -> bool {
    matches!(
        status,
        "queued" | "pending" | "in_progress" | "waiting" | "requested"
    )
}

#[derive(Default)]
pub struct Checks {
    branch: Option<Branch>,
    job: Option<Job<View>>,
    observed: Option<(Instant, View)>,
    /// Why the shown checks could not be read again, and when they were read.
    unread: Option<(Instant, io::Error)>,
    help: Option<crate::pulls::actions::Request>,
    /// The pull request's actions and comments, once the panel has shown it.
    pane: Option<(Shown, Box<Pulls>)>,
    pane_stale: bool,
    /// Those of other pull requests and checkouts with a write that still has to report.
    parked: Vec<(Shown, Box<Pulls>)>,
    seen: Option<Seen>,
    /// A comment's file and line to open.
    place: Option<(String, Option<u64>)>,
    linking: Option<link::Linking>,
    /// A link or unlink to store.
    chosen: Option<PullLink>,
    conflicts: conflicts::Conflicts,
    /// The dialog for deleting the workspace was asked for.
    delete: bool,
}

/// Only HTTP(S) links without credentials can be opened. Navigation goes
/// through Ruca's browser, never through an authenticated API request.
fn web_link(raw: &str) -> Option<String> {
    if raw.len() > 8192 || raw.contains(char::is_control) {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.to_string())
}

fn link(value: &Value) -> Option<String> {
    value.as_str().and_then(web_link)
}

/// Prefer an open review. A closed or merged one only belongs to this
/// checkout if its commit still matches, since branch names can be reused.
fn pull_for(branch: &Branch, response: &Value) -> io::Result<Option<Pull>> {
    let rows = response["items"].as_array().ok_or_else(missing)?;
    let link = branch.link.as_ref();
    let hidden = |row: &&Value| {
        let repo = row["base"]["repo"]["full_name"].as_str();
        let number = row["number"].as_u64().unwrap_or_default();
        link.is_some_and(|link| link.hides(repo, number))
    };
    if rows.iter().any(|row| {
        row["head"]["ref"] != branch.name
            || !matches!(row["state"].as_str(), Some("open" | "closed"))
    }) {
        return Err(missing());
    }
    let mut shown = rows.iter().filter(|row| !hidden(row));
    let open = shown.clone().find(|row| row["state"] == "open");
    if open.is_none() && response["nextPage"].is_number() {
        return Err(io::Error::other(
            "Too many pull requests for this branch to confirm a match.",
        ));
    }
    let closed = || {
        shown.find(|row| {
            branch
                .head
                .as_deref()
                .is_some_and(|sha| row["head"]["sha"] == sha)
        })
    };
    let Some(pr) = open.or_else(closed) else {
        return Ok(None);
    };
    parse(pr).map(Some)
}

fn missing() -> io::Error {
    io::Error::other("GitHub returned incomplete pull request information.")
}

fn parse(pr: &Value) -> io::Result<Pull> {
    let state = if pr["merged_at"].is_string() {
        "Merged"
    } else if pr["state"] == "closed" {
        "Closed"
    } else if pr["draft"] == true {
        "Draft"
    } else {
        "Open"
    };
    let sha = pr["head"]["sha"]
        .as_str()
        .filter(|sha| checks::valid_check_head(sha))
        .ok_or_else(missing)?;
    Ok(Pull {
        number: pr["number"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(missing)?,
        title: pr["title"].as_str().ok_or_else(missing)?.to_owned(),
        state,
        repo: pr["base"]["repo"]["full_name"]
            .as_str()
            .ok_or_else(missing)?
            .to_owned(),
        remote: "origin",
        named: false,
        updated: pr["updated_at"].as_str().unwrap_or_default().to_owned(),
        auto_merge: pr["auto_merge"].is_object(),
        head: pr["head"]["ref"].as_str().ok_or_else(missing)?.to_owned(),
        base: pr["base"]["ref"].as_str().ok_or_else(missing)?.to_owned(),
        sha: sha.to_owned(),
        url: link(&pr["html_url"]),
        unread: None,
    })
}

impl From<checks::Report> for Report {
    fn from(report: checks::Report) -> Self {
        let mut rows: Vec<_> = report
            .checks
            .into_iter()
            .map(|check| Row {
                kind: check.kind,
                id: check.id,
                workflow: check.workflow_run_id,
                name: check.name,
                status: match check.conclusion {
                    Some("pending") | None if check.status != "completed" => check.status,
                    Some(state) => state,
                    None => "neutral",
                },
                url: check.url.as_deref().and_then(web_link),
                started: check.started_at,
                completed: check.completed_at,
                details: None,
            })
            .collect();
        rows.sort_by_key(|row| match row.status {
            "failure" | "timed_out" => 0,
            "action_required" => 1,
            "queued" | "in_progress" | "pending" => 2,
            "cancelled" => 3,
            _ => 4,
        });
        Self {
            summary: report.summary,
            rows,
        }
    }
}

/// A fork PR's head owner can differ from the origin owner. The workspace
/// card knows its number, so verify that exact PR before trying the branch
/// query. A stale card must not substitute another branch's checks.
fn resolve_pull(
    branch: &Branch,
    by_number: impl FnOnce(Option<&str>, u64) -> io::Result<Value>,
    by_branch: impl FnOnce() -> io::Result<Value>,
) -> io::Result<Option<Pull>> {
    if let Some(link) = branch.link.as_ref().filter(|link| !link.hidden) {
        // The user chose it, so its branch may have any name.
        let number = link.number;
        let pr = by_number(Some(&link.repo), number).map_err(|error| {
            let text =
                format!("Could not read PR #{number}, which is linked to this workspace. {error}");
            io::Error::new(error.kind(), text)
        })?;
        let repo = pr["base"]["repo"]["full_name"].as_str();
        if pr["number"] != number || repo.is_none() || link.linked(repo).is_none() {
            return Err(io::Error::other(format!(
                "The linked PR #{number} belongs to {}, which is neither origin nor upstream of this workspace now.",
                link.repo
            )));
        }
        return parse(&pr).map(Some);
    }
    let mut closed = None;
    if let Some((repo, number)) = &branch.card_pull {
        let pr = by_number(repo.as_deref(), *number)?;
        if pr["number"] != *number {
            return Err(io::Error::other(
                "GitHub returned a different pull request.",
            ));
        }
        if pr["head"]["ref"] == branch.name && pr["base"]["ref"] != branch.name {
            let open = pr["state"] == "open";
            let mut page = Value::default();
            page["items"] = Value::Array(vec![pr]);
            let card = pull_for(branch, &page)?;
            if open {
                return Ok(card);
            }
            closed = card;
        }
    }
    // A missing card can also mean the sidebar lookup failed or is in flight.
    Ok(pull_for(branch, &by_branch()?)?.or(closed))
}

fn locate(root: &Path, pull: &mut Pull) -> io::Result<()> {
    pull.remote = remote_of(root, &pull.repo).ok_or_else(|| {
        io::Error::other(format!(
            "PR #{} belongs to {}, which is neither origin nor upstream of this workspace now.",
            pull.number, pull.repo
        ))
    })?;
    pull.named = matches!(upstream_url(root), Ok(Some(_)));
    Ok(())
}

fn read(branch: &Branch) -> io::Result<View> {
    let mut unread = None;
    let pull = resolve_pull(
        branch,
        |repo, number| Ok(Header::read(&branch.root, number, repo)?.item),
        || {
            let (found, why) = lookup::of_branch(&branch.root, &branch.name)?;
            unread = why;
            Ok(found)
        },
    )?;
    let Some(mut pull) = pull else {
        return Ok(View::NoPull(unread));
    };
    locate(&branch.root, &mut pull)?;
    pull.unread = unread.filter(|_| matches!(pull.state, "Closed" | "Merged"));
    let report = checks::read_from(&branch.root, pull.remote, pull.number, Some(&pull.sha));
    let report = report.map(Report::from);
    Ok(View::Pull(Box::new(pull), report))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Failing,
    Action,
    Pending,
    Cancelled,
    Passing,
}

impl Status {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Failing => "Checks — failing",
            Self::Action => "Checks — action required",
            Self::Pending => "Checks — pending",
            Self::Cancelled => "Checks — cancelled",
            Self::Passing => "Checks — passing",
        }
    }

    pub(crate) fn color(self, p: &Palette) -> Color32 {
        match self {
            Self::Failing => p.destructive,
            Self::Action | Self::Pending => p.status_warning,
            Self::Cancelled => p.muted_foreground,
            Self::Passing => p.status_success,
        }
    }

    pub(super) fn paint(self, ui: &Ui, rect: egui::Rect, active: bool) {
        let p = theme::palette(ui.ctx());
        let center = rect.right_top() + egui::vec2(-8.5, 11.5);
        ui.painter().circle(
            center,
            3.5,
            self.color(&p),
            (1.0, if active { p.tab_active } else { p.frame() }),
        );
    }
}

fn status(summary: &checks::Summary) -> Option<Status> {
    if summary.failed > summary.cancelled {
        Some(Status::Failing)
    } else if summary.action_required > 0 {
        Some(Status::Action)
    } else if summary.pending > 0 {
        Some(Status::Pending)
    } else if summary.cancelled > 0 {
        Some(Status::Cancelled)
    } else if summary.passed > 0 {
        Some(Status::Passing)
    } else {
        None
    }
}

/// A cancellation is included in failed, and a check awaiting approval in pending.
fn breakdown(summary: &checks::Summary) -> String {
    [
        (summary.passed, "passing"),
        (summary.failed.saturating_sub(summary.cancelled), "failing"),
        (summary.cancelled, "cancelled"),
        (summary.action_required, "action required"),
        (
            summary.pending.saturating_sub(summary.action_required),
            "pending",
        ),
        (summary.neutral, "unresolved"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, label)| format!("{count} {label}"))
    .collect::<Vec<_>>()
    .join(" · ")
}

fn headline(summary: &checks::Summary) -> String {
    let counted = |n, one, many| format!("{n} {}", if n == 1 { one } else { many });
    match status(summary) {
        Some(Status::Failing) => counted(
            summary.failed - summary.cancelled,
            "check failing",
            "checks failing",
        ),
        Some(Status::Action) => counted(
            summary.action_required,
            "check needs action",
            "checks need action",
        ),
        Some(Status::Pending) => counted(summary.pending, "check pending", "checks pending"),
        Some(Status::Cancelled) => "Cancelled".into(),
        Some(Status::Passing) if summary.passed == summary.total => "All checks passing".into(),
        _ if summary.total == 0 => "No checks configured".into(),
        _ if summary.total == 1 => "1 unresolved check".into(),
        _ => format!("{} of {} checks passing", summary.passed, summary.total),
    }
}

fn park((shown, pane): (Shown, Box<Pulls>)) -> Option<(Shown, Box<Pulls>)> {
    pane.park().map(|pane| (shown, Box::new(pane)))
}

impl Checks {
    fn start(&mut self, ctx: &egui::Context) {
        if self.job.is_none()
            && let Some(branch) = self.branch.clone()
        {
            self.job = Some(Job::start(ctx, move || read(&branch)));
        }
    }

    /// Read again now, without the answer to an earlier question.
    pub(crate) fn restart(&mut self, ctx: &egui::Context) {
        self.job = None;
        self.pane_stale = true;
        self.start(ctx);
    }

    /// Switching branches drops the old worker's receiver before it can
    /// publish. Only a known open PR can trigger a read from another tab.
    fn update(&mut self, ctx: &egui::Context, branch: Option<Branch>, active: bool) {
        if self.branch != branch {
            // A commit or a new card must not close a question about the same checkout, nor
            // hide what became of a merge that was sent before it.
            let same =
                |old: &Branch, new: &Branch| (&old.root, &old.name) == (&new.root, &new.name);
            let kept = self.branch.as_ref().zip(branch.as_ref());
            let same = kept.is_some_and(|(old, new)| same(old, new));
            let mut parked = std::mem::take(&mut self.parked);
            let mut pane = self.pane.take();
            if !same {
                parked.extend(pane.take().and_then(park));
            }
            *self = Self {
                linking: self.linking.take().filter(|_| same),
                pane_stale: pane.is_some(),
                pane,
                parked,
                branch,
                ..Self::default()
            };
        }
        let Some(target) = &self.branch else {
            return;
        };
        let known = target.card_pull.is_some();
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            self.accept(result.unwrap_or_else(View::Failed));
        }
        if active || known {
            let every = if active { ACTIVE } else { BACKGROUND };
            let wait = self
                .observed
                .as_ref()
                .map_or(Duration::ZERO, |(at, _)| every.saturating_sub(at.elapsed()));
            if wait.is_zero() {
                self.start(ctx);
            } else {
                ctx.request_repaint_after(wait);
            }
        }
    }

    fn accept(&mut self, view: View) {
        let same = |old: &Pull, new: &Pull| {
            (&old.repo, old.number, &old.sha) == (&new.repo, new.number, &new.sha)
        };
        // A read that failed takes nothing off the screen.
        let since = self.unread.take().map(|(at, _)| at);
        let mut view = match (self.observed.take(), view) {
            (Some((at, View::Pull(old, Ok(report)))), View::Failed(error)) => {
                self.unread = Some((since.unwrap_or(at), error));
                View::Pull(old, Ok(report))
            }
            (Some((at, View::Pull(old, Ok(report)))), View::Pull(pull, Err(error)))
                if same(&old, &pull) =>
            {
                self.unread = Some((since.unwrap_or(at), error));
                View::Pull(pull, Ok(report))
            }
            (observed, view) => {
                self.observed = observed;
                view
            }
        };
        // Expanded rows survive a refresh only on the same review and head.
        // Steps can change while an entire run still says "in progress".
        if let Some((_, View::Pull(old, Ok(previous)))) = &mut self.observed
            && let View::Pull(pull, Ok(current)) = &mut view
            && same(old, pull)
        {
            for row in previous.rows.iter_mut().filter(|r| r.details.is_some()) {
                if let Some(next) = current.rows.iter_mut().find(|next| {
                    (next.kind, next.id, next.workflow) == (row.kind, row.id, row.workflow)
                }) {
                    next.details = if unfinished(next.status)
                        || row.status != next.status
                        || row.completed != next.completed
                    {
                        Some(details::Details::Requested)
                    } else {
                        row.details.take()
                    };
                }
            }
        }
        if let View::Pull(pull, report) = &view {
            let previous = self.seen.take();
            let mut checks = match (report, &previous) {
                (Ok(report), _) => report
                    .rows
                    .iter()
                    .map(|row| match unfinished(row.status) {
                        true => (row.kind, row.id, "pending"),
                        false => (row.kind, row.id, row.status),
                    })
                    .collect(),
                // Checks that could not be read are not checks that changed.
                (Err(_), Some(seen)) => seen.checks.clone(),
                (Err(_), None) => vec![],
            };
            checks.sort_unstable();
            let seen = Seen {
                updated: pull.updated.clone(),
                auto_merge: pull.auto_merge,
                checks,
            };
            let changed = previous.is_some_and(|previous| previous != seen);
            if let Some((_, pane)) = &self.pane {
                self.pane_stale |= changed || pane.differs(&pull.sha, pull.state);
            }
            self.seen = Some(seen);
        }
        self.observed = Some((Instant::now(), view));
        self.conflicts.again();
    }

    /// The checkout whose branch has no pull request, and none that the user unlinked.
    fn without_pull(&self) -> Option<&Path> {
        let branch = self.branch.as_ref()?;
        let hidden = branch.link.as_ref().is_some_and(|link| link.hidden);
        let none = matches!(self.observed, Some((_, View::NoPull(_)))) && !hidden;
        none.then_some(&branch.root)
    }

    pub(crate) fn for_card(
        &self,
        workspace: &ruca_workspace::Workspace,
        repo: Option<&str>,
        number: u64,
    ) -> Option<Status> {
        let branch = self.branch.as_ref()?;
        if branch.root != workspace.path
            || Some(&branch.name) != workspace.branch.as_ref()
            || branch.head != workspace.head
        {
            return None;
        }
        match &self.observed {
            Some((_, View::Pull(pull, Ok(report))))
                if pull.number == number
                    && repo.is_none_or(|repo| repo.eq_ignore_ascii_case(&pull.repo)) =>
            {
                status(&report.summary)
            }
            _ => None,
        }
    }

    fn indicator(&self) -> Option<Status> {
        match &self.observed {
            Some((_, View::Pull(_, Ok(report)))) => status(&report.summary),
            _ => None,
        }
    }
}

impl Desktop {
    pub(super) fn checks_status(&mut self, ctx: &egui::Context) -> Option<Status> {
        let active = self.activity == Activity::Checks;
        if !self.is_git()
            || (!active
                && self
                    .settings
                    .activity_hidden
                    .iter()
                    .any(|id| id == "checks"))
        {
            self.checks.update(ctx, None, false);
            return None;
        }
        let workspace = self.workspace.as_ref()?;
        let current = self.workspaces.iter().find(|w| w.path == *workspace);
        let branch = current.and_then(|w| {
            let name = w.branch.as_deref().filter(|name| !name.is_empty())?;
            let project = self.project.as_ref()?;
            Some(self.checked_branch(&project.path, w, name))
        });
        self.checks.update(ctx, branch, active);
        self.checks.indicator()
    }

    pub(crate) fn attached_checks(
        &mut self,
        ctx: &egui::Context,
        item: &ruca_workspace::folders::AttachedWorktree,
    ) -> Option<Status> {
        let ws = &item.workspace;
        let name = ws.branch.as_deref();
        let branch = name.map(|name| self.checked_branch(&item.project.path, ws, name));
        self.checks.update(ctx, branch, true);
        self.checks.indicator()
    }

    fn checked_branch(&self, project: &Path, ws: &ruca_workspace::Workspace, name: &str) -> Branch {
        let reviews = self.listings.get(project).map(|listing| &*listing.pulls);
        let link = self.pull_link(&ws.path).cloned();
        Branch {
            root: ws.path.clone(),
            name: name.to_owned(),
            head: ws.head.clone(),
            card_pull: crate::sidebar::workspace_pull(reviews, Some(name), link.as_ref())
                .map(|chosen| (chosen.repo.map(str::to_owned), chosen.number)),
            link,
            removable: !ws.is_main
                && (self.project.as_ref())
                    .is_some_and(|open| open.path == project && open.kind == ProjectKind::Git),
        }
    }

    /// Stores a link or unlink for the checkout the panel showed when it was chosen.
    fn link_pull(&mut self, ctx: &egui::Context, root: &Path, link: PullLink) {
        let owner = self.listed_owner(root);
        let Some((project, workspace)) = owner.map(|(p, w)| (p.clone(), w.clone())) else {
            self.error =
                Some("The workspace is no longer available, so its link did not change.".into());
            return;
        };
        match self.store.set_pull_link(&project, &workspace, link) {
            Ok(()) => {
                self.reload_metadata(&project);
                // A linked pull request that no list names is read with the next one.
                self.refresh_after_pull(ctx, &project.path);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    /// `attached` is the checkout of a folder workspace that the panel is about.
    pub(crate) fn checks_panel(
        &mut self,
        ui: &mut Ui,
        attached: Option<&AttachedWorktree>,
    ) -> Option<Activation> {
        // The form for a pull request is Source Control's, and so is what it starts from.
        let without = self.checks.without_pull().map(Path::to_owned);
        if let Some(root) = &without {
            if attached.is_some() {
                self.review.turn_to(attached);
            }
            self.share_known_pulls(root);
        }
        let mut asked = None;
        let url = self.checks.show(ui, |ui| {
            if let Some(root) = &without {
                asked = self.review.offer_pull(ui, root);
            }
        });
        if without.is_some() && attached.is_some() {
            self.review.turn_to(None);
        }
        if let Some(url) = url
            && let Err(e) = self.browser.open(&url, ui.ctx())
        {
            self.error = Some(e.to_string());
        }
        if let Some(link) = self.checks.chosen.take()
            && let Some(root) = self
                .checks
                .branch
                .as_ref()
                .map(|branch| branch.root.clone())
        {
            self.link_pull(ui.ctx(), &root, link);
        }
        let profile = self.store.profile_dir();
        self.checks.conflicts.fetch_wanted(ui.ctx(), profile);
        if std::mem::take(&mut self.checks.delete)
            && let Some(root) = self.checks.branch.as_ref().map(|b| b.root.clone())
            && !self.deletes(&root)
        {
            self.error = None;
            self.look_before_deleting(ui.ctx(), root);
        }
        if let Some((file, line)) = self.checks.place.take()
            && let Some(root) = self.checks.branch.as_ref().map(|branch| &branch.root)
        {
            match workspace_file(root, &file) {
                Some(path) => {
                    let line = line.and_then(|line| usize::try_from(line).ok());
                    self.reveal_line = line.map(|line| (path.clone(), line));
                    return Some(Activation::File(path));
                }
                None => {
                    crate::toast::info(ui.ctx(), format!("{file} is not in this workspace."));
                }
            }
        }
        let help = self.checks.help.take().map(Box::new);
        help.map(Activation::ReviewHelp).or(asked)
    }
}

/// A comment's path comes from GitHub, so it must stay inside the workspace.
fn workspace_file(root: &Path, file: &str) -> Option<PathBuf> {
    let inside = Path::new(file)
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    let path = root.join(file);
    ruca_workspace::reach::answers(root).ok()?;
    // A link can lead out of the workspace, as can a folder above the file.
    let real = canonical_path(&path).ok()?;
    let contained = real.starts_with(canonical_path(root).ok()?);
    (inside && contained && real.is_file()).then_some(path)
}

impl Checks {
    /// `offer` draws the way to a new pull request, for a branch that has none.
    fn show(&mut self, ui: &mut Ui, offer: impl FnOnce(&mut Ui)) -> Option<String> {
        let p = theme::palette(ui.ctx());
        let loading = self.job.is_some();
        let mut refresh = controls::bar(ui, 28.0, 12.0, p.sidebar, |ui| {
            controls::category(ui, "Checks");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if loading {
                    ui.add(crate::motion::Spinner::new().size(13.0));
                }
                ui.add_enabled_ui(!loading && self.branch.is_some(), |ui| {
                    controls::small_icon_button(ui, Icon::Refresh, "Refresh checks").clicked()
                })
                .inner
            })
            .inner
        });
        let Some(branch) = &self.branch else {
            controls::empty_state(ui, "Check out a branch to see pull request checks.");
            return None;
        };
        if let Some(linking) = &mut self.linking {
            let (link, stay) = linking.show(ui.ctx(), &branch.root);
            self.chosen = link;
            if !stay {
                self.linking = None;
            }
        }
        let mut choice = None;
        let mut open = None;
        if let Some((_, View::Pull(pull, _))) = &self.observed {
            let shown = (pull.repo.clone(), pull.number);
            if self.pane.as_ref().is_none_or(|(old, _)| *old != shown) {
                self.parked.extend(self.pane.take().and_then(park));
                let kept = self
                    .parked
                    .iter()
                    .position(|(old, pane)| *old == shown && pane.path == branch.root);
                self.pane = Some(match kept {
                    Some(at) => self.parked.swap_remove(at),
                    None => {
                        let repo = Some(&*pull.repo);
                        let pane = Pulls::opened(&branch.root, repo, pull.number, ui.ctx());
                        (shown, Box::new(pane))
                    }
                });
                self.pane_stale = false;
            } else if self.pane_stale
                && let Some((_, pane)) = &mut self.pane
            {
                self.pane_stale = !pane.reread(ui.ctx());
            }
        }
        egui::ScrollArea::vertical()
            .id_salt(("checks-panel", &branch.root, &branch.name))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 5.0;
                        match &mut self.observed {
                            None => controls::empty_state(ui, "Checking pull request status…"),
                            Some((_, View::NoPull(unread))) => {
                                match branch.link.as_ref().filter(|link| link.hidden) {
                                    Some(link) => {
                                        if link::unlinked(ui, link.number) {
                                            choice = Some(Choice::Store(PullLink {
                                                hidden: false,
                                                ..link.clone()
                                            }));
                                        }
                                        for (repo, number) in &link.also_hidden {
                                            let again = format!("Link PR #{number}");
                                            let again = controls::ghost_button(ui, true, &again);
                                            if again.on_hover_text(repo).clicked() {
                                                choice = Some(Choice::Store(PullLink {
                                                    repo: repo.clone(),
                                                    number: *number,
                                                    ..Default::default()
                                                }));
                                            }
                                        }
                                    }
                                    None => {
                                        controls::empty_state(ui, "No pull request found for this branch.");
                                        if let Some(why) = unread {
                                            ui.weak(why);
                                        }
                                        offer(ui);
                                    }
                                }
                                let label = match &branch.link {
                                    Some(_) => "Link another PR",
                                    None => "Link PR",
                                };
                                if controls::ghost_button(ui, true, label).clicked() {
                                    choice = Some(Choice::Ask);
                                }
                            }
                            Some((_, View::Failed(error))) => {
                                refresh |= error_state(ui, error, loading);
                                if let Some(link) = branch.link.as_ref().filter(|link| !link.hidden)
                                    && link::unlink_item(ui, link.number)
                                {
                                    choice = Some(Choice::Store(PullLink {
                                        hidden: true,
                                        ..link.clone()
                                    }));
                                }
                            }
                            Some((_, View::Pull(pull, result))) => {
                                let mut links = Links::default();
                                let pane = self.pane.as_mut().map(|(_, pane)| &mut **pane);
                                choice = pull_header(ui, branch, pull, pane, &mut open);
                                if let Some(why) = &pull.unread {
                                    ui.weak(why);
                                }
                                if let Some((_, pane)) = &mut self.pane {
                                    let page = ui.push_id(pull.number, |ui| pane.sidebar_actions(ui));
                                    open = page.inner.or(open.take());
                                    let conflict = pane.conflict().filter(|c| {
                                        c.revision.head == pull.sha && matches!(pull.state, "Open" | "Draft")
                                    });
                                    if let Some(conflict) = conflict {
                                        let local = branch.head.as_deref();
                                        let (help, again) = self.conflicts.show(ui, &branch.root, local, pull, &conflict);
                                        self.help = help;
                                        self.pane_stale |= again;
                                    }
                                }
                                // With other commits than the merged ones the work goes on here.
                                if pull.state == "Merged"
                                    && branch.removable
                                    && branch.head.as_ref() == Some(&pull.sha)
                                    && controls::ghost_button(ui, true, "Delete workspace")
                                        .on_hover_text("Shows what would be deleted and asks first.")
                                        .clicked()
                                {
                                    self.delete = true;
                                }
                                match result {
                                    Err(error) => refresh |= error_state(ui, error, loading),
                                    Ok(report) => {
                                        if let Some((at, error)) = &self.unread {
                                            refresh |= outdated(ui, *at, error, loading);
                                        }
                                        if let Some(url) = pull.url.as_deref()
                                            && matches!(pull.state, "Open" | "Draft")
                                            && report.rows.iter().any(|row| matches!(row.status, "failure" | "timed_out"))
                                            && controls::ghost_button(ui, !loading, "Fix checks with AI")
                                                .on_hover_text(crate::pulls::actions::FIX_CHECKS)
                                                .clicked()
                                        {
                                            let prompt = crate::pulls::actions::failure_prompt(
                                                report.rows.iter().map(|r| (r.name.as_str(), r.status))
                                            );
                                            self.help = crate::pulls::actions::Request::sidebar(
                                                url, pull.number, &pull.sha, &pull.head, &pull.title, prompt
                                            ).map(|request| request.with_logs(report.rows.iter().map(|r| {
                                                (r.name.as_str(), r.status, r.kind, r.id, r.workflow)
                                            })));
                                            if self.help.is_none() {
                                                crate::toast::info(ui.ctx(), "Refresh the pull request to verify its GitHub link.");
                                            }
                                        }
                                        report.show(ui, branch, pull, &mut open);
                                    }
                                }
                                if let Some((_, pane)) = &mut self.pane {
                                    ui.separator();
                                    let place = ui
                                        .push_id(pull.number, |ui| {
                                            pane.sidebar_comments(ui, &mut links)
                                        })
                                        .inner;
                                    self.place = place;
                                    if links.help.is_some() {
                                        self.help = links.help;
                                    }
                                }
                            }
                        }
                    });
            });
        match choice {
            Some(Choice::Store(link)) => self.chosen = Some(link),
            Some(Choice::Ask) => self.linking = Some(Default::default()),
            None => {}
        }
        if refresh {
            self.pane_stale = true;
            self.start(ui.ctx());
        }
        open
    }
}

enum Choice {
    Ask,
    Store(PullLink),
}

fn error_state(ui: &mut Ui, error: &io::Error, loading: bool) -> bool {
    let title = match error.kind() {
        io::ErrorKind::PermissionDenied => "GitHub access required",
        io::ErrorKind::InvalidInput => "Checks unavailable",
        _ => "Could not load checks",
    };
    let p = theme::palette(ui.ctx());
    ui.label(RichText::new(title).size(13.0).strong());
    ui.label(
        RichText::new(error.to_string())
            .size(12.0)
            .color(p.muted_foreground),
    );
    if ruca_workspace::github::sign_in_helps(error) {
        crate::settings::github_way(ui);
    } else if error.kind() == io::ErrorKind::PermissionDenied {
        ui.small("Check the selected GitHub account and its repository access.");
    }
    controls::ghost_button(ui, !loading, "Retry").clicked()
}

/// Above checks that could not be read again. True to try once more.
pub(crate) fn outdated(ui: &mut Ui, at: Instant, error: &io::Error, loading: bool) -> bool {
    let read = crate::blame::ago(at.elapsed().as_secs() as i64);
    ui.colored_label(
        theme::palette(ui.ctx()).destructive,
        format!("Could not refresh the checks. They were read {read}."),
    );
    ui.weak(error.to_string());
    controls::ghost_button(ui, !loading, "Retry").clicked()
}

fn pull_header(
    ui: &mut Ui,
    branch: &Branch,
    pull: &Pull,
    pane: Option<&mut Pulls>,
    open: &mut Option<String>,
) -> Option<Choice> {
    let mut choice = None;
    let p = theme::palette(ui.ctx());
    let ink = match pull.state {
        "Open" => p.status_success,
        "Closed" => p.destructive,
        "Merged" => {
            if p.dark {
                Color32::from_rgb(192, 132, 252)
            } else {
                Color32::from_rgb(126, 34, 206)
            }
        }
        _ => p.muted_foreground,
    };
    ui.horizontal(|ui| {
        ui.add(icons::widget(
            Icon::GitPullRequest,
            14.0,
            p.muted_foreground,
        ));
        let number = format!("#{}", pull.number);
        if let Some(url) = &pull.url {
            if ui.link(number).on_hover_text("Open on GitHub").clicked() {
                *open = Some(url.clone());
            }
        } else {
            ui.label(number);
        }
        controls::card(
            theme::mix(ink, 0.10, p.sidebar),
            theme::mix(ink, 0.26, p.sidebar),
        )
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(pull.state).size(10.5).strong().color(ink))
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let more = controls::small_icon_button(ui, Icon::Ellipsis, "More PR actions");
            egui::Popup::menu(&more).show(|ui| {
                if controls::menu_item(ui, Icon::named("Link"), "Link another PR").clicked() {
                    choice = Some(Choice::Ask);
                }
                if link::unlink_item(ui, pull.number) {
                    choice = Some(Choice::Store(PullLink {
                        repo: pull.repo.clone(),
                        number: pull.number,
                        hidden: true,
                        ..Default::default()
                    }));
                }
                if let Some(pane) = pane {
                    pane.close_item(ui);
                }
            });
        });
    });
    if pull.named {
        let place = format!("In {}", pull.repo);
        ui.add(egui::Label::new(RichText::new(&place).size(11.0).weak()).truncate())
            .on_hover_text(place);
    }
    ui.label(RichText::new(&pull.title).size(13.0).strong());
    let refs = format!("{} → {} · {}", pull.head, pull.base, &pull.sha[..7]);
    ui.add(egui::Label::new(RichText::new(&refs).size(11.0).weak()).truncate())
        .on_hover_text(refs);
    if branch.head.as_deref().is_some_and(|sha| sha != pull.sha) {
        ui.small("These checks are for a different commit than your local HEAD.");
    }
    choice
}

impl Report {
    fn show(&mut self, ui: &mut Ui, branch: &Branch, pull: &Pull, open: &mut Option<String>) {
        let p = theme::palette(ui.ctx());
        let color = status(&self.summary).map_or(p.muted_foreground, |s| s.color(&p));
        ui.add_space(3.0);
        ui.label(
            RichText::new(headline(&self.summary))
                .size(12.5)
                .color(color)
                .strong(),
        );
        if self.rows.is_empty() {
            return;
        }
        ui.label(RichText::new(breakdown(&self.summary)).size(11.5).weak());
        ui.separator();
        ui.spacing_mut().item_spacing.y = 2.0;
        let id = ui
            .id()
            .with(("visible-checks", &branch.root, pull.number, &pull.sha));
        let visible = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(PAGE);
        for row in self.rows.iter_mut().take(visible) {
            ui.push_id((pull.number, &pull.sha, row.kind, row.id), |ui| {
                row.show(ui, branch, pull, open);
            });
        }
        if visible < self.rows.len() {
            let more = PAGE.min(self.rows.len() - visible);
            if ui.button(format!("Show {more} more")).clicked() {
                ui.data_mut(|d| d.insert_temp(id, visible + more));
            }
        }
    }
}
