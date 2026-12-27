//! Unsent comments on a pull request and replies to its review threads. They live in the
//! window's memory rather than the PR page, which every refresh and navigation replaces,
//! until posted or cancelled.

use crate::{
    controls,
    issues::details::Editor,
    job::Job,
    theme, toast,
    unsent::{Unsent, kept},
};
use eframe::egui::{self, Ui};
use egui_commonmark::CommonMarkCache;
use ruca_workspace::github::pull_details::{
    Header, Revision,
    reply::{Attempt, Outcome},
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Long enough for every view on screen to take in a posted comment.
const SHARED: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Draft {
    editor: Editor,
    /// The view whose Reply opened this. The Checks panel can show the same thread.
    focus: Option<egui::Id>,
    pending: Option<Job<Outcome>>,
    /// A send GitHub never confirmed. The next send looks for it first.
    attempt: Option<Attempt>,
    error: Option<String>,
}

/// The drafts of one pull request by the root comment of their thread, or None for a comment
/// on the pull request itself, and what was just posted. The page and the Checks panel can
/// both be showing them.
#[derive(Default)]
pub(super) struct Drafts(BTreeMap<Option<u64>, Draft>, Vec<(Instant, Value)>);

pub(super) fn drafts(ctx: &egui::Context, path: &Path, rev: &Revision) -> Arc<Mutex<Drafts>> {
    let id = egui::Id::new(("pr-replies", path, &rev.repo, rev.number));
    kept(ctx, id, &rev.url())
}

impl Unsent for Drafts {
    fn unsent(&self, page: &str, places: &mut Vec<String>) {
        let mut editors = self.0.values().map(|draft| &draft.editor);
        if editors.any(|editor| !editor.text.trim().is_empty() || editor.images.sending()) {
            places.push(page.to_owned());
        }
    }
}

impl Drafts {
    /// The threads with an unsent reply.
    pub fn roots(&self) -> impl Iterator<Item = u64> {
        self.0.keys().filter_map(|root| *root)
    }

    pub fn sending(&self) -> bool {
        self.0.values().any(|draft| draft.pending.is_some())
    }

    /// Collects finished sends and returns the comments GitHub confirmed lately.
    pub fn poll(&mut self, ctx: &egui::Context) -> Vec<Value> {
        let mut posted = vec![];
        self.0.retain(|_, draft| {
            let Some(result) = draft.pending.as_ref().and_then(Job::poll) else {
                return true;
            };
            draft.pending = None;
            ctx.request_repaint();
            let outcome = match result {
                Ok(outcome) => outcome,
                Err(error) => {
                    draft.error = Some(format!("{error} Check GitHub before posting again."));
                    return true;
                }
            };
            match outcome {
                Outcome::Posted(item) => {
                    posted.push(item);
                    return false;
                }
                Outcome::Earlier(item) => {
                    posted.push(item);
                    let sent = draft.attempt.take();
                    if sent.is_none_or(|sent| sent.body == draft.editor.text) {
                        return false;
                    }
                    draft.error = Some(
                        "Your earlier text was posted. This changed text has not been sent.".into(),
                    );
                }
                Outcome::Refused(error) => {
                    draft.error = Some(format!("This was not posted. {error}"));
                }
                Outcome::Unconfirmed(attempt, message) => {
                    draft.attempt = Some(attempt);
                    draft.error = Some(message);
                }
            }
            true
        });
        self.1.retain(|(at, _)| at.elapsed() < SHARED);
        let now = Instant::now();
        self.1.extend(posted.into_iter().map(|item| (now, item)));
        self.1.iter().map(|(_, item)| item.clone()).collect()
    }

    /// The Reply action of one thread, or its composer once opened. Without `root`, the
    /// composer for the pull request itself, which is always there.
    pub fn show<'a>(
        &mut self,
        ui: &mut Ui,
        markdown: &mut CommonMarkCache,
        path: &Path,
        header: &Header,
        root: Option<u64>,
        users: impl Iterator<Item = &'a str>,
    ) {
        let rev = &header.revision;
        if root.is_none() {
            self.0.entry(root).or_default();
        }
        let Some(draft) = self.0.get_mut(&root) else {
            if ui.small_button("Reply").clicked() {
                let draft = Draft {
                    focus: Some(ui.id()),
                    ..Default::default()
                };
                self.0.insert(root, draft);
            }
            return;
        };
        ui.separator();
        let (hint, action, check) = match root {
            Some(_) => ("Reply in this review thread", "Reply", "Check and reply"),
            None => ("Comment body", "Post comment", "Check and post"),
        };
        if root.is_none() {
            ui.strong("Add a comment");
        }
        let busy = draft.pending.is_some();
        let field = ui
            .push_id(("reply-composer", root), |ui| {
                draft.editor.show(ui, markdown, busy, hint)
            })
            .inner;
        if let Some(field) = &field
            && draft.focus == Some(ui.id())
        {
            draft.focus = None;
            field.request_focus();
        }
        if let Some(error) = &draft.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
            if draft.attempt.is_some() {
                ui.weak(
                    "Your text is still here. Ruca looks for it on GitHub again before sending it.",
                );
            }
        }
        let mut cancel = false;
        ui.horizontal_wrapped(|ui| {
            let label = match (busy, &draft.attempt) {
                (true, _) => "Posting…",
                (_, Some(_)) => check,
                _ => action,
            };
            if controls::primary_button(ui, !busy && draft.editor.valid(false), label).clicked() {
                draft.send(ui.ctx(), path, header, root);
            }
            // A lost comment that the user found on GitHub needs no other try.
            cancel = (root.is_some() || draft.attempt.is_some())
                && controls::ghost_button(ui, !busy, "Cancel").clicked();
            draft.editor.mention(ui, !busy, users);
            draft.editor.attach(ui, path, &rev.repo, field, !busy);
            ui.weak(format!("GitHub · {}#{}", rev.repo, rev.number));
        });
        if cancel {
            self.0.remove(&root);
        }
    }
}

