use super::*;
use crate::pulls::detail::{Detail, Tab, tests::sample};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::github::{
    MergeStrategy,
    pull_details::{Header, Revision, lifecycle::Change},
};
use serde_json::{Value, json};
use std::{
    io,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

const WIDTH: f32 = 280.0;

#[derive(Default)]
struct Panel {
    pulls: Pulls,
    place: Option<Place>,
    links: Links,
}

type Window = Harness<'static, Panel>;

/// The path does not exist, so every read fails before it could reach GitHub.
fn window(detail: Detail) -> Window {
    let panel = Panel {
        pulls: Pulls {
            path: "offline-project-that-does-not-exist".into(),
            detail: Some(detail),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut ui = Harness::builder()
        .with_size(egui::vec2(900.0, 1400.0))
        .build_ui_state(
            |ui, panel: &mut Panel| {
                ui.set_max_width(WIDTH);
                panel.pulls.sidebar_actions(ui);
                let place = panel.pulls.sidebar_comments(ui, &mut panel.links);
                panel.place = place.or(panel.place.take());
            },
            panel,
        );
    ui.run_steps(4);
    ui
}

fn header(changes: &[(&str, Value)]) -> Header {
    let mut item = json!({"id":123,"number":7,"title":"Adjust the parser","state":"open",
        "head":{"sha":"a".repeat(40),"label":"sam:feature"},
        "base":{"sha":"b".repeat(40),"ref":"main","repo":{"full_name":"owner/repo"}}});
    for (key, value) in changes {
        item[*key] = value.clone();
    }
    Header {
        revision: Revision::from_item("owner/repo", 7, &item).unwrap(),
        item,
        access: None,
    }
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
    ui.run_steps(1);
}

#[test]
fn the_narrow_panel_merges_once_with_the_chosen_method() {
    let mut ui = window(Detail::new(header(&[]), Tab::Conversation));
    let sent = Arc::new(Mutex::new(vec![]));
    let (reply, replies) = mpsc::channel::<io::Result<()>>();
    let (log, replies) = (sent.clone(), Mutex::new(replies));
    ui.state_mut().pulls.sender = Some(Arc::new(move |_, method| {
        log.lock().unwrap().push(method);
        replies.lock().unwrap().recv().unwrap()
    }));
    assert!(ui.get_by_label("Merge pull request").rect().right() <= WIDTH);
    click(&mut ui, "Merge pull request");
    click(&mut ui, "Squash and merge");
    click(&mut ui, "Confirm merge");
    // While it is sent there is nothing to press, and no read can take its place.
    assert!(ui.query_by_label("Merge pull request").is_none());
    let ctx = ui.ctx.clone();
    assert!(!ui.state_mut().pulls.reread(&ctx));
    reply.send(Err(io::Error::other("It conflicts."))).unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while ui.state().pulls.busy() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(2);
    ui.get_by_label("It conflicts.");
    assert_eq!(*sent.lock().unwrap(), [MergeStrategy::Squash]);
}

#[test]
fn a_draft_is_marked_ready_and_a_closed_one_is_reopened_from_the_panel() {
    for (change, button, confirm, wanted) in [
        (
            ("draft", json!(true)),
            "Ready for review",
            None,
            Change::Ready,
        ),
        (
            ("state", json!("closed")),
            "Reopen",
            Some("Cancel"),
            Change::Reopen,
        ),
    ] {
        let mut ui = window(Detail::new(header(&[change]), Tab::Conversation));
        let (sent, changes) = mpsc::channel();
        ui.state_mut().pulls.change_sender = Some(Arc::new(move |_, change| {
            sent.send(change).unwrap();
            Ok(())
        }));
        click(&mut ui, button);
        if let Some(cancel) = confirm {
            click(&mut ui, cancel);
            assert!(!ui.state().pulls.busy());
            click(&mut ui, button);
            // The panel's button is under the question's.
            let pos = ui
                .get_all_by_label(button)
                .map(|node| node.rect())
                .max_by(|a, b| a.top().total_cmp(&b.top()))
                .unwrap()
                .center();
            for pressed in [true, false] {
                ui.input_mut().events.push(egui::Event::PointerMoved(pos));
                ui.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
                ui.run_steps(1);
            }
        }
        let change = changes.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(change, wanted);
    }
}

#[test]
fn a_comment_opens_its_file_and_an_outdated_one_does_not_name_a_line() {
    let mut ui = window(sample('a'));
    ui.get_by_label("Comments");
    assert!(ui.query_by_label("Description").is_none());
    ui.get_by_label("src/b.rs:2").click();
    ui.run_steps(2);
    assert_eq!(ui.state().place, Some(("src/b.rs".into(), Some(2))));
    ui.get_by_label("src/a.rs:3").click();
    ui.run_steps(2);
    assert_eq!(ui.state().place, Some(("src/a.rs".into(), None)));
    assert_eq!(ui.get_all_by_label("Reply").count(), 2);
    ui.get_by_label("Address with agent").click();
    ui.run_steps(2);
    assert!(ui.state().links.help.is_some());
}

#[test]
fn a_new_head_or_state_is_noticed_and_read_behind_the_comments() {
    let mut ui = window(sample('a'));
    let head = "a".repeat(40);
    let pulls = &mut ui.state_mut().pulls;
    assert!(!pulls.differs(&head, "Open"));
    assert!(pulls.differs(&"c".repeat(40), "Open") && pulls.differs(&head, "Merged"));
    let ctx = ui.ctx.clone();
    let pulls = &mut ui.state_mut().pulls;
    assert!(pulls.reread(&ctx) && pulls.busy());
    // The comments stay on screen, and a failed read leaves them there.
    let until = Instant::now() + Duration::from_secs(10);
    while ui.state().pulls.busy() {
        ui.get_by_label("src/b.rs:2");
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(2);
    ui.get_by_label("Retry");
    ui.get_by_label("src/b.rs:2");
}
