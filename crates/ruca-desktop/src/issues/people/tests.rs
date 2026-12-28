//! The edits offered on the rows of the issue and pull request lists.
use super::*;
use crate::{
    issues::{Issues, parse, workspaces::Links},
    pulls::Pulls,
};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

type Sent = Arc<Mutex<Vec<Change>>>;
type Reply = mpsc::Sender<io::Result<Value>>;

fn issue(number: u64, title: &str, changes: Value) -> Value {
    let mut item = json!({"id":number + 80,"number":number,"title":title,"body":null,"state":"open",
        "user":{"login":"sam"},"labels":[],"assignees":[],"updated_at":"2026-01-01T08:00:00Z",
        "repository_url":"https://api.github.com/repos/owner/repo"});
    for (key, value) in changes.as_object().unwrap() {
        item[key] = value.clone();
    }
    item
}

fn item(number: u64) -> Item {
    let mut list = parse(&[issue(number, "", json!({}))]);
    list.remove(0).item(Default::default()).unwrap()
}

fn fake(ctx: &egui::Context, item: &Item) -> (Sent, Reply) {
    let sent = Sent::default();
    let (reply, replies) = mpsc::channel();
    let (log, replies) = (sent.clone(), Mutex::new(replies));
    editor(ctx, item).lock().unwrap().fake = Some(Arc::new(move |change| {
        log.lock().unwrap().push(change.clone());
        replies.lock().unwrap().recv().unwrap()
    }));
    (sent, reply)
}

/// The path does not exist, so every read fails before it could reach GitHub.
fn issues(width: f32) -> Harness<'static, Issues> {
    let list = Issues {
        rows: parse(&[
            issue(7, "Alpha", json!({})),
            issue(8, "Beta", json!({"labels":[{"name":"bug"}]})),
        ]),
        ..Default::default()
    };
    let mut ui = Harness::builder()
        .with_size(vec2(width, 500.0))
        .build_ui_state(
            |ui, issues: &mut Issues| {
                let _ = issues.show_list(ui, Path::new("offline"), &mut Links::default());
            },
            list,
        );
    crate::configure_style(&ui.ctx);
    ui.run_steps(3);
    ui
}

