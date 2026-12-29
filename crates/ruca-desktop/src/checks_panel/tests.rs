use super::*;
use details::Details;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const PR_URL: &str = "https://github.com/example/demo/pull/23";
const JOB_URL: &str = "https://github.com/example/demo/actions/runs/42/job/7";

fn branch() -> Branch {
    Branch {
        root: "demo".into(),
        name: "topic".into(),
        head: Some(HEAD.into()),
        card_pull: None,
        link: None,
        removable: false,
    }
}

fn item() -> Value {
    json!({
        "number": 23, "title": "Update the guide", "state": "open", "html_url": PR_URL,
        "base": {"ref": "main", "repo": {"full_name": "example/demo"}}, "head": {"ref": "topic", "sha": HEAD}
    })
}

fn pull() -> Box<Pull> {
    Box::new(
        pull_for(&branch(), &json!({"items": [item()]}))
            .unwrap()
            .unwrap(),
    )
}

fn failure() -> Row {
    Row {
        kind: "check_run",
        id: 7,
        workflow: Some(42),
        name: "Build".into(),
        status: "failure",
        url: Some(JOB_URL.into()),
        started: Some("2026-12-01T12:10:10Z".into()),
        completed: None,
        details: None,
    }
}

fn failed_view(row: Row) -> View {
    View::Pull(
        pull(),
        Ok(Report {
            summary: checks::Summary {
                total: 1,
                failed: 1,
                ..Default::default()
            },
            rows: vec![row],
        }),
    )
}

fn current(checks: &Checks) -> &Row {
    let Some((_, View::Pull(_, Ok(report)))) = &checks.observed else {
        panic!("missing report")
    };
    &report.rows[0]
}

#[test]
fn an_open_pr_wins_and_an_old_branch_name_cannot_borrow_a_merged_pr() {
    let mut merged = item();
    merged["state"] = json!("closed");
    merged["merged_at"] = json!("2026-12-01T00:00:00Z");
    let mut draft = item();
    draft["number"] = json!(24);
    draft["draft"] = json!(true);
    let mut target = branch();
    let pick = |target: &Branch, items| pull_for(target, &json!({"items": items})).unwrap();
    let selected = pick(&target, json!([merged, draft])).unwrap();
    assert_eq!((selected.number, selected.state), (24, "Draft"));
    assert_eq!(pick(&target, json!([merged])).unwrap().state, "Merged");
    merged["merged_at"] = Value::Null;
    assert_eq!(pick(&target, json!([merged])).unwrap().state, "Closed");
    target.head = Some("a".repeat(40));
    assert!(pick(&target, json!([merged])).is_none());
    assert!(pull_for(&target, &json!({"items": [], "nextPage": 2})).is_err());
    assert!(
        pull_for(
            &target,
            &json!({"items": [{"head":{"ref":"topic"},"state":"open"}]})
        )
        .is_err()
    );
}

