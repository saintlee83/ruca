pub(crate) mod actions;
mod badges;
mod conversation;
mod create;
mod detail;
pub(crate) mod edit;
mod files;
mod lifecycle;
pub(crate) use lifecycle::Conflict;
mod line_comment;
mod marks;
mod merge;
mod people;
mod picks;
mod replies;
mod row;
mod runs;
mod sidebar;
mod stack;

use crate::controls::{self, RowFill};
use crate::issues::{search::Search, table};
use crate::job::Job;
use crate::theme;
pub(crate) use create::Writing;
#[cfg(test)]
pub(crate) use create::tests::offline;
use eframe::egui::{self, Margin, pos2};
#[cfg(test)]
pub(crate) use picks::tests::{chosen, taken};
pub(crate) use picks::{Held, Taken};
use ruca_workspace::github::work_items::tasks::{Kind, Page};
use ruca_workspace::{
    accounts::Access,
    github::{PullAction, PullRequest, checks, pull_action, pull_details, push_create::Repository},
    index::{GitInspect, inspect_git},
};
use std::path::{Path, PathBuf};

/// A pull request being written.
#[derive(Default)]
struct Draft {
    /// The checked-out branch, which the pull request offers.
    head: String,
    base: String,
    title: String,
    body: String,
    draft: bool,
    /// Set for a form that pushes the branch when GitHub does not have it.
    pushed: Option<create::Pushed>,
    offer: create::Offer,
    writer: create::Writer,
}

/// From `git branch --list`: the checked-out branch, and the usual trunk when the
/// repository has one that is another branch. The trunk is a guess the form lets one change.
fn draft_branches(listing: &str) -> Option<(String, String)> {
    let name = |line: &str| line.get(2..)?.split_whitespace().next().map(str::to_owned);
    let head = listing
        .lines()
        .find(|line| line.starts_with("* "))
        .and_then(name)
        .filter(|head| !head.starts_with('('))?;
    let names: Vec<_> = listing.lines().filter_map(name).collect();
    let base = ["main", "master", "develop"]
        .into_iter()
        .find(|trunk| *trunk != head && names.iter().any(|name| name == trunk));
    Some((head, base.unwrap_or_default().to_owned()))
}

/// "3 passed, 1 failed, 2 pending" for the counts that are not zero.
pub(crate) fn summarize(summary: &checks::Summary) -> String {
    // The report counts cancellations as failures and approval waits as pending.
    let failed = summary.failed.saturating_sub(summary.cancelled);
    let pending = summary.pending.saturating_sub(summary.action_required);
    let counts = [
        (summary.passed, "passed"),
        (failed, "failed"),
        (pending, "pending"),
        (summary.cancelled, "cancelled"),
        (summary.action_required, "waiting for action"),
        (summary.neutral, "neutral"),
    ];
    let parts: Vec<_> = counts
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!("{count} {what}"))
        .collect();
    if parts.is_empty() {
        "No checks".into()
    } else {
        parts.join(", ")
    }
}

struct Row {
    author: String,
    updated: String,
    repo: Option<String>,
    head: Option<String>,
    fork: bool,
    number: u64,
    title: String,
    detail: String,
    /// None in a list that offers no edits.
    people: Option<people::Listed>,
}

impl table::Item for Row {
    fn data(&self) -> table::Data<'_> {
        table::Data {
            number: self.number,
            title: &self.title,
            detail: &self.detail,
            author: &self.author,
            updated: &self.updated,
        }
    }
}

impl From<PullRequest> for Row {
    fn from(pull: PullRequest) -> Self {
        Self {
            author: String::new(),
            updated: String::new(),
            repo: None,
            head: None,
            fork: false,
            number: pull.number,
            title: pull.title,
            detail: format!("{} → {}", pull.head_ref_name, pull.base_ref_name),
            people: None,
        }
    }
}

