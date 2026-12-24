use super::super::{Load, Runs, key};
use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::github::checks::Check;
use serde_json::{Value, json};
use std::{sync::mpsc, time::Duration};

const PATH: &str = "offline-project-that-does-not-exist";

fn header(head: &str) -> Header {
    let item = json!({"id":123,"number":7,"title":"Adjust the parser",
        "head":{"sha":head.repeat(40)},
        "base":{"sha":"b".repeat(40),"repo":{"full_name":"owner/repo"}}});
    Header {
        revision: Revision::from_item("owner/repo", 7, &item).unwrap(),
        item,
        access: None,
    }
}

fn check(id: u64, runner: Runner, conclusion: Option<&'static str>) -> Check {
    let mut check = Check::default();
    check.kind = "check_run";
    check.id = id;
    check.name = format!("job {id}");
    check.runner = runner;
    check.status = if conclusion.is_some() {
        "completed"
    } else {
        "in_progress"
    };
    check.conclusion = conclusion.or(Some("pending"));
    check
}

fn report(head: &str, checks: Vec<Check>) -> Report {
    Report {
        number: 7,
        head_sha: head.repeat(40),
        summary: Default::default(),
        checks,
    }
}

fn failed() -> Vec<Check> {
    vec![check(1, Runner::Actions(Some(4)), Some("failure"))]
}

fn runs(head: &str, checks: Vec<Check>) -> Runs {
    Runs {
        report: Some(Load::Ready(Ok(report(head, checks)))),
        ..Runs::default()
    }
}

struct Page {
    header: Header,
    runs: Runs,
}
type Sent = Arc<Mutex<Vec<(String, bool)>>>;
type Window = Harness<'static, Page>;

/// The path does not exist, so every read fails before it could reach GitHub.
fn window(checks: Vec<Check>) -> (Window, Sent, mpsc::Sender<io::Result<usize>>) {
    let mut ui = Harness::builder()
        .with_size(egui::vec2(900.0, 600.0))
        .build_ui_state(
            |ui, page: &mut Page| {
                page.runs.show(ui, Path::new(PATH), &page.header, None);
            },
            Page {
                header: header("a"),
                runs: runs("a", checks),
            },
        );
    let sent = Sent::default();
    let (reply, replies) = mpsc::channel();
    let (log, replies) = (sent.clone(), Mutex::new(replies));
    let of_page = state(&ui.ctx, Path::new(PATH), &header("a").revision);
    of_page.lock().unwrap().sender = Some(Arc::new(move |rev, failed_only| {
        log.lock().unwrap().push((rev.head.clone(), failed_only));
        replies.lock().unwrap().recv().unwrap()
    }));
    ui.run_steps(3);
    (ui, sent, reply)
}

fn press(ui: &mut Window, pos: egui::Pos2) {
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
}

fn wait(ui: &mut Window, done: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(ui) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(2);
}

#[test]
fn repeated_clicks_and_a_replaced_page_send_one_rerun_and_then_read_the_checks_again() {
    for (button, failed_only) in [("Rerun unsuccessful", true), ("Rerun all checks", false)] {
        let (mut ui, sent, reply) = window(failed());
        let pos = ui.get_by_label(button).rect().center();
        press(&mut ui, pos);
        press(&mut ui, pos);
        // A refresh or a return to this page builds it again from nothing.
        ui.state_mut().runs = runs("a", failed());
        ui.run_steps(2);
        ui.get_by_label("Requesting reruns…");
        press(&mut ui, pos);
        assert!(ui.query_by_label("Rerun unsuccessful").is_none());
        assert!(ui.query_by_label("Rerun all checks").is_none());

        reply.send(Ok(1)).unwrap();
        // The old report is gone. This read fails because the project does not exist.
        wait(&mut ui, |ui| {
            matches!(ui.state().runs.report, Some(Load::Ready(Err(_))))
        });
        // GitHub may answer with the finished attempt once more before it lists the new one.
        ui.state_mut().runs = runs("a", failed());
        ui.run_steps(2);
        ui.get_by_label("Rerun requested. Waiting for GitHub to list the new attempt…");
        assert!(ui.query_by_label(button).is_none());
        ui.state_mut().runs = runs("a", vec![check(2, Runner::Actions(Some(4)), None)]);
        ui.run_steps(2);
        ui.get_by_label("pending");
        assert_eq!(*sent.lock().unwrap(), [("a".repeat(40), failed_only)]);
    }
}