#[test]
fn a_fork_pull_uses_the_exact_card_number_and_rejects_stale_branches() {
    let mut target = branch();
    target.card_pull = Some((Some("example/demo".into()), 23));
    let mut fork = item();
    fork["head"]["label"] = json!("contributor:topic");
    fork["base"]["label"] = json!("example:main");
    let selected = resolve_pull(
        &target,
        |repo, number| {
            assert_eq!((repo, number), (Some("example/demo"), 23));
            Ok(fork.clone())
        },
        || panic!("the origin owner does not own this fork branch"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(selected.number, 23);
    assert_eq!(selected.sha, HEAD);

    fork["head"]["ref"] = json!("another");
    let mut replacement = item();
    replacement["number"] = json!(37);
    let selected = resolve_pull(
        &target,
        |_, _| Ok(fork.clone()),
        || Ok(json!({"items":[replacement]})),
    )
    .unwrap()
    .unwrap();
    assert_eq!(selected.number, 37);
    fork["number"] = json!(99);
    assert!(resolve_pull(&target, |_, _| Ok(fork), || unreachable!()).is_err());
}

#[test]
fn refreshing_an_unfinished_check_requests_fresh_steps_even_when_status_is_unchanged() {
    for state in ["in_progress", "queued", "pending"] {
        let mut panel = Checks::default();
        let mut old = failure();
        old.status = state;
        old.details = Some(Details::Ready(
            json!({"jobs":[{"steps":[{"status":"queued"}]}]}),
        ));
        panel.accept(failed_view(old));
        let mut refreshed = failure();
        refreshed.status = state;
        panel.accept(failed_view(refreshed));
        assert!(matches!(current(&panel).details, Some(Details::Requested)));
    }
}

#[test]
fn checks_count_each_outcome_once_and_only_color_a_known_status() {
    let mut summary = checks::Summary {
        total: 8,
        passed: 2,
        failed: 3,
        cancelled: 2,
        pending: 2,
        action_required: 1,
        neutral: 1,
        ..Default::default()
    };
    assert_eq!(status(&summary), Some(Status::Failing));
    assert_eq!(headline(&summary), "1 check failing");
    assert_eq!(
        breakdown(&summary),
        "2 passing · 1 failing · 2 cancelled · 1 action required · 1 pending · 1 unresolved"
    );
    summary.failed = 2;
    assert_eq!(headline(&summary), "1 check needs action");
    summary.action_required = 0;
    assert_eq!(headline(&summary), "2 checks pending");
    summary.pending = 0;
    assert_eq!(status(&summary), Some(Status::Cancelled));
    let mut empty = checks::Summary::default();
    assert_eq!(headline(&empty), "No checks configured");
    assert_eq!(status(&empty), None);
    empty.total = 1;
    empty.neutral = 1;
    assert_eq!(status(&empty), None);
    empty.neutral = 0;
    empty.passed = 1;
    assert_eq!(headline(&empty), "All checks passing");
    assert_eq!(status(&empty), Some(Status::Passing));
}

#[test]
fn details_stay_with_their_run_and_old_workers_cannot_publish_to_a_new_branch() {
    let ctx = egui::Context::default();
    let mut panel = Checks {
        branch: Some(branch()),
        ..Default::default()
    };
    let mut row = failure();
    row.details = Some(Details::Ready(json!({"summary":"Compiler error"})));
    panel.accept(failed_view(row));
    panel.accept(failed_view(failure()));
    assert!(
        matches!(&current(&panel).details, Some(Details::Ready(data)) if data["summary"] == "Compiler error")
    );
    let mut newer = failure();
    newer.status = "success";
    panel.accept(failed_view(newer));
    assert!(matches!(current(&panel).details, Some(Details::Requested)));
    let mut changed = failed_view(failure());
    if let View::Pull(pull, _) = &mut changed {
        pull.sha = "b".repeat(40);
    }
    panel.accept(changed);
    assert!(current(&panel).details.is_none());
    panel.job = Some(Job::start(&ctx, || Ok(failed_view(failure()))));
    let mut other = branch();
    other.name = "another".into();
    panel.update(&ctx, Some(other), false);
    assert!(panel.observed.is_none() && panel.job.is_none() && panel.indicator().is_none());
}

#[derive(Default)]
struct Fixture {
    checks: Checks,
    opened: Option<String>,
}

fn fixture() -> Harness<'static, Fixture> {
    let mut state = Fixture::default();
    state.checks.branch = Some(branch());
    let mut harness = Harness::builder()
        .with_size(egui::vec2(280.0, 800.0))
        .build_state(
            |ctx, state: &mut Fixture| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(link) = state.checks.show(ui, |_| ()) {
                        state.opened = Some(link);
                    }
                });
            },
            state,
        );
    crate::configure_style(&harness.ctx);
    harness.run_steps(2);
    harness
}

/// Waits for the pane's own read. It fails here, and its error moves what is below it, which
/// must not happen between the press and the release of a click.
fn settle(h: &mut Harness<'static, Fixture>) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(3);
        let pane = h.state().checks.pane.as_ref();
        if pane.is_none_or(|(_, pane)| !pane.busy()) {
            return;
        }
        assert!(Instant::now() < deadline, "the read never finished");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn loading_absent_blocked_and_empty_are_distinct() {
    let mut panel = fixture();
    panel.get_by_label("Checking pull request status…");
    panel.state_mut().checks.accept(View::NoPull(None));
    panel.run_steps(2);
    panel.get_by_label("No pull request found for this branch.");
    panel.state_mut().checks.accept(View::Failed(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Access denied",
    )));
    panel.run_steps(2);
    panel.get_by_label("GitHub access required");
    panel.get_by_label("Retry");
    assert!(
        panel
            .query_by_label("No pull request found for this branch.")
            .is_none()
    );
    panel.state_mut().checks.accept(View::Pull(
        pull(),
        Ok(Report {
            summary: checks::Summary::default(),
            rows: vec![],
        }),
    ));
    panel.run_steps(2);
    panel.get_by_label("Open");
    panel.get_by_label("No checks configured");
    panel.state_mut().checks.branch = None;
    panel.run_steps(2);
    panel.get_by_label("Check out a branch to see pull request checks.");
    assert!(panel.query_by_label("#23").is_none());
}

