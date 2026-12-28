//! Linking a workspace to an existing pull request, and unlinking it. The choice is kept
//! in Ruca's catalog. GitHub is only read, to check that the pull request exists.

use crate::{controls, creation::pull_number, icons::Icon, job::Job};
use eframe::egui::{self, Align, Layout, RichText, Ui};
use ruca_workspace::{
    github::{pull_details::Header, remote_of},
    workspace_meta::PullLink,
};
use std::{io, path::Path};

/// The question for a pull request to link. It belongs to one checkout, so an answer that
/// arrives after the panel moved on is dropped with it.
#[derive(Default)]
pub(super) struct Linking {
    text: String,
    job: Option<Job<PullLink>>,
    error: Option<String>,
}

fn find(root: &Path, repo: Option<&str>, number: u64) -> io::Result<PullLink> {
    if let Some(repo) = repo.filter(|repo| remote_of(root, repo).is_none()) {
        return Err(io::Error::other(format!(
            "PR #{number} belongs to {repo}. Only a pull request of this project's origin or upstream repository can be linked."
        )));
    }
    let header = match repo {
        Some(_) => Header::read(root, number, repo),
        None => Header::find(root, number),
    };
    let header = header.map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Could not read PR #{number}, so it was not linked. {error}"),
        )
    })?;
    Ok(PullLink {
        repo: header.revision.repo,
        number,
        ..Default::default()
    })
}

