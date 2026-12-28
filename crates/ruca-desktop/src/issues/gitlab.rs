//! Project issues and merge requests, plus the selected account's To-Do List.
mod detail;

use super::{
    Icon, Job, RowFill, Start, controls, icons,
    pick::{Hit, Next},
    theme,
};
use eframe::egui::{self, Margin, pos2};
use ruca_workspace::{
    gitlab::{GitLab, Page, Resource},
    references::Reference,
};
use serde_json::Value;
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

const SEARCH_DELAY: Duration = Duration::from_millis(300);

pub(super) const SETUP: &str = "Choose a workspace with a GitLab origin. For private projects, configure a GitLab account or GITLAB_TOKEN.";

pub(super) const STATES: &[(&str, &str)] = &[
    ("Open", "opened"),
    ("Merged", "merged"),
    ("Closed", "closed"),
    ("All", "all"),
];

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
enum Kind {
    #[default]
    MergeRequests,
    Issues,
    Todos,
}

impl Kind {
    fn filters(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::MergeRequests => STATES,
            Self::Issues => &[("Open", "opened"), ("Closed", "closed"), ("All", "all")],
            Self::Todos => &[("Pending", "pending"), ("Done", "done")],
        }
    }

    fn resource(self) -> Option<Resource> {
        match self {
            Self::Issues => Some(Resource::Issue),
            Self::MergeRequests => Some(Resource::MergeRequest),
            Self::Todos => None,
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Self::Issues => "#",
            Self::MergeRequests => "!",
            Self::Todos => "",
        }
    }

    fn lookup(self, text: &str) -> Option<u64> {
        self.resource()?;
        let id = text.trim().strip_prefix(self.prefix())?;
        id.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| id.parse().ok().filter(|n| *n > 0))
            .flatten()
    }
}

struct Item {
    title: String,
    description: String,
    reference: String,
    iid: Option<u64>,
    head: Option<String>,
    /// The commits may come from another project.
    fork: bool,
    updated: Option<jiff::Timestamp>,
    meta: String,
    url: Option<String>,
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default().trim()
}