#[test]
fn the_panel_opens_links_and_discloses_job_steps_annotations_and_log_excerpts() {
    let mut panel = fixture();
    let mut row = failure();
    row.details = Some(Details::Ready(json!({
        "title": "Compile failed", "summary":"One error",
        "annotations":[{"path":"src/lib.rs","startLine":7,"message":"Expected an identifier"}],
        "jobs":[{"id":7, "name":"Build", "conclusion":"failure","url":JOB_URL,
            "steps":[{"name":"Compile","conclusion":"failure"}],
            "logState":"available","logTail":"error: compile failed"}]
    })));
    panel.state_mut().checks.accept(failed_view(row));
    settle(&mut panel);
    panel.get_by_label("#23").click();
    panel.run_steps(2);
    assert_eq!(panel.state().opened.as_deref(), Some(PR_URL));
    panel.get_by_label("1 check failing");
    panel.get_by_label("src/lib.rs:7");
    panel.get_by_label("Expected an identifier");
    panel.get_by_label("Compile · failure");
    panel.get_by_label("error: compile failed");
    panel.get_by_label("Open job").click();
    panel.run_steps(2);
    assert_eq!(panel.state().opened.as_deref(), Some(JOB_URL));
    panel.get_by_label("Build, failure").click();
    panel.run_steps(2);
    assert!(panel.query_by_label("Compile failed").is_none());
    panel.state_mut().opened = None;
    panel.get_by_label("Open check details").click();
    panel.run_steps(2);
    assert_eq!(panel.state().opened.as_deref(), Some(JOB_URL));
    assert!(current(&panel.state().checks).details.is_none());
    assert!(web_link("file:///tmp/report").is_none());
    assert!(web_link("https://user:pass@example.org").is_none());
}

#[test]
fn approval_only_suites_expand_without_a_run_lookup() {
    let mut panel = fixture();
    let mut row = failure();
    row.kind = "check_suite";
    row.status = "action_required";
    row.workflow = None;
    row.url = None;
    panel.state_mut().checks.accept(View::Pull(
        pull(),
        Ok(Report {
            summary: checks::Summary {
                total: 1,
                pending: 1,
                action_required: 1,
                ..Default::default()
            },
            rows: vec![row],
        }),
    ));
    settle(&mut panel);
    panel.get_by_label("Build, action required").click();
    panel.run_steps(2);
    panel.get_by_label("Open the pull request on GitHub to review the required action.");
    assert!(matches!(
        current(&panel.state().checks).details,
        Some(Details::Local)
    ));
}

#[test]
fn the_checks_tab_announces_its_dot_and_drops_it_after_a_branch_switch() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = Desktop::new(ruca_workspace::Store::new(root.path().to_owned()))?;
    let target = branch();
    app.workspace = Some(target.root.clone());
    app.project = Some(ruca_workspace::Project {
        path: target.root.clone(),
        name: "demo".into(),
        kind: ruca_workspace::ProjectKind::Git,
    });
    app.workspaces.push(ruca_workspace::Workspace {
        path: target.root.clone(),
        branch: Some(target.name.clone()),
        head: target.head.clone(),
        is_main: true,
    });
    app.checks.branch = Some(target);
    app.checks.accept(failed_view(failure()));
    let mut panel = Harness::builder()
        .with_size(egui::vec2(1100.0, 800.0))
        .build_state(|ctx, app: &mut Desktop| app.right_sidebar(ctx), app);
    crate::configure_style(&panel.ctx);
    panel.run_steps(3);
    panel.get_by_label("Checks — failing");
    panel.state_mut().workspaces[0].branch = Some("other".into());
    panel.run_steps(2);
    panel.get_by_label("Checks");
    assert!(panel.state().checks.observed.is_none());
    Ok(())
}

#[test]
fn only_completed_failures_offer_an_agent_prompt_in_the_checks_panel() {
    let mut h = fixture();
    h.state_mut().checks.accept(failed_view(failure()));
    settle(&mut h);
    h.get_by_label("Fix checks with AI").click();
    h.run_steps(3);
    let help = h.state_mut().checks.help.take().unwrap();
    assert_eq!(help.wants(), [("Build".to_owned(), 7)]);
    assert!(h.state().opened.is_none());
    let mut pending = failure();
    pending.status = "pending";
    h.state_mut().checks.accept(failed_view(pending));
    h.run_steps(3);
    assert!(h.query_by_label("Fix checks with AI").is_none());
}

