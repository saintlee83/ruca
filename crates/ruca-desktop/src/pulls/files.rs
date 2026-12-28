//! The changed files of a pull request on one page, with the review threads at their lines.
//! Viewed marks are local to this pull request pane and are never sent to GitHub.

mod filter;

use super::{conversation::Conversation, detail::Pages, line_comment};
use crate::{
    controls,
    diff::{self, Around, Card, Stack},
    find::drawn::InCard,
    icons::Icon,
    issues::workspaces::Links,
    theme,
};
use eframe::egui::{self, Ui};
use filter::Filter;
use ruca_workspace::{
    comparison::whole::{File, List, Whole},
    github::pull_details::{Collection, Header, Revision, files::listed},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
};

#[derive(Default)]
pub(super) struct Viewed(BTreeMap<Revision, BTreeSet<String>>);
impl Viewed {
    fn marks(&mut self, rev: &Revision) -> &mut BTreeSet<String> {
        self.0
            .retain(|key, _| key.number != rev.number || key.repo != rev.repo || key == rev);
        self.0.entry(rev.clone()).or_default()
    }
}

#[derive(Default)]
pub(super) struct Files {
    data: Pages,
    /// How many rows of `data` are in `listed`.
    taken: usize,
    listed: Vec<File>,
    /// How many of them GitHub lists with changed lines, but without their diff.
    unlisted: usize,
    page: Option<Stack>,
    /// The page of the revision before, until this one has files.
    before: Option<Stack>,
    filter: Filter,
    /// The files that the tree lists, unless it is all of them.
    kept: Option<BTreeSet<usize>>,
    /// The marks of the page as they were taken over last.
    viewed: BTreeSet<usize>,
    /// Which review threads were read off `Conversation`, and those the page is to get.
    threads: Option<u64>,
    cards: Option<HashMap<String, Vec<Card>>>,
    /// How many are about files that are not listed.
    elsewhere: usize,
    /// The resolved and earlier ones that were opened.
    open: HashSet<u64>,
    /// The file to go to once it is listed.
    focus: Option<String>,
}

/// What this tab adds to the page of files.
struct Extras<'a> {
    talk: &'a mut Conversation,
    links: Option<&'a mut Links>,
    path: &'a Path,
    header: &'a Header,
    open: &'a mut HashSet<u64>,
    filter: &'a mut Filter,
    files: &'a [File],
    kept: Option<usize>,
    filtered: bool,
}

impl Around for Extras<'_> {
    fn card(&mut self, ui: &mut Ui, key: u64, placed: bool, find: Option<&mut InCard>) {
        let links = self.links.as_deref_mut();
        let card = (key, placed, find);
        (self.talk).card(ui, self.path, self.header, links, card, self.open);
    }

    fn above_tree(&mut self, ui: &mut Ui) {
        self.filtered |= self.filter.show(ui, self.files);
        match self.kept {
            None => {}
            Some(0) => _ = ui.weak("No files match the current filters."),
            Some(kept) => _ = ui.weak(format!("{kept} of {} files", self.files.len())),
        }
    }
}

impl Files {
    pub(super) fn any(&self) -> bool {
        self.page.is_some()
    }

    /// Pictures that were missing can have been fetched since.
    pub(super) fn reread_pictures(&mut self) {
        if let Some(page) = &mut self.page {
            page.reread_pictures();
        }
    }

    pub(super) fn collect(&mut self, ctx: &egui::Context) {
        self.data.collect(ctx, Collection::Files);
    }

    pub(super) fn for_new_revision(self) -> Self {
        let top = || Some(self.page.as_ref()?.top()?.to_owned());
        Self {
            focus: self.focus.clone().or_else(top),
            before: self.page.or(self.before),
            filter: self.filter,
            open: self.open,
            ..Default::default()
        }
    }

    pub(super) fn settled(&self) -> bool {
        self.data.settled()
    }