fn click<S>(ui: &mut Harness<'_, S>, name: &str) {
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

fn settle<S>(ui: &mut Harness<'_, S>, item: &Item) {
    let shared = editor(&ui.ctx, item);
    let deadline = Instant::now() + Duration::from_secs(60);
    while shared.lock().unwrap().sending() {
        ui.run_steps(1);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    ui.run_steps(2);
}

#[test]
fn a_row_closes_its_issue_once_and_an_older_list_does_not_reopen_it() {
    for width in [960.0, 620.0] {
        let mut ui = issues(width);
        let (sent, reply) = fake(&ui.ctx, &item(7));
        click(&mut ui, "Status of #7: Open");
        click(&mut ui, "Close as not planned");
        assert!(ui.state().open.is_none(), "the row was not opened");
        // The list is read again in another order, from before the change.
        ui.state_mut().rows = parse(&[issue(8, "Beta", json!({})), issue(7, "Alpha", json!({}))]);
        ui.run_steps(2);
        ui.get_by_label("Status of #7: Open");
        reply
            .send(Ok(issue(
                7,
                "Alpha",
                json!({"state":"closed","state_reason":"not_planned","updated_at":"2026-01-01T08:01:00Z"}),
            )))
            .unwrap();
        settle(&mut ui, &item(7));
        ui.get_by_label("Status of #7: Not planned");
        ui.get_by_label("Status of #8: Open");
        ui.state_mut().rows = parse(&[issue(7, "Alpha", json!({}))]);
        ui.run_steps(1);
        ui.get_by_label("Status of #7: Not planned");
        // A read after someone reopened it counts.
        let newer = json!({"updated_at":"2026-01-01T08:02:00Z"});
        ui.state_mut().rows = parse(&[issue(7, "Alpha", newer)]);
        ui.run_steps(1);
        ui.get_by_label("Status of #7: Open");
        assert_eq!(*sent.lock().unwrap(), [Change::Close(Reason::NotPlanned)]);
    }
}

#[test]
fn an_open_picker_never_passes_to_the_issue_that_takes_its_place() {
    let mut ui = issues(960.0);
    let (sent, reply) = fake(&ui.ctx, &item(7));
    let (other, _reply) = fake(&ui.ctx, &item(8));
    click(&mut ui, "Edit labels of #7");
    let shared = editor(&ui.ctx, &item(7));
    shared.lock().unwrap().offer(&["bug", "docs"], false);
    ui.run_steps(2);
    ui.state_mut().rows.swap(0, 1);
    ui.run_steps(2);
    click(&mut ui, "docs");
    let labels = json!({"labels":[{"name":"docs"}],"updated_at":"2026-01-01T08:01:00Z"});
    reply.send(Ok(issue(7, "Alpha", labels))).unwrap();
    settle(&mut ui, &item(7));
    let add = Change::Add(Kind::Label, "docs".into());
    assert_eq!(*sent.lock().unwrap(), [add]);
    assert_eq!(ui.state().rows[1].labels, ["docs"]);
    assert_eq!(ui.state().rows[0].labels, ["bug"]);
    // The issue left the list, and its picker with it.
    ui.state_mut().rows.remove(1);
    ui.run_steps(3);
    assert!(ui.query_by_label("docs").is_none());
    assert!(other.lock().unwrap().is_empty());
}

#[test]
fn a_duplicate_needs_another_issue_and_a_refusal_says_why_until_dismissed() {
    let mut ui = issues(960.0);
    let (sent, reply) = fake(&ui.ctx, &item(7));
    click(&mut ui, "Status of #7: Open");
    click(&mut ui, "Close as duplicate…");
    let found = [
        issue(7, "Alpha", json!({})),
        issue(8, "Beta", json!({"state":"closed"})),
        issue(9, "Crash at start", json!({})),
    ];
    let shared = editor(&ui.ctx, &item(7));
    let write = |ui: &mut Harness<Issues>, text: &str| {
        // A fresh field takes the keyboard. What it asks GitHub for is answered here.
        shared.lock().unwrap().duplicate = Some(Original::default());
        ui.run_steps(2);
        let mut editor = shared.lock().unwrap();
        editor.duplicate.as_mut().unwrap().offer(&found, 7);
        drop(editor);
        ui.input_mut().events.push(egui::Event::Text(text.into()));
        ui.run_steps(3);
    };
    for (text, problem) in [
        ("#7", "Choose a different issue."),
        ("#x", "Use a whole issue number."),
    ] {
        write(&mut ui, text);
        ui.get_by_label(problem);
        click(&mut ui, "Close as duplicate");
        ui.get_by_label("Close as a duplicate of");
    }
    // Words narrow the list, which leaves out the issue itself.
    write(&mut ui, "a");
    ui.get_by_label("#8 Beta (closed)");
    assert!(ui.query_by_label_contains("Alpha (").is_none());
    write(&mut ui, "start");
    assert!(ui.query_by_label("#8 Beta (closed)").is_none());
    // A choice still has to be confirmed, and a typed number is one too.
    click(&mut ui, "#9 Crash at start (open)");
    ui.get_by_label("Close as duplicate of #9");
    write(&mut ui, "8");
    assert!(sent.lock().unwrap().is_empty());
    click(&mut ui, "Close as duplicate of #8");
    reply
        .send(Err(io::Error::other("GitHub refused this change.")))
        .unwrap();
    // The filter hides the row, not the answer.
    ui.state_mut().search.draft = "Beta".into();
    settle(&mut ui, &item(7));
    assert_eq!(*sent.lock().unwrap(), [Change::Duplicate(8)]);
    ui.get_by_label("#7: GitHub refused this change.");
    click(&mut ui, "Dismiss");
    assert!(ui.query_by_label_contains("refused").is_none());
    ui.state_mut().search.draft.clear();
    ui.run_steps(2);
    ui.get_by_label("Status of #7: Open");
}

#[test]
fn a_pull_request_row_changes_its_people_but_not_its_state() {
    for width in [960.0, 620.0] {
        let row = |changes: Value| {
            let mut row = issue(7, "Parser", changes);
            row["pull_request"] = json!({});
            row["node_id"] = "PR_7".into();
            row
        };
        let mut pulls = Pulls::unloaded_tasks(Path::new("offline"));
        pulls.set_rows(&[row(json!({}))]);
        let mut ui = Harness::builder()
            .with_size(vec2(width, 400.0))
            .build_ui_state(
                |ui, pulls: &mut Pulls| {
                    pulls.show(ui, false, Some(&mut Links::default()));
                },
                pulls,
            );
        crate::configure_style(&ui.ctx);
        ui.run_steps(3);
        let item = Item::Listed(
            ruca_workspace::github::people::Listed::from_item(&row(json!({}))).unwrap(),
            None,
        );
        let (sent, reply) = fake(&ui.ctx, &item);
        assert!(ui.query_by_label_contains("Status of").is_none());
        click(&mut ui, "Edit assignees of #7");
        editor(&ui.ctx, &item)
            .lock()
            .unwrap()
            .offer(&["ada"], false);
        ui.run_steps(2);
        click(&mut ui, "ada");
        let ada = json!({"assignees":[{"login":"ada"}],"title":"Parser 2","updated_at":"2026-01-01T08:01:00Z"});
        reply.send(Ok(row(ada))).unwrap();
        settle(&mut ui, &item);
        ui.state_mut().set_rows(&[row(json!({}))]);
        ui.run_steps(2);
        let renamed = ui.state().palette_rows().map(|row| row.2.to_owned());
        assert_eq!(renamed.collect::<Vec<_>>(), ["Parser 2"]);
        // The name in the open picker is still chosen after an older list arrived.
        let chosen = ui.get_by_label("ada").accesskit_node().toggled();
        assert_eq!(chosen, Some(egui::accesskit::Toggled::True));
        let add = Change::Add(Kind::Assignee, "ada".into());
        assert_eq!(*sent.lock().unwrap(), [add]);
    }
}