#[test]
fn a_restart_asks_again_and_drops_the_answer_to_the_earlier_read() {
    let ctx = egui::Context::default();
    let mut panel = Checks {
        branch: Some(branch()),
        ..Default::default()
    };
    panel.accept(failed_view(failure()));
    let (release, held) = std::sync::mpsc::channel::<()>();
    panel.job = Some(Job::start(&ctx, move || {
        let _ = held.recv();
        Ok(View::NoPull(None))
    }));
    panel.restart(&ctx);
    // The earlier worker's receiver is gone, and a fresh observation did not delay the read.
    let _ = release.send(());
    let deadline = Instant::now() + Duration::from_secs(10);
    while panel.job.is_some() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        panel.update(&ctx, Some(branch()), false);
    }
    // The new read failed, which leaves the checks on show.
    assert!(panel.unread.is_some());
    assert_eq!(current(&panel).name, "Build");
}

#[test]
fn the_panel_holds_the_actions_of_the_pull_request_it_shows() {
    let mut h = fixture();
    h.state_mut().checks.accept(failed_view(failure()));
    h.run_steps(3);
    let shown = |checks: &Checks| checks.pane.as_ref().map(|((_, number), _)| *number);
    assert_eq!(shown(&h.state().checks), Some(23));
    let mut other = failed_view(failure());
    let View::Pull(pull, _) = &mut other else {
        unreachable!()
    };
    pull.number = 24;
    h.state_mut().checks.accept(other);
    h.run_steps(3);
    assert_eq!(shown(&h.state().checks), Some(24));
    // Another branch never keeps them.
    let ctx = h.ctx.clone();
    let mut next = branch();
    next.name = "another".into();
    h.state_mut().checks.update(&ctx, Some(next), false);
    assert_eq!(shown(&h.state().checks), None);
}

#[test]
fn a_comment_can_only_open_a_file_of_the_workspace() {
    let root = tempfile::tempdir().unwrap();
    let inside = root.path().join("work");
    std::fs::create_dir_all(inside.join("src")).unwrap();
    std::fs::write(inside.join("src/a.rs"), "one\n").unwrap();
    std::fs::write(root.path().join("secret"), "one\n").unwrap();
    assert_eq!(
        workspace_file(&inside, "src/a.rs"),
        Some(inside.join("src/a.rs"))
    );
    let absolute = root.path().join("secret");
    for file in [
        "../secret",
        "src/gone.rs",
        "src",
        absolute.to_str().unwrap(),
    ] {
        assert_eq!(workspace_file(&inside, file), None, "{file}");
    }
}

fn chosen(number: u64, hidden: bool) -> Option<PullLink> {
    Some(PullLink {
        repo: "example/demo".into(),
        number,
        hidden,
        ..Default::default()
    })
}

#[test]
fn a_linked_pull_request_is_shown_for_any_branch_but_only_from_its_repository() {
    let mut target = branch();
    target.link = chosen(23, false);
    target.card_pull = Some((Some("example/demo".into()), 23));
    let mut other = item();
    other["head"]["ref"] = json!("another");
    let resolve = |pr: Value| resolve_pull(&target, |_, _| Ok(pr), || panic!("it is known"));
    let pull = resolve(other.clone()).unwrap().unwrap();
    assert_eq!((pull.number, pull.head.as_str()), (23, "another"));
    other["base"]["repo"]["full_name"] = json!("moved/demo");
    assert!(resolve(other.clone()).is_err());
    other["base"] = json!({"ref": "main"});
    assert!(resolve(other).is_err());
}

#[test]
fn an_unlinked_pull_request_is_hidden_and_another_of_the_branch_is_not() {
    let mut target = branch();
    target.link = chosen(23, true);
    let resolve = |items: Value| {
        let found = resolve_pull(
            &target,
            |_, _| unreachable!(),
            || Ok(json!({"items": items})),
        );
        found.unwrap().map(|pull| pull.number)
    };
    assert_eq!(resolve(json!([item()])), None);
    let mut next = item();
    next["number"] = json!(24);
    assert_eq!(resolve(json!([item(), next])), Some(24));
}