#[test]
fn a_failed_request_keeps_its_reason_and_waits_for_the_user() {
    let (mut ui, sent, reply) = window(failed());
    let pos = ui.get_by_label("Rerun unsuccessful").rect().center();
    press(&mut ui, pos);
    reply
        .send(Err(io::Error::other("CI is too old to rerun.")))
        .unwrap();
    wait(&mut ui, |ui| {
        ui.query_by_label("CI is too old to rerun.").is_some()
    });
    ui.state_mut().runs = runs("a", failed());
    ui.run_steps(3);
    ui.get_by_label("CI is too old to rerun.");
    ui.get_by_label("Rerun unsuccessful");
    assert_eq!(sent.lock().unwrap().len(), 1);
}

#[test]
fn a_late_answer_does_not_touch_another_head() {
    let (mut ui, sent, reply) = window(failed());
    let pos = ui.get_by_label("Rerun unsuccessful").rect().center();
    press(&mut ui, pos);
    ui.state_mut().header = header("c");
    ui.state_mut().runs = runs("c", failed());
    reply.send(Err(io::Error::other("Not rerun."))).unwrap();
    let old = state(&ui.ctx, Path::new(PATH), &header("a").revision);
    wait(&mut ui, |_| old.lock().unwrap().finished());
    assert!(ui.query_by_label("Not rerun.").is_none());
    ui.get_by_label("Rerun unsuccessful");
    assert!(matches!(ui.state().runs.report, Some(Load::Ready(Ok(_)))));
    assert_eq!(sent.lock().unwrap().len(), 1);
}

#[test]
fn only_finished_actions_runs_offer_a_rerun() {
    let actions = Runner::Actions(Some(4));
    let note = "Only GitHub Actions jobs can be rerun here.";
    for (checks, offers, noted) in [
        (
            vec![check(1, actions, Some("success"))],
            (false, true),
            false,
        ),
        (
            vec![check(1, actions, Some("cancelled"))],
            (true, true),
            false,
        ),
        (vec![check(1, actions, None)], (false, false), false),
        (
            vec![check(1, actions, Some("failure")), check(2, actions, None)],
            (false, false),
            false,
        ),
        (
            vec![check(1, Runner::Other, Some("failure"))],
            (false, false),
            true,
        ),
        (vec![], (false, false), false),
    ] {
        let (ui, ..) = window(checks);
        let shown = |label| ui.query_by_label(label).is_some();
        assert_eq!(
            (shown("Rerun unsuccessful"), shown("Rerun all checks")),
            offers
        );
        assert_eq!(shown(note), noted);
    }
}

