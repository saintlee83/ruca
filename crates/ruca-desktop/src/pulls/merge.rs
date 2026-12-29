//! Merging the open pull request. The confirmation holds the revision the user
//! reviewed, and only its button sends it, once.

use super::{Pulls, Read, Reply};
use crate::{controls, github_refresh, job::Job, theme, toast};
use eframe::egui::{self, Align, Layout, RichText, Ui};
use ruca_workspace::github::{
    MergeStrategy,
    pull_details::{Header, Reviewed, lifecycle::Standing},
};
use std::{io, path::Path};

#[cfg(test)]
pub(super) type Sender =
    std::sync::Arc<dyn Fn(&Reviewed, MergeStrategy) -> io::Result<()> + Send + Sync>;

const METHODS: [MergeStrategy; 3] = [
    MergeStrategy::Merge,
    MergeStrategy::Squash,
    MergeStrategy::Rebase,
];

pub(super) fn label(method: MergeStrategy) -> &'static str {
    match method {
        MergeStrategy::Merge => "Create merge commit",
        MergeStrategy::Squash => "Squash and merge",
        MergeStrategy::Rebase => "Rebase and merge",
    }
}

/// The methods that can be chosen, `allowed` or, where that is not known, all of them. The chosen
/// one is never replaced by another: false if it is not among them.
pub(super) fn choose(
    ui: &mut Ui,
    method: &mut MergeStrategy,
    allowed: Option<&[MergeStrategy]>,
) -> bool {
    let offered = allowed.unwrap_or(&METHODS);
    for option in offered {
        ui.radio_value(method, *option, label(*option));
    }
    let p = theme::palette(ui.ctx());
    let fits = offered.contains(method);
    if !fits {
        let name = label(*method);
        let note = format!("\u{201c}{name}\u{201d} is not allowed here. Choose another method.");
        ui.colored_label(p.destructive, note);
    } else if allowed.is_none() {
        let note = "It is not known which of these the repository allows.";
        ui.label(RichText::new(note).size(12.0).color(p.muted_foreground));
    }
    fits
}

#[derive(Default)]
pub(super) struct Merge {
    asking: Option<(Reviewed, MergeStrategy)>,
    pub confirmed: Option<(Reviewed, MergeStrategy)>,
    /// Why the last merge or state change did not happen. It stays while the page is read again.
    pub(super) notice: Option<String>,
}

impl Merge {
    /// A question about an older revision is withdrawn, never moved to the new one.
    pub(super) fn on_return(mut self, same_revision: bool) -> Self {
        if !same_revision && self.asking.take().is_some() {
            self.notice = Some("The pull request changed. Review it again before merging.".into());
        }
        self
    }

    /// `why` says what holds the merge back while the button is off, `first` is the method to
    /// begin with.
    pub(super) fn button(
        &mut self,
        ui: &mut Ui,
        header: &Header,
        enabled: bool,
        why: &str,
        first: MergeStrategy,
    ) {
        let Some(reviewed) = header.reviewed() else {
            self.asking = None;
            return;
        };
        if !enabled && self.asking.take().is_some() {
            self.notice = Some(format!("The merge was not sent. {why}"));
        }
        if controls::primary_button(ui, enabled, "Merge pull request")
            .on_disabled_hover_text(why)
            .clicked()
        {
            self.notice = None;
            self.asking = Some((reviewed, first));
        }
    }

    /// `allowed` are the methods the repository allows, as far as that is known.
    pub(super) fn show(&mut self, ui: &mut Ui, header: &Header, allowed: Option<&[MergeStrategy]>) {
        let p = theme::palette(ui.ctx());
        if let Some(notice) = &self.notice {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(14, 8))
                .show(ui, |ui| ui.colored_label(p.destructive, notice));
        }
        let Some((reviewed, method)) = &mut self.asking else {
            return;
        };
        let number = reviewed.revision.number;
        let mut confirmed = false;
        let modal = egui::Modal::new("merge-pull-request".into())
            .frame(controls::dialog_frame(ui.ctx()))
            .show(ui.ctx(), |ui| {
                controls::dialog_width(ui, 440.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading(match method {
                    MergeStrategy::Merge => format!("Merge PR #{number} with a merge commit?"),
                    MergeStrategy::Squash => format!("Squash and merge PR #{number}?"),
                    MergeStrategy::Rebase => format!("Rebase and merge PR #{number}?"),
                });
                let fits = controls::dialog_body(ui, 135.0, |ui| {
                    if let Some(title) = header.item["title"].as_str() {
                        ui.label(title);
                    }
                    for (name, value) in [
                        ("Repository", &reviewed.revision.repo),
                        (
                            "Branches",
                            &format!("{} → {}", reviewed.head, reviewed.base),
                        ),
                        ("Commit", &reviewed.revision.head),
                    ] {
                        ui.label(RichText::new(name).size(12.0).color(p.muted_foreground));
                        ui.add(
                            egui::Label::new(RichText::new(value).monospace().size(12.0)).wrap(),
                        );
                    }
                    choose(ui, method, allowed)
                });
                ui.add_space(8.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 28.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        confirmed = controls::primary_button(ui, fits, "Confirm merge").clicked();
                        if controls::ghost_button(ui, true, "Cancel").clicked() {
                            ui.close();
                        }
                    },
                );
            });
        if confirmed {
            self.confirmed = self.asking.take();
        } else if modal.should_close() {
            self.asking = None;
        }
    }
}

