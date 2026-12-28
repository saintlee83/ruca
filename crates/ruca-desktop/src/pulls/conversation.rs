//! Render the PR description, ordinary comments, reviews and inline discussions.

use super::{detail::Pages, edit, marks, people, picks, replies};
use crate::{
    chat::hidden,
    controls,
    diff::{Card, Lines, Position},
    find::drawn::InCard,
    icons::{self, Icon},
    issues::{
        comments::{self, Key},
        timeline::Between,
        workspaces::Links,
    },
    theme,
};
use eframe::egui::{self, Rect, RichText, Ui, Vec2, vec2};
use egui_commonmark::CommonMarkCache;
use ruca_workspace::github::{
    people::Item,
    pull_details::{Collection, Header, Revision},
};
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
    /// The rows of each review thread by the ID of its first comment, for the lines of the files.
    rows: HashMap<u64, Vec<usize>>,
    /// Resolved states and reactions were asked for since this page was read.
    marked: bool,
    /// Tab was pressed in the last frame: only this one tells where the focus went.
    tabbed: bool,
}

#[cfg(test)]
thread_local! {
    pub(super) static ONLY_SEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A conversation with more entries than this lays out only those near the view.
const MANY: usize = 50;

/// The file of a review comment, and the line when it still exists in the head.
pub(super) type Place = (String, Option<u64>);

pub(super) struct Entry<'a> {
    source: Collection,
    pub item: &'a Value,
    replies: Vec<&'a Value>,
}

impl<'a> Entry<'a> {
    pub fn key(&self) -> Option<Key> {
        Some((self.source, self.item["id"].as_u64()?))
    }

    /// The comment and the replies to it.
    pub fn all(&self) -> impl Iterator<Item = &'a Value> + use<'a, '_> {
        std::iter::once(self.item).chain(self.replies.iter().copied())
    }

    /// The first comment of a thread. A reply whose thread is not loaded stands by itself.
    fn root(&self) -> Option<u64> {
        let starts = self.source == Collection::Threads && self.item["in_reply_to_id"].is_null();
        self.item["id"].as_u64().filter(|_| starts)
    }

    #[cfg(test)]
    pub fn fixture(item: &'a Value, replies: Vec<&'a Value>) -> Self {
        Self {
            source: Collection::Threads,
            item,
            replies,
        }
    }

    pub fn resolved(&self, marks: &marks::Marks) -> bool {
        let node = self.item["node_id"].as_str();
        self.root().is_some() && node.is_some_and(|node| marks.resolved(node))
    }
}

/// A review that only holds the comments on its lines, which stand by themselves.
fn silent(source: Collection, item: &Value) -> bool {
    let body = item["body"].as_str().unwrap_or_default();
    source == Collection::Reviews && item["state"] == "COMMENTED" && body.trim().is_empty()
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
            if silent(source, item) {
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
        nested.sort_by_key(|item| comments::written(item));
        entries.push(Entry {
            source: Collection::Threads,
            item,
            replies: nested,
        });
    }
    entries.sort_by_key(|entry| comments::written(entry.item));
    entries
}

/// What a comment says, or nothing if that is blank.
fn said_in(item: &Value) -> &str {
    let body = item["body"].as_str();
    body.filter(|s| !s.trim().is_empty()).unwrap_or_default()
}

fn text(ui: &mut Ui, markdown: &mut CommonMarkCache, body: &Value) {
    if let Some(body) = body.as_str().filter(|s| !s.trim().is_empty()) {
        crate::markdown::text(ui, markdown, body);
    }
}

/// Where a comment stands now, or once stood.
fn lines(item: &Value) -> Option<Lines> {
    let [start, end] = if item["line"].is_number() {
        ["start_line", "line"]
    } else {
        ["original_start_line", "original_line"]
    };
    let at = |line: &str, side: &str| {
        let line = u32::try_from(item[line].as_u64()?).ok()?;
        let side = item[side].as_str().or(item["side"].as_str());
        let left = side == Some("LEFT");
        Some(Position { line, left })
    };
    Some(Lines {
        start: at(start, "start_side"),
        end: at(end, "side")?,
    })
}

