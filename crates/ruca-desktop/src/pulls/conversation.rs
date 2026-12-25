//! Render the PR description, ordinary comments, reviews and inline discussions.

use super::{detail::Pages, edit, marks, people, replies};
use crate::{controls, theme};
use eframe::egui::{self, RichText, Ui};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use ruca_workspace::github::pull_details::{Collection, Header, Revision};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Default)]
pub(super) struct Conversation {
    comments: Pages,
    reviews: Pages,
    threads: Pages,
    markdown: CommonMarkCache,
    /// Resolved states and reactions were asked for since this page was read.
    marked: bool,
}

/// The file of a review comment, and the line when it still exists in the head.
pub(super) type Place = (String, Option<u64>);

struct Entry<'a> {
    source: Collection,
    item: &'a Value,
    replies: Vec<&'a Value>,
}

fn timestamp(item: &Value) -> &str {
    item["submitted_at"]
        .as_str()
        .or_else(|| item["created_at"].as_str())
        .unwrap_or_default()
}

fn timeline<'a>(
    comments: &'a [Value],
    reviews: &'a [Value],
    threads: &'a [Value],
) -> Vec<Entry<'a>> {
    let mut entries = vec![];
    for (source, items) in [
        (Collection::Reviews, reviews),
        (Collection::Comments, comments),
    ] {
        for item in items {
            if source == Collection::Reviews
                && item["state"] == "COMMENTED"
                && item["body"]
                    .as_str()
                    .is_none_or(|body| body.trim().is_empty())
            {
                continue;
            }
            entries.push(Entry {
                source,
                item,
                replies: vec![],
            });
        }
    }
    let roots: HashSet<_> = threads
        .iter()
        .filter(|c| c["in_reply_to_id"].is_null())
        .filter_map(|c| c["id"].as_u64())
        .collect();
    let mut replies: HashMap<_, Vec<_>> = HashMap::new();
    for item in threads {
        if let Some(id) = item["in_reply_to_id"].as_u64()
            && roots.contains(&id)
        {
            replies.entry(id).or_default().push(item);
        }
    }
    for item in threads {
        if item["in_reply_to_id"]
            .as_u64()
            .is_some_and(|id| roots.contains(&id))
        {
            continue;
        }
        let mut nested = item["id"]
            .as_u64()
            .and_then(|id| replies.remove(&id))
            .unwrap_or_default();
        nested.sort_by_key(|item| timestamp(item));
        entries.push(Entry {
            source: Collection::Threads,
            item,
            replies: nested,
        });
    }
    entries.sort_by_key(|entry| timestamp(entry.item));
    entries
}

fn text(ui: &mut Ui, markdown: &mut CommonMarkCache, body: &Value) {
    if let Some(body) = body.as_str().filter(|s| !s.trim().is_empty()) {
        CommonMarkViewer::new()
            .explicit_image_uri_scheme(true)
            .show(ui, markdown, body);
    }
}

fn who(ui: &mut Ui, item: &Value, about: &str) {
    ui.horizontal_wrapped(|ui| {
        let name = item["user"]["login"].as_str().unwrap_or("unknown");
        ui.strong(format!("@{name}"));
        ui.label(about);
        ui.weak(timestamp(item).replace('T', " "));
    });
}

fn location(item: &Value) -> Option<String> {
    let file = item["path"].as_str()?;
    let line = item["line"]
        .as_u64()
        .or_else(|| item["original_line"].as_u64());
    Some(match line {
        Some(n) => format!("{file}:{n}"),
        None => file.into(),
    })
}

fn outdated(item: &Value, revision: &Revision) -> bool {
    item["commit_id"]
        .as_str()
        .is_some_and(|id| !id.eq_ignore_ascii_case(&revision.head))
        || (item["line"].is_null() && item["original_line"].is_number())
}

impl Conversation {
    pub(super) fn collect(&mut self, ctx: &egui::Context) {
        self.comments.collect(ctx, Collection::Comments);
        self.reviews.collect(ctx, Collection::Reviews);
        self.threads.collect(ctx, Collection::Threads);
    }

    /// Shows a comment posted here. A read that returns it too keeps this one.
    pub(super) fn add(&mut self, comment: Value) {
        // Only a comment on the pull request itself names it as an issue.
        if comment["issue_url"].is_string() {
            self.comments.add(comment);
        } else {
            self.threads.add(comment);
        }
    }

    /// The same comments, until each of their pages has been read again.
    pub(super) fn again(self) -> Self {
        Self {
            comments: self.comments.again(),
            reviews: self.reviews.again(),
            threads: self.threads.again(),
            markdown: self.markdown,
            marked: false,
        }
    }

    /// Whether a comment, reply or mark of this pull request is being sent from any view.
    pub(super) fn sending(ctx: &egui::Context, path: &Path, rev: &Revision) -> bool {
        replies::drafts(ctx, path, rev).lock().unwrap().sending()
            || marks::marks(ctx, path, rev).lock().unwrap().sending()
    }