impl Linking {
    /// The pull request to link once GitHub confirmed it, and whether to stay open.
    pub fn show(&mut self, ctx: &egui::Context, root: &Path) -> (Option<PullLink>, bool) {
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            match result {
                Ok(link) => return (Some(link), false),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        let busy = self.job.is_some();
        let mut submit = false;
        let modal = egui::Modal::new("link-pull-request".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 440.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading("Link a pull request");
                controls::dialog_body(ui, 115.0, |ui| {
                    let name = ui.label("Pull request number or URL");
                    let field = ui
                        .add_enabled(
                            !busy,
                            egui::TextEdit::singleline(&mut self.text)
                                .hint_text("#123 or https://github.com/owner/repo/pull/123")
                                .desired_width(f32::INFINITY),
                        )
                        .labelled_by(name.id);
                    // Asked first, because taking the focus back hides that Enter ended it.
                    submit = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.memory(|m| m.focused().is_none()) && !busy && self.error.is_none() && !submit {
                        field.request_focus();
                    }
                    ui.weak("Checks, the workspace card and Source Control will show it. Nothing changes on GitHub.");
                });
                if let Some(error) = &self.error {
                    controls::dialog_error(ui, error);
                }
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 28.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        let ready = !busy && !self.text.trim().is_empty();
                        submit |= controls::primary_button(ui, ready, "Link").clicked();
                        if controls::ghost_button(ui, true, "Cancel").clicked() {
                            ui.close();
                        }
                        if busy {
                            crate::motion::spinner(ui);
                        }
                    },
                );
            });
        if submit && !busy {
            self.error = None;
            match pull_number(&self.text) {
                Ok((repo, number)) => {
                    let root = root.to_owned();
                    self.job = Some(Job::start(ctx, move || {
                        find(&root, repo.as_deref(), number)
                    }));
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        (None, !modal.should_close())
    }
}

/// Orca's empty state for a pull request the user unlinked. True to link it again.
pub(super) fn unlinked(ui: &mut Ui, number: u64) -> bool {
    ui.label(RichText::new("Pull request unlinked").size(13.0).strong());
    ui.weak(format!(
        "PR #{number} is hidden for this workspace. Link it again to restore checks and review details."
    ));
    controls::ghost_button(ui, true, &format!("Link PR #{number}")).clicked()
}

/// Unlinking, in a menu or beside an error about the linked pull request.
pub(super) fn unlink_item(ui: &mut Ui, number: u64) -> bool {
    controls::menu_item(ui, Icon::named("Unlink"), "Unlink PR from workspace")
        .on_hover_text(format!(
            "Ruca will hide PR #{number} for this workspace. The PR and branch on GitHub won't be changed."
        ))
        .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn a_pull_request_of_another_repository_is_refused_before_github_is_asked() {
        let root = tempfile::tempdir().unwrap();
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", "https://github.com/team/app.git"],
        ] {
            let done = Command::new("git")
                .args(args)
                .current_dir(root.path())
                .status();
            assert!(done.unwrap().success());
        }
        let (repo, number) = pull_number("https://github.com/other/app/pull/7").unwrap();
        let error = find(root.path(), repo.as_deref(), number).unwrap_err();
        assert!(error.to_string().starts_with("PR #7 belongs to other/app."));
    }

    #[test]
    fn a_pull_request_of_upstream_can_be_linked_from_a_fork() {
        let test =
            "checks_panel::link::tests::a_pull_request_of_upstream_can_be_linked_from_a_fork";
        if !crate::pulls::offline(test) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", "https://github.com/me/app.git"],
            &["remote", "add", "upstream", "git@github.com:team/app.git"],
        ] {
            let done = Command::new("git")
                .args(args)
                .current_dir(root.path())
                .status();
            assert!(done.unwrap().success());
        }
        let linked = |repo| {
            let error = find(root.path(), Some(repo), 7).unwrap_err().to_string();
            // It was asked for, and there is no network here to answer.
            error.starts_with("Could not read PR #7, so it was not linked.")
        };
        assert!(linked("team/app") && linked("Me/app") && !linked("other/app"));
    }

    #[test]
    fn a_number_or_a_pull_request_url_is_accepted_and_an_issue_is_not() {
        for text in ["7", " #7 "] {
            assert_eq!(pull_number(text).unwrap(), (None, 7));
        }
        let url = pull_number("https://github.com/team/app/pull/7").unwrap();
        assert_eq!(url, (Some("team/app".into()), 7));
        for text in ["", "0", "x", "https://github.com/team/app/issues/7"] {
            assert!(pull_number(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_long_answer_of_github_leaves_the_buttons_in_a_small_window() {
        let linking = Linking {
            error: Some("GitHub could not find that pull request. ".repeat(30)),
            ..Default::default()
        };
        let mut h = egui_kittest::Harness::new_state(
            |ctx, linking: &mut Linking| {
                linking.show(ctx, Path::new("missing-checkout"));
            },
            linking,
        );
        h.run_steps(3);
        controls::dialog_tests::fits_small(&mut h, "Link");
    }

    #[test]
    fn the_question_keeps_what_was_typed_when_it_cannot_be_linked() {
        use egui_kittest::{Harness, kittest::Queryable};
        let state = (Linking::default(), None, true);
        let mut ui = Harness::builder()
            .with_size(egui::vec2(800.0, 500.0))
            .build_state(
                |ctx, (linking, link, stay): &mut (Linking, Option<PullLink>, bool)| {
                    if *stay {
                        (*link, *stay) = linking.show(ctx, Path::new("missing-checkout"));
                    }
                },
                state,
            );
        ui.run_steps(3);
        for (text, problem) in [
            ("https://github.com/team/app/issues/7", "This is an issue."),
            ("7", "Could not read PR #7, so it was not linked."),
        ] {
            ui.state_mut().0.text.clear();
            ui.get_by_role(egui::accesskit::Role::TextInput).focus();
            ui.run_steps(2);
            let typed = egui::Event::Text(text.into());
            ui.input_mut().events.push(typed);
            ui.run_steps(2);
            ui.key_press(egui::Key::Enter);
            ui.run_steps(2);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while ui.state().0.job.is_some() {
                assert!(std::time::Instant::now() < until);
                std::thread::sleep(std::time::Duration::from_millis(5));
                ui.run_steps(1);
            }
            ui.run_steps(2);
            ui.get_by_label_contains(problem);
            assert_eq!(ui.state().0.text, text);
        }
        assert!(ui.state().1.is_none() && ui.state().2);
    }
}
