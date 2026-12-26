//! A branch that builds on one with an open pull request, against the same GitHub.
use super::*;

const TICK: &str = "Stack this PR above #12";

impl Fixture {
    /// `feature` builds on `parser`, for which #12 is open.
    fn on_parser() -> Self {
        let mut f = Self::new();
        git(&f.repo, &["branch", "-m", "feature", "parser"]);
        git(&f.repo, &["push", "-q", "origin", "parser"]);
        git(&f.repo, &["switch", "-qc", "feature"]);
        f.commit("Count to three");
        let title = json!("Add a parser");
        let parent = pull(&f.bare, 12, &title, "parser", "main");
        f.github.lock().unwrap().open.push(parent);
        f
    }

    fn press(&mut self, label: &str) {
        self.window.get_by_label(label).click();
        self.window.run_steps(3);
    }

    fn stacking(&self) -> Vec<Value> {
        self.github.lock().unwrap().stacking.clone()
    }

    /// Opens the form, takes the parent's branch as the base and ticks the stack.
    fn choose_stack(&mut self) {
        self.compose(PUSH);
        self.wait("PR #12 is open for parser, which this branch builds on.");
        // It is only offered: the form still goes into the default branch, without a stack.
        assert!(self.window.query_by_label(TICK).is_none());
        self.press("Use as base");
        let base = self
            .window
            .get_by_role_and_label(egui::accesskit::Role::TextInput, "Into branch");
        assert_eq!(base.value().as_deref(), Some("parser"));
        assert!(
            self.window
                .query_by_label_contains("GitHub stack above")
                .is_none()
        );
        self.press(TICK);
        self.window
            .get_by_label_contains("Then adds it to a GitHub stack above #12.");
    }
}

#[test]
fn a_branch_on_another_pull_request_is_created_above_it_in_its_stack() {
    if !isolated("stack::a_branch_on_another_pull_request_is_created_above_it_in_its_stack") {
        return;
    }
    let mut f = Fixture::on_parser();
    f.choose_stack();
    f.confirm(PUSH, 2);
    f.wait_created();
    assert_eq!(f.remote_head(), f.head());
    let sent = f.sent();
    assert_eq!((sent.len(), &sent[0]["base"]), (1, &json!("parser")));
    assert_eq!(sent[0]["title"], "Count to three by hand");
    assert_eq!(f.stacking(), [json!({"pull_requests": [12, 7]})]);
}

#[test]
fn the_base_alone_makes_no_stack() {
    if !isolated("stack::the_base_alone_makes_no_stack") {
        return;
    }
    let mut f = Fixture::on_parser();
    f.choose_stack();
    f.press(TICK);
    f.confirm(PUSH, 1);
    f.wait_created();
    assert_eq!(f.sent()[0]["base"], "parser");
    assert!(f.stacking().is_empty());
}

#[test]
fn a_pull_request_that_missed_its_stack_is_added_without_creating_another() {
    if !isolated("stack::a_pull_request_that_missed_its_stack_is_added_without_creating_another") {
        return;
    }
    let mut f = Fixture::on_parser();
    f.choose_stack();
    let why = "This stack\n\u{202e}is \u{1b}[31mfull.";
    let refusal = json!({"message": why, "errors": [{"message": "At most 100."}]});
    f.github.lock().unwrap().refuse_stack = Some((422, refusal));
    f.confirm(PUSH, 1);
    f.wait("PR #7 is open, but could not be confirmed in the stack of #12. GitHub answered “This stack is full. At most 100”. Try again, ");
    f.window.get_by_label("Open PR #7");
    // Nothing is said to be pushed or created any more.
    f.window
        .get_by_label("PR #7 is open for feature in acme/app.");
    // The parent goes on. #7 keeps the base commit it was opened with, as on GitHub.
    let tree = ["commit-tree", "parser^{tree}", "-p", "parser", "-m", "More"];
    let more = format!("{}:refs/heads/parser", git(&f.repo, &tree));
    git(&f.repo, &["push", "-q", "origin", &more]);
    let parent = pull(&f.bare, 12, &json!("Add a parser"), "parser", "main");
    f.github.lock().unwrap().open[0] = parent;
    f.confirm("Stack it above #12", 2);
    f.wait_created();
    assert_eq!(f.sent().len(), 1);
    assert_eq!(f.stacking().len(), 2);
    assert_eq!(f.github.lock().unwrap().stack, [12, 7]);
}

#[test]
fn a_lost_reply_leaves_the_pull_request_to_be_stacked() {
    if !isolated("stack::a_lost_reply_leaves_the_pull_request_to_be_stacked") {
        return;
    }
    let mut f = Fixture::on_parser();
    f.choose_stack();
    f.github.lock().unwrap().next = Some(OnCreate::LoseReply);
    f.confirm(PUSH, 1);
    f.wait("GitHub gave no clear answer when it was created.");
    // Closed meanwhile, it is not replaced by another.
    let closed = f.github.lock().unwrap().open.pop();
    f.confirm("Stack it above #12", 1);
    f.wait("PR #7 is no longer the open pull request of feature.");
    assert!(f.stacking().is_empty());
    f.github.lock().unwrap().open.extend(closed);
    f.confirm("Stack it above #12", 1);
    f.wait_created();
    assert_eq!((f.sent().len(), f.stacking().len()), (1, 1));
}

#[test]
fn an_account_that_may_not_create_is_not_told_of_a_lost_reply() {
    if !isolated("stack::an_account_that_may_not_create_is_not_told_of_a_lost_reply") {
        return;
    }
    let mut f = Fixture::on_parser();
    f.choose_stack();
    // GitHub's answer to a token without the right to write.
    f.github.lock().unwrap().next = Some(OnCreate::Refuse(404));
    f.confirm(PUSH, 1);
    f.wait("it does not exist. Check that the selected account may create one");
    assert_eq!((f.sent().len(), f.stacking().len()), (1, 0));
}

