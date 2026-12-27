use super::*;
use crate::issues::{people::editor, workspaces::Links};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::github::{
    MergeStrategy,
    people::{Change, Item, Kind},
    pull_details::Revision,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

fn pull(head: &str) -> Value {
    json!({"id":123,"number":7,"node_id":"PR_7","title":"Adjust the parser","state":"open",
        "user":{"login":"sam"},"labels":[],"assignees":[],"requested_reviewers":[{"login":"lin"}],
        "requested_teams":[],"updated_at":"2026-01-01T08:00:00Z",
        "head":{"sha":head.repeat(40),"label":"sam:feature","ref":"feature"},
        "base":{"sha":"b".repeat(40),"ref":"main","repo":{"full_name":"owner/repo"}}})
}

fn header(head: &str) -> Header {
    let item = pull(head);
    let revision = Revision::from_item("owner/repo", 7, &item).unwrap();
    Header {
        revision,
        item,
        access: None,
    }
}

type Window = Harness<'static, Pulls>;
type Sent = Arc<Mutex<Vec<(String, MergeStrategy)>>>;

/// The path does not exist, so every read fails before it could reach GitHub.
fn window(width: f32, rows: &[Value]) -> (Window, Sent, mpsc::Sender<io::Result<()>>) {
    let sent = Sent::default();
    let (reply, replies) = mpsc::channel();
    let (log, replies) = (sent.clone(), Mutex::new(replies));
    let mut pulls = Pulls::unloaded_tasks(Path::new("offline-project-that-does-not-exist"));
    pulls.set_rows(rows);
    pulls.sender = Some(Arc::new(move |reviewed, method| {
        let head = reviewed.revision.head.clone();
        log.lock().unwrap().push((head, method));
        replies.lock().unwrap().recv().unwrap()
    }));
    let mut ui = Harness::builder()
        .with_size(egui::vec2(width, 700.0))
        .build_ui_state(
            |ui, pulls: &mut Pulls| {
                pulls.show(ui, false, Some(&mut Links::default()));
            },
            pulls,
        );
    crate::configure_style(&ui.ctx);
    ui.run_steps(3);
    (ui, sent, reply)
}

fn click(ui: &mut Window, name: &str) {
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
    ui.run_steps(2);
}

fn wait(ui: &mut Window, done: impl Fn(&Pulls) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(ui.state()) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(2);
}

/// Opens the dialog of the row and gives it what a read would bring.
fn open(ui: &mut Window, head: &str) {
    click(ui, "Reviewers and merge of #7");
    assert!(ui.state().detail.is_none(), "the row was not opened");
    wait(ui, |pulls| pulls.of_row.as_ref().unwrap().error.is_some());
    answer(ui, head);
}

/// The merge status, which cannot be read here either, moves what is below it. That must not
/// happen during a click.
fn answer(ui: &mut Window, head: &str) {
    let dialog = ui.state_mut().of_row.as_mut().unwrap();
    dialog.error = None;
    dialog.take(header(head));
    ui.run_steps(1);
    let deadline = Instant::now() + Duration::from_secs(10);
    while ui.query_by_label("Merge status unavailable").is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(2);
}

#[test]
fn a_row_merges_once_after_the_same_question_as_the_page() {
    for width in [960.0, 620.0] {
        let (mut ui, sent, reply) = window(width, &[pull("a")]);
        open(&mut ui, "a");
        click(&mut ui, "Merge pull request");
        ui.get_by_label("Merge PR #7 with a merge commit?");
        ui.get_by_label(&"a".repeat(40));
        assert!(sent.lock().unwrap().is_empty());
        click(&mut ui, "Squash and merge");
        click(&mut ui, "Confirm merge");
        assert!(ui.state().busy() && ui.state().holds_work());
        reply
            .send(Err(io::Error::other("The head moved.")))
            .unwrap();
        wait(&mut ui, |pulls| pulls.read.is_some());
        // It stays open and says why, and offers nothing before it has read again.
        let merge = |pulls: &Pulls| {
            let detail = pulls.of_row.as_ref().unwrap().detail.as_ref();
            detail.unwrap().merge.notice.clone()
        };
        assert_eq!(merge(ui.state()).as_deref(), Some("The head moved."));
        wait(&mut ui, |pulls| {
            pulls.of_row.as_ref().unwrap().error.is_some()
        });
        assert!(ui.query_by_label("Merge pull request").is_none());
        ui.get_by_label("The head moved.");
        answer(&mut ui, "a");
        ui.get_by_label("The head moved.");
        click(&mut ui, "Merge pull request");
        click(&mut ui, "Confirm merge");
        reply.send(Ok(())).unwrap();
        wait(&mut ui, |pulls| pulls.of_row.is_none());
        let head = "a".repeat(40);
        assert_eq!(
            *sent.lock().unwrap(),
            [
                (head.clone(), MergeStrategy::Squash),
                (head, MergeStrategy::Merge)
            ]
        );
    }
}

#[test]
fn a_row_asks_for_a_reviewer_and_says_when_the_list_is_behind() {
    let (mut ui, ..) = window(960.0, &[pull("a")]);
    open(&mut ui, "c");
    ui.get_by_label_contains("There are new commits since the list was read.");
    let item = Item::Pull(header("c").revision, None);
    let sent = Arc::new(Mutex::new(vec![]));
    let log = sent.clone();
    let shared = editor(&ui.ctx, &item);
    shared.lock().unwrap().fake = Some(Arc::new(move |change| {
        log.lock().unwrap().push(change.clone());
        let mut after = pull("c");
        after["requested_reviewers"] = json!([{"login":"lin"},{"login":"ada"}]);
        after["updated_at"] = "2026-01-01T08:01:00Z".into();
        Ok(after)
    }));
    click(&mut ui, "Edit reviewers");
    shared.lock().unwrap().offer(&["ada", "sam"], false);
    ui.run_steps(2);
    assert!(ui.query_by_label("sam").is_none(), "the author is left out");
    click(&mut ui, "ada");
    let deadline = Instant::now() + Duration::from_secs(10);
    while ui.query_by_label("Remove reviewer ada").is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    let ada = Change::Add(Kind::Reviewer, "ada".into());
    assert_eq!(*sent.lock().unwrap(), [ada]);
}

#[test]
fn the_dialog_is_read_again_on_request_and_after_the_merge_queue() {
    let (mut ui, sent, _reply) = window(960.0, &[pull("a")]);
    open(&mut ui, "a");
    let failed = |pulls: &Pulls| pulls.of_row.as_ref().unwrap().error.is_some();
    click(&mut ui, "Refresh");
    wait(&mut ui, failed);
    ui.get_by_label("Retry");
    // It says when that brings another commit than the one before.
    answer(&mut ui, "c");
    ui.get_by_label_contains("There are new commits since the list was read.");

    let dialog = ui.state_mut().of_row.as_mut().unwrap();
    dialog.detail.as_mut().unwrap().lifecycle.left_queue = true;
    wait(&mut ui, failed);
    let mut merged = header("c");
    merged.item["state"] = "closed".into();
    merged.item["merged"] = true.into();
    let dialog = ui.state_mut().of_row.as_mut().unwrap();
    dialog.error = None;
    dialog.take(merged);
    ui.run_steps(3);
    ui.get_by_label("Merged into main");
    assert!(ui.query_by_label("Merge pull request").is_none());
    assert!(!failed(ui.state()) && sent.lock().unwrap().is_empty());
}

#[test]
fn escape_closes_the_question_first_and_a_closed_pull_request_has_no_button() {
    let mut closed = pull("a");
    closed["number"] = 8.into();
    closed["node_id"] = "PR_8".into();
    closed["state"] = "closed".into();
    let (mut ui, sent, _reply) = window(960.0, &[pull("a"), closed]);
    ui.get_by_label("Edit labels of #8");
    assert!(ui.query_by_label("Reviewers and merge of #8").is_none());
    open(&mut ui, "a");
    click(&mut ui, "Merge pull request");
    ui.key_press(egui::Key::Escape);
    ui.run_steps(3);
    assert!(ui.query_by_label("Confirm merge").is_none());
    assert!(ui.state().of_row.is_some());
    ui.key_press(egui::Key::Escape);
    ui.run_steps(3);
    assert!(ui.state().of_row.is_none() && sent.lock().unwrap().is_empty());
}
