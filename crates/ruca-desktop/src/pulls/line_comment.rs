//! The composer for one review comment on lines of the diff. Its draft lives with the
//! window, so neither a reload of the pull request nor leaving the pane drops the
//! text or the answer to a comment already on its way.

use crate::{
    chat::hidden,
    controls,
    diff::{Lines, Position},
    icons::Icon,
    issues::images::Images,
    job::Job,
    theme::{self, Palette},
    toast,
    unsent::{Unsent, kept},
};
use eframe::egui::{self, Context, RichText, Ui};
use ruca_workspace::github::{
    MAX_REVIEW_BODY,
    pull_details::{
        Header, Revision,
        line_comment::{LineComment, Lost, Sent},
    },
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

#[cfg(test)]
type Fake = Arc<dyn Fn(&LineComment, Option<Lost>, bool) -> Sent + Send + Sync>;

/// One draft per pull request, by repository and number.
#[derive(Default)]
struct Drafts {
    open: BTreeMap<(String, u64), Draft>,
    #[cfg(test)]
    github: Option<Fake>,
}

struct Draft {
    /// The line numbers belong to this revision only.
    revision: Revision,
    comment: LineComment,
    images: Images,
    /// A new comment starts with a fresh undo stack.
    id: egui::Id,
    focus: bool,
    /// Other lines were chosen while this text was unfinished.
    kept: bool,
    /// GitHub did not list the diff of the file.
    unlisted: bool,
    pending: Option<Job<Sent>>,
    problem: Option<String>,
    /// GitHub reported another revision before the header here did.
    changed: bool,
    /// An attempt whose response was lost.
    lost: Option<Lost>,
    /// Whether the lost comment still has to be looked for.
    unconfirmed: bool,
}

fn drafts(ctx: &Context) -> Arc<Mutex<Drafts>> {
    kept(ctx, egui::Id::new("pull-line-comments"), "")
}

impl Unsent for Drafts {
    fn unsent(&self, _: &str, places: &mut Vec<String>) {
        let open = self.open.values().filter(|draft| draft.unfinished());
        places.extend(open.map(|draft| draft.revision.url()));
    }
}

fn key(revision: &Revision) -> (String, u64) {
    (revision.repo.clone(), revision.number)
}

fn lines(comment: &LineComment) -> Lines {
    let at = |(line, left)| Position { line, left };
    Lines {
        start: comment.start.map(at),
        end: at((comment.line, comment.left)),
    }
}

/// The file and lines a comment is being written for, as this revision has them.
pub(super) fn chosen(ctx: &Context, revision: &Revision) -> Option<(String, Lines)> {
    let drafts = drafts(ctx);
    let drafts = drafts.lock().unwrap_or_else(PoisonError::into_inner);
    let draft = drafts.open.get(&key(revision))?;
    let comment = &draft.comment;
    (draft.revision == *revision).then(|| (comment.file.clone(), lines(comment)))
}

/// Opens the composer for these lines, unless another comment is unfinished. `unlisted` tells
/// that GitHub left out the diff of the file.
pub(super) fn start(ctx: &Context, revision: &Revision, file: &str, at: Lines, unlisted: bool) {
    let drafts = drafts(ctx);
    let mut drafts = drafts.lock().unwrap_or_else(PoisonError::into_inner);
    let open = &mut drafts.open;
    if let Some(draft) = open.get_mut(&key(revision))
        && draft.unfinished()
    {
        let old = &draft.comment;
        draft.kept = draft.revision != *revision || (old.file.as_str(), lines(old)) != (file, at);
        draft.focus = true;
        return;
    }
    let draft = Draft {
        revision: revision.clone(),
        comment: LineComment {
            file: file.to_owned(),
            line: at.end.line,
            left: at.end.left,
            start: at.start.map(|start| (start.line, start.left)),
            body: String::new(),
        },
        images: Images::default(),
        id: egui::Id::new(ruca_sessions::Uuid::new_v4()),
        focus: true,
        kept: false,
        unlisted,
        pending: None,
        problem: None,
        changed: false,
        lost: None,
        unconfirmed: false,
    };
    open.insert(key(revision), draft);
}

/// Takes the answer to a comment on its way. Returns the comment once it is posted.
pub(super) fn collect(ctx: &Context, revision: &Revision) -> Option<Value> {
    let drafts = drafts(ctx);
    let mut drafts = drafts.lock().unwrap_or_else(PoisonError::into_inner);
    let draft = drafts.open.get_mut(&key(revision))?;
    let sent = draft.pending.as_ref()?.poll()?;
    draft.pending = None;
    ctx.request_repaint();
    // A worker that died may have sent the comment first.
    let sent = sent.unwrap_or_else(|error| Sent::Unconfirmed {
        lost: draft.lost,
        reason: error.to_string(),
    });
    match sent {
        Sent::Posted(item) => {
            drafts.open.remove(&key(revision));
            toast::info(ctx, "Review comment added.");
            return Some(item);
        }
        Sent::Changed => draft.changed = true,
        Sent::Refused(reason) => {
            draft.problem = Some(format!("The comment was not posted. {reason}"));
        }
        Sent::Missing(lost) => {
            (draft.lost, draft.unconfirmed) = (Some(lost), false);
            draft.problem = Some(
                "GitHub did not answer, and the pull request does not list this comment. You can post it again.".into(),
            );
        }
        Sent::Unconfirmed { lost, reason } => {
            (draft.lost, draft.unconfirmed) = (lost, true);
            draft.problem = Some(format!(
                "GitHub did not answer, so this comment may already be posted. Check before posting it again. {reason}"
            ));
        }
    }
    None
}

/// The composer below the files. Nothing is shown without a draft.
pub(super) fn show(ui: &mut Ui, path: &Path, header: &Header) {
    let revision = &header.revision;
    let drafts = drafts(ui.ctx());
    let mut drafts = drafts.lock().unwrap_or_else(PoisonError::into_inner);
    #[cfg(test)]
    let fake = drafts.github.clone();
    let Some(draft) = drafts.open.get_mut(&key(revision)) else {
        return;
    };
    let p = theme::palette(ui.ctx());
    let mut discard = false;
    let mut send = false;
    egui::TopBottomPanel::bottom(ui.id().with("line-comment"))
        .frame(egui::Frame::new().fill(p.card).inner_margin(10))
        .show_inside(ui, |ui| (send, discard) = draft.form(ui, p, path, revision));
    if send && draft.pending.is_none() {
        let find = draft.unconfirmed;
        let (revision, comment) = (draft.revision.clone(), draft.comment.clone());
        let (path, lost) = (path.to_owned(), draft.lost);
        let access = header.access.clone();
        draft.problem = None;
        draft.kept = false;
        draft.pending = Some(Job::start(ui.ctx(), move || {
            #[cfg(test)]
            if let Some(fake) = fake {
                return Ok(fake(&comment, lost, find));
            }
            Ok(if find {
                revision.find_line_comment(&path, &comment, lost)
            } else {
                revision.comment_on_line(&path, access.as_ref(), &comment, lost)
            })
        }));
    } else if discard {
        drafts.open.remove(&key(revision));
    }
}

impl Draft {
    fn unfinished(&self) -> bool {
        self.pending.is_some() || self.images.sending() || !self.comment.body.trim().is_empty()
    }

    /// Reports whether to post (or look for a lost comment) and whether to discard.
    fn form(&mut self, ui: &mut Ui, p: Palette, path: &Path, current: &Revision) -> (bool, bool) {
        let comment = &mut self.comment;
        let file = hidden::reveal(&comment.file).replace(char::is_control, "\u{fffd}");
        let name = lines(comment).name(&file);
        let changed = self.changed || self.revision != *current;
        let busy = self.pending.is_some();
        ui.horizontal(|ui| {
            ui.label("Review comment on");
            ui.add(egui::Label::new(RichText::new(&name).font(theme::mono(12.0))).truncate())
                .on_hover_text(&name);
        });
        let field = ui.add_enabled(
            !busy && !self.unconfirmed,
            egui::TextEdit::multiline(&mut comment.body)
                .id(ui.id().with(self.id))
                .hint_text("Add a review comment")
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        if std::mem::take(&mut self.focus) {
            field.request_focus();
        }
        let body = &comment.body;
        let fits = body.len() <= MAX_REVIEW_BODY && !body.contains('\0');
        if !fits {
            ui.colored_label(
                p.destructive,
                "Use up to 64 KiB of Markdown without null characters.",
            );
        }
        let empty = body.trim().is_empty();
        self.images.problem(ui);
        if self.kept {
            ui.label("Post or discard this comment before starting another.");
        }
        if self.unlisted {
            ui.weak("GitHub leaves out the diff of this file, and may refuse a comment on it.");
        }
        if changed {
            ui.colored_label(
                p.destructive,
                "The pull request changed, so these lines may have moved. Copy the text or discard it, and refresh to comment on the new revision.",
            );
        }
        if let Some(problem) = &self.problem {
            ui.colored_label(p.destructive, problem);
        }
        let (mut send, mut discard) = (false, false);
        ui.horizontal(|ui| {
            if busy {
                crate::motion::spinner(ui);
                ui.weak(if self.unconfirmed {
                    "Checking GitHub…"
                } else {
                    "Posting…"
                });
                return;
            }
            if self.unconfirmed {
                send = controls::primary_button(ui, true, "Check GitHub").clicked();
            } else {
                if !changed {
                    let ready = fits && !empty && !self.images.sending();
                    send = controls::primary_button(ui, ready, "Comment").clicked();
                }
                // A picture on its way still belongs to the text the user can copy.
                if !changed || self.images.sending() {
                    let ids = (self.id, Some(field.id));
                    let repo = &self.revision.repo;
                    (self.images).show(ui, &mut comment.body, path, repo, ids, !changed);
                }
            }
            if (changed || self.unconfirmed)
                && controls::icon_button(ui, Icon::Copy, "Copy comment text").clicked()
            {
                toast::copy(ui.ctx(), &comment.body, "comment text");
            }
            let label = if empty { "Cancel" } else { "Discard" };
            discard = controls::ghost_button(ui, true, label).clicked();
            ui.weak(format!("GitHub · {}#{}", current.repo, current.number));
        });
        (send, discard)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        conversation::Conversation,
        detail::{Detail, Tab, tests::sample},
        files::{Files, Viewed},
    };
    use super::*;
    use egui::{Event, Modifiers, PointerButton};
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;

    const FIRST: &str = "Comment on src/a.rs:1";

    /// Every call that would have reached GitHub: the comment, `lost`, and whether it only reads.
    type Calls = Arc<Mutex<Vec<(LineComment, Option<Lost>, bool)>>>;

    fn answer(ctx: &Context, replies: Vec<Sent>) -> Calls {
        let calls = Calls::default();
        let (seen, replies) = (calls.clone(), Mutex::new(replies.into_iter()));
        drafts(ctx).lock().unwrap().github = Some(Arc::new(move |comment, lost, find| {
            seen.lock().unwrap().push((comment.clone(), lost, find));
            replies.lock().unwrap().next().expect("an unexpected call")
        }));
        calls
    }

    fn wait<S>(h: &mut Harness<'static, S>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            h.run_steps(2);
            let drafts = drafts(&h.ctx);
            if (drafts.lock().unwrap().open.values()).all(|draft| draft.pending.is_none()) {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no answer arrived");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run_steps(3);
    }

    fn click<S>(h: &mut Harness<'static, S>, label: &str) {
        let pos = h.get_by_label(label).rect().center();
        for pressed in [true, false] {
            h.input_mut().events.extend([
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
            h.run_steps(1);
        }
        h.run_steps(3);
    }

    fn write<S>(h: &mut Harness<'static, S>, text: &str) {
        h.input_mut().events.push(Event::Text(text.into()));
        h.run_steps(2);
    }

    fn body(ctx: &Context) -> Option<String> {
        let drafts = drafts(ctx);
        let drafts = drafts.lock().unwrap();
        drafts.open.values().next().map(|d| d.comment.body.clone())
    }

    fn window() -> Harness<'static, (Detail, Viewed)> {
        let mut detail = sample('a');
        detail.tab = Tab::Files;
        let mut h = Harness::builder()
            .with_size(egui::vec2(960., 1000.))
            .build_ui_state(
                |ui, (detail, viewed): &mut (Detail, Viewed)| {
                    detail.show(ui, Path::new("offline"), None, viewed, None);
                },
                (detail, Viewed::default()),
            );
        read(&mut h);
        h
    }

    /// The page of files alone, whose comments are collected but not shown.
    fn page(rows: Vec<Value>, split: bool) -> Harness<'static, Files> {
        let header = Header {
            revision: sample('a').revision().clone(),
            item: json!({}),
            access: None,
        };
        let mut talk = Conversation::fixture(vec![]);
        let mut h = Harness::builder()
            .with_size(egui::vec2(1100., 700.))
            .build_ui_state(
                move |ui, files: &mut Files| {
                    collect(ui.ctx(), &header.revision);
                    let mut viewed = Viewed::default();
                    let talk = (&mut talk, None);
                    let path = Path::new("offline");
                    files.show(ui, path, &header, Some(split), &mut viewed, talk);
                },
                Files::fixture(rows),
            );
        read(&mut h);
        h
    }

    /// Steps until the patches are there, which are read off the thread of the window.
    fn read<S>(h: &mut Harness<'static, S>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let plus = |h: &Harness<'static, S>| {
            let mut all = h.query_all_by_label_contains("Comment on ");
            let mut waiting = h.query_all_by_label("Loading diff…");
            all.next().is_some() && waiting.next().is_none()
        };
        while !plus(h) {
            assert!(std::time::Instant::now() < deadline, "no patch was read");
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.run_steps(1);
        }
        h.run_steps(3);
    }

    fn posted(count: u64) -> Vec<Sent> {
        let ids = 1..=count;
        ids.map(|id| Sent::Posted(json!({"id":id}))).collect()
    }

    /// Writes a comment for what was chosen, and returns what is sent.
    fn send(h: &mut Harness<'static, Files>, calls: &Calls) -> LineComment {
        write(h, "Why?");
        click(h, "Comment");
        wait(h);
        assert!(h.query_by_label("Review comment on").is_none());
        let (sent, lost, find) = calls.lock().unwrap().last().unwrap().clone();
        assert_eq!((lost, find), (None, false));
        sent
    }

    #[test]
    fn each_diff_line_is_addressed_by_its_own_side_and_number_in_both_views() {
        let patch = "@@ -10,3 +20,3 @@ fn main() {\n same\n-gone\n+here\n last\n\\ No newline at end of file\n";
        for split in [false, true] {
            let mut h = page(
                vec![
                    json!({"filename":"new.rs","previous_filename":"old.rs","status":"renamed","patch":patch}),
                    json!({"filename":"z.png"}),
                ],
                split,
            );
            // Nothing on the hunk header, the newline marker or the picture.
            assert_eq!(h.get_all_by_label_contains("Comment on ").count(), 4);
            let middle = h.get_by_label("Comment on new.rs:21").rect().left();
            let old = h.get_by_label("Comment on new.rs:11 (deleted line)");
            assert_eq!(old.rect().left() < middle, split);
            let calls = answer(&h.ctx, posted(4));
            for (name, line, left) in [
                ("new.rs:20", 20, false),
                ("new.rs:11 (deleted line)", 11, true),
                ("new.rs:21", 21, false),
                ("new.rs:22", 22, false),
            ] {
                click(&mut h, &format!("Comment on {name}"));
                h.get_by_label(name);
                let expected = LineComment {
                    file: "new.rs".into(),
                    line,
                    left,
                    start: None,
                    body: "Why?".into(),
                };
                assert_eq!(send(&mut h, &calls), expected);
            }
        }
    }

    fn pointer(h: &mut Harness<'static, Files>, label: &str, modifiers: Modifiers, down: bool) {
        let pos = h.get_by_label(&format!("Comment on f:{label}")).rect();
        let pos = pos.center();
        h.input_mut().modifiers = modifiers;
        h.input_mut().events.extend([
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: down,
                modifiers,
            },
        ]);
        h.run_steps(1);
    }

    fn drag(h: &mut Harness<'static, Files>, from: &str, to: &str) {
        pointer(h, from, Modifiers::NONE, true);
        let pos = h.get_by_label(&format!("Comment on f:{to}")).rect();
        (h.input_mut().events).push(Event::PointerMoved(pos.center()));
        h.run_steps(3);
        pointer(h, to, Modifiers::NONE, false);
        h.run_steps(3);
    }

    #[test]
    fn a_comment_on_several_lines_has_both_ends_and_stays_in_its_hunk() {
        let patch =
            "@@ -10,4 +20,4 @@\n same\n-gone\n-too\n+here\n+there\n last\n@@ -40 +50 @@\n-a\n+b\n";
        let rows = || vec![json!({"filename":"f","status":"modified","patch":patch})];
        let (one, two) = ("11 (deleted line)", "12 (deleted line)");
        for (split, line_height) in [(false, 1.), (true, 1.), (false, 1.8), (true, 1.8)] {
            let mut h = page(rows(), split);
            let settings = crate::state::Settings {
                editor_font_size: if line_height > 1. { 20. } else { 13. },
                editor_line_height: line_height,
                ..Default::default()
            };
            crate::editor_text::share(&h.ctx, &settings);
            h.run_steps(3);
            let mut cases = vec![
                ("20", "22", (20, false), (22, false), "f:20-22"),
                ("22", "21", (21, false), (22, false), "f:21-22"),
                (one, two, (11, true), (12, true), "f:11-12 (deleted lines)"),
                ("22", "50", (22, false), (23, false), "f:22-23"),
            ];
            if !split {
                let name = "f:11 (deleted line) to 21";
                cases.push((one, "21", (11, true), (21, false), name));
            }
            let calls = answer(&h.ctx, posted(cases.len() as u64 + 1));
            for (from, to, start, end, name) in cases {
                drag(&mut h, from, to);
                h.get_by_label(name);
                let sent = send(&mut h, &calls);
                assert_eq!((sent.start, (sent.line, sent.left)), (Some(start), end));
            }
            // A second click with Shift goes on from the first.
            click(&mut h, "Comment on f:21");
            for down in [true, false] {
                pointer(&mut h, "23", Modifiers::SHIFT, down);
            }
            h.input_mut().modifiers = Modifiers::NONE;
            h.run_steps(3);
            h.get_by_label("f:21-23");
            assert_eq!(send(&mut h, &calls).start, Some((21, false)));
            // Escape lets go of the lines.
            pointer(&mut h, "20", Modifiers::NONE, true);
            let pos = h.get_by_label("Comment on f:22").rect().center();
            h.input_mut().events.push(Event::PointerMoved(pos));
            h.run_steps(2);
            h.key_press(egui::Key::Escape);
            h.run_steps(2);
            pointer(&mut h, "22", Modifiers::NONE, false);
            h.run_steps(3);
            assert!(h.query_by_label("Review comment on").is_none());
        }
    }

    #[test]
    fn a_double_click_posts_once_and_the_conversation_shows_the_comment() {
        let mut h = window();
        click(&mut h, FIRST);
        write(&mut h, "Name it.");
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let calls = Arc::new(Mutex::new(0));
        let (seen, wait_for) = (calls.clone(), gate.clone());
        drafts(&h.ctx).lock().unwrap().github = Some(Arc::new(move |comment, _, _| {
            *seen.lock().unwrap() += 1;
            drop(wait_for.lock());
            Sent::Posted(json!({"id":90,"path":comment.file,"line":1,"body":comment.body}))
        }));
        let pos = h.get_by_label("Comment").rect().center();
        for pressed in [true, false, true, false] {
            h.input_mut().events.push(Event::PointerMoved(pos));
            h.input_mut().events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            h.run_steps(1);
        }
        h.get_by_label("Posting…");
        assert!(h.query_by_label("Discard").is_none());
        click(&mut h, "Conversation");
        drop(held);
        wait(&mut h);
        assert_eq!(*calls.lock().unwrap(), 1);
        h.get_by_label("src/a.rs:1");
        assert!(body(&h.ctx).is_none());
    }

    #[test]
    fn a_reply_keeps_the_keyboard_when_a_comment_was_posted_meanwhile() {
        let mut h = window();
        click(&mut h, FIRST);
        write(&mut h, "Name it.");
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let wait_for = gate.clone();
        drafts(&h.ctx).lock().unwrap().github = Some(Arc::new(move |comment, _, _| {
            drop(wait_for.lock());
            Sent::Posted(json!({"id":90,"path":comment.file,"line":1,"body":comment.body}))
        }));
        click(&mut h, "Comment");
        click(&mut h, "Reply");
        write(&mut h, "Yes, ");
        drop(held);
        wait(&mut h);
        assert!(h.query_by_label("Review comment on").is_none());
        h.get_by_label("Name it.");
        write(&mut h, "but later.");
        assert!(h.get_all_by_value("Yes, but later.").count() > 0);
    }

    #[test]
    fn a_picture_on_its_way_holds_back_the_comment_and_its_line() {
        let mut h = window();
        let calls = answer(&h.ctx, vec![]);
        click(&mut h, FIRST);
        let (images, picture) = crate::issues::images::tests::uploading(&h.ctx);
        let shared = drafts(&h.ctx);
        shared
            .lock()
            .unwrap()
            .open
            .values_mut()
            .next()
            .unwrap()
            .images = images;
        h.run_steps(1);
        click(&mut h, "Comment on src/b.rs:1");
        h.get_by_label("src/a.rs:1");
        click(&mut h, "Comment");
        picture.send(Ok("![a.png](x)".into())).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while h.query_by_label("Uploading image…").is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.run_steps(1);
        }
        assert_eq!(body(&h.ctx).as_deref(), Some("![a.png](x)\n"));
        assert!(calls.lock().unwrap().is_empty());
    }

    #[test]
    fn a_picture_that_arrives_after_the_pull_request_changed_joins_the_text_to_copy() {
        let mut h = window();
        click(&mut h, FIRST);
        write(&mut h, "Look");
        let (images, picture) = crate::issues::images::tests::uploading(&h.ctx);
        let shared = drafts(&h.ctx);
        if let Some(draft) = shared.lock().unwrap().open.values_mut().next() {
            draft.images = images;
        }
        h.state_mut().0 = sample('c');
        h.state_mut().0.tab = Tab::Files;
        h.run_steps(3);
        h.get_by_label("Uploading image…");
        assert!(h.query_by_label("Comment").is_none());
        picture.send(Ok("![a.png](x)".into())).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while h.query_by_label("Uploading image…").is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.run_steps(1);
        }
        assert_eq!(body(&h.ctx).as_deref(), Some("Look\n![a.png](x)\n"));
        h.run_steps(1);
        assert!(h.query_by_label("Attach image").is_none());
    }

    #[test]
    fn unfinished_text_survives_tabs_files_another_line_and_a_refusal() {
        let mut h = window();
        let calls = answer(&h.ctx, vec![Sent::Refused("No access.".into())]);
        click(&mut h, FIRST);
        write(&mut h, "Keep me");
        click(&mut h, "Conversation");
        assert!(h.query_by_label("Review comment on").is_none());
        click(&mut h, "Files");
        click(&mut h, "Comment on src/b.rs:1");
        h.get_by_label("src/a.rs:1");
        h.get_by_label("Post or discard this comment before starting another.");
        click(&mut h, "Comment");
        wait(&mut h);
        h.get_by_label("The comment was not posted. No access.");
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(body(&h.ctx).as_deref(), Some("Keep me"));
        assert_eq!(crate::unsent::remembered(&h.ctx).len(), 1);
        click(&mut h, "Discard");
        assert!(body(&h.ctx).is_none());
        assert!(crate::unsent::remembered(&h.ctx).is_empty());
    }

    #[test]
    fn a_changed_pull_request_keeps_the_text_but_offers_no_post() {
        // Known from a refreshed header, or only from the answer to the attempt.
        for refreshed in [true, false] {
            let mut h = window();
            let calls = answer(&h.ctx, vec![Sent::Changed]);
            click(&mut h, FIRST);
            write(&mut h, "Keep me");
            if refreshed {
                h.state_mut().0 = sample('c');
                h.state_mut().0.tab = Tab::Files;
                h.run_steps(3);
            } else {
                click(&mut h, "Comment");
                wait(&mut h);
            }
            h.get_by_label_contains("The pull request changed");
            assert!(h.query_by_label("Comment").is_none());
            assert_eq!(calls.lock().unwrap().len(), usize::from(!refreshed));
            click(&mut h, "Copy comment text");
            assert_eq!(body(&h.ctx).as_deref(), Some("Keep me"));
            click(&mut h, "Discard");
            assert!(h.query_by_label("Review comment on").is_none());
        }
    }

    #[test]
    fn a_lost_response_is_checked_before_another_post_is_offered() {
        let mut h = window();
        let sent = Lost {
            after: 40,
            author: 9,
        };
        let lost = || Sent::Unconfirmed {
            lost: Some(sent),
            reason: "Offline.".into(),
        };
        let replies = vec![
            lost(),
            lost(),
            Sent::Missing(sent),
            Sent::Posted(json!({"id":41})),
        ];
        let calls = answer(&h.ctx, replies);
        click(&mut h, FIRST);
        write(&mut h, "Once");
        click(&mut h, "Comment");
        wait(&mut h);
        for _ in 0..2 {
            assert!(h.query_by_label("Comment").is_none());
            h.get_by_label_contains("may already be posted");
            click(&mut h, "Check GitHub");
            wait(&mut h);
        }
        h.get_by_label_contains("You can post it again.");
        click(&mut h, "Comment");
        wait(&mut h);
        assert!(body(&h.ctx).is_none());
        let calls = calls.lock().unwrap();
        let kinds: Vec<_> = calls.iter().map(|(_, lost, find)| (*lost, *find)).collect();
        assert_eq!(
            kinds,
            [
                (None, false),
                (Some(sent), true),
                (Some(sent), true),
                (Some(sent), false)
            ]
        );
    }
}