impl Draft {
    fn send(&mut self, ctx: &egui::Context, path: &Path, header: &Header, root: Option<u64>) {
        let (path, worker) = (path.to_owned(), ctx.clone());
        let (rev, access) = (header.revision.clone(), header.access.clone());
        let (body, attempt) = (self.editor.text.clone(), self.attempt.clone());
        self.error = None;
        self.pending = Some(Job::start(ctx, move || {
            let outcome = rev.post(&path, access.as_ref(), root, &body, attempt.as_ref());
            // Reported from here because the user may have left this page.
            let what = if root.is_some() { "Reply" } else { "Comment" };
            let place = format!("{} #{}", rev.repo, rev.number);
            toast::info(
                &worker,
                match &outcome {
                    Outcome::Posted(_) | Outcome::Earlier(_) => format!("{what} posted"),
                    Outcome::Refused(_) => format!("{what} not posted · {place}"),
                    Outcome::Unconfirmed(..) => format!("{what} not confirmed · {place}"),
                },
            );
            Ok(outcome)
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulls::{
        conversation::Conversation,
        detail::{Detail, Tab},
        files::Viewed,
    };
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    const PATH: &str = "missing-checkout";

    fn header(number: u64, head: &str) -> Header {
        let item = json!({"title":"Adjust the parser","number":number,"id":number,"body":"",
            "base":{"repo":{"full_name":"owner/repo"},"sha":"b".repeat(40)},
            "head":{"sha":head.repeat(40)}});
        let revision = Revision::from_item("owner/repo", number, &item).unwrap();
        Header {
            item,
            revision,
            access: None,
        }
    }

    fn comment(id: u64, root: Option<u64>, body: &str) -> Value {
        json!({"id":id,"in_reply_to_id":root,"body":body,"user":{"login":"ada"}})
    }

    struct Page {
        header: Header,
        conversation: Conversation,
    }

    fn page(number: u64, head: &str) -> Page {
        Page {
            header: header(number, head),
            conversation: Conversation::fixture(vec![
                comment(11, None, "First thread"),
                comment(12, None, "Second thread"),
            ]),
        }
    }

    fn window() -> Harness<'static, Page> {
        let mut ui = Harness::builder()
            .with_size(egui::vec2(900.0, 900.0))
            .build_ui_state(
                |ui, page: &mut Page| {
                    page.conversation
                        .show(ui, Path::new(PATH), &page.header, None);
                },
                page(7, "a"),
            );
        // This note appears once the read of the reactions fails, and moves what is below it.
        // That must not happen between the press and the release of a click.
        let until = Instant::now() + Duration::from_secs(10);
        while ui.query_by_label("Read them again").is_none() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
            ui.run_steps(1);
        }
        ui.run_steps(2);
        ui
    }

    fn with<T>(ctx: &egui::Context, number: u64, look: impl FnOnce(&mut Drafts) -> T) -> T {
        let drafts = drafts(ctx, Path::new(PATH), &header(number, "a").revision);
        let mut drafts = drafts.lock().unwrap();
        look(&mut drafts)
    }

    /// Opens the composer of the second thread and types into it.
    fn write(ui: &mut Harness<'static, Page>) {
        ui.get_all_by_label("Reply").last().unwrap().click();
        ui.run_steps(3);
        ui.input_mut().events.push(egui::Event::Text("Done".into()));
        ui.run_steps(3);
        with(&ui.ctx, 7, |d| {
            assert_eq!(d.roots().collect::<Vec<_>>(), [12]);
            assert_eq!(d.0[&Some(12)].editor.text, "Done");
        });
    }

    fn settle(ui: &mut Harness<'static, Page>) {
        let until = Instant::now() + Duration::from_secs(10);
        while with(&ui.ctx, 7, |d| d.0.values().any(|d| d.pending.is_some())) {
            assert!(Instant::now() < until);
            ui.run_steps(1);
            std::thread::yield_now();
        }
        ui.run_steps(3);
    }

    fn attempt(body: &str) -> Attempt {
        Attempt {
            root: Some(12),
            body: body.into(),
            author: 9,
            after: 20,
        }
    }

    fn answer(ui: &Harness<'static, Page>, outcome: Outcome) {
        let job = Job::start(&ui.ctx, move || Ok(outcome));
        with(&ui.ctx, 7, |d| {
            d.0.get_mut(&Some(12)).unwrap().pending = Some(job)
        });
    }

    #[test]
    fn a_failed_reply_keeps_its_text_until_an_explicit_cancel() {
        let mut ui = window();
        write(&mut ui);
        // The thread above still offers Reply. The composer's button is the later one.
        ui.get_all_by_label("Reply").last().unwrap().click();
        ui.run_steps(1);
        settle(&mut ui);
        with(&ui.ctx, 7, |d| {
            let draft = &d.0[&Some(12)];
            assert_eq!(draft.editor.text, "Done");
            assert!(
                draft
                    .error
                    .as_ref()
                    .unwrap()
                    .starts_with("This was not posted.")
            );
        });
        ui.get_by_label("Cancel").click();
        ui.run_steps(3);
        with(&ui.ctx, 7, |d| assert_eq!(d.roots().count(), 0));
        assert_eq!(ui.get_all_by_label("Reply").count(), 2);
    }

    #[test]
    fn a_draft_survives_a_new_revision_and_stays_on_its_pull_request() {
        let mut ui = window();
        write(&mut ui);
        *ui.state_mut() = page(8, "a");
        ui.run_steps(3);
        assert_eq!(ui.get_all_by_label("Reply").count(), 2);
        assert!(ui.query_by_label("Cancel").is_none());
        let unsent = crate::unsent::remembered(&ui.ctx);
        assert!(
            unsent.len() == 1 && unsent[0].ends_with("/pull/7"),
            "{unsent:?}"
        );
        *ui.state_mut() = page(7, "c");
        ui.run_steps(3);
        ui.get_by_label("Cancel");
        with(&ui.ctx, 7, |d| {
            assert_eq!(d.0[&Some(12)].editor.text, "Done")
        });
    }

    #[test]
    fn returning_to_the_window_keeps_a_draft_whose_thread_is_not_loaded() {
        let mut viewed = Viewed::default();
        let mut ui = Harness::builder()
            .with_size(egui::vec2(900.0, 900.0))
            .build_ui_state(
                move |ui, detail: &mut Option<Detail>| {
                    let detail = detail.as_mut().unwrap();
                    detail.show(ui, Path::new(PATH), None, &mut viewed, None);
                },
                Some(Detail::new(header(7, "a"), Tab::Conversation)),
            );
        with(&ui.ctx, 7, |d| {
            d.0.entry(Some(12)).or_default().editor.text = "Done".into()
        });
        let previous = ui.state_mut().take().unwrap();
        *ui.state_mut() = Some(previous.on_return(header(7, "c")));
        let until = Instant::now() + Duration::from_secs(10);
        while ui.query_by_label("Unsent reply to comment #12").is_none() {
            assert!(Instant::now() < until);
            ui.run_steps(1);
            std::thread::yield_now();
        }
        with(&ui.ctx, 7, |d| {
            assert_eq!(d.0[&Some(12)].editor.text, "Done")
        });
    }

    #[test]
    fn a_second_click_while_posting_sends_nothing_and_success_shows_the_reply() {
        let mut ui = window();
        write(&mut ui);
        let (tx, rx) = mpsc::channel::<()>();
        let job = Job::start(&ui.ctx, move || {
            let _ = rx.recv_timeout(Duration::from_secs(10));
            Ok(Outcome::Posted(comment(30, Some(12), "Done")))
        });
        with(&ui.ctx, 7, |d| {
            d.0.get_mut(&Some(12)).unwrap().pending = Some(job)
        });
        ui.run_steps(2);
        for _ in 0..2 {
            ui.get_by_label("Posting…").click();
            ui.run_steps(2);
        }
        // A second send would have replaced this job and its answer.
        tx.send(()).unwrap();
        settle(&mut ui);
        with(&ui.ctx, 7, |d| assert_eq!(d.roots().count(), 0));
        ui.get_by_label("replied");
        ui.get_by_label("First thread");
        assert_eq!(ui.get_all_by_label("Reply").count(), 2);
    }

    #[test]
    fn an_earlier_reply_that_arrived_never_discards_text_changed_since() {
        let mut ui = window();
        write(&mut ui);
        with(&ui.ctx, 7, |d| {
            d.0.get_mut(&Some(12)).unwrap().attempt = Some(attempt("Do"))
        });
        ui.run_steps(2);
        ui.get_by_label("Check and reply");
        answer(&ui, Outcome::Earlier(comment(30, Some(12), "Do")));
        settle(&mut ui);
        ui.get_by_label("replied");
        ui.get_by_label("Your earlier text was posted. This changed text has not been sent.");
        with(&ui.ctx, 7, |d| {
            let draft = d.0.get_mut(&Some(12)).unwrap();
            assert_eq!(draft.editor.text, "Done");
            assert!(draft.attempt.is_none());
            draft.attempt = Some(attempt("Done"));
        });
        answer(&ui, Outcome::Earlier(comment(31, Some(12), "Done")));
        settle(&mut ui);
        with(&ui.ctx, 7, |d| assert_eq!(d.roots().count(), 0));
    }

    /// What the composer for the pull request itself holds.
    fn general(ctx: &egui::Context, number: u64) -> String {
        with(ctx, number, |d| d.0[&None].editor.text.clone())
    }

    fn comment_on_pull(ui: &mut Harness<'static, Page>) {
        ui.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .focus();
        ui.run_steps(2);
        ui.input_mut().events.push(egui::Event::Text("Done".into()));
        ui.run_steps(2);
        assert_eq!(general(&ui.ctx, 7), "Done");
    }

    #[test]
    fn a_general_comment_stays_on_its_pull_request_until_it_is_posted() {
        let mut ui = window();
        ui.get_by_label("Add a comment");
        assert!(ui.query_by_label("Cancel").is_none());
        comment_on_pull(&mut ui);
        // There is no such checkout, so nothing can be sent.
        ui.get_by_label("Post comment").click();
        ui.run_steps(1);
        settle(&mut ui);
        ui.get_by_label_contains("This was not posted.");
        *ui.state_mut() = page(8, "a");
        ui.run_steps(3);
        assert_eq!(general(&ui.ctx, 8), "");
        *ui.state_mut() = page(7, "c");
        ui.run_steps(3);
        assert_eq!(general(&ui.ctx, 7), "Done");

        // GitHub's answer was lost, then the comment is found there.
        let lost = Attempt {
            root: None,
            ..attempt("Done")
        };
        let outcome = Outcome::Unconfirmed(lost, "No answer.".into());
        let send = |ui: &Harness<'static, Page>, outcome| {
            let job = Job::start(&ui.ctx, move || Ok(outcome));
            with(&ui.ctx, 7, |d| {
                d.0.get_mut(&None).unwrap().pending = Some(job)
            });
        };
        send(&ui, outcome);
        settle(&mut ui);
        ui.get_by_label("Check and post");
        let posted = json!({"id":30,"body":"Done","user":{"login":"sam"},
            "issue_url":"https://api.github.com/repos/owner/repo/issues/7"});
        send(&ui, Outcome::Earlier(posted));
        settle(&mut ui);
        ui.get_by_label("commented");
        assert_eq!(general(&ui.ctx, 7), "");
        ui.get_by_label("Post comment");
    }

    #[test]
    fn a_lost_general_comment_that_the_user_found_can_be_dropped() {
        let mut ui = window();
        with(&ui.ctx, 7, |d| {
            let draft = d.0.get_mut(&None).unwrap();
            draft.editor.text = "Done".into();
            draft.attempt = Some(Attempt {
                root: None,
                ..attempt("Done")
            });
            draft.error = Some("No answer.".into());
        });
        ui.run_steps(3);
        ui.get_by_label("Check and post");
        ui.get_by_label("Cancel").click();
        ui.run_steps(3);
        assert_eq!(general(&ui.ctx, 7), "");
        ui.get_by_label("Post comment");
        assert!(ui.query_by_label("No answer.").is_none());
        assert!(ui.query_by_label("Cancel").is_none());
    }

    #[test]
    fn a_locked_conversation_says_who_can_comment() {
        let mut ui = window();
        assert!(ui.query_by_label_contains("locked").is_none());
        ui.state_mut().header.item["locked"] = true.into();
        ui.run_steps(2);
        ui.get_by_label("This conversation is locked. Only people with write access can comment.");
    }
}