#[test]
fn the_panel_unlinks_from_its_menu_and_offers_the_link_again() {
    let mut h = fixture();
    h.state_mut().checks.accept(failed_view(failure()));
    settle(&mut h);
    h.get_by_label("More PR actions").click();
    h.run_steps(3);
    h.get_by_label("Unlink PR from workspace").click();
    h.run_steps(1);
    assert_eq!(h.state_mut().checks.chosen.take(), chosen(23, true));
    // What the catalog then says about the workspace.
    let mut next = branch();
    next.link = chosen(23, true);
    h.state_mut().checks.branch = Some(next);
    h.state_mut().checks.accept(View::NoPull(None));
    h.run_steps(3);
    h.get_by_label("Pull request unlinked");
    h.get_by_label("Link PR #23").click();
    h.run_steps(1);
    assert_eq!(h.state_mut().checks.chosen.take(), chosen(23, false));
    // So is one that was unlinked before it.
    let mut next = branch();
    next.link = chosen(23, true);
    let before = ("example/demo".to_owned(), 22);
    next.link.as_mut().unwrap().also_hidden.push(before);
    h.state_mut().checks.branch = Some(next);
    h.run_steps(3);
    h.get_by_label("Link PR #22").click();
    h.run_steps(1);
    assert_eq!(h.state_mut().checks.chosen.take(), chosen(22, false));
    // A link whose pull request cannot be read can still be taken away.
    let mut next = branch();
    next.link = chosen(23, false);
    h.state_mut().checks.branch = Some(next);
    let gone = View::Failed(io::Error::other("Not found."));
    h.state_mut().checks.accept(gone);
    h.run_steps(3);
    h.get_by_label("Unlink PR from workspace").click();
    h.run_steps(1);
    assert_eq!(h.state_mut().checks.chosen.take(), chosen(23, true));
}

#[test]
fn a_question_for_a_link_outlives_a_commit_but_not_its_checkout() {
    let ctx = egui::Context::default();
    let mut panel = Checks {
        branch: Some(branch()),
        linking: Some(Default::default()),
        ..Default::default()
    };
    let mut next = branch();
    next.head = Some("f".repeat(40));
    panel.update(&ctx, Some(next.clone()), false);
    assert!(panel.linking.is_some());
    next.root = "elsewhere".into();
    panel.update(&ctx, Some(next), false);
    assert!(panel.linking.is_none());
}

#[test]
fn a_link_is_stored_for_its_workspace_and_every_view_follows_it() -> io::Result<()> {
    use ruca_workspace::github::{PullRequest, pull_details::lifecycle::Standing, sidebar};
    let root = tempfile::tempdir()?;
    let repo = root.path().join("repo");
    std::fs::create_dir(&repo)?;
    let git = std::process::Command::new("git")
        .args(["init", "-q", "-b", "topic"])
        .current_dir(&repo)
        .status()?;
    assert!(git.success());
    let store = ruca_workspace::Store::new(root.path().join("state"));
    let project = store.add(&repo)?;
    let mut app = Desktop::new(store)?;
    app.select_project(Some(project.clone()), None);
    let ctx = egui::Context::default();
    let path = app.workspaces[0].path.clone();
    app.link_pull(&ctx, &path, chosen(23, false).unwrap());
    assert_eq!(app.error, None);
    assert_eq!(app.pull_link(&path), chosen(23, false).as_ref());
    let kept = app.store.project_metadata(&project)?;
    assert_eq!(kept[&path].pull, chosen(23, false));
    let known = app.checked_branch(&project.path, &app.workspaces[0], "topic");
    assert_eq!(
        (known.card_pull, &known.link),
        (Some((Some("example/demo".into()), 23)), &kept[&path].pull)
    );

    let pull = |number, head: &str| PullRequest {
        number,
        title: "Work".into(),
        head_ref_name: head.into(),
        base_ref_name: "main".into(),
        is_draft: false,
    };
    let reviews = sidebar::Reviews {
        repo: Some("example/demo".into()),
        open: vec![pull(7, "topic"), pull(8, "topic")],
        linked: vec![sidebar::Linked {
            pull: pull(23, "fork"),
            commit: None,
            standing: Standing::Open,
        }],
        ..Default::default()
    };
    let shown = |link: Option<PullLink>| {
        crate::sidebar::workspace_pull(Some(&reviews), Some("topic"), link.as_ref())
            .map(|chosen| (chosen.number, chosen.pull.is_some()))
    };
    assert_eq!(shown(None), Some((7, true)));
    assert_eq!(shown(chosen(23, false)), Some((23, true)));
    assert_eq!(shown(chosen(99, false)), Some((99, false)));
    assert_eq!(shown(chosen(7, true)), Some((8, true)));
    // A link made for another origin says nothing about this one.
    let mut moved = chosen(23, false).unwrap();
    moved.repo = "old/demo".into();
    assert_eq!(shown(Some(moved)), Some((7, true)));

    // Another checkout's path changes nothing.
    app.link_pull(&ctx, &root.path().join("gone"), chosen(5, false).unwrap());
    assert!(app.error.is_some());
    assert_eq!(app.pull_link(&path), chosen(23, false).as_ref());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_out_of_the_workspace_is_not_opened_and_one_inside_it_is() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let (inside, outside) = (root.path().join("work"), root.path().join("other"));
    for folder in [&inside, &outside] {
        std::fs::create_dir(folder).unwrap();
        std::fs::write(folder.join("a.rs"), "one\n").unwrap();
    }
    symlink(outside.join("a.rs"), inside.join("file")).unwrap();
    symlink(&outside, inside.join("folder")).unwrap();
    symlink("a.rs", inside.join("near")).unwrap();
    assert_eq!(workspace_file(&inside, "file"), None);
    assert_eq!(workspace_file(&inside, "folder/a.rs"), None);
    let near = Some(inside.join("near"));
    assert_eq!(workspace_file(&inside, "near"), near);
    // The workspace itself can be reached through a link.
    let linked = root.path().join("linked");
    symlink(&inside, &linked).unwrap();
    assert_eq!(workspace_file(&linked, "a.rs"), Some(linked.join("a.rs")));
}