impl Pulls {
    pub(super) fn merge(&mut self, reviewed: Reviewed, method: MergeStrategy, ctx: &egui::Context) {
        let name = format!("{} #{}", reviewed.revision.repo, reviewed.revision.number);
        let failed = format!("The merge of {name} was not confirmed");
        let merged = Some((reviewed.revision.clone(), Standing::Merged));
        #[cfg(test)]
        let sender = self.sender.clone();
        self.write(format!("Merged {name}"), failed, merged, ctx, move |path| {
            #[cfg(not(test))]
            return reviewed.merge(path, method);
            #[cfg(test)]
            {
                let _ = path;
                sender.expect("a test must not reach GitHub")(&reviewed, method)
            }
        });
    }

    /// Sends one merge or state change, then reads the page and the lists again. `confirmed` is
    /// how the pull request stands if GitHub agrees.
    pub(super) fn write(
        &mut self,
        done: String,
        failed: String,
        confirmed: github_refresh::Confirmed,
        ctx: &egui::Context,
        send: impl FnOnce(&Path) -> io::Result<()> + Send + 'static,
    ) {
        self.error = None;
        self.read = None;
        // The page is out of reach until the reply, unlike during a quiet refresh.
        self.quiet = false;
        let (path, worker) = (self.path.clone(), ctx.clone());
        self.pending = Some(Job::start(ctx, move || {
            let result = send(&path);
            // Reported from here because the user may have left this page.
            toast::info(&worker, if result.is_ok() { done } else { failed });
            github_refresh::merged(&worker, &path, confirmed.filter(|_| result.is_ok()));
            Ok(Reply::Merge(result))
        }));
    }

    pub(super) fn merge_finished(&mut self, result: io::Result<()>, ctx: &egui::Context) {
        self.list_stale = true;
        if let Some(detail) = &mut self.detail {
            detail.lifecycle.forget();
            detail.merge.notice = result.err().map(|error| error.to_string());
            let number = detail.revision().number;
            self.load(Read::ReturnToPull(number), ctx);
        } else if let Some(dialog) = &mut self.of_row
            && dialog.finished(ctx, &self.path, result.err().map(|error| error.to_string()))
        {
            self.of_row = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::detail::{Detail, Tab};
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use ruca_workspace::github::pull_details::Revision;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};

    fn header(changes: &[(&str, Value)]) -> Header {
        let mut item = json!({"id":123,"number":7,"title":"Adjust the parser","state":"open",
            "head":{"sha":"a".repeat(40),"label":"sam:feature"},
            "base":{"sha":"b".repeat(40),"ref":"main","repo":{"full_name":"owner/repo"}}});
        for (key, value) in changes {
            item[*key] = value.clone();
        }
        let revision = Revision::from_item("owner/repo", 7, &item).unwrap();
        Header {
            revision,
            item,
            access: None,
        }
    }

    type Sent = Arc<Mutex<Vec<(String, MergeStrategy)>>>;

    /// The path does not exist, so every read fails before it could reach GitHub.
    fn window(header: Header) -> (Harness<'static, Pulls>, Sent, mpsc::Sender<io::Result<()>>) {
        let sent = Sent::default();
        let (reply, replies) = mpsc::channel();
        let (log, replies) = (sent.clone(), Mutex::new(replies));
        let sender: Sender = Arc::new(move |reviewed, method| {
            let head = reviewed.revision.head.clone();
            log.lock().unwrap().push((head, method));
            replies.lock().unwrap().recv().unwrap()
        });
        let pulls = Pulls {
            path: "offline-project-that-does-not-exist".into(),
            detail: Some(Detail::new(header, Tab::Checks)),
            sender: Some(sender),
            ..Pulls::default()
        };
        let mut ui = Harness::builder()
            .with_size(egui::vec2(960.0, 680.0))
            .build_ui_state(
                |ui, pulls: &mut Pulls| {
                    pulls.show(ui, false, None);
                },
                pulls,
            );
        ui.run_steps(3);
        (ui, sent, reply)
    }

    fn click(ui: &mut Harness<'static, Pulls>, name: &str) {
        let pos = ui.get_by_label(name).rect().center();
        ui.input_mut().events.push(egui::Event::PointerMoved(pos));
        ui.run_steps(1);
        for pressed in [true, false] {
            ui.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            ui.run_steps(1);
        }
        ui.run_steps(1);
    }

    fn wait(ui: &mut Harness<'static, Pulls>, done: impl Fn(&Pulls) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done(ui.state()) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
            ui.run_steps(1);
        }
        ui.run_steps(2);
    }