    #[cfg(test)]
    pub(super) fn fixture(rows: Vec<serde_json::Value>) -> Self {
        Self {
            data: Pages {
                loaded: true,
                rows,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub fn reveal(&mut self, file: String) {
        self.focus = Some(file);
    }

    /// Hands the rows and review threads that are new to the page.
    fn take(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        rev: &Revision,
        marks: &BTreeSet<String>,
        talk: &mut Conversation,
    ) {
        let rows = &self.data.rows[self.taken..];
        if !rows.is_empty() {
            let from = self.listed.len();
            self.listed.extend(rows.iter().filter_map(listed));
            self.taken = self.data.rows.len();
            let list = List {
                whole: Whole::Pull(rev.clone()),
                files: self.listed.clone(),
                truncated: false,
            };
            let page = match self.page.take() {
                Some(mut page) => {
                    page.refresh(list);
                    page
                }
                None => {
                    let mut page = Stack::new(path, list);
                    if let Some(before) = self.before.take() {
                        page.follow(before);
                    }
                    page
                }
            };
            let page = self.page.insert(page);
            page.joined(from, |file| marks.contains(file));
            self.viewed.clone_from(page.viewed());
            self.unlisted = self.listed.iter().filter(|file| unlisted(file)).count();
            self.threads = None;
            self.list(marks);
        }
        let Some(page) = &mut self.page else { return };
        if self.threads != Some(talk.version()) {
            self.threads = Some(talk.version());
            self.cards = Some(talk.cards(rev));
        }
        // Lines must not move under a drag.
        if !diff::pointer_held(ctx)
            && let Some(mut cards) = self.cards.take()
        {
            page.set_cards(&mut cards);
            self.elsewhere = cards.values().map(Vec::len).sum();
        }
        if self.focus.as_ref().is_some_and(|file| page.reveal(file)) {
            self.focus = None;
        }
    }

    fn list(&mut self, marks: &BTreeSet<String>) {
        let kept = || self.filter.kept(&self.listed, marks);
        self.kept = self.filter.active().then(kept);
        if let Some(page) = &mut self.page {
            page.list_only(self.kept.clone());
        }
    }

    /// Says what is not on the page, and why.
    fn missing(&mut self, ui: &mut Ui, path: &Path, header: &Header, talk: &mut Conversation) {
        let rev = &header.revision;
        self.data.controls(ui, path, rev, Collection::Files);
        let threads = talk.threads_left(ui, path, rev);
        let all = self.data.loaded && self.data.next.is_none();
        if (threads || self.data.next.is_some()) && !signed_in(header) {
            ui.weak(
                "Without an account GitHub answers only 60 requests an hour, so the rest is loaded on request.",
            );
        }
        let count = self.listed.len();
        let total = header.item["changed_files"].as_u64().unwrap_or(0);
        if all && total > count as u64 {
            ui.weak(format!(
                "GitHub lists {count} of the {total} changed files, and never more than 3,000. Open the files on GitHub to see the others."
            ));
        }
        match self.unlisted {
            0 => {}
            1 => {
                ui.weak("GitHub leaves out the diff of 1 file. Load it below its name.");
            }
            n => {
                ui.weak(format!(
                    "GitHub leaves out the diffs of {n} files. Load them below their names."
                ));
            }
        }
        if all && self.page.is_some() && self.elsewhere > 0 {
            let threads = match self.elsewhere {
                1 => "1 review thread is".to_owned(),
                n => format!("{n} review threads are"),
            };
            ui.weak(format!(
                "{threads} about files that are not listed here. See the Conversation tab."
            ));
        }
        if let Some(file) = &self.focus {
            let file = crate::chat::hidden::reveal(file);
            ui.weak(format!("{file} is outside the loaded file list."));
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        header: &Header,
        split: Option<bool>,
        viewed: &mut Viewed,
        (talk, links): (&mut Conversation, Option<&mut Links>),
    ) -> Option<String> {
        let rev = &header.revision;
        let marks = viewed.marks(rev);
        // Page after page as long as this is in view.
        let on = signed_in(header);
        self.data.poll(ui.ctx(), path, rev, Collection::Files);
        if on {
            self.data.go_on(ui.ctx(), path, rev, Collection::Files);
        }
        talk.poll_threads(ui.ctx(), path, header, on);
        self.take(ui.ctx(), path, rev, marks, talk);
        let mut url = None;
        let total = header.item["changed_files"].as_u64();
        let total = total.unwrap_or(self.listed.len() as u64);
        let p = theme::palette(ui.ctx());
        controls::toolbar(ui, p.card, |ui| {
            ui.weak(format!("{} / {total} files viewed", marks.len()));
            if split.is_none() {
                let mut side = diff::split_view(ui.ctx());
                if ui.checkbox(&mut side, "Side by side").changed() {
                    diff::set_split_view(ui.ctx(), side);
                }
            }
            let options = controls::icon_button(ui, Icon::Ellipsis, "Diff options");
            egui::Popup::menu(&options)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(diff::options_menu);
            if controls::icon_button(ui, Icon::ExternalLink, "Open files on GitHub").clicked() {
                url = Some(format!("{}/files", rev.url()));
            }
        });
        line_comment::show(ui, path, header);
        // As one item, so that what is below keeps its IDs while these come and go.
        ui.vertical(|ui| self.missing(ui, path, header, talk));
        let Some(page) = &mut self.page else {
            if self.data.loaded {
                controls::empty_state(ui, "No changed files.");
            }
            return url;
        };
        page.split = split.unwrap_or_else(|| diff::split_view(ui.ctx()));
        page.chosen = line_comment::chosen(ui.ctx(), rev);
        // Those of the pages to come, and what GitHub does not list at all.
        page.unlisted = (total as usize).saturating_sub(self.listed.len());
        page.unlisted = page.unlisted.max(usize::from(self.data.next.is_some()));
        let mut extras = Extras {
            talk,
            links,
            path,
            header,
            open: &mut self.open,
            filter: &mut self.filter,
            files: &self.listed,
            kept: self.kept.as_ref().map(BTreeSet::len),
            filtered: false,
        };
        page.show_with(ui, crate::find::in_front(ui.ctx()), &mut extras);
        let mut filtered = extras.filtered;
        if let Some((file, lines)) = page.picked.take() {
            let mut files = self.listed.iter();
            let unlisted = files.any(|row| row.path == file && row.patch.is_none());
            line_comment::start(ui.ctx(), rev, &file, lines, unlisted);
        }
        let now = page.viewed();
        if *now != self.viewed {
            for i in now.symmetric_difference(&self.viewed) {
                let file = &self.listed[*i].path;
                if now.contains(i) {
                    marks.insert(file.clone());
                } else {
                    marks.remove(file);
                }
            }
            self.viewed.clone_from(now);
            filtered |= self.filter.hides_viewed();
        }
        if filtered {
            self.list(marks);
            ui.ctx().request_repaint();
        }
        url
    }
}

fn signed_in(header: &Header) -> bool {
    header
        .access
        .as_ref()
        .is_some_and(|access| access.signed_in())
}

fn unlisted(file: &File) -> bool {
    file.patch.is_none()
        && file.lines.is_some_and(|lines| lines != (0, 0))
        && !crate::workbench::is_picture(Path::new(&file.path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        find::{Ask, HIGHLIGHT, Place, ask, offer},
        job::calm::settle,
        state::Settings,
    };
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use serde_json::{Value, json};

    #[derive(Default)]
    struct Pane {
        files: Files,
        viewed: Viewed,
        settings: Settings,
        talk: Conversation,
        /// What GitHub counts, if that is not what it lists.
        total: Option<u64>,
    }

    fn revision([base, head]: [String; 2]) -> Revision {
        let item = json!({"number":7,"id":1,"base":{"repo":{"full_name":"owner/repo"},"sha":base},
            "head":{"sha":head}});
        Revision::from_item("owner/repo", 7, &item).unwrap()
    }

    fn window(rows: Vec<Value>) -> Harness<'static, Pane> {
        window_at(
            Path::new("offline"),
            ["b", "a"].map(|id| id.repeat(40)),
            rows,
            vec![],
        )
    }

    fn window_at(
        path: &Path,
        sides: [String; 2],
        rows: Vec<Value>,
        threads: Vec<Value>,
    ) -> Harness<'static, Pane> {
        let path = path.to_owned();
        let mut header = Header {
            revision: revision(sides),
            item: json!({}),
            access: None,
        };
        let pane = Pane {
            files: Files::fixture(rows),
            talk: Conversation::fixture(threads),
            ..Default::default()
        };
        let mut h = Harness::builder()
            .with_size(egui::vec2(960., 680.))
            .build_state(
                move |ctx, pane: &mut Pane| {
                    diff::begin_frame(ctx, &pane.settings);
                    header.item["changed_files"] = pane.total.into();
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let talk = (&mut pane.talk, None);
                        let (files, viewed) = (&mut pane.files, &mut pane.viewed);
                        offer(ctx, Place::Front, || {
                            files.show(ui, &path, &header, None, viewed, talk);
                        });
                    });
                    diff::finish_frame(ctx, &mut pane.settings);
                },
                pane,
            );
        settle(&mut h);
        h
    }

    fn go(h: &mut Harness<'static, Pane>, file: &str) {
        h.state_mut().files.reveal(file.to_owned());
        settle(h);
    }

    fn click(h: &mut Harness<'static, Pane>, label: &str) {
        h.get_by_label(label).click();
        h.run_steps(3);
    }

    fn wait(h: &mut Harness<'static, Pane>, text: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while h.query_by_label_contains(text).is_none() {
            assert!(std::time::Instant::now() < deadline, "waiting for {text}");
            std::thread::sleep(std::time::Duration::from_millis(10));
            h.step();
        }
    }