fn parse(kind: Kind, item: &Value) -> io::Result<Item> {
    let todo = kind == Kind::Todos;
    let target = if todo { &item["target"] } else { item };
    let mut title = string(&target["title"]);
    if title.is_empty() && todo {
        title = string(&item["body"]);
    }
    let (reference, iid) = if todo {
        (
            string(&item["project"]["path_with_namespace"]).to_owned(),
            None,
        )
    } else {
        let iid = item["iid"].as_u64().filter(|n| *n != 0).ok_or_else(|| {
            io::Error::other("GitLab returned an item without its project number.")
        })?;
        (format!("{}{iid}", kind.prefix()), Some(iid))
    };
    let mut meta = Vec::new();
    for value in [
        &item["state"],
        &item["author"]["username"],
        &item["action_name"],
    ] {
        let field = string(value);
        if !field.is_empty() {
            meta.push(field.to_owned());
        }
    }
    if let Some(labels) = target["labels"].as_array() {
        meta.extend(
            labels
                .iter()
                .map(string)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        );
    }
    let link = if todo {
        &item["target_url"]
    } else {
        &item["web_url"]
    };
    let url = url::Url::parse(string(link))
        .ok()
        .filter(|u| {
            u.scheme() == "https"
                && u.host().is_some()
                && u.username().is_empty()
                && u.password().is_none()
        })
        .map(String::from);
    Ok(Item {
        title: if title.is_empty() {
            "Untitled GitLab item"
        } else {
            title
        }
        .to_owned(),
        description: string(if todo {
            &item["body"]
        } else {
            &item["description"]
        })
        .to_owned(),
        reference,
        iid,
        head: item["sha"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        fork: item["source_project_id"].as_u64().is_none()
            || item["source_project_id"] != item["target_project_id"],
        updated: string(&item["updated_at"]).parse().ok(),
        meta: meta.join("  ·  "),
        url,
    })
}

#[derive(Default)]
struct Listing {
    rows: Vec<Item>,
    next: Option<u32>,
    total: Option<u64>,
}

impl Listing {
    fn read(kind: Kind, page: u32, data: &Value) -> io::Result<Self> {
        let items = data["items"]
            .as_array()
            .ok_or_else(|| io::Error::other("Expected a list from GitLab."))?;
        Ok(Self {
            rows: items
                .iter()
                .map(|raw| parse(kind, raw))
                .collect::<io::Result<_>>()?,
            next: data["nextPage"]
                .as_u64()
                .and_then(|n| n.try_into().ok())
                .filter(|n| *n > page),
            total: data["totalCount"].as_u64(),
        })
    }
}

fn fetch(path: &Path, kind: Kind, state: &str, page: u32, query: &str) -> io::Result<Listing> {
    let api = GitLab::for_worktree(path)?;
    let paging = Page { page, limit: 30 };
    let data = if let Some(resource) = kind.resource() {
        if let Some(number) = kind.lookup(query) {
            let result = api.show(resource, &number.to_string())?;
            let rows = if state == "all" || result["state"] == state {
                vec![parse(kind, &result)?]
            } else {
                Vec::new()
            };
            return Ok(Listing {
                rows,
                ..Default::default()
            });
        }
        api.list(
            resource,
            state,
            (!query.is_empty()).then_some(query),
            paging,
        )?
    } else {
        api.todos(state == "done", paging)?
    };
    Listing::read(kind, page, &data)
}

/// Merge requests and issues together, the latest first. A number or URL finds its item in any state.
pub(super) fn find(path: &Path, state: &str, query: &str) -> io::Result<Vec<Hit>> {
    if let Some(link) = Reference::parse(query)
        .ok()
        .filter(|link| link.provider == "gitlab")
    {
        let (kind, resource) = if link.kind == "mr" {
            (Kind::MergeRequests, Resource::MergeRequest)
        } else {
            (Kind::Issues, Resource::Issue)
        };
        let item = GitLab::for_worktree(path)?.show(resource, &link.url)?;
        return Ok(hits(vec![(kind, parse(kind, &item)?)]));
    }
    both(state, query, |kind, state| {
        fetch(path, kind, state, 1, query)
    })
}

fn both(
    state: &str,
    query: &str,
    read: impl Fn(Kind, &str) -> io::Result<Listing>,
) -> io::Result<Vec<Hit>> {
    let kinds = [Kind::MergeRequests, Kind::Issues];
    if let Some(kind) = kinds.into_iter().find(|kind| kind.lookup(query).is_some()) {
        let rows = read(kind, "all")?.rows;
        return Ok(hits(rows.into_iter().map(|item| (kind, item)).collect()));
    }
    let mut rows = Vec::new();
    let mut failed = None;
    for kind in kinds {
        // GitLab has no merged issues.
        if !kind.filters().iter().any(|(_, filter)| *filter == state) {
            continue;
        }
        match read(kind, state) {
            Ok(list) => rows.extend(list.rows.into_iter().map(|item| (kind, item))),
            Err(error) => failed = Some(error),
        }
    }
    // A project can turn off its issues or merge requests: the other list still counts.
    if rows.is_empty()
        && let Some(error) = failed
    {
        return Err(error);
    }
    rows.sort_by_key(|(_, item)| std::cmp::Reverse(item.updated));
    Ok(hits(rows))
}

fn hits(rows: Vec<(Kind, Item)>) -> Vec<Hit> {
    rows.into_iter()
        .filter_map(|(kind, item)| {
            Some(Hit {
                label: format!("{} {}", item.reference, item.title),
                detail: item.meta.clone(),
                next: Next::Ready(item.start(kind, item.iid?)),
            })
        })
        .collect()
}

#[derive(Default)]
pub(super) struct Tasks {
    kind: Kind,
    merges: List,
    issues: List,
    todos: List,
}

#[derive(Default)]
struct List {
    filter: usize,
    draft: String,
    page: u32,
    result: Option<io::Result<Listing>>,
    selected: Option<detail::Details>,
    pending: Option<Job<Listing>>,
    search_at: Option<Instant>,
}

impl Tasks {
    pub(super) fn palette_rows(
        &self,
        add: &mut impl FnMut(String, String, super::jump::Destination),
    ) {
        for (list, mr) in [(&self.issues, false), (&self.merges, true)] {
            if list.pending.is_some() || list.search_at.is_some() {
                continue;
            }
            if let Some(Ok(page)) = &list.result {
                for row in &page.rows {
                    if let (Some(id), Some(url)) = (row.iid, &row.url) {
                        add(
                            format!("{} {}", row.reference, row.title),
                            if mr {
                                "GitLab MR".into()
                            } else {
                                "GitLab issue".into()
                            },
                            super::jump::Destination::GitLab(mr, id, url.clone()),
                        );
                    }
                }
            }
        }
    }

    pub(super) fn jump_to(&mut self, mr: bool, id: u64, url: &str) -> bool {
        let list = if mr {
            &mut self.merges
        } else {
            &mut self.issues
        };
        if list.pending.is_some() || list.search_at.is_some() {
            return false;
        }
        let Some(Ok(page)) = &list.result else {
            return false;
        };
        let Some(at) = page
            .rows
            .iter()
            .position(|row| row.iid == Some(id) && row.url.as_deref() == Some(url))
        else {
            return false;
        };
        self.kind = if mr {
            Kind::MergeRequests
        } else {
            Kind::Issues
        };
        if list
            .selected
            .as_ref()
            .is_none_or(|detail| detail.index != at)
        {
            list.selected = Some(detail::Details::new(at));
        }
        true
    }

    fn list(&mut self) -> &mut List {
        match self.kind {
            Kind::MergeRequests => &mut self.merges,
            Kind::Issues => &mut self.issues,
            Kind::Todos => &mut self.todos,
        }
    }

    pub(super) fn toolbar(&mut self, ui: &mut egui::Ui, path: &Path) {
        let choices = [
            (Kind::MergeRequests, "MRs"),
            (Kind::Issues, "Issues"),
            (Kind::Todos, "My Todos"),
        ];
        if let Some(kind) = controls::segmented(ui, self.kind, &choices) {
            self.kind = kind;
        }
        let kind = self.kind;
        let list = self.list();
        if list.selected.is_some() {
            return;
        }
        let filters = kind.filters();
        let old = list.filter;
        controls::row_for(ui, 80.0);
        let chooser = egui::ComboBox::from_id_salt(("gitlab-filter", kind))
            .selected_text(filters[list.filter].0)
            .width(80.0)
            .show_ui(ui, |ui| {
                for (index, (name, _)) in filters.iter().enumerate() {
                    ui.selectable_value(&mut list.filter, index, *name);
                }
            });
        controls::name(&chooser.response, "Filter");
        let mut submit = old != list.filter;
        if kind != Kind::Todos {
            let hint = if kind == Kind::Issues {
                "Search issues or #123"
            } else {
                "Search merge requests or !123"
            };
            // The field, and Refresh after it.
            controls::row_for(ui, 200.0 + 40.0);
            let width = (ui.available_size_before_wrap().x - 40.0).clamp(44.0, 230.0);
            let response = ui.add(
                egui::TextEdit::singleline(&mut list.draft)
                    .id_salt(("gitlab-search", path, kind))
                    .hint_text(hint)
                    .desired_width(width),
            );
            crate::find::page_field(&response, &list.draft);
            if response.changed() {
                list.search_at = Some(Instant::now() + SEARCH_DELAY);
                list.selected = None;
                list.result = None;
            }
            submit |= response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        }
        let refresh = super::refresh(ui, list.pending.is_none());
        if submit || refresh {
            let page = if submit || list.search_at.is_some() {
                1
            } else {
                list.page.max(1)
            };
            list.load(ui.ctx(), path, kind, page);
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        markdown: &mut egui_commonmark::CommonMarkCache,
    ) -> (Option<Start>, Option<String>) {
        let kind = self.kind;
        let list = self.list();
        list.poll(ui.ctx(), path, kind);
        ui.push_id(("gitlab", path, kind, list.page), |ui| {
            list.show(ui, path, kind, markdown)
        })
        .inner
    }
}

impl List {
    fn load(&mut self, ctx: &egui::Context, path: &Path, kind: Kind, page: u32) {
        self.selected = None;
        self.result = None;
        self.search_at = None;
        self.page = page;
        let state = kind.filters()[self.filter].1;
        let query = self.draft.trim().to_owned();
        let path = path.to_owned();
        self.pending = Some(Job::start(ctx, move || {
            fetch(&path, kind, state, page, &query)
        }));
    }

    fn poll(&mut self, ctx: &egui::Context, path: &Path, kind: Kind) {
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            if self.search_at.is_none() {
                self.result = Some(result);
            }
        }
        if let Some(due) = self.search_at {
            if due > Instant::now() {
                ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
            } else if self.pending.is_none() {
                self.load(ctx, path, kind, 1);
            }
        } else if self.result.is_none() && self.pending.is_none() {
            self.load(ctx, path, kind, 1);
        }
    }

    fn show(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        kind: Kind,
        markdown: &mut egui_commonmark::CommonMarkCache,
    ) -> (Option<Start>, Option<String>) {
        let p = theme::palette(ui.ctx());
        let listing = match &self.result {
            None => {
                controls::empty_state(ui, "Loading GitLab…");
                return (None, None);
            }
            Some(Err(error)) => {
                let message = error.to_string();
                egui::Frame::new().inner_margin(12).show(ui, |ui| {
                    ui.colored_label(p.destructive, message);
                    ui.label(SETUP);
                    if controls::ghost_button(ui, true, "Retry").clicked() {
                        self.load(ui.ctx(), path, kind, self.page);
                    }
                });
                return (None, None);
            }
            Some(Ok(listing)) => listing,
        };
        if let Some(details) = &mut self.selected
            && let Some(item) = listing.rows.get(details.index)
        {
            let mut back = false;
            let mut start = None;
            let mut page = None;
            controls::toolbar(ui, p.card, |ui| {
                if controls::ghost_button(ui, true, "Back").clicked() {
                    back = true;
                }
                if let Some(url) = &item.url
                    && controls::ghost_button(ui, true, "Open in GitLab").clicked()
                {
                    page = Some(url.clone());
                }
                if let Some(iid) = item.iid
                    && controls::primary_button(ui, true, "Start workspace").clicked()
                {
                    start = Some(item.start(kind, iid));
                }
            });
            if back {
                // Retire the old tab jobs before a different item can take their place.
                self.selected = None;
            } else {
                page = details.show(ui, path, kind, item, markdown).or(page);
            }
            return (start, page);
        }
        let mut goto = None;
        if kind == Kind::Todos || self.page > 1 || listing.next.is_some() || listing.total.is_some()
        {
            controls::toolbar(ui, p.card, |ui| {
                if kind == Kind::Todos {
                    ui.weak("All projects");
                }
                if controls::ghost_button(ui, self.page > 1, "Previous").clicked() {
                    goto = Some(self.page - 1);
                }
                ui.label(format!("Page {}", self.page));
                if controls::ghost_button(ui, listing.next.is_some(), "Next").clicked() {
                    goto = listing.next;
                }
                if let Some(total) = listing.total {
                    ui.weak(format!("{total} items"));
                }
            });
        }
        if listing.rows.is_empty() {
            controls::empty_state(ui, "No matching GitLab items.");
        } else {
            let fill = RowFill {
                hover: p.hover(p.background),
                current: p.accent,
            };
            egui::ScrollArea::vertical()
                .id_salt(("rows", &self.draft, self.filter))
                .show(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for (at, item) in listing.rows.iter().enumerate() {
                                let label = format!("{} {}", item.reference, item.title);
                                let (rect, response) =
                                    controls::row(ui, 52.0, false, true, fill, &label);
                                let icon = match kind {
                                    Kind::Issues => Icon::CircleDot,
                                    Kind::MergeRequests => Icon::GitPullRequest,
                                    Kind::Todos => Icon::List,
                                };
                                icons::paint(
                                    ui.painter(),
                                    egui::Rect::from_center_size(
                                        pos2(rect.left() + 18.0, rect.center().y),
                                        egui::vec2(15.0, 15.0),
                                    ),
                                    icon,
                                    p.muted_foreground,
                                );
                                let x = rect.left() + 36.0;
                                let w = (rect.right() - x - 8.0).max(0.0);
                                controls::text(
                                    ui,
                                    pos2(x, rect.top() + 16.0),
                                    w,
                                    &label,
                                    theme::sans(13.0),
                                    p.foreground,
                                );
                                controls::text(
                                    ui,
                                    pos2(x, rect.top() + 35.0),
                                    w,
                                    &item.meta,
                                    theme::sans(11.5),
                                    p.muted_foreground,
                                );
                                if response.on_hover_text(label).clicked() {
                                    self.selected = Some(detail::Details::new(at));
                                }
                            }
                        });
                });
        }
        if let Some(page) = goto {
            self.load(ui.ctx(), path, kind, page);
        }
        (None, None)
    }
}