    pub(super) fn settled(&self) -> bool {
        self.comments.settled() && self.reviews.settled() && self.threads.settled()
    }

    #[cfg(test)]
    pub(super) fn fixture(threads: Vec<Value>) -> Self {
        let page = |rows| Pages {
            rows,
            loaded: true,
            ..Default::default()
        };
        Self {
            comments: page(vec![]),
            reviews: page(vec![]),
            threads: page(threads),
            markdown: Default::default(),
            marked: false,
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        header: &Header,
        links: Option<&mut crate::issues::workspaces::Links>,
    ) -> Option<Place> {
        self.poll(ui.ctx(), path, header);
        egui::ScrollArea::vertical()
            .id_salt("pr-conversation")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                controls::column(ui, 860.0, |ui| {
                    ui.add_space(10.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    if !edit::description(ui, path, header, &mut self.markdown) {
                        let body = &header.item["body"];
                        if body.as_str().is_none_or(|s| s.trim().is_empty()) {
                            ui.weak("No description.");
                        } else {
                            text(ui, &mut self.markdown, body);
                        }
                    }
                    ui.separator();
                    people::show(ui, path, header, &self.reviews);
                    ui.separator();
                    let place = self.items(ui, path, header, links, true);
                    ui.add_space(12.0);
                    place
                })
            })
            .inner
    }

    /// The people and comments in the Checks panel, which scrolls them itself.
    pub fn sidebar(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        header: &Header,
        links: &mut crate::issues::workspaces::Links,
    ) -> Option<Place> {
        self.poll(ui.ctx(), path, header);
        people::show(ui, path, header, &self.reviews);
        ui.separator();
        ui.strong("Comments");
        self.items(ui, path, header, Some(links), false)
    }

    fn poll(&mut self, ctx: &egui::Context, path: &Path, header: &Header) {
        let rev = &header.revision;
        for (page, kind) in [
            (&mut self.comments, Collection::Comments),
            (&mut self.reviews, Collection::Reviews),
            (&mut self.threads, Collection::Threads),
        ] {
            page.poll(ctx, path, rev, kind);
        }
        for item in replies::drafts(ctx, path, rev).lock().unwrap().poll(ctx) {
            self.add(item);
        }
        let mut nodes = [&self.comments, &self.reviews, &self.threads]
            .into_iter()
            .flat_map(|page| &page.rows)
            .filter_map(|item| item["node_id"].as_str())
            .peekable();
        // Whether the pull request may be edited is read too when nobody has commented.
        let loaded = self.comments.loaded && self.reviews.loaded && self.threads.loaded;
        let fresh = !self.marked && (loaded || nodes.peek().is_some());
        self.marked |= fresh;
        let marks = marks::marks(ctx, path, rev);
        marks.lock().unwrap().poll(ctx, path, rev, fresh, nodes);
    }