    #[test]
    fn the_confirmation_names_the_target_and_cancel_sends_nothing() {
        let (mut ui, sent, _reply) = window(header(&[]));
        click(&mut ui, "Merge pull request");
        ui.get_by_label("Merge PR #7 with a merge commit?");
        ui.get_by_label("owner/repo");
        // Once in the header and once in the question.
        assert_eq!(ui.get_all_by_label("sam:feature → main").count(), 2);
        ui.get_by_label(&"a".repeat(40));
        click(&mut ui, "Rebase and merge");
        ui.get_by_label("Rebase and merge PR #7?");
        click(&mut ui, "Cancel");
        assert!(ui.query_by_label("Confirm merge").is_none());
        assert!(!ui.state().busy() && sent.lock().unwrap().is_empty());
    }

    #[test]
    fn a_draft_closed_or_merged_pull_request_has_no_merge_button() {
        for change in [
            ("draft", json!(true)),
            ("state", json!("closed")),
            ("merged", json!(true)),
        ] {
            let (ui, ..) = window(header(&[change]));
            ui.get_by_label("Adjust the parser");
            assert!(ui.query_by_label("Merge pull request").is_none());
        }
    }

    #[test]
    fn one_confirmation_sends_one_merge_and_success_refreshes_the_page_and_the_lists() {
        let (mut ui, sent, reply) = window(header(&[]));
        click(&mut ui, "Merge pull request");
        click(&mut ui, "Squash and merge");
        let confirm = ui.get_by_label("Confirm merge").rect().center();
        click(&mut ui, "Confirm merge");
        // More clicks in the same place, a refresh, a jump and a new search all wait.
        for pressed in [true, false, true, false] {
            ui.input_mut().events.push(egui::Event::PointerButton {
                pos: confirm,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            ui.run_steps(1);
        }
        let ctx = ui.ctx.clone();
        let pulls = ui.state_mut();
        assert!(!pulls.can_refresh() && !pulls.jump_to(&ctx, "other/repo", 7));
        assert!(!pulls.submit_palette(&ctx, "is:open".into()));
        assert!(pulls.busy() && pulls.detail.is_some());
        assert!(github_refresh::take_merged(&ctx).is_none());
        reply.send(Ok(())).unwrap();
        wait(&mut ui, |pulls| !pulls.busy());
        assert_eq!(
            *sent.lock().unwrap(),
            [("a".repeat(40), MergeStrategy::Squash)]
        );
        assert!(matches!(ui.state().read, Some(Read::ReturnToPull(7))));
        let (_, confirmed) = github_refresh::take_merged(&ctx).unwrap();
        assert!(confirmed.is_some_and(|(of, now)| of.number == 7 && now == Standing::Merged));
        assert!(ui.state().list_stale());
        // Going back reads the list again. Nothing repeats the merge.
        ui.state_mut().error = None;
        ui.run_steps(2);
        click(&mut ui, "Pull requests");
        wait(&mut ui, |pulls| !pulls.busy());
        assert!(matches!(ui.state().read, Some(Read::List)) && !ui.state().list_stale());
        assert_eq!(sent.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_failed_merge_keeps_its_reason_through_the_refresh_and_waits_for_the_user() {
        let (mut ui, sent, reply) = window(header(&[]));
        click(&mut ui, "Merge pull request");
        click(&mut ui, "Confirm merge");
        reply.send(Err(io::Error::other("It conflicts."))).unwrap();
        wait(&mut ui, |pulls| !pulls.busy());
        let (_, confirmed) = github_refresh::take_merged(&ui.ctx).unwrap();
        assert!(confirmed.is_none());
        ui.get_by_label("It conflicts.");
        let detail = ui.state_mut().detail.take().unwrap();
        let head = json!({"sha":"d".repeat(40),"label":"sam:feature"});
        ui.state_mut().detail = Some(detail.on_return(header(&[("head", head)])));
        ui.run_steps(3);
        ui.get_by_label("It conflicts.");
        assert!(ui.query_by_label("Confirm merge").is_none());
        assert_eq!(sent.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_new_revision_withdraws_the_question_and_the_same_one_keeps_it() {
        let (mut ui, sent, _reply) = window(header(&[]));
        click(&mut ui, "Merge pull request");
        let refresh = |ui: &mut Harness<'static, Pulls>, next: Header| {
            let detail = ui.state_mut().detail.take().unwrap();
            ui.state_mut().detail = Some(detail.on_return(next));
            ui.run_steps(3);
        };
        refresh(&mut ui, header(&[]));
        ui.get_by_label("Confirm merge");
        let head = json!({"sha":"d".repeat(40),"label":"sam:feature"});
        refresh(&mut ui, header(&[("head", head)]));
        assert!(ui.query_by_label("Confirm merge").is_none());
        ui.get_by_label("The pull request changed. Review it again before merging.");
        assert!(sent.lock().unwrap().is_empty());
    }
}