impl Row {
    /// GitHub's search endpoint returns author and status but omits branch names.
    /// Keep the branch pair when listing open PRs through the pulls endpoint.
    fn task(item: &serde_json::Value, access: &Option<Box<Access>>) -> Option<Self> {
        let detail = match (item["head"]["ref"].as_str(), item["base"]["ref"].as_str()) {
            (Some(head), Some(base)) => format!("{head} → {base}"),
            _ => {
                let state = if item["pull_request"]["merged_at"].is_string() {
                    "Merged"
                } else if item["state"] == "closed" {
                    "Closed"
                } else if item["draft"] == true {
                    "Draft"
                } else {
                    "Open"
                };
                match item["user"]["login"].as_str() {
                    Some(author) => format!("{state} · @{author}"),
                    None => state.into(),
                }
            }
        };
        let repo = item["base"]["repo"]["full_name"].as_str().or_else(|| {
            item["repository_url"]
                .as_str()?
                .strip_prefix("https://api.github.com/repos/")
        });
        Some(Self {
            author: item["user"]["login"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            updated: item["updated_at"].as_str().unwrap_or_default().to_owned(),
            repo: repo.map(str::to_owned),
            head: item["head"]["sha"].as_str().map(str::to_owned),
            fork: repo
                .zip(item["head"]["repo"]["full_name"].as_str())
                .is_none_or(|(base, head)| !base.eq_ignore_ascii_case(head)),
            number: item["number"].as_u64()?,
            title: item["title"].as_str()?.to_owned(),
            detail,
            people: people::Listed::from_item(item, access),
        })
    }

    fn summary(&self) -> String {
        match &self.people {
            Some(people) => people.summary(&self.detail),
            None => self.detail.clone(),
        }
    }
}

#[derive(Default)]
pub(super) struct Pulls {
    on_return: crate::github_refresh::OnReturn,
    pub path: PathBuf,
    rows: Vec<Row>,
    /// Changes shows only the first page of the open pull requests.
    more: bool,
    order: table::Order,
    quiet: bool,
    badges: badges::Page,
    open_checks: Option<u64>,
    /// Changes keeps its existing open-pull list, without the Tasks search controls.
    pub(crate) search: Option<Search>,
    detail: Option<detail::Detail>,
    /// The dialog that a row of the list opened.
    of_row: Option<row::Dialog>,
    /// The repository of the pull request to read, for its number alone can mean origin's or
    /// upstream's. Origin's without one.
    expected: Option<String>,
    viewed: files::Viewed,
    draft: Option<Draft>,
    submission: Option<create::Submission>,
    /// The pass this was last drawn in, and a page to open in the browser.
    shown: u64,
    browse: Option<String>,
    pending: Option<Job<Reply>>,
    error: Option<std::io::Error>,
    /// Only reads can be repeated after an error. In particular, never replay Create.
    read: Option<Read>,
    /// The rows were not read, or not since a pull request was created, merged or changed here.
    list_stale: bool,
    #[cfg(test)]
    sender: Option<merge::Sender>,
    #[cfg(test)]
    change_sender: Option<lifecycle::Sender>,
}

#[derive(Clone, Copy)]
enum Read {
    List,
    Pull(u64),
    ReturnToPull(u64),
}

enum Reply {
    List(pull_details::Open),
    Tasks(Page),
    Pull(Box<pull_details::Header>),
    /// The branch and the subject of its last commit, to start a pull request from.
    Draft(Box<Draft>),
    /// The same for the other repository, which takes the texts of the form on screen.
    Into(Box<Draft>),
    /// The branch has this open pull request already, in this repository.
    Open(String, u64),
    Created(String, u64),
    /// The outcome of a merge or state change, which is never sent again from here.
    Merge(std::io::Result<()>),
}

impl Pulls {
    pub fn open(path: &Path, ctx: &egui::Context) -> Self {
        Self::new(path, ctx, None)
    }
    pub fn tasks(path: &Path, ctx: &egui::Context, search: Search) -> Self {
        Self::new(path, ctx, Some(search))
    }
    pub(crate) fn selected_task(
        path: &Path,
        item: &serde_json::Value,
        access: &Option<Box<Access>>,
        ctx: &egui::Context,
    ) -> Option<Self> {
        let row = Row::task(item, access)?;
        let (repo, number) = (row.repo.clone(), row.number);
        let mut pulls = Self::unloaded_tasks(path);
        pulls.rows.push(row);
        pulls.turn_to(repo, number, ctx);
        Some(pulls)
    }

    pub(crate) fn unavailable(&self) -> bool {
        self.detail.is_none() && self.error.is_some()
    }
    pub(crate) fn back_to_list(&self) -> bool {
        self.detail.is_none() && self.pending.is_none() && self.error.is_none()
    }
    pub(crate) fn list_stale(&self) -> bool {
        self.list_stale
    }

