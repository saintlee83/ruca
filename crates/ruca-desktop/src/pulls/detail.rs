//! The three detail tabs share one immutable GitHub revision. A header refresh
//! replaces all tab data, including receivers for reads that have not finished.

use super::{
    conversation::{Conversation, Place},
    edit,
    files::{Files, Viewed},
    lifecycle::{Conflict, Lifecycle},
    line_comment, marks,
    merge::Merge,
    people,
    runs::Runs,
    stack::Stack,
};
use crate::{controls, icons::Icon, job::Job, theme, toast};
use eframe::egui::{self, RichText, Ui};
use ruca_workspace::github::pull_details::{
    Collection, Header, Page, Revision, lifecycle::Standing,
};
use serde_json::Value;
use std::{io, path::Path, time::Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum Tab {
    #[default]
    Conversation,
    Files,
    Checks,
}

pub(super) struct Detail {
    header: Header,
    pub tab: Tab,
    pub conversation: Conversation,
    files: Files,
    runs: Runs,
    pub merge: Merge,
    pub lifecycle: Lifecycle,
    pub stack: Stack,
    loaded: Instant,
}

impl Detail {
    pub(super) fn shows_files(&self) -> bool {
        self.tab == Tab::Files && self.files.any()
    }

    pub(super) fn ready_for_refresh(&mut self, ctx: &egui::Context) -> bool {
        // An inactive tab can still be holding a completed job. Collect only
        // its existing requests, never start an unvisited page or retry it.
        self.conversation.collect(ctx);
        self.files.collect(ctx);
        self.runs.collect();
        !self.stack.actions.pending()
            && self.conversation.settled()
            && self.files.settled()
            && self.runs.settled()
    }

    pub fn new(header: Header, tab: Tab) -> Self {
        Self {
            header,
            tab,
            conversation: Conversation::default(),
            files: Files::default(),
            runs: Runs::default(),
            merge: Merge::default(),
            lifecycle: Lifecycle::default(),
            stack: Stack::default(),
            loaded: Instant::now(),
        }
    }

    pub fn revision(&self) -> &Revision {
        &self.header.revision
    }

    pub fn title(&self) -> Option<&str> {
        self.header.item["title"].as_str()
    }

    /// Comments and runs can change even when the patch is identical.
    /// A new head or base invalidates the patch, never the user's path choice.
    pub(super) fn on_return(self, header: Header) -> Self {
        if header.revision.repo != self.header.revision.repo
            || header.revision.number != self.header.revision.number
        {
            return Self::new(header, Tab::default());
        }
        let same_revision = self.header.revision == header.revision;
        let mut updated = Self::new(header, self.tab);
        if same_revision {
            updated.runs = self.runs.again();
        }
        updated.files = if same_revision {
            let mut files = self.files;
            files.reread_pictures();
            files
        } else {
            self.files.for_new_revision()
        };
        updated.merge = self.merge.on_return(same_revision);
        updated.lifecycle =
            self.lifecycle
                .on_return(&updated.header, same_revision, &mut updated.merge);
        updated.conversation = self.conversation.again();
        updated.stack = self.stack.again();
        updated
    }

    /// Whether a change to this pull request is on its way from any view.
    pub(super) fn sending(&self, ctx: &egui::Context, path: &Path) -> bool {
        let rev = self.revision();
        people::sending(ctx, rev) || Conversation::sending(ctx, path, rev)
    }

    /// Whether GitHub has moved on from what is shown here.
    pub(super) fn differs(&self, head: &str, state: &str) -> bool {
        let shown = match self.header.standing() {
            Standing::Draft => "Draft",
            Standing::Open => "Open",
            Standing::Closed => "Closed",
            Standing::Merged => "Merged",
        };
        shown != state || !self.revision().head.eq_ignore_ascii_case(head)
    }

    pub(super) fn conflict(&self) -> Option<Conflict<'_>> {
        self.lifecycle.conflict(&self.header)
    }

    /// The merge state and the changes to it in the Checks panel.
    pub(super) fn sidebar_actions(&mut self, ui: &mut Ui, path: &Path) {
        people::apply(ui.ctx(), &mut self.header, self.loaded);
        // What is below keeps its identity as the stack is read.
        ui.push_id("stack", |ui| self.stack.show(ui, path, &self.header, true));
        self.lifecycle
            .show(ui, path, &self.header, &mut self.merge, true);
        (self.merge).show(ui, &self.header, self.lifecycle.methods());
    }

    /// The people, the merge state and the changes to them in the dialog of a list row.
    pub(super) fn row_actions(&mut self, ui: &mut Ui, path: &Path) {
        people::apply(ui.ctx(), &mut self.header, self.loaded);
        // Who reviewed is not read for this, only who is asked to.
        let reviews = Pages {
            loaded: true,
            ..Default::default()
        };
        people::show(ui, path, &self.header, &reviews);
        ui.separator();
        self.lifecycle
            .show(ui, path, &self.header, &mut self.merge, true);
        (self.merge).show(ui, &self.header, self.lifecycle.methods());
    }

    pub(super) fn sidebar_comments(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        links: &mut crate::issues::workspaces::Links,
    ) -> Option<Place> {
        self.conversation.sidebar(ui, path, &self.header, links)
    }

    pub(super) fn close_item(&mut self, ui: &mut Ui) {
        self.lifecycle.close_item(ui, &self.header);
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        split: Option<bool>,
        viewed: &mut Viewed,
        mut links: Option<&mut crate::issues::workspaces::Links>,
    ) -> (bool, Option<String>) {
        let p = theme::palette(ui.ctx());
        if people::apply(ui.ctx(), &mut self.header, self.loaded) {
            // It has happened now too.
            let marks = marks::marks(ui.ctx(), path, self.revision());
            marks.lock().unwrap().reread();
        }
        let rev = &self.header.revision;
        let item = &self.header.item;
        if let Some(comment) = line_comment::collect(ui.ctx(), rev) {
            self.conversation.add(comment);
        }
        let mut url = None;
        let back = controls::toolbar_rows(ui, p.card, |ui| {
            let back = controls::ghost_button(ui, true, "Pull requests").clicked();
            let label = format!("{} #{}", rev.repo, rev.number);
            let beside = if links.is_some() { 270. } else { 130. };
            let width = ui.available_size_before_wrap().x - beside;
            ui.add_sized(
                [width.clamp(60.0, 320.0), 24.0],
                egui::Label::new(RichText::new(&label).monospace().size(12.0)).truncate(),
            )
            .on_hover_text(label);
            if let Some(links) = &links {
                links.row_for(ui, Some(&rev.url()), 3);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.lifecycle.more(ui, &self.header);
                if let Some(links) = links.as_deref_mut()
                    && links.button(ui, Some(&rev.url()), true)
                {
                    let review = crate::issues::workspaces::Review {
                        repo: rev.repo.clone(),
                        number: rev.number,
                        head: Some(rev.head.clone()),
                        remote: ruca_workspace::github::remote_of(path, &rev.repo),
                        fork: item["head"]["repo"]["full_name"]
                            .as_str()
                            .is_none_or(|head| !head.eq_ignore_ascii_case(&rev.repo)),
                    };
                    links.start =
                        Some(review.start(item["title"].as_str().unwrap_or("Pull request")));
                }
                if controls::icon_button(ui, Icon::ExternalLink, "Open on GitHub").clicked() {
                    url = Some(rev.url());
                }
                if controls::icon_button(ui, Icon::Copy, "Copy GitHub link").clicked() {
                    toast::copy(ui.ctx(), rev.url(), "GitHub link");
                }
            });
            back
        });
        if back {
            return (true, None);
        }
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(14, 8))
            .show(ui, |ui| {
                let subject = edit::Subject::pull(ui.ctx(), path, &self.header);
                edit::title(ui, path, &subject);
                ui.horizontal_wrapped(|ui| {
                    let (state, color) = if item["merged"] == true || item["merged_at"].is_string()
                    {
                        ("Merged", p.link)
                    } else if item["state"] == "closed" {
                        ("Closed", p.destructive)
                    } else if item["draft"] == true {
                        ("Draft", p.muted_foreground)
                    } else {
                        ("Open", p.status_success)
                    };
                    ui.colored_label(color, state);
                    if let Some(author) = item["user"]["login"].as_str() {
                        ui.label(format!("@{author}"));
                    }
                    let head = item["head"]["label"]
                        .as_str()
                        .or_else(|| item["head"]["ref"].as_str())
                        .unwrap_or("head");
                    let base = item["base"]["ref"].as_str().unwrap_or("base");
                    ui.monospace(format!("{head} → {base}"));
                    if ui
                        .link(&rev.head[..8])
                        .on_hover_text(format!("Copy head commit {}", rev.head))
                        .clicked()
                    {
                        toast::copy(ui.ctx(), &rev.head, "head commit");
                    }
                    if let Some(n) = item["changed_files"].as_u64() {
                        ui.weak(format!("{n} files"));
                    }
                    if let Some(n) = item["additions"].as_u64() {
                        ui.colored_label(p.git_added, format!("+{n}"));
                    }
                    if let Some(n) = item["deletions"].as_u64() {
                        ui.colored_label(p.git_deleted, format!("−{n}"));
                    }
                });
                self.stack.show(ui, path, &self.header, false);
            });
        controls::toolbar(ui, p.card, |ui| {
            if let Some(tab) = controls::segmented(
                ui,
                self.tab,
                &[
                    (Tab::Conversation, "Conversation"),
                    (Tab::Files, "Files"),
                    (Tab::Checks, "Checks"),
                ],
            ) {
                self.tab = tab;
            }
        });
        self.lifecycle
            .show(ui, path, &self.header, &mut self.merge, false);
        (self.merge).show(ui, &self.header, self.lifecycle.methods());
        ui.push_id(rev, |ui| match self.tab {
            Tab::Conversation => {
                if let Some((file, _)) = self.conversation.show(ui, path, &self.header, links) {
                    self.files.reveal(file);
                    self.tab = Tab::Files;
                }
            }
            Tab::Files => {
                let talk = (&mut self.conversation, links);
                url = (self.files)
                    .show(ui, path, &self.header, split, viewed, talk)
                    .or(url.take())
            }
            Tab::Checks => url = self.runs.show(ui, path, &self.header, links).or(url.take()),
        });
        (false, url)
    }
}