#[test]
fn the_pane_is_read_again_only_when_something_it_shows_may_have_changed() {
    fn view(change: impl FnOnce(&mut Pull, &mut Row)) -> View {
        let mut view = failed_view(failure());
        if let View::Pull(pull, Ok(report)) = &mut view {
            pull.updated = "2026-12-01T00:00:00Z".into();
            report.rows[0].status = "queued";
            change(pull, &mut report.rows[0]);
        }
        view
    }
    let ctx = egui::Context::default();
    let mut panel = Checks::default();
    panel.accept(view(|_, _| {}));
    let pane = Pulls::opened(Path::new("demo"), None, 23, &ctx);
    panel.pane = Some((("example/demo".into(), 23), Box::new(pane)));
    let mut stale = |next: View| {
        panel.accept(next);
        std::mem::take(&mut panel.pane_stale)
    };
    assert!(!stale(view(|_, _| {})));
    // A check that starts to run changes nothing the pane shows.
    assert!(!stale(view(|_, row| row.status = "in_progress")));
    assert!(stale(view(|_, row| row.status = "success")));
    let done = |pull: &mut Pull, row: &mut Row| {
        row.status = "success";
        pull.auto_merge = true;
    };
    assert!(stale(view(done)));
    let View::Pull(pull, _) = view(done) else {
        unreachable!()
    };
    let unread = Err(io::Error::other("offline"));
    assert!(!stale(View::Pull(pull, unread)));
    assert!(!stale(view(done)));
    // A comment or a review, even when a failed read came in between.
    assert!(!stale(View::Failed(io::Error::other("offline"))));
    let commented = |pull: &mut Pull, row: &mut Row| {
        done(pull, row);
        pull.updated = "2026-12-01T00:05:00Z".into();
    };
    assert!(stale(view(commented)));

    let mut pr = item();
    pr["updated_at"] = json!("2026-12-01T00:05:00Z");
    pr["auto_merge"] = json!({"merge_method": "squash"});
    let pull = parse(&pr).unwrap();
    assert!(pull.auto_merge && pull.updated == "2026-12-01T00:05:00Z");
    pr["auto_merge"] = Value::Null;
    assert!(!parse(&pr).unwrap().auto_merge);
}

#[test]
fn the_pane_never_shows_another_repository_than_the_checks_above_it() {
    let root = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/moved/demo.git",
        ],
    ] {
        let git = std::process::Command::new("git")
            .args(args)
            .current_dir(root.path())
            .status();
        assert!(git.unwrap().success());
    }
    let mut h = fixture();
    h.state_mut().checks.branch.as_mut().unwrap().root = root.path().to_owned();
    // The checks were read before the origin moved. The pane's first read comes after.
    h.state_mut().checks.accept(failed_view(failure()));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        h.run_steps(2);
        let error = h.query_by_label_contains("is neither origin nor upstream");
        if error.is_some() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let shown = |checks: &Checks| checks.pane.as_ref().unwrap().0.clone();
    assert_eq!(shown(&h.state().checks), ("example/demo".to_owned(), 23));
    // The same number in the new repository is another pull request.
    let mut next = failed_view(failure());
    if let View::Pull(pull, _) = &mut next {
        pull.repo = "third/demo".into();
    }
    h.state_mut().checks.accept(next);
    h.run_steps(1);
    assert_eq!(shown(&h.state().checks), ("third/demo".to_owned(), 23));
}