    /// Every comment, review and thread in order, for the page or the Checks panel. Returns the location that was clicked.
    fn items(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        header: &Header,
        mut links: Option<&mut crate::issues::workspaces::Links>,
        page: bool,
    ) -> Option<Place> {
        let rev = &header.revision;
        let p = theme::palette(ui.ctx());
        let drafts = replies::drafts(ui.ctx(), path, rev);
        let mut drafts = drafts.lock().unwrap();
        let marks = marks::marks(ui.ctx(), path, rev);
        let mut marks = marks.lock().unwrap();
        let open = if page {
            "Show file in Files"
        } else {
            "Open file"
        };
        let mut place = None;
        let items = timeline(&self.comments.rows, &self.reviews.rows, &self.threads.rows);
        if !items.is_empty() {
            marks.notice(ui);
        }
        if items.is_empty() && self.comments.loaded && self.reviews.loaded && self.threads.loaded {
            ui.weak("No reviews or comments yet.");
        }
        let mut shown = HashSet::new();
        for entry in items {
            let item = entry.item;
            controls::card(p.card, p.border)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let about = match entry.source {
                        Collection::Reviews => item["state"]
                            .as_str()
                            .unwrap_or("reviewed")
                            .to_lowercase()
                            .replace('_', " "),
                        Collection::Threads if item["in_reply_to_id"].is_number() => {
                            format!("replied to comment #{}", item["in_reply_to_id"])
                        }
                        Collection::Threads => "commented on a change".into(),
                        _ => "commented".into(),
                    };
                    who(ui, item, &about);
                    if let Some(location) = location(item) {
                        ui.horizontal_wrapped(|ui| {
                            let outdated = outdated(item, rev);
                            if outdated && page {
                                ui.monospace(&location);
                            } else if ui.link(&location).on_hover_text(open).clicked() {
                                // A line of the base or of an older commit is not a line of
                                // the file as it is now.
                                let line = item["line"]
                                    .as_u64()
                                    .filter(|_| !outdated && item["side"] != "LEFT");
                                place = item["path"].as_str().map(|file| (file.to_owned(), line));
                            }
                            if outdated {
                                ui.weak("Earlier revision");
                            }
                            if let Some(side) = item["side"].as_str() {
                                ui.weak(if side == "LEFT" { "Base" } else { "Head" });
                            }
                        });
                        if let Some(hunk) =
                            item["diff_hunk"].as_str().filter(|s| page && !s.is_empty())
                        {
                            egui::ScrollArea::both()
                                .id_salt(("context", item["id"].as_u64()))
                                .max_height(145.0)
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(hunk).monospace().size(12.0),
                                        )
                                        .extend()
                                        .selectable(true),
                                    );
                                });
                        }
                    }
                    text(ui, &mut self.markdown, &item["body"]);
                    if let Some(links) = links.as_deref_mut()
                        && !outdated(item, rev)
                        && item["body"].as_str().is_some_and(|s| !s.trim().is_empty())
                        && ui
                            .small_button("Address with agent")
                            .on_hover_text(
                                "Review a prompt for this comment. No GitHub reply will be posted.",
                            )
                            .clicked()
                    {
                        links.help = super::actions::Request::comment(header, item);
                    }
                    if let Some(node) = item["node_id"].as_str() {
                        marks.reactions(ui, path, header, node);
                    }
                    for reply in &entry.replies {
                        ui.separator();
                        ui.indent(("reply", reply["id"].as_u64()), |ui| {
                            who(ui, reply, "replied");
                            text(ui, &mut self.markdown, &reply["body"]);
                            if let Some(node) = reply["node_id"].as_str() {
                                marks.reactions(ui, path, header, node);
                            }
                        });
                    }
                    if entry.source == Collection::Threads
                        && item["in_reply_to_id"].is_null()
                        && let Some(root) = item["id"].as_u64()
                    {
                        shown.insert(root);
                        if let Some(node) = item["node_id"].as_str() {
                            marks.thread(ui, path, header, node);
                        }
                        let users = std::iter::once(item)
                            .chain(entry.replies)
                            .filter_map(|c| c["user"]["login"].as_str());
                        drafts.show(ui, &mut self.markdown, path, header, Some(root), users);
                    }
                });
        }
        if self.threads.pending.is_none() {
            for root in drafts
                .roots()
                .filter(|id| !shown.contains(id))
                .collect::<Vec<_>>()
            {
                controls::card(p.card, p.border)
                    .inner_margin(12)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.strong(format!("Unsent reply to comment #{root}"));
                        ui.weak("This review thread is not loaded.");
                        let users = std::iter::empty();
                        drafts.show(ui, &mut self.markdown, path, header, Some(root), users);
                    });
            }
        }
        for (pages, kind) in [
            (&mut self.comments, Collection::Comments),
            (&mut self.reviews, Collection::Reviews),
            (&mut self.threads, Collection::Threads),
        ] {
            pages.controls(ui, path, rev, kind);
        }
        let users = std::iter::once(&header.item["user"])
            .chain(header.item["assignees"].as_array().into_iter().flatten())
            .chain(self.comments.rows.iter().map(|comment| &comment["user"]))
            .filter_map(|user| user["login"].as_str());
        drafts.show(ui, &mut self.markdown, path, header, None, users);
        if header.item["locked"] == true {
            ui.weak("This conversation is locked. Only people with write access can comment.");
        }
        place
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_reviews_are_omitted_and_replies_stay_with_their_file_context() {
        let reviews = [
            json!({"user":{"login":"ada"},"state":"CHANGES_REQUESTED","body":"Two things.","submitted_at":"2026-01-01"}),
            json!({"state":"COMMENTED","body":""}),
            json!({"state":"APPROVED","body":"","submitted_at":"2026-01-03"}),
        ];
        let threads = [
            json!({"id":5,"in_reply_to_id":3,"body":"Reply","created_at":"2026-01-05"}),
            json!({"id":3,"path":"src/a.rs","line":12,"body":"Name it.","created_at":"2026-01-02"}),
            json!({"id":4,"path":"src/b.rs","line":null,"original_line":3,"body":"Gone now.","created_at":"2026-01-04"}),
            json!({"id":6,"in_reply_to_id":99,"body":"Parent not loaded","created_at":"2026-01-06"}),
        ];
        let comments = [json!({"id":1,"body":"First","created_at":"2025-12-31"})];
        let list = timeline(&comments, &reviews, &threads);
        assert_eq!(list.len(), 6);
        assert_eq!(list[0].item["body"], "First");
        assert_eq!(list[1].item["state"], "CHANGES_REQUESTED");
        assert_eq!(location(list[2].item).as_deref(), Some("src/a.rs:12"));
        assert_eq!(list[2].replies[0]["body"], "Reply");
        assert_eq!(list[3].item["state"], "APPROVED");
        assert_eq!(location(list[4].item).as_deref(), Some("src/b.rs:3"));
        assert_eq!(list[5].item["body"], "Parent not loaded");
    }
}
