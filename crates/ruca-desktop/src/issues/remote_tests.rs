//! Exercise source changes with local rows and an unavailable checkout. No
//! provider credentials, network access or remote write can be used here.
use super::*;
use egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;

struct TestState {
    tasks: Tasks,
    path: PathBuf,
    start: Option<Start>,
}
type Window = Harness<'static, TestState>;

fn data(repo: &str, title: &str, id: u64) -> Value {
    json!({"id":id,"number":7,"title":title,"state":"open","body":format!("About {title}"),
        "repository_url":format!("https://api.github.com/repos/{repo}")})
}

fn list(remote: Remote, repo: &str, title: &str, id: u64) -> Issues {
    Issues {
        remote,
        rows: parse(&[data(repo, title, id)]),
        repository: Some(repo.to_owned()),
        creation: create::Dialog::for_remote(remote),
        ..Default::default()
    }
}

fn window() -> Window {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("missing-checkout");
    let mut tasks = Tasks::new(View::Issues, Source::GitHub);
    tasks.path = path.clone();
    tasks.issues = Some(list(Remote::Origin, "fork/app", "Local fix", 901));
    tasks.other_issues = Some(list(Remote::Upstream, "team/app", "Shared fix", 902));
    let mut cache = egui_commonmark::CommonMarkCache::default();
    let mut h = Harness::builder()
        .with_size(egui::vec2(920., 730.))
        .build_ui_state(
            move |ui, state: &mut TestState| {
                let (start, _) = state.tasks.show(ui, &state.path, &mut cache);
                if start.is_some() {
                    state.start = start;
                }
            },
            TestState {
                tasks,
                path,
                start: None,
            },
        );
    h.run_steps(3);
    h
}

fn switch(h: &mut Window, label: &str) {
    if label.starts_with('#') {
        // The middle of a row can be one of its buttons, so click its title.
        let pos = h.get_by_label(label).rect().left_center() + egui::vec2(120., 0.);
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
    } else {
        h.get_by_label(label).click();
    }
    h.run_steps(4);
    let shown = h.state().tasks.issues.as_ref().unwrap();
    match label {
        "Origin" => assert_eq!(shown.remote, Remote::Origin),
        "Upstream" => assert_eq!(shown.remote, Remote::Upstream),
        "Cancel" => assert!(shown.creation.idle(), "the creation dialog failed to close"),
        "New issue" | "Resume issue draft" => {
            assert!(!shown.creation.idle(), "the creation dialog failed to open")
        }
        _ => (),
    }
}

#[test]
fn search_and_start_use_the_selected_issue_source_across_task_views() {
    let mut h = window();
    h.get_by_label("fork/app");
    let search = h.get_by_role(Role::TextInput);
    search.click();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text("local".to_owned()));
    h.run_steps(2);
    h.get_by_label("#7 Local fix");
    switch(&mut h, "Upstream");
    h.get_by_label("team/app");
    assert!(h.query_by_label("#7 Local fix").is_none());
    h.get_by_label("#7 Shared fix");
    assert!(
        h.state()
            .tasks
            .issues
            .as_ref()
            .unwrap()
            .search
            .draft
            .is_empty()
    );
    switch(&mut h, "Start #7");
    let started = h.state_mut().start.take().unwrap();
    assert_eq!(
        started.task.unwrap().url,
        "https://github.com/team/app/issues/7"
    );
    assert!(
        started
            .prompt
            .contains("https://github.com/team/app/issues/7")
    );
    assert!(!started.prompt.contains("Local fix"));
    switch(&mut h, "PRs");
    assert!(h.query_by_label("Upstream").is_none());
    switch(&mut h, "Issues");
    h.get_by_label("team/app");
    switch(&mut h, "Origin");
    assert_eq!(
        h.state().tasks.issues.as_ref().unwrap().search.draft,
        "local"
    );
    h.get_by_label("#7 Local fix");
    switch(&mut h, "Start #7");
    assert_eq!(
        h.state().start.as_ref().unwrap().task.as_ref().unwrap().url,
        "https://github.com/fork/app/issues/7"
    );
    h.state_mut().path.push("other");
    h.run_steps(3);
    assert_eq!(
        h.state().tasks.issues.as_ref().unwrap().remote,
        Remote::Origin
    );
    assert!(h.state().tasks.other_issues.is_none());
    assert!(
        h.state()
            .tasks
            .issues
            .as_ref()
            .unwrap()
            .search
            .draft
            .is_empty()
    );
    assert!(h.query_by_label("#7 Local fix").is_none());
}