#[test]
fn unfinished_checks_are_read_again_and_an_open_check_follows_its_new_state() {
    let (mut ui, ..) = window(vec![check(1, Runner::Actions(Some(4)), None)]);
    assert!(ui.state().runs.fresh.is_none());
    ui.state_mut().runs.details = Some((("check_run", 1), Load::Ready(Ok(json!({"title":"Old"})))));
    let Some(long_ago) = Instant::now().checked_sub(super::EVERY) else {
        return;
    };
    ui.state_mut().runs.read_at = Some(long_ago);
    ui.run_steps(1);
    assert!(ui.state().runs.fresh.is_some());

    let (ctx, path, rev) = (ui.ctx.clone(), Path::new(PATH), header("a").revision);
    let runs = &mut ui.state_mut().runs;
    let same = report("a", vec![check(1, Runner::Actions(Some(4)), None)]);
    runs.accept(&ctx, path, &rev, Ok(same));
    assert!(matches!(&runs.details, Some((_, Load::Ready(Ok(_))))));
    runs.accept(&ctx, path, &rev, Ok(report("a", failed())));
    assert!(matches!(&runs.details, Some((open, Load::Pending(_))) if *open == key(&failed()[0])));
    // The new attempt is another check run, so nothing of the old one stays open.
    let next = report("a", vec![check(2, Runner::Actions(Some(4)), None)]);
    runs.accept(&ctx, path, &rev, Ok(next));
    assert!(runs.details.is_none());
}

fn details(job: Value) -> Harness<'static, Option<String>> {
    let data = json!({"jobs":[job]});
    let mut ui = Harness::builder()
        .with_size(egui::vec2(900.0, 450.0))
        .build_ui_state(
            move |ui, url: &mut Option<String>| {
                *url = super::super::render(ui, &data).or(url.take());
            },
            None,
        );
    ui.run_steps(2);
    ui
}

#[test]
fn a_log_is_plain_text_that_can_be_copied_and_its_job_opens_on_github() {
    let text = "… earlier errors …\n[click](https://evil.invalid) **bold**";
    let mut ui = details(
        json!({"id":14,"name":"Linux","conclusion":"failure","logTail":text,
        "logState":"available","url":"https://github.com/owner/repo/actions/runs/9/job/14"}),
    );
    ui.get_by_label("Log excerpt · job 14").click();
    ui.run_steps(10);
    ui.get_by_label(text);
    let copy = ui.get_by_label("Copy log excerpt");
    copy.click();
    ui.run_steps(1);
    assert!(
        ui.output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText(text.into()))
    );
    ui.get_by_label("Open job on GitHub").click();
    ui.run_steps(1);
    assert_eq!(
        ui.state().as_deref(),
        Some("https://github.com/owner/repo/actions/runs/9/job/14")
    );
}

#[test]
fn an_expired_a_refused_and_an_unreadable_log_say_different_things() {
    for (problem, says) in [
        (json!("expired"), "This log has expired."),
        (json!("denied"), "GitHub refused access to this log."),
        (Value::Null, "Couldn't load this log."),
    ] {
        let ui = details(
            json!({"id":14,"name":"Linux","conclusion":"failure","logState":"error",
            "logError":problem,"url":"file:///private"}),
        );
        assert!(ui.query_by_label_contains(says).is_some(), "{says}");
        assert!(ui.query_by_label("Open job on GitHub").is_none());
    }
}

#[test]
fn checks_that_could_not_be_read_again_stay_on_the_page() {
    let (mut ui, _sent, _reply) = window(failed());
    // Coming back to the page reads them again, which fails because there is no project.
    ui.state_mut().runs = std::mem::take(&mut ui.state_mut().runs).again();
    let runs = &mut ui.state_mut().runs;
    runs.read_at = Some(Instant::now() - Duration::from_secs(300));
    let note = "Could not refresh the checks. They were read 5 minutes ago.";
    wait(&mut ui, |ui| ui.query_by_label(note).is_some());
    ui.get_by_label("job 1");
    assert!(ui.state().runs.settled() && ui.state().runs.fresh.is_none());
    ui.get_by_label("Retry").click();
    ui.run_steps(2);
    wait(&mut ui, |ui| ui.state().runs.fresh.is_none());
    ui.get_by_label(note);
    let page = ui.state_mut();
    let rev = page.header.revision.clone();
    let done = Ok(report("a", failed()));
    page.runs
        .accept(&egui::Context::default(), Path::new(PATH), &rev, done);
    ui.run_steps(2);
    assert!(ui.query_by_label(note).is_none());
    ui.get_by_label("job 1");
}