    #[test]
    fn pictures_come_from_local_commits_and_say_when_those_are_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = ruca_workspace::canonical_path(tmp.path()).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(&path)
                .args(["-c", "user.name=Test"])
                .args(["-c", "user.email=test@example.invalid"])
                .args(["-c", "commit.gpgSign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let write = |name: &str, side| {
            let png = crate::image_decode::fixtures::raster(image::ImageFormat::Png, side, side);
            std::fs::write(path.join(name), png).unwrap();
        };
        let commit = || {
            git(&["add", "-A"]);
            git(&["commit", "-qm", "Pictures"]);
            git(&["rev-parse", "HEAD"])
        };
        git(&["init", "-q", "-b", "main"]);
        write("a.png", 2);
        write("gone.png", 3);
        std::fs::write(path.join("big.txt"), "small\n").unwrap();
        commit();
        git(&["switch", "-qc", "topic"]);
        std::fs::write(path.join("big.txt"), "large\n").unwrap();
        write("a.png", 4);
        write("new.png", 5);
        std::fs::remove_file(path.join("gone.png")).unwrap();
        let head = commit();
        git(&["switch", "-q", "main"]);
        write("a.png", 6);
        let base = commit();
        let rows = || {
            vec![
                json!({"filename":"a.png","status":"modified"}),
                json!({"filename":"gone.png","status":"removed"}),
                json!({"filename":"new.png","status":"added"}),
                json!({"filename":"big.txt","status":"modified","additions":1,"deletions":1}),
            ]
        };
        let mut h = window_at(&path, [base.clone(), head], rows(), vec![]);
        crate::image_decode::install(&h.ctx);
        // The pull request left main before main's own change to the picture.
        wait(&mut h, "Original a.png: 2 × 2");
        wait(&mut h, "Modified a.png: 4 × 4");
        go(&mut h, "gone.png");
        wait(&mut h, "Original gone.png: 3 × 3");
        h.get_by_label("Modified gone.png: No preview");
        go(&mut h, "new.png");
        wait(&mut h, "Modified new.png: 5 × 5");
        h.get_by_label("Original new.png: No preview");
        go(&mut h, "big.txt");
        h.get_by_label("GitHub leaves out the diff of 1 file. Load it below its name.");
        assert!(h.query_by_label_contains("+large").is_none());
        click(&mut h, "Load diff: big.txt");
        wait(&mut h, "+large");
        h.get_by_label_contains("-small");
        click(&mut h, "Comment on big.txt:1");
        h.get_by_label_contains("may refuse a comment on it");

        let mut h = window_at(&path, [base, "a".repeat(40)], rows(), vec![]);
        for side in ["Original", "Modified"] {
            let failed = format!("{side} a.png: Failed to load file preview");
            wait(&mut h, &failed);
            let node = h.get_by_label_contains(&failed);
            let label = node.accesskit_node().label().unwrap();
            assert!(label.contains("not on this computer"), "{label}");
        }
    }