#[test]
fn a_pull_request_someone_else_opened_meanwhile_can_still_be_stacked() {
    if !isolated("stack::a_pull_request_someone_else_opened_meanwhile_can_still_be_stacked") {
        return;
    }
    let mut f = Fixture::on_parser();
    f.choose_stack();
    git(&f.repo, &["push", "-q", "origin", "feature"]);
    let theirs = |base| pull(&f.bare, 7, &json!("Theirs"), "feature", base);
    let (elsewhere, here) = (theirs("main"), theirs("parser"));
    f.github.lock().unwrap().open.push(elsewhere);
    f.confirm(PUSH, 1);
    f.wait("feature already has an open pull request, #7. Nothing was created.");
    // Into another branch it cannot be part of this stack, and stays as it is.
    f.confirm("Stack it above #12", 1);
    f.wait("An open child pull request targets a different parent.");
    assert!(f.stacking().is_empty());
    f.github.lock().unwrap().open[1] = here;
    f.confirm("Stack it above #12", 1);
    f.wait_created();
    assert!(f.sent().is_empty());
    assert_eq!(f.stacking(), [json!({"pull_requests": [12, 7]})]);
}

#[test]
fn a_parent_that_changed_since_it_was_shown_gets_nothing_above_it() {
    if !isolated("stack::a_parent_that_changed_since_it_was_shown_gets_nothing_above_it") {
        return;
    }
    let mut f = Fixture::on_parser();
    f.choose_stack();
    // Another pull request for the same branch and commit takes its place.
    f.github.lock().unwrap().open[0]["number"] = 14.into();
    f.github.lock().unwrap().open[0]["html_url"] = "https://github.com/acme/app/pull/14".into();
    f.confirm(PUSH, 1);
    f.wait("PR #12 and its stack could not be confirmed on GitHub.");
    // It is merged or closed, and later has another above it.
    f.github.lock().unwrap().open.clear();
    f.confirm("Create PR", 1);
    f.wait("PR #12 is not open any more.");
    let parent = pull(&f.bare, 12, &json!("Add a parser"), "parser", "main");
    f.github.lock().unwrap().open.push(parent);
    f.github.lock().unwrap().stack = vec![12, 13];
    f.confirm("Create PR", 1);
    f.wait("PR #12 already has another above it in its stack.");
    assert!(f.sent().is_empty() && f.stacking().is_empty());
    // The text is still there, and without the stack it can be created.
    f.press(TICK);
    f.confirm("Create PR", 1);
    f.wait_created();
    assert_eq!(f.sent()[0]["title"], "Count to three by hand");
    assert!(f.stacking().is_empty());
}

#[test]
fn a_checkout_that_moves_after_the_push_creates_nothing() {
    if !isolated("stack::a_checkout_that_moves_after_the_push_creates_nothing") {
        return;
    }
    let mut f = Fixture::on_parser();
    f.choose_stack();
    let (pushed, repo) = (f.head(), f.repo.clone());
    f.github.lock().unwrap().published = Some(Box::new(move || {
        git(
            &repo,
            &["commit", "-q", "--allow-empty", "-m", "Not confirmed"],
        );
    }));
    f.confirm(PUSH, 1);
    f.wait("Push succeeded, but PR creation failed: The checkout changed meanwhile.");
    assert_eq!(f.remote_head(), pushed);
    f.confirm("Create PR", 1);
    f.wait("feature has a different last commit now. Nothing was sent.");
    assert!(f.sent().is_empty() && f.stacking().is_empty());
    // The tick is still what is confirmed, for the commit named now.
    f.confirm(PUSH, 1);
    f.wait_created();
    assert_eq!(f.remote_head(), f.head());
    assert_eq!((f.sent().len(), f.stacking().len()), (1, 1));
}

#[test]
fn the_form_of_the_list_offers_the_base_and_says_where_a_stack_is_made() {
    if !isolated("stack::the_form_of_the_list_offers_the_base_and_says_where_a_stack_is_made") {
        return;
    }
    let f = Fixture::on_parser();
    let repo = f.repo.clone();
    let ctx = f.window.ctx.clone();
    let mut pulls = Pulls::unloaded_tasks(&repo);
    pulls.start_draft(&ctx);
    let mut window = Harness::builder()
        .with_size(egui::vec2(700.0, 700.0))
        .build_ui_state(
            |ui, pulls: &mut Pulls| {
                pulls.show(ui, false, None);
            },
            pulls,
        );
    let until = Instant::now() + LIMIT;
    while window.query_by_label("Use as base").is_none() {
        assert!(Instant::now() < until, "the form never offered the base");
        window.run_steps(2);
        std::thread::sleep(Duration::from_millis(10));
    }
    window.get_by_label("Use as base").click();
    window.run_steps(3);
    // The keyboard stays in the description whatever comes and goes above it.
    let writing = |window: &Harness<'static, Pulls>| {
        window
            .get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Description")
            .is_focused()
    };
    window
        .get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Description")
        .focus();
    window.run_steps(2);
    assert!(writing(&window));
    let mut offer = Offer::default();
    for _ in 0..2 {
        let draft = window.state_mut().draft.as_mut().unwrap();
        std::mem::swap(&mut draft.offer, &mut offer);
        window.run_steps(2);
        assert!(writing(&window));
    }
    assert!(window.get_by_label(TICK).accesskit_node().is_disabled());
    window.get_by_label("Source Control's Create PR can add it to a GitHub stack.");
    window.get_by_label_contains("Offers feature as it is on GitHub");
}