impl Item {
    fn start(&self, kind: Kind, number: u64) -> Start {
        let what = if kind == Kind::Issues {
            "issue"
        } else {
            "merge request"
        };
        let mut prompt = format!(
            "Work on GitLab {what} {}: {}\n\n{}",
            self.reference, self.title, self.description
        );
        prompt.truncate(prompt.floor_char_boundary(super::PROMPT_LIMIT));
        let mut branch = super::branch_name(number, &self.title);
        if kind == Kind::MergeRequests {
            branch = branch.replacen("issue-", "mr-", 1);
        }
        let mut task = super::workspaces::Task::linked(self.url.as_deref());
        if kind == Kind::MergeRequests
            && let Some(task) = &mut task
        {
            // The list only holds merge requests of the project at the origin.
            let page = url::Url::parse(&task.url).ok();
            let repo = page.as_ref().and_then(|url| url.path().split("/-/").next());
            task.review = Some(super::workspaces::Review {
                repo: repo.unwrap_or_default().trim_matches('/').to_owned(),
                number,
                head: self.head.clone(),
                fork: self.fork,
                remote: Some("origin"),
            });
        }
        Start {
            branch,
            prompt,
            task,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::issues::{Source, View};
    use egui_kittest::kittest::Queryable;
    use serde_json::json;

    #[test]
    fn provider_numbers_pages_and_account_todos_stay_distinct() -> io::Result<()> {
        assert_eq!(Kind::Issues.lookup(" #119 "), Some(119));
        assert_eq!(Kind::MergeRequests.lookup("!74"), Some(74));
        for query in ["#0", "!74", "15", "#cat", "#12 words"] {
            assert_eq!(Kind::Issues.lookup(query), None);
        }
        let listing = Listing::read(
            Kind::MergeRequests,
            1,
            &json!({
                "items":[{"id":3210,"iid":42,"title":"Merge 버그 fix","state":"opened","labels":["ux"],
                    "sha":"a".repeat(40),"source_project_id":5,"target_project_id":5,
                    "author":{"username":"lin"},"description":"한".repeat(7000),
                    "web_url":"https://gitlab.example.org/team/project/-/merge_requests/42"}],
                "nextPage":2, "totalCount":39
            }),
        )?;
        assert_eq!(listing.next, Some(2));
        assert_eq!(listing.total, Some(39));
        let item = &listing.rows[0];
        assert_eq!(item.reference, "!42");
        assert_eq!(item.meta, "opened  ·  lin  ·  ux");
        assert!(item.url.is_some());
        let start = item.start(Kind::MergeRequests, item.iid.unwrap());
        assert_eq!(start.branch, "mr-42-merge-fix");
        assert!(start.prompt.len() <= super::super::PROMPT_LIMIT);
        assert!(start.prompt.starts_with("Work on GitLab merge request !42"));
        let task = start.task.unwrap();
        assert!(task.is_gitlab());
        let review = task.review.unwrap();
        assert_eq!(review.repo, "team/project");
        assert_eq!(review.head, Some("a".repeat(40)));
        assert_eq!((review.number, review.remote), (42, Some("origin")));
        assert!(!review.fork);
        for (source, fork) in [(json!(6), true), (Value::Null, true), (json!(5), false)] {
            let raw = json!({"iid":1,"source_project_id":source,"target_project_id":5});
            assert_eq!(parse(Kind::MergeRequests, &raw)?.fork, fork);
        }
        let issue = json!({"iid":3,"web_url":"https://gitlab.example.org/team/project/-/issues/3"});
        let issue = parse(Kind::Issues, &issue)?.start(Kind::Issues, 3);
        assert!(issue.task.unwrap().review.is_none());
        let todo = parse(
            Kind::Todos,
            &json!({"project":{"path_with_namespace":"other/app"},
            "target":{"iid":12,"title":"Fix layout"},"target_url":"file:///tmp/fixture","body":"Review"}),
        )?;
        assert!(todo.iid.is_none() && todo.url.is_none());
        assert_eq!(todo.reference, "other/app");
        assert_eq!(todo.title, "Fix layout");
        assert!(parse(Kind::Issues, &json!({"id":123})).is_err());
        assert!(Listing::read(Kind::Issues, 1, &json!({})).is_err());
        assert!(
            Listing::read(Kind::Issues, 2, &json!({"items":[],"nextPage":1}))?
                .next
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn the_dialog_merges_both_lists_and_keeps_one_when_the_other_is_off() -> io::Result<()> {
        let read = |kind: Kind, state: &str| {
            let (iid, day) = if kind == Kind::Issues {
                (18, 20)
            } else {
                (34, 10)
            };
            Listing::read(
                kind,
                1,
                &json!({"items":[{"iid":iid,"title":state,"updated_at":format!("2026-12-{day}T08:00:00Z")}]}),
            )
        };
        let labels = |state, query| {
            both(state, query, read)
                .map(|hits| hits.into_iter().map(|hit| hit.label).collect::<Vec<_>>())
        };
        assert_eq!(labels("opened", "fix")?, ["#18 opened", "!34 opened"]);
        assert_eq!(labels("merged", "")?, ["!34 merged"]);
        // A number names one item, whatever the state chosen.
        assert_eq!(labels("opened", "#18")?, ["#18 all"]);
        assert_eq!(labels("merged", "!34")?, ["!34 all"]);
        let issues_off = |kind, state: &str| match kind {
            Kind::Issues => Err(io::Error::other("GitLab returned HTTP 403")),
            _ => read(kind, state),
        };
        assert_eq!(both("opened", "", issues_off)?.len(), 1);
        assert!(both("opened", "", |_, _| Err(io::Error::other("offline"))).is_err());
        Ok(())
    }

    fn ready(kind: Kind, item: Value) -> List {
        List {
            page: 1,
            result: Some(Listing::read(kind, 1, &json!({"items":[item]}))),
            ..Default::default()
        }
    }

    #[test]
    fn the_task_picker_preserves_independent_lists_and_only_starts_project_items() {
        let mut tasks = super::super::Tasks::new(View::Issues, Source::GitHub);
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_owned();
        tasks.path = path.clone();
        tasks.issues = Some(Default::default());
        tasks.gitlab.merges = ready(
            Kind::MergeRequests,
            json!({"iid":34,"title":"Draft fix","description":"Inspect this"}),
        );
        tasks.gitlab.issues = ready(
            Kind::Issues,
            json!({"iid":18,"title":"Bug report","web_url":"https://gitlab.com/team/repo/-/issues/18"}),
        );
        tasks.gitlab.todos = ready(
            Kind::Todos,
            json!({"project":{"path_with_namespace":"other/team"},"target":{"title":"Check this"},"body":"Approved"}),
        );
        let mut markdown = egui_commonmark::CommonMarkCache::default();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(760.0, 470.0))
            .build_ui_state(
                move |ui, tasks: &mut super::super::Tasks| {
                    tasks.show(ui, &path, &mut markdown);
                },
                tasks,
            );
        h.get_by_label("No open issues.");
        h.get_by_label("Task source: GitHub").click();
        h.run_steps(3);
        h.get_by_label("GitLab").click();
        h.run_steps(3);
        assert_eq!(h.state().source, Source::GitLab);
        h.get_by_label("!34 Draft fix");
        h.get_by_label("Issues").click();
        h.run_steps(3);
        h.get_by_label("#18 Bug report").click();
        h.run_steps(3);
        h.get_by_label("Start workspace");
        h.get_by_label("Open in GitLab");
        h.get_by_label("My Todos").click();
        h.run_steps(3);
        h.get_by_label("other/team Check this").click();
        h.run_steps(3);
        assert!(h.query_by_label("Start workspace").is_none());
        h.get_by_label("Issues").click();
        h.run_steps(3);
        h.get_by_label("Back").click();
        h.run_steps(3);
        h.get_by_label("#18 Bug report");
        h.get_by_label("Task source: GitLab").click();
        h.run_steps(3);
        h.get_by_label("GitHub").click();
        h.run_steps(3);
        h.get_by_label("No open issues.");
    }
}