    #[test]
    fn display_options_are_the_saved_diff_settings() {
        let long = format!("@@ -1 +1 @@\n-a\n+{}\n", "word ".repeat(300));
        let mut h = window(vec![json!({"filename":"a.rs","patch":long})]);
        click(&mut h, "Side by side");
        assert!(h.state().settings.split_diff);
        assert!(h.state().files.page.as_ref().unwrap().split);
        click(&mut h, "Diff options");
        click(&mut h, "Hide whitespace");
        click(&mut h, "Wrap lines");
        let settings = &h.state().settings;
        assert!(settings.diff_show_whitespace && settings.diff_word_wrap);
        h.get_by_label("Whitespace On");
        // A change made in Settings is what this shows.
        h.state_mut().settings.split_diff = false;
        h.run_steps(3);
        assert!(!h.state().files.page.as_ref().unwrap().split);
    }

    #[test]
    fn the_tree_hides_viewed_files_and_the_page_keeps_them() {
        let mut h = window(vec![
            json!({"filename":"src/a.rs","patch":"@@ -1 +1 @@\n-a\n+b\n","additions":1,"deletions":1}),
            json!({"filename":"src/b.md","patch":"@@ -1 +1 @@\n-a\n+b\n","additions":2,"deletions":1}),
        ]);
        let (first, second) = ("a.rs  +1 −1", "b.md  +2 −1");
        click(&mut h, "Show file tree");
        click(&mut h, "Filter diff files");
        click(&mut h, "Viewed files");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        h.get_by_label(first);
        click(&mut h, "Mark src/a.rs as viewed");
        assert!(h.query_by_label_contains(first).is_none());
        h.get_by_label(second);
        h.get_by_label("1 of 2 files");
        h.get_by_label("1 / 2 files viewed");
        click(&mut h, "Unmark src/a.rs as viewed");
        h.get_by_label(first);
        h.get_by_label("0 / 2 files viewed");
        click(&mut h, "Mark src/a.rs as viewed");
        click(&mut h, "Filter diff files");
        click(&mut h, ".md");
        h.get_by_label("No files match the current filters.");
        click(&mut h, "Reset filters");
        h.get_by_label(&format!("✔ {first}"));
        h.get_by_label(second);
    }