/// Independent pages let the overview remain usable when one GitHub endpoint is unavailable.
#[derive(Default)]
pub(super) struct Pages {
    pub rows: Vec<Value>,
    pub next: Option<u32>,
    pub pending: Option<Job<Page>>,
    pub error: Option<io::Error>,
    pub loaded: bool,
    /// How often `rows` became others.
    pub version: u64,
    /// How many pages `rows` holds.
    pub pages: u32,
    /// The pages being read again and their rows, which replace `rows` once all are here.
    pub again: Option<(u32, Vec<Value>)>,
}

impl Pages {
    pub(super) fn settled(&self) -> bool {
        self.pending.is_none() && self.error.is_none()
    }

    /// The same rows, until their pages have been read again.
    pub(super) fn again(self) -> Self {
        Self {
            pending: None,
            error: None,
            again: Some(Default::default()),
            ..self
        }
    }

    /// Adds an item sent from here, also to a read that may have begun before it.
    pub(super) fn add(&mut self, item: Value) {
        let known = self.rows.len();
        let again = self.again.as_mut().map(|(_, rows)| rows);
        for rows in std::iter::once(&mut self.rows).chain(again) {
            if !rows.iter().any(|row| row["id"] == item["id"]) {
                rows.push(item.clone());
            }
        }
        self.version += u64::from(self.rows.len() > known);
    }