#[test]
fn a_merge_under_way_still_shows_its_failure_after_a_commit_and_a_visit_elsewhere() {
    let mut h = fixture();
    let ctx = h.ctx.clone();
    let (reply, replies) = std::sync::mpsc::channel();
    let pane = Pulls::merging(Path::new("demo"), &ctx, replies);
    let checks = &mut h.state_mut().checks;
    checks.pane = Some((("example/demo".into(), 23), Box::new(pane)));
    let mut next = branch();
    next.head = Some("f".repeat(40));
    checks.update(&ctx, Some(next.clone()), false);
    checks.accept(failed_view(failure()));
    h.run_steps(2);
    let merging = |h: &Harness<'static, Fixture>| {
        let pane = h.state().checks.pane.as_ref();
        pane.is_some_and(|(_, pane)| pane.holds_work())
    };
    assert!(merging(&h) && h.state().checks.parked.is_empty());
    // The same number in another checkout is another page.
    let mut other = next.clone();
    other.root = "elsewhere".into();
    let checks = &mut h.state_mut().checks;
    checks.update(&ctx, Some(other), false);
    assert_eq!(checks.parked.len(), 1);
    checks.accept(failed_view(failure()));
    h.run_steps(2);
    assert_eq!(h.state().checks.parked.len(), 1);
    // Nor does it get lost while the panel has no checkout to show.
    let checks = &mut h.state_mut().checks;
    checks.update(&ctx, None, false);
    reply.send(Err(io::Error::other("It conflicts."))).unwrap();
    checks.update(&ctx, Some(next), false);
    checks.accept(failed_view(failure()));
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.query_by_label("It conflicts.").is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    assert!(h.state().checks.parked.is_empty());
}

#[test]
fn checks_that_could_not_be_refreshed_stay_and_say_when_they_were_read() {
    let mut h = fixture();
    let checks = &mut h.state_mut().checks;
    checks.accept(failed_view(failure()));
    let Some((at, _)) = &mut checks.observed else {
        panic!("missing report")
    };
    *at -= Duration::from_secs(300);
    for view in [
        View::Failed(io::Error::other("offline")),
        View::Pull(pull(), Err(io::Error::other("offline"))),
    ] {
        h.state_mut().checks.accept(view);
        h.run_steps(2);
        h.get_by_label("Build, failure");
        h.get_by_label("1 check failing");
        // A second failure does not make the checks any newer.
        h.get_by_label("Could not refresh the checks. They were read 5 minutes ago.");
        h.get_by_label("offline");
    }
    h.state_mut().checks.accept(failed_view(failure()));
    h.run_steps(2);
    let note = |h: &Harness<'_, Fixture>| {
        h.query_by_label_contains("Could not refresh the checks.")
            .is_some()
    };
    assert!(!note(&h));
    // The checks of an older commit, or of a fork, say nothing about another pull request.
    let (mut newer, mut fork) = (pull(), pull());
    newer.sha = "f".repeat(40);
    fork.repo = "other/demo".into();
    for next in [newer, fork] {
        h.state_mut().checks.accept(failed_view(failure()));
        let gone = View::Pull(next, Err(io::Error::other("offline")));
        h.state_mut().checks.accept(gone);
        h.run_steps(2);
        assert!(!note(&h) && h.query_by_label("Build, failure").is_none());
        h.get_by_label("Could not load checks");
    }
}

#[test]
fn a_merged_workspace_is_only_offered_for_deletion_and_the_main_checkout_never() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let repo = root.path().join("repo");
    std::fs::create_dir(&repo)?;
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(&repo)
            .env("HOME", root.path())
            .env("GIT_CONFIG_GLOBAL", root.path().join("none"))
            .status();
        assert!(status.unwrap().success());
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    let store = ruca_workspace::Store::new(root.path().join("state"));
    let project = store.add(&repo)?;
    let topic = store.create_worktree(&project, "topic", Some(&root.path().join("topic")))?;
    let mut app = Desktop::new(store)?;
    app.select_project(Some(project.clone()), Some(topic.path.clone()));
    let mut h = Harness::builder()
        .with_size(egui::vec2(900.0, 800.0))
        .build_state(
            |ctx, app: &mut Desktop| {
                egui::CentralPanel::default().show(ctx, |ui| app.checks_panel(ui, None));
                app.prompt_dialog(ctx);
            },
            app,
        );
    crate::configure_style(&h.ctx);
    let head = topic.head.clone().unwrap();
    let show = |h: &mut Harness<'_, Desktop>, path: &Path, state, sha: &str| {
        let app = h.state_mut();
        let row = app.workspaces.iter().find(|w| w.path == path).cloned();
        let row = row.unwrap();
        let name = row.branch.clone().unwrap();
        app.checks.branch = Some(app.checked_branch(&project.path, &row, &name));
        let mut pull = pull();
        (pull.state, pull.sha) = (state, sha.to_owned());
        app.checks.accept(View::Pull(
            pull,
            Err(io::Error::other("The checks do not matter here.")),
        ));
        h.run_steps(3);
        h.query_by_label("Delete workspace").is_some()
    };
    assert!(!show(&mut h, &topic.path, "Open", &head));
    assert!(!show(&mut h, &topic.path, "Closed", &head));
    // Work went on after the merge.
    assert!(!show(&mut h, &topic.path, "Merged", HEAD));
    assert!(!show(&mut h, &project.path, "Merged", &head));

    assert!(show(&mut h, &topic.path, "Merged", &head));
    let deadline = Instant::now() + Duration::from_secs(90);
    let wait = |h: &mut Harness<'_, Desktop>, done: fn(&Desktop) -> bool| {
        while !done(h.state()) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
            h.step();
        }
        h.run_steps(2);
    };
    // The read of the pane moves the button when it fails.
    wait(&mut h, |app| {
        let pane = app.checks.pane.as_ref();
        pane.is_some_and(|(_, pane)| !pane.busy())
    });
    h.get_by_label("Delete workspace").click();
    h.run_steps(1);
    wait(&mut h, |app| app.prompt.is_some());
    let Some(crate::sidebar::Prompt::Delete(plan, ..)) = &h.state().prompt else {
        panic!("another dialog opened")
    };
    assert_eq!(plan.workspace.path, topic.path);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().prompt.is_none() && topic.path.is_dir());
    Ok(())
}