    #[test]
    fn a_new_revision_starts_over_at_the_same_file_once_that_is_listed() {
        let patch = format!("@@ -0,0 +1,60 @@\n{}", "+line\n".repeat(60));
        let row = |name: &str| json!({"filename":name,"status":"added","patch":patch});
        let mut h = window(vec![row("one"), row("src/two"), row("docs/three")]);
        click(&mut h, "Show file tree");
        click(&mut h, "Collapse folder docs");
        click(&mut h, "Mark one as viewed");
        go(&mut h, "src/two");
        let state = h.state_mut();
        let old = std::mem::take(&mut state.files);
        assert_eq!(old.focus, None);
        state.files = old.for_new_revision();
        assert!(state.files.data.rows.is_empty() && !state.files.data.loaded);
        assert_eq!(state.files.focus.as_deref(), Some("src/two"));
        state.files.data = Files::fixture(vec![row("new"), row("one")]).data;
        settle(&mut h);
        h.get_by_label("src/two is outside the loaded file list.");
        // A mark stays with its file while more of them are read.
        click(&mut h, "Mark new as viewed");
        h.state_mut().files.data.rows.push(row("src/two"));
        h.state_mut().files.data.rows.push(row("docs/three"));
        settle(&mut h);
        assert!(h.query_by_label_contains("outside the loaded").is_none());
        let page = h.state().files.page.as_ref().unwrap();
        assert_eq!(page.top(), Some("src/two"));
        // "one" still has the mark from before, as this is the same revision.
        assert_eq!(*page.viewed(), [0, 1].into());
        h.get_by_label("2 / 4 files viewed");
        h.get_by_label("Collapse folder src");
        h.get_by_label("Expand folder docs");
    }