#[test]
fn a_new_issue_draft_and_undo_history_never_follow_a_source_switch() {
    let mut h = window();
    switch(&mut h, "New issue");
    h.input_mut()
        .events
        .push(egui::Event::Text("A local draft".into()));
    h.run_steps(2);
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text("Local body".into()));
    h.run_steps(2);
    switch(&mut h, "Cancel");
    h.get_by_label("Resume issue draft");
    switch(&mut h, "Upstream");
    h.get_by_label("New issue");
    assert!(h.query_by_label("Resume issue draft").is_none());
    switch(&mut h, "New issue");
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(2);
    assert!(
        h.get_by_role(Role::MultilineTextInput)
            .value()
            .unwrap_or_default()
            .is_empty()
    );
    h.input_mut()
        .events
        .push(egui::Event::Text("Upstream body".into()));
    h.run_steps(2);
    switch(&mut h, "Cancel");
    switch(&mut h, "Origin");
    switch(&mut h, "Resume issue draft");
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().as_deref(),
        Some("Local body")
    );
    switch(&mut h, "Cancel");
    switch(&mut h, "Upstream");
    switch(&mut h, "Resume issue draft");
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().as_deref(),
        Some("Upstream body")
    );
}

#[test]
fn an_open_issue_and_its_comment_editor_remain_on_their_own_remote() {
    let mut h = window();
    switch(&mut h, "#7 Local fix");
    // Wait for this test's offline read to settle before targeting a
    // screen coordinate. Pending reads are exercised in details::tests.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while h
        .state()
        .tasks
        .issues
        .as_ref()
        .unwrap()
        .open
        .as_ref()
        .unwrap()
        .busy()
    {
        h.run_steps(2);
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    h.run_steps(2);
    h.get_by_label("Issue #7");
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text("Only for fork/app".into()));
    h.run_steps(2);
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().as_deref(),
        Some("Only for fork/app")
    );
    switch(&mut h, "Upstream");
    h.get_by_label("#7 Shared fix");
    switch(&mut h, "#7 Shared fix");
    h.get_by_label("team/app");
    assert!(
        h.get_by_role(Role::MultilineTextInput)
            .value()
            .unwrap_or_default()
            .is_empty()
    );
    switch(&mut h, "Origin");
    h.get_by_label("fork/app");
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().as_deref(),
        Some("Only for fork/app")
    );
}

#[test]
fn a_late_origin_page_is_only_collected_into_its_own_list() {
    let mut h = window();
    let (tx, rx) = std::sync::mpsc::channel();
    let pending = Job::start(&h.ctx, move || {
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(std::io::Error::other)?;
        Ok((
            "fork/app".to_owned(),
            Page {
                rows: vec![data("fork/app", "Refreshed origin", 904)],
                pages: 3,
                total: Some(93),
                access: Some(Default::default()),
            },
        ))
    });
    h.state_mut().tasks.issues.as_mut().unwrap().pending = Some(pending);
    h.run_steps(3);
    switch(&mut h, "Upstream");
    tx.send(()).unwrap();
    h.run_steps(5);
    h.get_by_label("#7 Shared fix");
    assert!(h.query_by_label("#7 Refreshed origin").is_none());
    switch(&mut h, "Origin");
    for _ in 0..100 {
        if h.query_by_label("#7 Refreshed origin").is_some() {
            break;
        }
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.get_by_label("#7 Refreshed origin");
    // Its account is the one that may change these issues.
    let list = h.state().tasks.issues.as_ref().unwrap();
    assert!(list.rows.iter().all(|issue| issue.access.is_some()));
    switch(&mut h, "Upstream");
    h.get_by_label("#7 Shared fix");
}

fn type_body(h: &mut Window, text: &str) {
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(2);
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().as_deref(),
        Some(text)
    );
}