    pub(crate) fn unloaded_tasks(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            search: Some(Search::new(Kind::PullRequest)),
            ..Default::default()
        }
    }
    /// A new pull request being written, or a write that still has to report.
    pub(crate) fn holds_work(&self) -> bool {
        self.draft.is_some() || self.submitting() || self.pending.is_some() && self.read.is_none()
    }
    /// Keeps only a page with unfinished work while another workspace is shown.
    pub(crate) fn park(mut self) -> Option<Self> {
        self.list_stale = true;
        self.holds_work().then_some(self)
    }
    /// What is left of the page of a removed project: a write that still has to report, then
    /// its failure. True once there is nothing more to say.
    pub(crate) fn detached(&mut self, ui: &mut egui::Ui) -> bool {
        if self.read.is_some() {
            return true;
        }
        self.poll_submission(ui.ctx());
        if let Some(reply) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            match reply {
                Ok(Reply::Merge(Err(error))) | Err(error) => self.error = Some(error),
                Ok(_) => self.error = None,
            }
        }
        let waiting = self.busy();
        if !waiting && self.error.is_none() {
            return true;
        }
        let mut close = false;
        egui::Frame::new().inner_margin(12).show(ui, |ui| {
            ui.heading("Project removed");
            if let Some(detail) = self.acting() {
                let rev = detail.revision();
                ui.label(format!("{} #{}", rev.repo, rev.number));
            }
            if let Some(error) = self.error.as_ref().filter(|_| !waiting) {
                ui.colored_label(theme::palette(ui.ctx()).destructive, error.to_string());
                close = controls::ghost_button(ui, true, "Close").clicked();
            } else {
                crate::motion::spinner(ui);
                ui.label("Waiting for GitHub to confirm the submitted change…");
            }
        });
        close
    }
    #[cfg(test)]
    pub(crate) fn drafting(path: &Path, title: &str) -> Self {
        let mut pulls = Self::unloaded_tasks(path);
        pulls.draft = Some(Draft {
            title: title.into(),
            ..Default::default()
        });
        pulls
    }
    /// A page of owner/repo #7 with a merge that ends as `reply` says.
    #[cfg(test)]
    pub(crate) fn merging(
        path: &Path,
        ctx: &egui::Context,
        reply: std::sync::mpsc::Receiver<std::io::Result<()>>,
    ) -> Self {
        let mut pulls = Self::unloaded_tasks(path);
        pulls.detail = Some(detail::tests::sample('a'));
        pulls.write(
            "Merged".into(),
            "Not confirmed".into(),
            None,
            ctx,
            move |_| reply.recv().unwrap(),
        );
        pulls
    }
    #[cfg(test)]
    pub(crate) fn draft_title(&self) -> Option<&str> {
        self.draft.as_ref().map(|draft| draft.title.as_str())
    }
    pub(crate) fn submit_palette(&mut self, ctx: &egui::Context, text: String) -> bool {
        // Only reads can be replaced. A write in progress still has to report.
        if self.holds_work() {
            return false;
        }
        self.detail = None;
        if self
            .search
            .as_mut()
            .is_some_and(|search| search.apply(text))
        {
            self.load(Read::List, ctx);
        }
        true
    }

    pub(crate) fn palette_rows(&self) -> impl Iterator<Item = (&str, u64, &str)> {
        self.rows
            .iter()
            .filter(|_| !self.busy())
            .filter_map(|r| Some((r.repo.as_deref()?, r.number, r.title.as_str())))
    }

    pub(crate) fn jump_to(&mut self, ctx: &egui::Context, repo: &str, n: u64) -> bool {
        if !self.can_refresh()
            || !self
                .palette_rows()
                .any(|(repository, number, _)| repository == repo && number == n)
        {
            return false;
        }
        if self.detail.as_ref().is_none_or(|d| {
            d.revision().number != n || !d.revision().repo.eq_ignore_ascii_case(repo)
        }) {
            self.turn_to(Some(repo.to_owned()), n, ctx);
        }
        true
    }
    /// Opens the page of another pull request.
    fn turn_to(&mut self, repo: Option<String>, number: u64, ctx: &egui::Context) {
        self.detail = None;
        self.expected = repo;
        self.load(Read::Pull(number), ctx);
    }
    #[cfg(test)]
    pub(crate) fn set_rows(&mut self, rows: &[serde_json::Value]) {
        self.rows = (rows.iter())
            .filter_map(|item| Row::task(item, &None))
            .collect();
    }
    fn new(path: &Path, ctx: &egui::Context, search: Option<Search>) -> Self {
        let mut pane = Self {
            path: path.to_owned(),
            search,
            ..Self::default()
        };
        pane.load(Read::List, ctx);
        pane
    }
    fn load(&mut self, read: Read, ctx: &egui::Context) {
        self.quiet = false;
        if matches!(read, Read::List) {
            self.badges = Default::default();
            self.open_checks = None;
            self.list_stale = false;
        }
        self.on_return.started(ctx);
        self.error = None;
        self.read = Some(read);
        let path = self.path.clone();
        let request = self.search.as_ref().map(Search::request);
        let repo = match read {
            Read::List => None,
            Read::Pull(_) | Read::ReturnToPull(_) => self
                .detail
                .as_ref()
                .map(|detail| detail.revision().repo.clone())
                .or_else(|| self.expected.clone()),
        };
        self.pending = Some(Job::start(ctx, move || match read {
            Read::List => match request {
                Some((query, page)) => query.read(&path, page).map(Reply::Tasks),
                None => pull_details::list(&path).map(Reply::List),
            },
            Read::Pull(number) | Read::ReturnToPull(number) => {
                pull_details::Header::read(&path, number, repo.as_deref())
                    .map(|header| Reply::Pull(Box::new(header)))
            }
        }));
    }

    /// Reads what a new pull request starts from: the checked-out branch and its last commit.
    fn start_draft(&mut self, ctx: &egui::Context) {
        self.error = None;
        self.read = None;
        let path = self.path.clone();
        self.pending = Some(Job::start(ctx, move || {
            // In a fork the form is the one that names where the pull request goes.
            if !matches!(Repository::upstream(&path), Ok(None)) {
                return create::begin(&path);
            }
            let branches = inspect_git(&path, GitInspect::Branches)?;
            let (head, base) = draft_branches(&branches.text)
                .ok_or_else(|| std::io::Error::other("Check out a branch to offer."))?;
            let last = GitInspect::History {
                limit: 1,
                skip: 0,
                path: None,
            };
            // The log line runs the author into the subject; the commit itself sets the
            // message apart, indented under its headers.
            let log = inspect_git(&path, last)?;
            let commit = log.text.split(' ').next().unwrap_or_default();
            let shown = GitInspect::CommitDiff { commit, path: None };
            let shown = inspect_git(&path, shown)?;
            let subject = shown
                .text
                .lines()
                .find_map(|line| line.strip_prefix("    "));
            let title = subject.unwrap_or_default().trim().to_owned();
            let form = Draft::opening(&path, "origin", &base);
            Ok(Reply::Draft(Box::new(Draft {
                head,
                offer: create::Offer::beside(&base),
                base,
                title,
                ..form
            })))
        }));
    }

    fn create(&mut self, ctx: &egui::Context) {
        if self.submit(ctx) {
            return;
        }
        let Some(draft) = &self.draft else { return };
        self.error = None;
        self.read = None;
        let path = self.path.clone();
        let (head, base) = (draft.head.clone(), draft.base.trim().to_owned());
        let (title, body) = (draft.title.trim().to_owned(), draft.body.clone());
        let as_draft = draft.draft;
        self.pending = Some(Job::start(ctx, move || {
            let action = PullAction::Create {
                head: &head,
                head_repo: None,
                base: &base,
                title: &title,
                body: &body,
                draft: as_draft,
            };
            let created = pull_action(&path, action)?;
            let repo = created["base"]["repo"]["full_name"].as_str();
            let number = created.get("number").and_then(|n| n.as_u64());
            number
                .map(|number| Reply::Created(repo.unwrap_or_default().to_owned(), number))
                .ok_or_else(|| std::io::Error::other("GitHub did not name the pull request."))
        }));
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some() || self.submitting()
    }
    pub fn can_refresh(&self) -> bool {
        !self.busy() && self.draft.is_none()
    }
    /// Whether the changed files of a pull request are shown.
    pub fn shows_files(&self) -> bool {
        self.draft.is_none() && self.detail.as_ref().is_some_and(|open| open.shows_files())
    }
    /// The Tasks filter only applies to list rows. Keep it when inspecting a diff.
    pub fn search(&mut self) -> Option<&mut Search> {
        if self.detail.is_none() && self.draft.is_none() {
            self.search.as_mut()
        } else {
            None
        }
    }
    /// Reads the open pull request again, or the list when none is open.
    pub fn reload(&mut self, ctx: &egui::Context) {
        let read = self
            .detail
            .as_ref()
            .map_or(Read::List, |detail| Read::Pull(detail.revision().number));
        self.load(read, ctx);
    }
    fn left_queue(&self) -> bool {
        (self.detail.as_ref()).is_some_and(|detail| detail.lifecycle.left_queue)
    }
    fn refresh_on_return(&mut self, ctx: &egui::Context) -> bool {
        // A new header replaces every tab, including any not currently on screen.
        // An open dialog would close for as long as the read takes.
        if !(self.left_queue() || self.on_return.due(ctx))
            || !self.can_refresh()
            || self.error.is_some()
            || ctx.memory(|m| m.top_modal_layer().is_some())
        {
            return false;
        }
        self.detail
            .as_mut()
            .is_none_or(|detail| detail.ready_for_refresh(ctx))
    }

    /// Takes in a finished read or write. True when the next one began at once.
    fn receive(&mut self, ctx: &egui::Context) -> bool {
        if let Some(reply) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            self.quiet = false;
            ctx.request_repaint();
            match reply {
                Ok(Reply::List(open)) => {
                    self.more = open.more;
                    self.rows = open
                        .rows
                        .into_iter()
                        .map(|pull| Row {
                            repo: Some(open.repo.clone()),
                            ..Row::from(pull)
                        })
                        .collect()
                }
                Ok(Reply::Tasks(page)) => {
                    if let Some(search) = &mut self.search {
                        search.loaded(&page);
                    }
                    let row = |item| Row::task(item, &page.access);
                    self.rows = page.rows.iter().filter_map(row).collect();
                    self.badges.start(ctx, &self.path, &self.rows);
                }
                Ok(Reply::Pull(header)) => {
                    self.detail = Some(match self.detail.take() {
                        Some(previous) if matches!(self.read, Some(Read::ReturnToPull(_))) => {
                            previous.on_return(*header)
                        }
                        other => {
                            let (tab, stack) = other.map(|d| (d.tab, d.stack)).unwrap_or_default();
                            let tab = if self.open_checks.take() == Some(header.revision.number) {
                                detail::Tab::Checks
                            } else {
                                tab
                            };
                            let mut detail = detail::Detail::new(*header, tab);
                            detail.stack = stack.again();
                            detail
                        }
                    });
                }
                Ok(Reply::Draft(mut draft)) => {
                    draft.draft = Writing::of(ctx).as_draft;
                    draft.look(&self.path, ctx);
                    self.draft = Some(*draft);
                }
                Ok(Reply::Into(form)) => {
                    if let Some(draft) = &mut self.draft {
                        self.error = draft.go_into(*form).map(std::io::Error::other);
                        draft.look(&self.path, ctx);
                    }
                }
                Ok(Reply::Open(repo, number)) => self.turn_to(Some(repo), number, ctx),
                Ok(Reply::Created(repo, number)) => {
                    self.list_stale = true;
                    self.created(&repo, number, ctx);
                    return true;
                }
                Ok(Reply::Merge(result)) => {
                    self.merge_finished(result, ctx);
                    return true;
                }
                Err(e) => {
                    if self.search.is_some() && matches!(self.read, Some(Read::List)) {
                        self.rows.clear();
                    }
                    self.error = Some(e);
                }
            }
        }
        false
    }

    /// Sends the merge or state change the user just confirmed, once.
    fn send_confirmed(&mut self, ctx: &egui::Context) -> bool {
        let Some(detail) = self.acting() else {
            return false;
        };
        if let Some(plan) = detail.stack.actions.confirmed.take() {
            self.submit_stack(ctx, plan);
        } else if let Some((reviewed, strategy)) = detail.merge.confirmed.take() {
            self.merge(reviewed, strategy, ctx);
        } else if let Some((shown, change)) = detail.lifecycle.confirmed.take() {
            self.change(shown, change, ctx);
        } else {
            return false;
        }
        true
    }

    /// Draws the pane. Reports a page to open in the browser.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        split: bool,
        links: Option<&mut crate::issues::workspaces::Links>,
    ) -> Option<String> {
        let pass = ui.ctx().cumulative_pass_nr();
        // Its page stays closed if the pull request was created while something else was shown.
        if pass.saturating_sub(self.shown) > 1 {
            self.browse = None;
        }
        self.shown = pass;
        let page = self.contents(ui, split, links);
        self.row_dialog(ui.ctx());
        self.browse.take().or(page)
    }

    fn contents(
        &mut self,
        ui: &mut egui::Ui,
        split: bool,
        mut links: Option<&mut crate::issues::workspaces::Links>,
    ) -> Option<String> {
        if self.refresh_on_return(ui.ctx()) {
            let read = self.detail.as_ref().map_or(Read::List, |detail| {
                Read::ReturnToPull(detail.revision().number)
            });
            let old = std::mem::take(&mut self.badges);
            self.load(read, ui.ctx());
            self.badges = old;
            // The user did not just come back, and may be writing.
            self.quiet = self.left_queue()
                || self.search.is_some() && (self.detail.is_some() || !self.rows.is_empty());
        }
        // An error on screen says why nothing was created, so it stays until answered.
        if self.list_stale && self.detail.is_none() && self.error.is_none() && self.can_refresh() {
            self.load(Read::List, ui.ctx());
        }
        let p = theme::palette(ui.ctx());
        if self.search.is_some() {
            let loading = self.busy() && !self.quiet && matches!(self.read, Some(Read::List));
            let found = self.error.is_none().then_some(self.rows.len());
            table::say(ui, true, loading, found);
        }
        // Source Control looks after its own, which can also end while they are not on screen.
        if self.search.is_some() && self.poll_submission(ui.ctx()) {
            self.list_stale = true;
        }
        if self.receive(ui.ctx()) {
            return None;
        }
        if self.busy() && !self.quiet {
            if self.search.is_some() && matches!(self.read, Some(Read::List)) {
                table::loading(ui, true);
            } else {
                ui.add_space(24.0);
                ui.vertical_centered(crate::motion::spinner);
            }
            return None;
        }
        if self.search().is_some_and(|search| search.navigation(ui)) {
            self.load(Read::List, ui.ctx());
            return None;
        }
        if let Some(error) = &self.error {
            if let Some(read) = self.read {
                if crate::issues::read_error(ui, error) {
                    self.load(read, ui.ctx());
                    return None;
                }
            } else {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        crate::review::said(ui, &error.to_string());
                        if ruca_workspace::github::sign_in_helps(error) {
                            crate::settings::github_way(ui);
                        }
                    });
            }
        }
        if let Some(detail) = &mut self.detail {
            let (back, page) = detail.show(
                ui,
                &self.path,
                self.search.is_none().then_some(split),
                &mut self.viewed,
                links,
            );
            if self.send_confirmed(ui.ctx()) {
                return page;
            }
            let chosen = self.detail.as_mut().and_then(|d| d.stack.chosen.take());
            if let Some(number) = chosen {
                self.load(Read::Pull(number), ui.ctx());
                return page;
            }
            if back {
                if self.quiet {
                    self.pending = None;
                    self.quiet = false;
                }
                // The list was read before a title that was edited on the page.
                if let Some(detail) = self.detail.take()
                    && let Some(title) = detail.title()
                    && let Some(row) = self.rows.iter_mut().find(|row| {
                        let (repo, rev) = (row.repo.as_deref(), detail.revision());
                        row.number == rev.number
                            && repo.is_some_and(|repo| repo.eq_ignore_ascii_case(&rev.repo))
                    })
                {
                    row.title = title.to_owned();
                }
                self.error = None;
                ui.ctx().request_repaint();
            }
            return page;
        }
        if let Some(draft) = &mut self.draft {
            let mut create = false;
            let mut into = None;
            let mut stack = false;
            let mut cancel = false;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    controls::column(ui, 640.0, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        ui.add_space(16.0);
                        ui.heading("New pull request");
                        ui.label(
                            egui::RichText::new(draft.explain())
                                .size(13.0)
                                .color(p.muted_foreground),
                        );
                        draft.tools(ui, &self.path);
                        // Undo must not bring back the text of another branch.
                        let of = egui::Id::new((&self.path, &draft.head));
                        ui.add_enabled_ui(!draft.writer.running(), |ui| {
                            let field = |ui: &mut egui::Ui, name: &str, text: &mut String| {
                                let label = ui.add(
                                    egui::Label::new(egui::RichText::new(name).size(13.0))
                                        .selectable(false),
                                );
                                ui.add(
                                    egui::TextEdit::singleline(text)
                                        .id_salt((name, of))
                                        .desired_width(f32::INFINITY),
                                )
                                .labelled_by(label.id);
                            };
                            field(ui, "Title", &mut draft.title);
                            into = draft.repositories(ui);
                            field(ui, "Into branch", &mut draft.base);
                            // It comes while one writes the description, which keeps its focus.
                            ui.push_id("bases", |ui| draft.bases(ui));
                            let label = ui.add(
                                egui::Label::new(egui::RichText::new("Description").size(13.0))
                                    .selectable(false),
                            );
                            ui.add(
                                egui::TextEdit::multiline(&mut draft.body)
                                    .id_salt(("Description", of))
                                    .desired_rows(8)
                                    .desired_width(f32::INFINITY),
                            )
                            .labelled_by(label.id);
                            draft.references(ui);
                            ui.checkbox(&mut draft.draft, "Open as a draft");
                        });
                        ui.horizontal_wrapped(|ui| {
                            create = draft.button(ui);
                            stack = draft.stack_button(ui);
                            cancel = controls::ghost_button(ui, true, "Cancel").clicked();
                        });
                    });
                });
            if create {
                self.create(ui.ctx());
            } else if let Some(repo) = into {
                self.go_into(repo, ui.ctx());
            } else if stack {
                self.stack_again(ui.ctx());
            } else if cancel {
                self.draft = None;
                self.error = None;
                ui.ctx().request_repaint();
            }
            return None;
        }
        let new = controls::toolbar(ui, p.card, |ui| {
            controls::ghost_button(ui, true, "New pull request").clicked()
        });
        if new {
            self.start_draft(ui.ctx());
            return None;
        }
        if self.rows.is_empty() {
            if self.error.is_none() {
                let filtered = self.search.as_ref().is_some_and(Search::filtered);
                controls::empty_state(
                    ui,
                    if filtered {
                        "No matching pull requests."
                    } else {
                        "No open pull requests."
                    },
                );
            }
            return None;
        }
        for row in &mut self.rows {
            if let Some(people) = &mut row.people {
                people.apply(ui.ctx(), &mut row.title, &mut row.updated);
            }
        }
        let items = self.rows.iter().filter_map(|row| row.people.as_ref());
        crate::issues::people::notices(ui, items.map(people::Listed::item));
        let wanted = self
            .search
            .as_ref()
            .map(Search::local_filter)
            .unwrap_or_default();
        let mut rows = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                wanted.is_empty()
                    || format!(
                        "#{} {} {} {}",
                        row.number,
                        row.title,
                        row.summary(),
                        row.author
                    )
                    .to_lowercase()
                    .contains(&wanted)
            })
            .collect::<Vec<_>>();
        if rows.is_empty() {
            controls::empty_state(ui, "No matching pull requests.");
            return None;
        }
        let fill = RowFill {
            hover: p.hover(p.background),
            current: p.accent,
        };
        let mut selection = None;
        let mut asked = None;
        self.badges.poll();
        let wide = links.is_some() && self.order.header(ui, true, 8.);
        if wide {
            self.order.arrange(&mut rows);
        }
        egui::ScrollArea::vertical()
            .id_salt((
                "pull-requests",
                &self.path,
                self.search.as_ref().map(Search::list_key),
            ))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(8, 8))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for (_, row) in rows {
                            let label = format!("#{} {}", row.number, row.title);
                            let (mut rect, response) = controls::row(
                                ui,
                                if wide { 46. } else { 30. },
                                false,
                                true,
                                fill,
                                &label,
                            );
                            let full = rect;
                            let middle = rect.center().y;
                            if let Some(links) = links.as_deref_mut()
                                && let Some(repo) = row.repo.as_ref()
                            {
                                let review = crate::issues::workspaces::Review {
                                    repo: repo.clone(),
                                    number: row.number,
                                    head: self.badges.head(row),
                                    fork: row.fork,
                                    remote: Some("origin"),
                                };
                                let button = egui::Rect::from_center_size(
                                    pos2(rect.right() - 49., middle),
                                    egui::vec2(78., 24.),
                                );
                                if links.row(ui, &response, button, row.number, Some(&review.url()))
                                {
                                    links.start = Some(review.start(&row.title));
                                }
                                rect.set_right(button.left() - 4.);
                            }
                            if self.search.is_some()
                                && rect.width() > 158.
                                && self.badges.button(ui, row, &response, &mut rect)
                            {
                                selection = Some((row.repo.clone(), row.number, true));
                            }
                            let summary = row.summary();
                            if wide {
                                use table::Item;
                                let mut cells = table::columns(full);
                                if let Some(people) = &row.people
                                    && people.tools(ui, cells.tools(3), &self.path)
                                {
                                    asked = Some(self.dialog(row));
                                }
                                let data = table::Data {
                                    detail: &summary,
                                    ..row.data()
                                };
                                cells.paint(ui, data, None);
                                ui.painter().hline(
                                    full.x_range(),
                                    full.bottom() - 0.5,
                                    p.hairline(),
                                );
                            } else {
                                if let Some(people) = &row.people {
                                    let tools = rect.with_min_x(rect.right() - 72.);
                                    if people.tools(ui, tools, &self.path) {
                                        asked = Some(self.dialog(row));
                                    }
                                    rect.set_right(tools.left() - 4.);
                                }
                                let mut x = rect.left() + 10.0;
                                x += controls::text(
                                    ui,
                                    pos2(x, middle),
                                    rect.right() - x,
                                    &format!("#{}", row.number),
                                    theme::mono(12.0),
                                    p.muted_foreground,
                                ) + 10.0;
                                let reserved = (rect.width() * 0.35).min(260.0);
                                x += controls::text(
                                    ui,
                                    pos2(x, middle),
                                    rect.right() - x - reserved - 10.0,
                                    &row.title,
                                    theme::sans(13.0),
                                    p.foreground,
                                ) + 12.0;
                                controls::text(
                                    ui,
                                    pos2(x, middle),
                                    rect.right() - x - 10.0,
                                    &summary,
                                    theme::sans(12.0),
                                    p.muted_foreground,
                                );
                            }
                            if response.on_hover_text(&summary).clicked() {
                                selection = Some((row.repo.clone(), row.number, false));
                            }
                        }
                        if self.more && self.search.is_none() {
                            ui.add_space(8.0);
                            ui.weak(format!(
                                "Only the first {} open pull requests are shown. Find the others in Tasks.",
                                self.rows.len()
                            ));
                        }
                    });
            });
        if asked.is_some() {
            self.of_row = asked;
        }
        if let Some((repo, n, checks)) = selection {
            self.open_checks = checks.then_some(n);
            self.turn_to(repo, n, ui.ctx());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaving_the_workspace_keeps_a_merge_that_has_not_reported_but_no_plain_read() {
        let ctx = egui::Context::default();
        let job = || Some(Job::start(&ctx, || Ok(Reply::Merge(Ok(())))));
        let reading = Pulls {
            pending: job(),
            read: Some(Read::List),
            ..Default::default()
        };
        assert!(reading.park().is_none());
        let merging = Pulls {
            pending: job(),
            ..Default::default()
        };
        assert!(merging.park().is_some_and(|pulls| pulls.pending.is_some()));
    }

    #[test]
    fn a_list_that_is_only_the_first_page_says_so() {
        use egui_kittest::kittest::Queryable;
        let row = serde_json::json!({"number": 2, "title":"Save", "user":{"login":"ada"}});
        let mut ui = egui_kittest::Harness::builder().build_ui_state(
            |ui, pane: &mut Pulls| {
                pane.show(ui, true, None);
            },
            Pulls {
                rows: vec![Row::task(&row, &None).unwrap()],
                more: true,
                ..Default::default()
            },
        );
        ui.run_steps(2);
        let note = "Only the first 1 open pull requests are shown. Find the others in Tasks.";
        ui.get_by_label(note);
        ui.state_mut().more = false;
        ui.run_steps(2);
        assert!(ui.query_by_label(note).is_none());
    }

    #[test]
    fn a_title_edited_on_the_page_is_the_one_in_the_list_behind_it() {
        use egui_kittest::kittest::Queryable;
        let row = |number| Row {
            repo: Some("Owner/Repo".into()),
            ..Row::from(PullRequest {
                number,
                title: "Before".into(),
                head_ref_name: "feature".into(),
                base_ref_name: "main".into(),
                is_draft: false,
            })
        };
        let mut ui = egui_kittest::Harness::builder().build_ui_state(
            |ui, pane: &mut Pulls| {
                pane.show(ui, true, None);
            },
            Pulls {
                path: "missing-checkout".into(),
                rows: vec![row(6), row(7)],
                detail: Some(detail::tests::sample('a')),
                ..Default::default()
            },
        );
        ui.run_steps(2);
        ui.get_by_label("Pull requests").click();
        ui.run_steps(3);
        ui.get_by_label("#6 Before");
        ui.get_by_label("#7 Adjust the parser");
    }

    #[test]
    fn the_same_number_in_two_repositories_is_two_pull_requests() {
        let rows = ["me/app", "team/app"].map(|repo| {
            serde_json::json!({"number": 7, "title": repo,
                "repository_url": format!("https://api.github.com/repos/{repo}")})
        });
        let ctx = egui::Context::default();
        let mut pane = Pulls::unloaded_tasks("missing-checkout".as_ref());
        pane.set_rows(&rows);
        assert!(pane.jump_to(&ctx, "team/app", 7));
        // What is read again after an error is the same one.
        assert_eq!(pane.expected.as_deref(), Some("team/app"));
        let pane = Pulls::selected_task(&pane.path, &rows[1], &None, &ctx).unwrap();
        assert_eq!(pane.expected.as_deref(), Some("team/app"));
    }

    #[test]
    fn a_return_during_pr_creation_is_consumed_without_replaying_the_write() {
        let ctx = egui::Context::default();
        let frame = |time, focused| {
            let input = egui::RawInput {
                time: Some(time),
                focused,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                crate::github_refresh::observe(ctx);
            });
        };
        let mut pane = Pulls::default();
        frame(0., true);
        pane.on_return.started(&ctx);
        pane.draft = Some(Draft {
            title: "Keep me".into(),
            ..Default::default()
        });
        frame(20., false);
        frame(30., true);
        assert!(!pane.refresh_on_return(&ctx));
        assert_eq!(pane.draft.take().unwrap().title, "Keep me");
        assert!(!pane.refresh_on_return(&ctx));
        frame(40., false);
        frame(60., true);
        assert!(pane.refresh_on_return(&ctx));
        assert!(!pane.refresh_on_return(&ctx));
    }

    #[test]
    fn a_return_to_an_open_dialog_does_not_read_the_pull_request_under_it() {
        let ctx = egui::Context::default();
        let frame = |time, focused, dialog| {
            let input = egui::RawInput {
                time: Some(time),
                focused,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                crate::github_refresh::observe(ctx);
                if dialog {
                    egui::Modal::new("expanded".into()).show(ctx, |ui| ui.label("Picture"));
                }
            });
        };
        let mut pane = Pulls::default();
        frame(0., true, true);
        pane.on_return.started(&ctx);
        frame(20., false, true);
        frame(30., true, true);
        assert!(!pane.refresh_on_return(&ctx));
        // Closing the dialog does not bring the read back; the next return does.
        frame(31., true, false);
        frame(32., true, false);
        assert!(!pane.refresh_on_return(&ctx));
        frame(40., false, false);
        frame(60., true, false);
        assert!(pane.refresh_on_return(&ctx));
    }

    #[test]
    fn task_pr_rows_show_the_branch_pair_or_the_search_status_and_author() {
        let mut row = serde_json::json!({"number": 2, "title":"Save", "user":{"login":"ada"}, "state":"closed", "pull_request":{"merged_at":"2026-01-01"}});
        assert_eq!(Row::task(&row, &None).unwrap().detail, "Merged · @ada");
        row["pull_request"]["merged_at"] = serde_json::Value::Null;
        assert_eq!(Row::task(&row, &None).unwrap().detail, "Closed · @ada");
        row["state"] = "open".into();
        row["draft"] = true.into();
        assert_eq!(Row::task(&row, &None).unwrap().detail, "Draft · @ada");
        row["head"]["ref"] = "feature".into();
        row["base"]["ref"] = "main".into();
        assert_eq!(Row::task(&row, &None).unwrap().detail, "feature → main");
    }

    #[test]
    fn the_tasks_pr_filter_matches_numbers_titles_and_branches_and_distinguishes_empty_lists() {
        use egui_kittest::kittest::Queryable;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(760.0, 400.0))
            .build_ui_state(
                |ui, pulls: &mut Pulls| {
                    pulls.show(ui, false, None);
                },
                Pulls {
                    search: Some(Search::new(Kind::PullRequest)),
                    ..Pulls::default()
                },
            );
        harness.get_by_label("No open pull requests.");
        harness.state_mut().rows.push(
            PullRequest {
                number: 42,
                title: "Save files".into(),
                head_ref_name: "fix/editor".into(),
                base_ref_name: "trunk".into(),
                is_draft: false,
            }
            .into(),
        );
        for filter in ["#42", " SAVE ", "editor", "trunk"] {
            harness.state_mut().search().unwrap().draft = filter.into();
            harness.run_steps(2);
            harness.get_by_label("#42 Save files");
        }
        harness.state_mut().search().unwrap().draft = "#43".into();
        harness.run_steps(2);
        harness.get_by_label("No matching pull requests.");
        assert!(harness.query_by_label("#42 Save files").is_none());
    }

    #[test]
    fn the_checks_line_counts_only_what_there_is() {
        let mut summary = checks::Summary::default();
        assert_eq!(summarize(&summary), "No checks");
        (summary.passed, summary.failed, summary.pending) = (3, 1, 2);
        assert_eq!(summarize(&summary), "3 passed, 1 failed, 2 pending");
        (summary.pending, summary.action_required) = (5, 3);
        assert_eq!(
            summarize(&summary),
            "3 passed, 1 failed, 2 pending, 3 waiting for action"
        );

        summary.cancelled = 1;
        assert_eq!(
            summarize(&summary),
            "3 passed, 2 pending, 1 cancelled, 3 waiting for action"
        );

        let listing = "  develop 1a2b work\n* feature 1a2b more\n  master 1a2b init\n";
        let branches = draft_branches(listing).unwrap();
        assert_eq!(branches, ("feature".into(), "master".into()));
        // On the trunk itself there is no other branch to guess.
        assert_eq!(draft_branches("* main 1a2b init\n").unwrap().1, "");
        assert_eq!(
            draft_branches("* (HEAD detached at 1a2b) 1a2b init\n"),
            None
        );
    }
}