    fn thread(id: u64, more: Value) -> Value {
        let mut item = json!({"id":id,"node_id":format!("N{id}"),"path":"a.rs","line":1,
            "side":"RIGHT","commit_id":"a".repeat(40),"body":format!("Body {id}"),
            "user":{"login":"ada"}});
        for (key, value) in more.as_object().unwrap() {
            item[key] = value.clone();
        }
        item
    }

    #[test]
    fn threads_stand_at_their_lines_and_those_that_are_done_wait_folded() {
        let patch = "@@ -1,3 +1,3 @@\n same\n-old\n+new\n last\n";
        let mut h = window_at(
            Path::new("offline"),
            ["b", "a"].map(|id| id.repeat(40)),
            vec![json!({"filename":"a.rs","status":"modified","patch":patch})],
            vec![
                thread(1, json!({"start_line":1,"start_side":"RIGHT","line":2})),
                thread(2, json!({"in_reply_to_id":1,"body":"A reply"})),
                thread(3, json!({"line":2,"side":"LEFT"})),
                thread(
                    4,
                    json!({"line":null,"original_line":9,"commit_id":"e".repeat(40)}),
                ),
                thread(5, json!({"path":"else.rs"})),
            ],
        );
        h.get_by_label("Body 1");
        h.get_by_label("A reply");
        h.get_by_label("Lines 1-2");
        h.get_by_label("Body 3");
        let top = |h: &Harness<'static, Pane>, label: &str| h.get_by_label(label).rect().top();
        assert!(top(&h, "Comment on a.rs:2 (deleted line)") < top(&h, "Body 3"));
        assert!(top(&h, "Body 3") < top(&h, "Comment on a.rs:2"));
        assert!(top(&h, "Comment on a.rs:2") < top(&h, "Body 1"));
        assert!(top(&h, "Body 1") < top(&h, "Comment on a.rs:3"));
        h.get_by_label_contains("1 review thread is about files that are not listed here");
        // The earlier one is told apart, below the name, and opens with what it was about.
        assert!(h.query_by_label("Body 4").is_none());
        let earlier = "Expand Earlier revision · a.rs:9 · @ada: Body 4";
        assert!(top(&h, earlier) < top(&h, "Comment on a.rs:1"));
        click(&mut h, earlier);
        h.get_by_label("Body 4");
        click(&mut h, &earlier.replace("Expand", "Collapse"));
        assert!(h.query_by_label("Body 4").is_none());
        // A resolved one waits at its line.
        let revision = revision(["b", "a"].map(|id| id.repeat(40)));
        let marks = super::super::marks::marks(&h.ctx, Path::new("offline"), &revision);
        marks.lock().unwrap().known.threads.insert(
            "N3".to_owned(),
            ruca_workspace::github::pull_details::marks::Thread {
                node: "T3".to_owned(),
                resolved: true,
            },
        );
        h.run_steps(3);
        assert!(h.query_by_label("Body 3").is_none());
        let resolved = "Expand Resolved · @ada: Body 3";
        assert!(top(&h, "Comment on a.rs:2 (deleted line)") < top(&h, resolved));
        assert!(top(&h, resolved) < top(&h, "Comment on a.rs:2"));
        click(&mut h, resolved);
        h.get_by_label("Body 3");
        // Its place stays its own when another comment comes.
        let comment = thread(6, json!({"line":3}));
        h.state_mut().talk.add(comment.clone());
        h.run_steps(4);
        assert!(top(&h, "Comment on a.rs:3") < top(&h, "Body 6"));
        let version = h.state().talk.version();
        h.state_mut().talk.add(comment);
        assert_eq!(h.state().talk.version(), version);
        // Nor does one that comes during a drag move the lines.
        let last = h.get_by_label("Comment on a.rs:3").rect();
        let button = |pressed| egui::Event::PointerButton {
            pos: last.center(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let events = [egui::Event::PointerMoved(last.center()), button(true)];
        h.input_mut().events.extend(events);
        h.run_steps(1);
        h.state_mut().talk.add(thread(7, json!({"line":1})));
        h.run_steps(3);
        assert_eq!(top(&h, "Comment on a.rs:3"), last.top());
        assert!(h.query_by_label("Body 7").is_none());
        h.input_mut().events.push(button(false));
        h.run_steps(4);
        h.get_by_label("Body 7");
    }

    #[test]
    fn find_goes_through_the_comments_between_the_lines_and_opens_folded_ones() {
        let long = "Much is said here.\n\n".repeat(60);
        let mut h = window_at(
            Path::new("offline"),
            ["b", "a"].map(|id| id.repeat(40)),
            vec![json!({"filename":"a.rs","status":"modified",
                "patch":"@@ -1,3 +1,3 @@\n same\n-old\n+needle\n last\n"})],
            vec![
                thread(1, json!({"body":format!("{long}The **nee**dle `needle`")})),
                thread(2, json!({"in_reply_to_id":1,"body":"A reply"})),
                thread(
                    3,
                    json!({"commit_id":"e".repeat(40),"body":"An old needle"}),
                ),
                thread(
                    4,
                    json!({"line":3,"body":"<details><summary>See</summary>\n\nIn needle\n\n</details>"}),
                ),
            ],
        );
        assert!(h.query_by_label("An old needle").is_none());
        ask(&h.ctx, Place::Front, Ask::Open);
        h.run_steps(2);
        let typed = egui::Event::Text("needle".into());
        h.input_mut().events.push(typed);
        settle(&mut h);
        h.run_steps(3);
        h.get_by_label("5 found");
        // The match gone to is outlined, and it is in view.
        let outlined = |h: &Harness<'static, Pane>| {
            let mut shapes: Vec<_> = (h.output().shapes.iter())
                .map(|clipped| (clipped.clip_rect, &clipped.shape))
                .collect();
            let mut found = vec![];
            while let Some((clip, shape)) = shapes.pop() {
                match shape {
                    egui::Shape::Vec(inner) => shapes.extend(inner.iter().map(|s| (clip, s))),
                    egui::Shape::Rect(rect)
                        if rect.stroke.color == HIGHLIGHT && clip.contains_rect(rect.rect) =>
                    {
                        found.push(rect.rect);
                    }
                    _ => {}
                }
            }
            found
        };
        let step = |h: &mut Harness<'static, Pane>, count: &str, marks: usize| {
            h.key_press(egui::Key::Enter);
            h.run_steps(8);
            h.get_by_label(count);
            let found = outlined(h);
            assert_eq!(found.len(), marks, "{count}");
            found[0]
        };
        let within = |h: &Harness<'static, Pane>, label: &str, at: egui::Rect| {
            let text = h.get_by_label(label).rect();
            assert!(text.expand(2.0).contains_rect(at), "{label} {text} {at}");
        };
        // One about an earlier revision stands below the name, and opens.
        let at = step(&mut h, "1 of 5", 1);
        within(&h, "An old needle", at);
        // At the end of a comment that is higher than the window, and across two styles.
        step(&mut h, "2 of 5", 2);
        let at = step(&mut h, "3 of 5", 1);
        within(&h, "needle", at);
        // Then the line itself, and what is folded in the comment below the next one.
        step(&mut h, "4 of 5", 1);
        let at = step(&mut h, "5 of 5", 1);
        within(&h, "In needle", at);
        // A comment that comes is searched, too.
        let more = thread(5, json!({"line":3,"body":"One more needle"}));
        h.state_mut().talk.add(more);
        h.run_steps(2);
        settle(&mut h);
        h.run_steps(3);
        let at = step(&mut h, "6 of 6", 1);
        within(&h, "One more needle", at);
        // One that comes above it leaves the step where it is.
        let outdated = json!({"commit_id":"e".repeat(40),"body":"Nothing of it"});
        h.state_mut().talk.add(thread(6, outdated));
        h.run_steps(2);
        settle(&mut h);
        h.run_steps(3);
        h.get_by_label("6 of 6");
        step(&mut h, "1 of 6", 1);
    }

    #[test]
    fn a_reply_that_is_being_written_keeps_its_thread_open() {
        let rows = vec![json!({"filename":"a.rs","patch":"@@ -1 +1 @@\n-old\n+new\n"})];
        let old = thread(
            4,
            json!({"commit_id":"e".repeat(40),"line":null,"original_line":1}),
        );
        let sides = ["b", "a"].map(|id| id.repeat(40));
        let mut h = window_at(Path::new("offline"), sides, rows, vec![old]);
        click(&mut h, "Expand Earlier revision · a.rs:1 · @ada: Body 4");
        click(&mut h, "Reply");
        h.input_mut()
            .events
            .push(egui::Event::Text("Still true".into()));
        h.run_steps(3);
        click(&mut h, "Collapse Earlier revision · a.rs:1 · @ada: Body 4");
        h.get_by_label("Body 4");
        assert!(h.state().files.open.is_empty());
        // Nor does folding the file lose it.
        click(&mut h, "Collapse a.rs");
        assert!(h.query_by_label("Body 4").is_none());
        click(&mut h, "Expand a.rs");
        // The field and its text.
        assert_eq!(h.get_all_by_value("Still true").count(), 2);
    }

    #[test]
    fn a_reply_keeps_the_keyboard_while_its_thread_is_out_of_view() {
        let body: String = (1..=300).map(|n| format!("+line {n}\n")).collect();
        let patch = format!("@@ -0,0 +1,300 @@\n{body}");
        let rows = vec![json!({"filename":"a.rs","status":"added","patch":patch})];
        let sides = ["b", "a"].map(|id| id.repeat(40));
        let mut h = window_at(
            Path::new("offline"),
            sides,
            rows,
            vec![thread(1, json!({}))],
        );
        click(&mut h, "Reply");
        let write = |h: &mut Harness<'static, Pane>, text: &str| {
            h.input_mut().events.push(egui::Event::Text(text.into()));
            h.run_steps(3);
        };
        let scroll = |h: &mut Harness<'static, Pane>, by: f32| {
            let over = egui::Event::PointerMoved(egui::pos2(800., 500.));
            let wheel = egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., by),
                modifiers: Default::default(),
            };
            h.input_mut().events.extend([over, wheel]);
            h.run_steps(20);
        };
        write(&mut h, "Still");
        scroll(&mut h, -3000.);
        assert!(h.query_by_label("Comment on a.rs:1").is_none());
        write(&mut h, " true");
        scroll(&mut h, 3000.);
        h.get_by_label("Comment on a.rs:1");
        assert_eq!(h.get_all_by_value("Still true").count(), 2);
    }

    #[test]
    fn what_is_not_listed_is_said_and_without_an_account_loaded_on_request() {
        let mut h = window(vec![
            json!({"filename":"a.rs","patch":"@@ -1 +1 @@\n-a\n+b\n"}),
        ]);
        h.state_mut().total = Some(4000);
        h.state_mut().files.data.next = Some(2);
        h.run_steps(3);
        assert!(h.state().files.data.pending.is_none());
        h.get_by_label("Load more files");
        h.get_by_label_contains("only 60 requests an hour");
        assert!(h.query_by_label_contains("never more than 3,000").is_none());
        h.state_mut().files.data.next = None;
        h.run_steps(3);
        h.get_by_label_contains("GitHub lists 1 of the 4000 changed files");
        assert!(h.query_by_label_contains("60 requests").is_none());
    }
}