    fn start(&mut self, ctx: &egui::Context, path: &Path, rev: &Revision, kind: Collection) {
        let page = match &self.again {
            Some((read, _)) => read + 1,
            None => self.next.unwrap_or(1),
        };
        let (path, rev) = (path.to_owned(), rev.clone());
        self.error = None;
        self.pending = Some(Job::start(ctx, move || rev.page(&path, kind, page)));
    }

    pub fn poll(&mut self, ctx: &egui::Context, path: &Path, rev: &Revision, kind: Collection) {
        if (!self.loaded || self.again.is_some()) && self.error.is_none() && self.pending.is_none()
        {
            self.start(ctx, path, rev, kind);
        }
        self.collect(ctx, kind);
    }

    /// Reads the page after those that are here, unless one is on its way or failed.
    pub fn go_on(&mut self, ctx: &egui::Context, path: &Path, rev: &Revision, kind: Collection) {
        if self.next.is_some() && self.again.is_none() && self.settled() {
            self.start(ctx, path, rev, kind);
        }
    }

    pub(super) fn collect(&mut self, ctx: &egui::Context, kind: Collection) {
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            match result {
                Ok(page) => {
                    // Pagination can shift as new comments arrive. Keep each item once.
                    let key = if kind == Collection::Files {
                        "filename"
                    } else {
                        "id"
                    };
                    let rows = match &mut self.again {
                        Some((_, rows)) => rows,
                        None => &mut self.rows,
                    };
                    let seen = rows
                        .iter()
                        .map(|v| &v[key])
                        .collect::<std::collections::HashSet<_>>();
                    let fresh = page
                        .items
                        .into_iter()
                        .filter(|row| !seen.contains(&row[key]))
                        .collect::<Vec<_>>();
                    rows.extend(fresh);
                    match self.again.take() {
                        Some((read, rows)) if page.next.is_some() && read + 1 < self.pages => {
                            self.again = Some((read + 1, rows));
                        }
                        Some((read, rows)) => {
                            (self.pages, self.rows) = (read + 1, rows);
                            self.next = page.next;
                        }
                        None => {
                            self.pages += 1;
                            self.next = page.next;
                        }
                    }
                    self.loaded = true;
                    self.version += 1;
                }
                Err(error) => self.error = Some(error),
            }
            ctx.request_repaint();
        }
    }

    pub fn controls(&mut self, ui: &mut Ui, path: &Path, rev: &Revision, kind: Collection) {
        let name = match kind {
            Collection::Comments => "comments",
            Collection::Reviews => "reviews",
            Collection::Threads => "review comments",
            Collection::Files => "files",
        };
        if self.pending.is_some() {
            // Rows read again stay on screen, and nothing moves around them.
            if self.again.is_none() || !self.loaded {
                ui.horizontal(|ui| {
                    crate::motion::spinner(ui);
                    ui.weak(format!("Loading {name}…"));
                });
            }
        } else if let Some(error) = &self.error {
            ui.colored_label(
                theme::palette(ui.ctx()).destructive,
                format!("Could not load {name}. {error}"),
            );
            if controls::ghost_button(ui, true, &format!("Retry {name}")).clicked() {
                self.start(ui.ctx(), path, rev, kind);
            }
        } else if self.next.is_some()
            && controls::ghost_button(ui, true, &format!("Load more {name}")).clicked()
        {
            self.start(ui.ctx(), path, rev, kind);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;

    #[test]
    fn inactive_pages_collect_finished_work_without_triggering_another_read() {
        let ctx = egui::Context::default();
        let mut page = Pages::default();
        page.collect(&ctx, Collection::Files);
        assert!(page.settled() && !page.loaded);
        for fail in [false, true] {
            page.pending = Some(Job::start(&ctx, move || {
                if fail {
                    return Err(io::Error::other("keep the failure"));
                }
                Ok(Page {
                    items: vec![json!({"filename":"a.rs"})],
                    next: Some(2),
                })
            }));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while page.pending.is_some() {
                page.collect(&ctx, Collection::Files);
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
            page.collect(&ctx, Collection::Files);
            assert_eq!(page.settled(), !fail);
            assert_eq!(page.rows.len(), 1);
            assert_eq!(page.next, Some(2));
            assert!(page.pending.is_none());
        }
    }

    #[test]
    fn rows_stay_until_every_page_of_them_has_been_read_again() {
        let ctx = egui::Context::default();
        let row = |id: u64| json!({"id": id});
        let read = |page: &mut Pages, ids: &[u64], next| {
            let items = ids.iter().map(|id| row(*id)).collect();
            page.pending = Some(Job::start(&ctx, move || Ok(Page { items, next })));
            let deadline = Instant::now() + std::time::Duration::from_secs(10);
            while page.pending.is_some() {
                page.collect(&ctx, Collection::Comments);
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
        };
        let ids = |page: &Pages| {
            page.rows
                .iter()
                .map(|r| r["id"].as_u64().unwrap())
                .collect::<Vec<_>>()
        };
        let mut page = Pages::default();
        read(&mut page, &[1, 2], Some(2));
        read(&mut page, &[3], Some(3));
        let mut page = page.again();
        assert_eq!(ids(&page), [1, 2, 3]);
        // The first page alone changes nothing, and a comment posted meanwhile is kept.
        read(&mut page, &[1, 4], Some(2));
        assert_eq!(ids(&page), [1, 2, 3]);
        page.add(row(9));
        read(&mut page, &[5], Some(3));
        assert_eq!(ids(&page), [1, 4, 9, 5]);
        assert!(page.again.is_none() && page.next == Some(3));
        read(&mut page, &[6], None);
        assert_eq!(ids(&page), [1, 4, 9, 5, 6]);
    }

    #[test]
    fn pages_follow_each_other_until_one_fails() {
        let ctx = egui::Context::default();
        let rev = sample('a').revision().clone();
        // There is no repository, so that the read fails before it asks GitHub.
        let nowhere = Path::new("offline");
        let kind = Collection::Files;
        let mut page = Pages {
            loaded: true,
            ..Default::default()
        };
        page.go_on(&ctx, nowhere, &rev, kind);
        assert!(page.pending.is_none(), "there is no other page");
        page.next = Some(2);
        page.go_on(&ctx, nowhere, &rev, kind);
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while page.pending.is_some() {
            page.collect(&ctx, kind);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(page.error.is_some() && page.next == Some(2));
        page.go_on(&ctx, nowhere, &rev, kind);
        assert!(page.pending.is_none(), "it waits for Retry");
    }

    #[test]
    fn a_pending_or_failed_page_requires_an_explicit_decision_before_refresh() {
        let mut page = Pages::default();
        assert!(page.settled());
        page.pending = Some(Job::start(&egui::Context::default(), || {
            Err(io::Error::other("offline"))
        }));
        assert!(!page.settled());
        page.pending = None;
        page.error = Some(io::Error::other("try again"));
        assert!(!page.settled());
        page.error = None;
        assert!(page.settled());
    }

    struct Fixture {
        detail: Detail,
        viewed: Viewed,
        back: bool,
        url: Option<String>,
    }

    pub(in crate::pulls) fn sample(head: char) -> Detail {
        let item = json!({
            "title":"Adjust the parser","number":7,"id":123,
            "body":"Read the parser changes.","user":{"login":"sam"},
            "base":{"repo":{"full_name":"owner/repo"},"sha":"b".repeat(40),"ref":"main"},
            "head":{"sha":head.to_string().repeat(40),"ref":"feature"},"changed_files":3,
        });
        let revision = Revision::from_item("owner/repo", 7, &item).unwrap();
        let conversation = Conversation::fixture(vec![
            json!({"id":11,"path":"src/b.rs","line":2,"side":"RIGHT","commit_id":revision.head,
                "body":"Check this","diff_hunk":"@@ -1 +1 @@","user":{"login":"ada"}}),
            json!({"id":12,"path":"src/a.rs","line":3,"commit_id":"e".repeat(40),"body":"Old line"}),
        ]);
        let files = Files::fixture(vec![
            json!({"filename":"src/a.rs","patch":"@@ -1 +1 @@\n-hi\n+hello\n"}),
            json!({"filename":"src/b.rs","patch":"@@ -1 +1 @@\n-world\n+there\n"}),
            json!({"filename":"icon.png"}),
        ]);
        let runs = Runs::fixture(&revision);
        Detail {
            header: Header {
                item,
                revision,
                access: None,
            },
            tab: Tab::Conversation,
            conversation,
            files,
            runs,
            merge: Merge::default(),
            lifecycle: Lifecycle::default(),
            stack: Stack::default(),
            loaded: Instant::now(),
        }
    }

    /// Steps until the comments' reactions were asked for. That fails here, and the error moves
    /// what is below it, which must not happen between the press and the release of a click.
    fn settle<S>(ui: &mut Harness<'_, S>) {
        for _ in 0..12_000 {
            ui.run_steps(1);
            if (ui.query_by_label_contains("Could not read reactions")).is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the read never finished");
    }

    fn window() -> Harness<'static, Fixture> {
        let mut ui = Harness::builder()
            .with_size(egui::vec2(960.0, 680.0))
            .build_ui_state(
                |ui, fixture: &mut Fixture| {
                    (fixture.back, fixture.url) = fixture.detail.show(
                        ui,
                        Path::new("offline"),
                        None,
                        &mut fixture.viewed,
                        None,
                    );
                },
                Fixture {
                    detail: sample('a'),
                    viewed: Default::default(),
                    back: false,
                    url: None,
                },
            );
        settle(&mut ui);
        ui
    }

    #[test]
    fn only_a_comment_on_the_current_revision_can_prepare_a_review_prompt() {
        let mut detail = sample('a');
        let mut viewed = Viewed::default();
        let mut ui = Harness::builder()
            .with_size(egui::vec2(970., 820.))
            .build_ui_state(
                move |ui, links: &mut crate::issues::workspaces::Links| {
                    let (back, url) =
                        detail.show(ui, Path::new("offline"), None, &mut viewed, Some(links));
                    assert!(!back && url.is_none());
                },
                crate::issues::workspaces::Links::default(),
            );
        settle(&mut ui);
        assert_eq!(ui.get_all_by_label("Address with agent").count(), 1);
        ui.get_by_label("Address with agent").click();
        ui.run_steps(3);
        assert!(ui.state().help.is_some());
        assert!(ui.state().open.is_none() && ui.state().start.is_none());
    }

    #[test]
    fn returning_to_the_same_revision_preserves_the_page_of_files() {
        let mut ui = window();
        ui.get_by_label("src/b.rs:2").click();
        ui.run_steps(3);
        ui.get_by_label("Collapse All").click();
        ui.run_steps(3);
        let previous = std::mem::replace(&mut ui.state_mut().detail, sample('d'));
        ui.state_mut().detail = previous.on_return(sample('a').header);
        ui.run_steps(3);
        ui.get_by_label("Expand src/b.rs");
        ui.get_by_label("Expand All");
    }

    #[test]
    fn a_current_thread_opens_its_file_and_the_three_tabs_share_one_header() {
        let mut ui = window();
        ui.get_by_label("Adjust the parser");
        ui.get_by_label("owner/repo #7");
        ui.get_by_label("Open on GitHub").click();
        ui.run_steps(1);
        assert_eq!(
            ui.state().url.as_deref(),
            Some("https://github.com/owner/repo/pull/7")
        );
        ui.get_by_label("Copy GitHub link").click();
        ui.run_steps(1);
        assert!(
            ui.output()
                .platform_output
                .commands
                .contains(&egui::OutputCommand::CopyText(
                    "https://github.com/owner/repo/pull/7".into()
                ))
        );
        ui.get_by_label("Earlier revision");
        ui.get_by_label("src/b.rs:2").click();
        ui.run_steps(3);
        assert_eq!(ui.state().detail.tab, Tab::Files);
        ui.get_by_label("Collapse src/b.rs");
        ui.get_by_label("Checks").click();
        ui.run_steps(3);
        ui.get_by_label("No checks");
        ui.get_by_label("Head aaaaaaaa");
        ui.get_by_label("Conversation").click();
        ui.run_steps(3);
        ui.get_by_label("Description");
        ui.get_by_label("Pull requests").click();
        ui.run_steps(1);
        assert!(ui.state().back);
    }

    #[test]
    fn viewed_marks_survive_refresh_only_for_the_reviewed_revision() {
        let mut ui = window();
        ui.get_by_label("Files").click();
        ui.run_steps(3);
        ui.get_by_label("Mark src/a.rs as viewed").click();
        ui.run_steps(3);
        ui.get_by_label("1 / 3 files viewed");
        for (head, label, mark) in [
            ('a', "1 / 3 files viewed", "Unmark src/a.rs as viewed"),
            ('c', "0 / 3 files viewed", "Mark src/a.rs as viewed"),
        ] {
            ui.state_mut().detail = sample(head);
            ui.state_mut().detail.tab = Tab::Files;
            ui.run_steps(3);
            ui.get_by_label(label);
            ui.get_by_label(mark);
        }
    }

    #[test]
    fn the_bar_of_a_pull_request_stays_whole_in_a_narrow_window() {
        let mut detail = sample('a');
        let mut viewed = Viewed::default();
        let mut ui = Harness::builder()
            .with_size(egui::vec2(340., 820.))
            .build_ui_state(
                move |ui, links: &mut crate::issues::workspaces::Links| {
                    detail.show(ui, Path::new("offline"), None, &mut viewed, Some(links));
                },
                crate::issues::workspaces::Links::default(),
            );
        crate::configure_style(&ui.ctx);
        for width in (340..700).step_by(20) {
            ui.set_size(egui::vec2(width as f32, 820.));
            ui.run_steps(3);
            let bars = egui::Rect::from_x_y_ranges(f32::NEG_INFINITY..=f32::INFINITY, 0.0..=80.0);
            crate::narrow_tests::apart(&ui, bars, &width.to_string());
            let start = ui.get_by_label("Start workspace").rect().center().y;
            let back = ui.get_by_label("Pull requests").rect();
            assert!(width < 500 || back.y_range().contains(start), "{width}");
        }
    }
}