#[test]
fn only_a_branch_without_a_pull_request_is_offered_a_new_one() {
    let offered = |checks: &Checks| checks.without_pull().map(Path::to_owned);
    let mut checks = Checks {
        branch: Some(branch()),
        ..Default::default()
    };
    assert_eq!(offered(&checks), None);
    checks.accept(View::NoPull(None));
    assert_eq!(offered(&checks), Some("demo".into()));
    checks.branch.as_mut().unwrap().link = chosen(23, true);
    assert_eq!(offered(&checks), None);
    checks.branch.as_mut().unwrap().link = None;
    checks.accept(failed_view(failure()));
    assert_eq!(offered(&checks), None);
}

#[test]
fn a_pull_request_of_the_original_project_names_it_and_is_not_taken_for_the_forks() {
    // The repository of the choice on the card and of the link is the one that is asked.
    let mut target = branch();
    let team = || Some("team/app".to_owned());
    let mut there = item();
    there["base"]["repo"]["full_name"] = json!("Team/app");
    for linked in [false, true] {
        (target.card_pull, target.link) = match linked {
            false => (Some((team(), 23)), None),
            true => (None, chosen(23, false)),
        };
        if let Some(link) = &mut target.link {
            link.repo = "team/app".into();
        }
        let asked = |repo: Option<&str>, _| {
            assert_eq!(repo, Some("team/app"));
            Ok(there.clone())
        };
        let found = resolve_pull(&target, asked, || panic!("it is known"));
        assert_eq!(found.unwrap().unwrap().repo, "Team/app");
    }

    let mut h = fixture();
    let checks = &mut h.state_mut().checks;
    let mut view = failed_view(failure());
    if let View::Pull(pull, _) = &mut view {
        // The fork's own one is named as well, once there are two repositories to write to.
        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let mut git = std::process::Command::new("git");
            assert!(
                git.args(args)
                    .current_dir(root.path())
                    .env("HOME", root.path())
                    .env("GIT_CONFIG_GLOBAL", root.path().join("none"))
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "https://github.com/me/app"]);
        let mut at = |repo: &str| {
            pull.repo = repo.into();
            let found = locate(root.path(), pull);
            found.map(|()| (pull.remote, pull.named)).ok()
        };
        assert_eq!(at("me/app"), Some(("origin", false)));
        assert_eq!(at("team/app"), None);
        git(&["remote", "add", "upstream", "https://github.com/team/app"]);
        assert_eq!(at("me/app"), Some(("origin", true)));
        assert_eq!(at("team/app"), Some(("upstream", true)));
    }
    checks.accept(view);
    let card = ruca_workspace::Workspace {
        path: "demo".into(),
        branch: Some("topic".into()),
        head: Some(HEAD.into()),
        is_main: false,
    };
    // The fork's own #23 is another one, whose checks these are not.
    assert_eq!(checks.for_card(&card, Some("me/app"), 23), None);
    let seen = checks.for_card(&card, Some("Team/app"), 23);
    assert_eq!(seen, Some(Status::Failing));
    h.run_steps(2);
    h.get_by_label("#23");
    h.get_by_label("In team/app");

    let why = "Only origin was searched. The remote upstream is not a repository on GitHub.com.";
    let checks = &mut h.state_mut().checks;
    checks.accept(View::NoPull(Some(why.into())));
    assert!(checks.without_pull().is_some());
    h.run_steps(2);
    h.get_by_label(why);
}