fn location(item: &Value) -> Option<String> {
    let file = hidden::reveal(item["path"].as_str()?);
    Some(match lines(item) {
        Some(lines) => lines.name(&file),
        None => file,
    })
}

pub(super) fn outdated(item: &Value, revision: &Revision) -> bool {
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
            rows: self.rows,
            marked: false,
            tabbed: false,
        }
    }

    /// Whether a comment, reply, edit or mark of this pull request is being sent from any view.
    pub(super) fn sending(ctx: &egui::Context, path: &Path, rev: &Revision) -> bool {
        replies::drafts(ctx, path, rev).lock().unwrap().sending()
            || marks::marks(ctx, path, rev).lock().unwrap().sending()
            || (comments::edits(ctx, path, &rev.url()).lock().unwrap()).sending()
    }

    /// When the first comment that is not read yet was written, at the earliest.
    fn read_until(&self) -> Option<&str> {
        [&self.comments, &self.reviews, &self.threads]
            .into_iter()
            .filter(|pages| !pages.loaded || pages.next.is_some())
            .map(|pages| pages.rows.last().map(comments::written).unwrap_or_default())
            .min()
    }

    pub(super) fn settled(&self) -> bool {
        self.comments.settled() && self.reviews.settled() && self.threads.settled()
    }

    #[cfg(test)]
    pub(super) fn with_reviews(mut self, reviews: Vec<Value>) -> Self {
        self.reviews.rows = reviews;
        self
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
            rows: Default::default(),
            marked: false,
            tabbed: false,
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        header: &Header,
        mut links: Option<&mut Links>,
    ) -> Option<Place> {
        self.poll(ui.ctx(), path, header);
        if let Some(links) = links.as_deref_mut() {
            self.batch(ui, path, header, links);
        }
        egui::ScrollArea::vertical()
            .id_salt("pr-conversation")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                controls::column(ui, 860.0, |ui| {
                    ui.add_space(10.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let subject = edit::Subject::pull(ui.ctx(), path, header);
                    if !edit::description(ui, path, &subject, &mut self.markdown) {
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
        links: &mut Links,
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
        let edits = comments::edits(ctx, path, &rev.url());
        let mut edits = edits.lock().unwrap();
        edits.poll(ctx);
        edits.apply(Collection::Comments, &mut self.comments.rows);
        edits.apply(Collection::Reviews, &mut self.reviews.rows);
        // Find searches what the files are given of the threads.
        let changed = edits.apply(Collection::Threads, &mut self.threads.rows);
        self.threads.version += u64::from(changed);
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

    /// The button for the chosen comments, below the page where it moves nothing.
    fn batch(&self, ui: &mut Ui, path: &Path, header: &Header, links: &mut Links) {
        let shared = picks::picks(ui.ctx(), path, &header.revision);
        let mut picks = shared.lock().unwrap();
        if picks.empty() {
            return;
        }
        let entries = timeline(&self.comments.rows, &self.reviews.rows, &self.threads.rows);
        if picks.any(&entries) {
            let marks = marks::marks(ui.ctx(), path, &header.revision);
            let marks = marks.lock().unwrap();
            egui::TopBottomPanel::bottom(ui.id().with("pr-chosen"))
                .frame(egui::Frame::new().inner_margin(8))
                .show_inside(ui, |ui| {
                    picks.batch(&shared, ui, &marks, header, links, &entries);
                });
        }
    }

    /// Every comment, review and thread in order, for the page or the Checks panel. Returns the location that was clicked.
    fn items(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        header: &Header,
        mut links: Option<&mut Links>,
        page: bool,
    ) -> Option<Place> {
        let rev = &header.revision;
        let p = theme::palette(ui.ctx());
        let drafts = replies::drafts(ui.ctx(), path, rev);
        let mut drafts = drafts.lock().unwrap();
        let marks = marks::marks(ui.ctx(), path, rev);
        let mut marks = marks.lock().unwrap();
        let shared = picks::picks(ui.ctx(), path, rev);
        let mut picks = shared.lock().unwrap();
        let url = rev.url();
        let edits = comments::edits(ui.ctx(), path, &url);
        let mut edits = edits.lock().unwrap();
        let mut place = None;
        let items = timeline(&self.comments.rows, &self.reviews.rows, &self.threads.rows);
        // The page shows what happened, also when there is no comment.
        if page || !items.is_empty() {
            marks.notice(ui);
        }
        if !items.is_empty() {
            picks.filter(ui, &marks, &items, links.is_some());
            if let Some(links) = links.as_deref_mut().filter(|_| !page) {
                picks.batch(&shared, ui, &marks, header, links, &items);
            }
        }
        if items.is_empty() && self.comments.loaded && self.reviews.loaded && self.threads.loaded {
            ui.weak("No reviews or comments yet.");
        }
        let mut shown = HashSet::new();
        // More that was read can change the height of what is out of view.
        let read = self.comments.version + self.reviews.version + self.threads.version;
        let many = (items.len() > MANY).then(|| read + marks.known.notes.len() as u64);
        let tab = ui.input(|i| i.key_pressed(egui::Key::Tab));
        let all = std::mem::replace(&mut self.tabbed, tab) || controls::all_needed(ui.ctx());
        // In a test window there always is a screen reader.
        #[cfg(test)]
        let all = all && !ONLY_SEEN.get();
        let timeline = marks.known.timeline.clone().unwrap_or_default();
        let mut between = page.then(|| Between::new(&timeline, "", self.read_until()));
        let mut tools = Tools {
            markdown: &mut self.markdown,
            drafts: &mut drafts,
            marks: &mut marks,
            picks: &mut picks,
            edits: &mut edits,
            links,
            path,
            header,
            url: &url,
            on: &people::item(header),
            all,
            find: None,
        };
        let spot = if page { Spot::Page } else { Spot::Panel };
        let mut resolved = vec![];
        for entry in &items {
            shown.extend(entry.root());
            // What is being written there stays in sight.
            if !tools.picks.shows(entry) && !tools.writing(entry) {
                continue;
            }
            if entry.resolved(tools.marks) {
                resolved.push(entry);
                continue;
            }
            if let Some(between) = &mut between {
                let at = comments::written(entry.item);
                between.until(ui, at, |event| tools.picks.takes(event));
            }
            place = tools.row(ui, entry, spot, many).or(place);
        }
        if let Some(between) = between {
            between.finish(ui, |event| tools.picks.takes(event));
        }
        if !resolved.is_empty() {
            let title = RichText::new(format!("Resolved · {}", resolved.len()));
            let salt = ("pr-resolved", &rev.repo, rev.number);
            let title = egui::CollapsingHeader::new(title);
            let fold = controls::section(ui, title, salt, |ui| {
                for entry in &resolved {
                    place = tools.row(ui, entry, spot, many).or(place.take());
                }
            });
            if fold.body_returned.is_none() {
                for entry in resolved {
                    if tools.writing(entry) {
                        place = tools.row(ui, entry, spot, many).or(place);
                    }
                }
            }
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
            if pages.pending.is_none() {
                let here = |id| {
                    let mut rows = pages.rows.iter();
                    rows.any(|row| row["id"] == id && !silent(kind, row))
                };
                edits.others(ui, kind, here);
            }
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

    /// Reads the review threads for the files, with `on` page after page until all are here.
    pub(super) fn poll_threads(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        header: &Header,
        on: bool,
    ) {
        self.poll(ctx, path, header);
        if on {
            let kind = Collection::Threads;
            self.threads.go_on(ctx, path, &header.revision, kind);
        }
    }

    /// What is still to be read of the review threads, and what went wrong. Reports whether
    /// there are more pages of them.
    pub(super) fn threads_left(&mut self, ui: &mut Ui, path: &Path, rev: &Revision) -> bool {
        if !self.threads.rows.is_empty() {
            marks::marks(ui.ctx(), path, rev).lock().unwrap().notice(ui);
        }
        (self.threads).controls(ui, path, rev, Collection::Threads);
        self.threads.next.is_some()
    }

    /// Whether the review threads are others than those [`Self::cards`] gave.
    pub(super) fn version(&self) -> u64 {
        self.threads.version
    }

    /// The review threads by the path of their file, those of one line in their order.
    pub(super) fn cards(&mut self, rev: &Revision) -> HashMap<String, Vec<Card>> {
        let rows = &self.threads.rows;
        let places: HashMap<_, _> = (rows.iter().enumerate())
            .filter_map(|(at, row)| Some((row["id"].as_u64()?, at)))
            .collect();
        let place = |item: &Value| places.get(&item["id"].as_u64()?).copied();
        let mut cards: HashMap<_, Vec<_>> = HashMap::new();
        self.rows.clear();
        for entry in timeline(&[], &[], rows) {
            let item = entry.item;
            let (Some(key), Some(file)) = (item["id"].as_u64(), item["path"].as_str()) else {
                continue;
            };
            let at = lines(item).filter(|_| !outdated(item, rev));
            let bodies = std::iter::once(&item).chain(&entry.replies);
            let said = bodies.map(|c| crate::markdown::search_text(said_in(c), false));
            let card = Card::new(key, at.map(|lines| lines.end)).saying(said);
            cards.entry(file.to_owned()).or_default().push(card);
            let thread = std::iter::once(item).chain(entry.replies);
            self.rows.insert(key, thread.filter_map(place).collect());
        }
        cards
    }

    /// Draws one review thread between the lines of its file, `placed` if it is at its own. One
    /// that is resolved or about an earlier revision is a line that opens it.
    pub(super) fn card(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        header: &Header,
        links: Option<&mut Links>,
        (key, placed, find): (u64, bool, Option<&mut InCard>),
        open: &mut HashSet<u64>,
    ) {
        let rows = self.rows.get(&key).into_iter().flatten();
        let mut rows = rows.filter_map(|at| self.threads.rows.get(*at));
        let Some(item) = rows.next() else { return };
        let entry = Entry {
            source: Collection::Threads,
            item,
            replies: rows.collect(),
        };
        let rev = &header.revision;
        let drafts = replies::drafts(ui.ctx(), path, rev);
        let mut drafts = drafts.lock().unwrap();
        let marks = marks::marks(ui.ctx(), path, rev);
        let mut marks = marks.lock().unwrap();
        let picks = picks::picks(ui.ctx(), path, rev);
        let mut picks = picks.lock().unwrap();
        let url = rev.url();
        let edits = comments::edits(ui.ctx(), path, &url);
        let mut edits = edits.lock().unwrap();
        let resolved = entry.resolved(&marks);
        let hidden = (marks.note(item)).is_some_and(|note| note.hidden.is_some());
        let mut tools = Tools {
            markdown: &mut self.markdown,
            drafts: &mut drafts,
            marks: &mut marks,
            picks: &mut picks,
            edits: &mut edits,
            links,
            path,
            header,
            url: &url,
            on: &people::item(header),
            all: true,
            find,
        };
        let earlier = outdated(item, rev);
        if resolved || earlier {
            if tools.find.as_ref().is_some_and(|find| find.opens()) {
                open.insert(key);
            }
            // What is being written there stays in sight.
            let shown = open.contains(&key) || tools.writing(&entry);
            let mut told = vec![];
            told.extend(resolved.then(|| "Resolved".to_owned()));
            told.extend(earlier.then(|| "Earlier revision".to_owned()));
            told.extend(location(item).filter(|_| !placed));
            let name = comments::author(item);
            let body = item["body"].as_str().unwrap_or_default().trim();
            let body = if hidden { "hidden on GitHub" } else { body };
            let first = body.lines().next().unwrap_or_default();
            let first: String = first.chars().take(200).collect();
            told.push(format!("@{name}: {}", hidden::reveal(&first)));
            let label = told.join(" · ").replace(char::is_control, " ");
            let (icon, verb) = if shown {
                (Icon::ChevronDown, "Collapse")
            } else {
                (Icon::ChevronRight, "Expand")
            };
            let icon = icons::widget(icon, 14.0, theme::palette(ui.ctx()).muted_foreground);
            let text = RichText::new(&label).size(12.0);
            let row = ui.add(
                egui::Button::image_and_text(icon, text)
                    .frame(false)
                    .truncate(),
            );
            controls::name(&row, &format!("{verb} {label}"));
            if row.clicked() && !open.remove(&key) {
                open.insert(key);
            }
            if !shown {
                return;
            }
        }
        tools.entry(ui, &entry, Spot::File { placed });
    }
}

/// Where a comment is drawn, which decides what has to be said of its place.
#[derive(Clone, Copy, PartialEq)]
enum Spot {
    Page,
    Panel,
    /// Among the lines of its file, at its own ones or below the file's header.
    File {
        placed: bool,
    },
}

struct Tools<'a> {
    markdown: &'a mut CommonMarkCache,
    drafts: &'a mut replies::Drafts,
    marks: &'a mut marks::Marks,
    picks: &'a mut picks::Picks,
    edits: &'a mut comments::Edits,
    links: Option<&'a mut Links>,
    path: &'a Path,
    header: &'a Header,
    /// The address of the pull request on GitHub.
    url: &'a str,
    on: &'a Item,
    /// Entries far out of view are drawn, too: Tab or a screen reader may go there.
    all: bool,
    /// What is searched in the files.
    find: Option<&'a mut InCard>,
}

impl Tools<'_> {
    /// Whether a reply to this thread or an edit in it is unsent.
    fn writing(&self, entry: &Entry) -> bool {
        let id = |item: &Value| item["id"].as_u64();
        self.drafts.roots().any(|root| entry.root() == Some(root))
            || (entry.all().filter_map(id)).any(|id| self.edits.has((entry.source, id)))
    }

    /// Who wrote one comment, with its menu.
    fn who(&mut self, ui: &mut Ui, source: Collection, item: &Value, about: &str) {
        let key = (source, item["id"].as_u64().unwrap_or_default());
        let text = item["body"].as_str().unwrap_or_default();
        let own = self.marks.note(item).is_some_and(|note| note.own);
        let own = own && !text.trim().is_empty();
        if comments::heading(ui, item, about, (self.url, key), own) {
            self.edits.begin(key, item, ui.id());
        }
    }

    /// The text of one comment, or its editor.
    fn text(&mut self, ui: &mut Ui, source: Collection, item: &Value) {
        let key = (source, item["id"].as_u64().unwrap_or_default());
        let body = said_in(item);
        let mut found = (self.find.as_deref_mut()).map(|find| (find.next(body), find));
        if (self.edits).show(ui, self.markdown, self.path, self.on, (key, item)) {
            return;
        }
        let node = item["node_id"].as_str().unwrap_or_default();
        let note = self.marks.note(item);
        if (found.as_ref()).is_some_and(|(here, find)| find.opens_for(*here))
            && note.is_some_and(|note| note.hidden.is_some())
        {
            self.picks.opened.insert(node.to_owned());
        }
        if comments::unfolded(ui, note, node, &mut self.picks.opened) {
            match found.as_mut().filter(|_| !body.is_empty()) {
                Some((here, find)) => find.show(ui, body, *here, |ui, unfold| {
                    crate::markdown::searched(ui, self.markdown, body, unfold)
                }),
                None => text(ui, self.markdown, &item["body"]),
            }
        }
    }

    /// Draws an entry, or keeps its room while it is far out of view and there are `many`. That
    /// number changes when its height may have. One with an unsent text or the focus is always drawn,
    /// or egui would take the keyboard from it.
    fn row(&mut self, ui: &mut Ui, entry: &Entry, spot: Spot, many: Option<u64>) -> Option<Place> {
        let salt = ("pr-entry", entry.key());
        let id = ui.id().with(salt);
        let width = ui.available_width();
        if let Some(read) = many
            && let Some((size, then, focus)) = ui.data(|d| d.get_temp::<(Vec2, u64, bool)>(id))
            && (size.x, then) == (width, read)
            && !focus
            && !self.all
        {
            let view = ui.clip_rect();
            let near = view.expand2(vec2(0.0, view.height()));
            let room = Rect::from_min_size(ui.next_widget_position(), size);
            if !near.intersects(room) && !self.writing(entry) {
                ui.allocate_space(size);
                return None;
            }
        }
        let shown = ui.push_id(salt, |ui| self.entry(ui, entry, spot));
        if let Some(read) = many {
            let size = vec2(width, shown.response.rect.height());
            // `read_response` would take the focus from what got it in this frame.
            let focus = ui.memory(|m| m.focused()).and_then(|held| {
                ui.ctx()
                    .viewport(|v| v.this_pass.widgets.get(held).copied())
            });
            let focus = focus.is_some_and(|w| shown.response.rect.contains(w.rect.center()));
            ui.data_mut(|data| data.insert_temp(id, (size, read, focus)));
        }
        shown.inner
    }

    /// One comment, review or thread. Returns its location once that is clicked.
    fn entry(&mut self, ui: &mut Ui, entry: &Entry, spot: Spot) -> Option<Place> {
        let (path, header, rev) = (self.path, self.header, &self.header.revision);
        let item = entry.item;
        let p = theme::palette(ui.ctx());
        let mut place = None;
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
                self.who(ui, entry.source, item, &about);
                if spot == (Spot::File { placed: true }) {
                    if let Some(lines) = lines(item).filter(|lines| lines.start.is_some()) {
                        ui.weak(format!("Lines {}", lines.numbers()));
                    }
                } else if let Some(location) = location(item) {
                    ui.horizontal_wrapped(|ui| {
                        let outdated = outdated(item, rev);
                        let open = match spot {
                            Spot::Page => "Show file in Files",
                            _ => "Open file",
                        };
                        if outdated && spot == Spot::Page || matches!(spot, Spot::File { .. }) {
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
                    if let Some(hunk) = item["diff_hunk"]
                        .as_str()
                        .filter(|s| spot != Spot::Panel && !s.is_empty())
                    {
                        egui::ScrollArea::both()
                            .id_salt(("context", item["id"].as_u64()))
                            .max_height(145.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(hidden::reveal(hunk)).monospace().size(12.0))
                                        .extend()
                                        .selectable(true),
                                );
                            });
                    }
                }
                self.text(ui, entry.source, item);
                if let Some(links) = self.links.as_deref_mut() {
                    let sent = self.picks.sent(self.marks, entry);
                    ui.horizontal_wrapped(|ui| {
                        if !outdated(item, rev)
                            && !sent.is_empty()
                            && ui
                                .small_button("Address with agent")
                                .on_hover_text(
                                    "Review a prompt for this comment. No GitHub reply will be posted.",
                                )
                                .clicked()
                        {
                            let request = super::actions::Request::comments(header, &[sent]);
                            links.help = request.map(|(request, _)| request);
                        }
                        // The button that sends what is chosen is not among the files.
                        if !matches!(spot, Spot::File { .. }) {
                            self.picks.choose(ui, self.marks, entry);
                        }
                    });
                }
                if let Some(node) = item["node_id"].as_str() {
                    self.marks.reactions(ui, path, header, node);
                }
                for reply in &entry.replies {
                    ui.separator();
                    ui.indent(("reply", reply["id"].as_u64()), |ui| {
                        self.who(ui, entry.source, reply, "replied");
                        self.text(ui, entry.source, reply);
                        if let Some(node) = reply["node_id"].as_str() {
                            self.marks.reactions(ui, path, header, node);
                        }
                    });
                }
                if let Some(root) = entry.root() {
                    if let Some(node) = item["node_id"].as_str() {
                        self.marks.thread(ui, path, header, node);
                    }
                    let users = entry.all().filter_map(|c| c["user"]["login"].as_str());
                    (self.drafts).show(ui, self.markdown, path, header, Some(root), users);
                }
            });
        place
    }
}

#[cfg(test)]
mod events;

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
        let several =
            json!({"path":"a\u{202e}","line":9,"side":"RIGHT","start_line":4,"start_side":"LEFT"});
        let name = location(&several);
        assert_eq!(name.as_deref(), Some("a⟨U+202E⟩:4 (deleted line) to 9"));
        assert_eq!(list[5].item["body"], "Parent not loaded");
    }
}