#[test]
fn switching_workspaces_retains_only_the_drafts_of_each_remote() {
    let mut h = window();
    let original = h.state().path.clone();
    let other = original.with_file_name("also-missing");
    switch(&mut h, "New issue");
    type_body(&mut h, "new issue for fork");
    switch(&mut h, "Cancel");
    switch(&mut h, "Upstream");
    switch(&mut h, "#7 Shared fix");
    // The offline detail read may finish after the field was first drawn.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while h
        .state()
        .tasks
        .issues
        .as_ref()
        .unwrap()
        .open
        .as_ref()
        .unwrap()
        .busy()
    {
        h.run_steps(2);
        assert!(std::time::Instant::now() < until);
    }
    h.run_steps(2);
    type_body(&mut h, "comment for upstream");
    h.state_mut().path = other.clone();
    h.run_steps(4);
    let parked = &h.state().tasks.drafts[&original];
    assert!(parked.active.is_some() && parked.other.is_some());
    // Quitting knows of both.
    let mut places = vec![];
    h.state().tasks.unsent(&mut places);
    assert_eq!(places.len(), 2, "{places:?}");
    assert!(places.contains(&"New issue".to_owned()) && places.iter().any(|at| at.contains('7')));
    h.get_by_label("New issue");
    assert!(h.query_by_label("Resume issue draft").is_none());
    assert!(h.query_by_label("team/app").is_none());
    switch(&mut h, "New issue");
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(2);
    assert!(
        h.get_by_role(Role::MultilineTextInput)
            .value()
            .unwrap_or_default()
            .is_empty()
    );
    type_body(&mut h, "second workspace");
    switch(&mut h, "Cancel");

    h.state_mut().path = original.clone();
    h.run_steps(4);
    let restored = &h.state().tasks;
    assert!(!restored.drafts.contains_key(&original));
    let parked = &restored.drafts[&other];
    assert!(parked.active.is_some() && parked.other.is_none());
    assert_eq!(restored.issues.as_ref().unwrap().remote, Remote::Upstream);
    assert!(restored.other_issues.as_ref().unwrap().pending.is_none());
    assert!(restored.other_issues.as_ref().unwrap().rows.is_empty());
    h.get_by_label("team/app");
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().as_deref(),
        Some("comment for upstream")
    );
    switch(&mut h, "Origin");
    switch(&mut h, "Resume issue draft");
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().as_deref(),
        Some("new issue for fork")
    );
    switch(&mut h, "Cancel");
    h.state_mut().path = other;
    h.run_steps(4);
    switch(&mut h, "Resume issue draft");
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().as_deref(),
        Some("second workspace")
    );
}

#[test]
fn a_clean_workspace_leaves_no_background_list_or_reader() {
    let mut h = window();
    let original = h.state().path.clone();
    h.state_mut().path.push("other");
    h.run_steps(3);
    assert!(!h.state().tasks.drafts.contains_key(&original));
}

#[test]
fn an_inactive_draft_does_not_change_the_destination_for_the_next_search() {
    let mut h = window();
    let original = h.state().path.clone();
    switch(&mut h, "Upstream");
    switch(&mut h, "New issue");
    type_body(&mut h, "upstream draft");
    switch(&mut h, "Cancel");
    switch(&mut h, "Origin");
    h.state_mut().path.push("different");
    h.run_steps(3);
    h.state_mut().path = original;
    h.run_steps(3);
    assert_eq!(
        h.state().tasks.issues.as_ref().unwrap().remote,
        Remote::Origin
    );
    h.get_by_label("New issue");
    switch(&mut h, "Upstream");
    switch(&mut h, "Resume issue draft");
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().as_deref(),
        Some("upstream draft")
    );
}

#[test]
fn pull_request_linear_and_jira_drafts_wait_in_their_own_workspace() {
    let (first, second) = (Path::new("first"), Path::new("second"));
    let mut tasks = Tasks::new(View::Issues, Source::GitHub);
    tasks.select_workspace(first);
    tasks.pulls = Some(Pulls::drafting(first, "My pull request"));
    tasks.linear = linear::Tasks::drafting("My Linear issue");
    tasks.jira = jira::Tasks::drafting("My Jira issue");

    let unsent = |tasks: &Tasks| {
        let mut places = vec![];
        tasks.unsent(&mut places);
        places
    };
    let all = [
        "New pull request: My pull request",
        "Linear: New Linear issue: My Linear issue",
        "New Jira issue: My Jira issue",
    ];
    assert_eq!(unsent(&tasks), all);

    tasks.select_workspace(second);
    assert!(tasks.pulls.is_none());
    let mut elsewhere = unsent(&tasks);
    elsewhere.sort();
    assert_eq!(elsewhere.len(), 3, "{elsewhere:?}");
    assert!(
        all.iter()
            .all(|place| elsewhere.contains(&place.to_string()))
    );
    assert_eq!(tasks.linear.draft_title(), None);
    assert_eq!(tasks.jira.draft_title(), "");

    tasks.select_workspace(first);
    let pulls = tasks.pulls.as_ref().unwrap();
    assert_eq!(pulls.draft_title(), Some("My pull request"));
    assert_eq!(pulls.path, first);
    assert_eq!(tasks.linear.draft_title(), Some("My Linear issue"));
    assert_eq!(tasks.jira.draft_title(), "My Jira issue");
    assert!(tasks.issues.is_none() && tasks.drafts.is_empty());
}
